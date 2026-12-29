use std::{
    fmt::Write as _,
    io,
    net::Ipv4Addr,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::Result;
use csclient_steam::{cfg, locate};
use rand::{TryRng, rngs::SysRng};
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

pub const PORT: u16 = 47940;
const CFG: &str = "gamestate_integration_velocs.cfg";
const MAX_BODY: usize = 256 * 1024;
const MAX_HEADER: usize = 8192;
const DEADLINE: Duration = Duration::from_secs(5);

pub fn config_token(install: &Path) -> Result<String> {
    let dir = locate::cs2_cfg_dir(install);
    if let Some(old) = cfg::read_gsi_config(&dir, CFG).unwrap_or(None)
        && old.token.len() == 64
        && old.token.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Ok(old.token);
    }
    let mut bytes = [0; 32];
    SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Não foi possível gerar o token GSI."))?;
    let mut token = String::with_capacity(64);
    for byte in bytes {
        write!(token, "{byte:02x}")?;
    }
    Ok(token)
}

pub fn write_config(install: &Path, port: u16, token: &str) -> Result<bool> {
    Ok(cfg::write_clips_gsi_config(
        &locate::cs2_cfg_dir(install),
        CFG,
        &cfg::GsiSettings {
            port,
            token: token.into(),
        },
    )?)
}

pub fn remove_config(install: &Path) -> Result<bool> {
    Ok(cfg::remove_gsi_config(&locate::cs2_cfg_dir(install), CFG)?)
}

#[derive(Debug, Clone, Deserialize)]
pub struct Map {
    pub name: String,
    pub mode: String,
    pub round: i64,
    #[serde(default)]
    pub phase: String,
}

#[derive(Debug)]
pub struct Sample {
    pub map: Map,
    pub phase: String,
    pub kills: u32,
    pub headshots: u32,
    pub health: u32,
}

#[derive(Deserialize)]
struct Payload {
    auth: Option<Auth>,
    provider: Option<Identity>,
    player: Option<Player>,
    map: Option<Map>,
    round: Option<Round>,
}
#[derive(Deserialize)]
struct Auth {
    token: String,
}
#[derive(Deserialize)]
struct Identity {
    steamid: String,
}
#[derive(Deserialize)]
struct Player {
    steamid: String,
    state: Option<PlayerState>,
}
#[derive(Deserialize)]
struct PlayerState {
    health: u32,
    round_kills: u32,
    round_killhs: u32,
}
#[derive(Deserialize)]
struct Round {
    phase: String,
}

impl Payload {
    fn sample(self) -> Option<Sample> {
        let player = self.player?;
        let id = self.provider?.steamid;
        if id.is_empty() || player.steamid != id {
            return None;
        }
        let map = self.map?;
        let state = player.state?;
        Some(Sample {
            map,
            phase: self.round?.phase,
            kills: state.round_kills,
            headshots: state.round_killhs,
            health: state.health,
        })
    }
}

pub struct Server {
    task: JoinHandle<()>,
    pub port: u16,
}

impl Server {
    pub async fn bind(
        port: u16,
        token: String,
        output: mpsc::Sender<(Instant, Sample)>,
    ) -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let port = listener.local_addr()?.port();
        let token: Arc<str> = token.into();
        let task = tokio::spawn(async move {
            let mut clients = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept(), if clients.len() < 16 => {
                        let Ok((mut stream, _)) = result else { break };
                        let token = token.clone();
                        let output = output.clone();
                        clients.spawn(async move {
                            let (status, sample) = timeout(DEADLINE, request(&mut stream, &token))
                                .await.unwrap_or(("408 Request Timeout", None));
                            let status = if let Some(sample) = sample {
                                if output.try_send((Instant::now(), sample)).is_ok() { status }
                                else { "503 Service Unavailable" }
                            } else { status };
                            let response = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            let _ = timeout(DEADLINE, stream.write_all(response.as_bytes())).await;
                        });
                    }
                    _ = clients.join_next(), if !clients.is_empty() => {}
                }
            }
        });
        Ok(Self { task, port })
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn request(stream: &mut TcpStream, token: &str) -> (&'static str, Option<Sample>) {
    const BAD: (&str, Option<Sample>) = ("400 Bad Request", None);
    let mut bytes = Vec::with_capacity(4096);
    let mut chunk = [0; 4096];
    let (start, length) = loop {
        let Ok(read) = stream.read(&mut chunk).await else {
            return BAD;
        };
        if read == 0 {
            return BAD;
        }
        bytes.extend_from_slice(&chunk[..read]);
        let mut headers = [httparse::EMPTY_HEADER; 32];
        let mut req = httparse::Request::new(&mut headers);
        match req.parse(&bytes) {
            Ok(httparse::Status::Complete(start)) if start <= MAX_HEADER => {
                if req.method != Some("POST") {
                    return ("405 Method Not Allowed", None);
                }
                let mut lengths = req
                    .headers
                    .iter()
                    .filter(|h| h.name.eq_ignore_ascii_case("content-length"));
                let length = lengths
                    .next()
                    .and_then(|h| std::str::from_utf8(h.value).ok())
                    .and_then(|value| value.trim().parse::<usize>().ok());
                if lengths.next().is_some()
                    || req
                        .headers
                        .iter()
                        .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding"))
                {
                    return BAD;
                }
                let Some(length) = length else { return BAD };
                break (start, length);
            }
            Ok(httparse::Status::Partial) if bytes.len() < MAX_HEADER => {}
            _ => return BAD,
        }
    };
    if length > MAX_BODY {
        return ("413 Content Too Large", None);
    }
    let end = start + length;
    let filled = bytes.len().min(end);
    bytes.resize(end, 0);
    if stream.read_exact(&mut bytes[filled..]).await.is_err() {
        return BAD;
    }
    let Ok(payload) = serde_json::from_slice::<Payload>(&bytes[start..]) else {
        return BAD;
    };
    if !payload
        .auth
        .as_ref()
        .is_some_and(|auth| bool::from(auth.token.as_bytes().ct_eq(token.as_bytes())))
    {
        return ("403 Forbidden", None);
    }
    ("200 OK", payload.sample())
}
