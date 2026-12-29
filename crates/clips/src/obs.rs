use std::{path::PathBuf, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message, protocol::frame::coding::CloseCode},
};
use zeroize::Zeroizing;

pub const DEFAULT_PORT: u16 = 4455;
const RPC_TIMEOUT: Duration = Duration::from_secs(3);
const SAVE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("OBS fechado ou servidor WebSocket desligado.")]
    Closed,
    #[error("Senha do OBS recusada.")]
    BadPassword,
    #[error("Ative o Replay Buffer no OBS em Configurações > Saída > Replay Buffer.")]
    ReplayDisabled,
    #[error("O OBS não confirmou a gravação do clip.")]
    SaveTimeout,
    #[error("O OBS ainda não confirmou a gravação anterior.")]
    SavePending,
    #[error("O OBS informou caminhos diferentes para a mesma gravação.")]
    SaveConflict,
    #[error("Resposta incompatível do OBS.")]
    Protocol,
    #[error("O OBS recusou a operação {0} (código {1}).")]
    Rejected(&'static str, u64),
}

pub fn authentication(password: &str, salt: &str, challenge: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(password.as_bytes());
    hash.update(salt.as_bytes());
    let secret = Zeroizing::new(STANDARD.encode(hash.finalize_reset()));
    hash.update(secret.as_bytes());
    hash.update(challenge.as_bytes());
    STANDARD.encode(hash.finalize())
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct Obs {
    socket: Socket,
    request_id: u64,
    saved: Option<String>,
    save_pending: bool,
    owned: bool,
    stopping: bool,
}

impl Obs {
    pub async fn connect(port: u16, password: &str) -> Result<Self, Error> {
        timeout(RPC_TIMEOUT, Self::identify(port, password))
            .await
            .map_err(|_| Error::Closed)?
    }

    async fn identify(port: u16, password: &str) -> Result<Self, Error> {
        let (socket, _) = connect_async(format!("ws://127.0.0.1:{port}"))
            .await
            .map_err(|_| Error::Closed)?;
        let mut obs = Self {
            socket,
            request_id: 0,
            saved: None,
            save_pending: false,
            owned: false,
            stopping: false,
        };
        let hello = obs.receive().await?;
        if hello["op"] != 0 || hello["d"]["rpcVersion"].as_u64().unwrap_or(0) < 1 {
            return Err(Error::Protocol);
        }
        let mut identify = json!({"rpcVersion": 1, "eventSubscriptions": 64});
        if let Some(auth) = hello["d"].get("authentication") {
            let salt = auth["salt"].as_str().ok_or(Error::Protocol)?;
            let challenge = auth["challenge"].as_str().ok_or(Error::Protocol)?;
            identify["authentication"] = authentication(password, salt, challenge).into();
        }
        obs.send(json!({"op": 1, "d": identify})).await?;
        if obs.receive().await?["op"] != 2 {
            return Err(Error::Protocol);
        }
        obs.request("GetVersion", Value::Null).await?;
        Ok(obs)
    }

    pub async fn active(&mut self) -> Result<bool, Error> {
        let active = self.request("GetReplayBufferStatus", Value::Null).await?["outputActive"]
            .as_bool()
            .ok_or(Error::Protocol)?;
        if !active {
            self.owned = false;
        }
        Ok(active)
    }

    pub async fn ensure_recording(&mut self) -> Result<(), Error> {
        if !self.active().await? {
            match self.request("StartReplayBuffer", Value::Null).await {
                Ok(_) if !self.stopping => self.owned = true,
                Ok(_) | Err(Error::Rejected(_, 500 | 600)) => {
                    if !self.active().await? {
                        return Err(Error::ReplayDisabled);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub async fn stop_owned(&mut self) -> Result<(), Error> {
        if self.owned && self.active().await? && self.owned {
            match self.request("StopReplayBuffer", Value::Null).await {
                Ok(_) | Err(Error::Rejected(_, 601)) => self.owned = false,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    pub async fn buffer_duration(&mut self) -> Result<Option<Duration>, Error> {
        let mode = self.profile_parameter("Output", "Mode").await?;
        let section = if mode.as_deref() == Some("Advanced") {
            "AdvOut"
        } else {
            "SimpleOutput"
        };
        let duration = self.profile_parameter(section, "RecRBTime").await?;
        Ok(duration
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|seconds| (1..=86_400).contains(seconds))
            .map(Duration::from_secs))
    }

    pub async fn check_enabled(&mut self) -> Result<(), Error> {
        if !self.active().await? {
            let mode = self.profile_parameter("Output", "Mode").await?;
            let section = if mode.as_deref() == Some("Advanced") {
                "AdvOut"
            } else {
                "SimpleOutput"
            };
            if self.profile_parameter(section, "RecRB").await?.as_deref() == Some("false") {
                return Err(Error::ReplayDisabled);
            }
        }
        Ok(())
    }

    async fn profile_parameter(
        &mut self,
        category: &str,
        name: &str,
    ) -> Result<Option<String>, Error> {
        let data = json!({"parameterCategory": category, "parameterName": name});
        match self.request("GetProfileParameter", data).await {
            Ok(value) => Ok(value["parameterValue"]
                .as_str()
                .or_else(|| value["defaultParameterValue"].as_str())
                .map(str::to_owned)),
            Err(Error::Rejected(..)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn save(&mut self) -> Result<PathBuf, Error> {
        // Drena eventos anteriores antes de associar a próxima gravação.
        self.active().await?;
        if self.save_pending {
            return Err(Error::SavePending);
        }
        self.saved = None;
        self.save_pending = true;
        if let Err(error) = self.request("SaveReplayBuffer", Value::Null).await {
            if !matches!(error, Error::Closed | Error::Protocol) {
                self.save_pending = false;
            }
            return Err(error);
        }
        timeout(SAVE_TIMEOUT, async {
            while self.saved.is_none() {
                self.receive().await?;
            }
            Ok(())
        })
        .await
        .map_err(|_| Error::SaveTimeout)??;
        let saved = self.saved.take().ok_or(Error::Protocol)?;
        let last = self
            .request("GetLastReplayBufferReplay", Value::Null)
            .await?;
        let path = last["savedReplayPath"]
            .as_str()
            .filter(|path| !path.is_empty())
            .ok_or(Error::Protocol)?;
        if !saved.is_empty() && saved != path {
            return Err(Error::SaveConflict);
        }
        Ok(PathBuf::from(path))
    }

    async fn request(&mut self, name: &'static str, data: Value) -> Result<Value, Error> {
        self.request_id += 1;
        let id = self.request_id.to_string();
        timeout(RPC_TIMEOUT, async {
            let mut body = json!({"requestType": name, "requestId": id});
            if !data.is_null() {
                body["requestData"] = data;
            }
            self.send(json!({"op": 6, "d": body})).await?;
            loop {
                let message = self.receive().await?;
                let response = &message["d"];
                if message["op"] != 7 || response["requestId"] != id {
                    continue;
                }
                if response["requestStatus"]["result"] == true {
                    return Ok(response["responseData"].clone());
                }
                let code = response["requestStatus"]["code"]
                    .as_u64()
                    .ok_or(Error::Protocol)?;
                return Err(if code == 604 {
                    Error::ReplayDisabled
                } else {
                    Error::Rejected(name, code)
                });
            }
        })
        .await
        .map_err(|_| Error::Closed)?
    }

    async fn send(&mut self, value: Value) -> Result<(), Error> {
        self.socket
            .send(Message::Text(value.to_string().into()))
            .await
            .map_err(|_| Error::Closed)
    }

    async fn receive(&mut self) -> Result<Value, Error> {
        while let Some(message) = self.socket.next().await {
            match message.map_err(|_| Error::Closed)? {
                Message::Text(text) => {
                    let value: Value = serde_json::from_str(&text).map_err(|_| Error::Protocol)?;
                    if value["op"] == 5 {
                        let event = &value["d"];
                        match event["eventType"].as_str() {
                            Some("ReplayBufferSaved") => {
                                self.save_pending = false;
                                self.saved = Some(
                                    event["eventData"]["savedReplayPath"]
                                        .as_str()
                                        .unwrap_or_default()
                                        .into(),
                                )
                            }
                            Some("ReplayBufferStateChanged") => {
                                match event["eventData"]["outputState"].as_str() {
                                    Some(
                                        "OBS_WEBSOCKET_OUTPUT_STOPPING"
                                        | "OBS_WEBSOCKET_OUTPUT_STOPPED",
                                    ) => {
                                        self.owned = false;
                                        self.stopping = event["eventData"]["outputState"]
                                            == "OBS_WEBSOCKET_OUTPUT_STOPPING";
                                    }
                                    Some(
                                        "OBS_WEBSOCKET_OUTPUT_STARTING"
                                        | "OBS_WEBSOCKET_OUTPUT_STARTED",
                                    ) => self.stopping = false,
                                    _ => {}
                                }
                            }
                            _ => {}
                        }
                    }
                    return Ok(value);
                }
                Message::Close(frame) => {
                    return Err(
                        if frame.is_some_and(|f| f.code == CloseCode::Library(4009)) {
                            Error::BadPassword
                        } else {
                            Error::Closed
                        },
                    );
                }
                Message::Ping(_) => self.socket.flush().await.map_err(|_| Error::Closed)?,
                _ => {}
            }
        }
        Err(Error::Closed)
    }
}
