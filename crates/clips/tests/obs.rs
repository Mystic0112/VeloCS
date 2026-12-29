use std::net::Ipv4Addr;

use csclient_clips::obs::{Error, Obs, authentication};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::{net::TcpListener, task::JoinHandle};
use tokio_tungstenite::{
    accept_async,
    tungstenite::{
        Message,
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};

const AUTH: &str = "cUmmB6ppqN0DBU+vlJZdJsKFa41lMatW6rG9xUyQBaU=";

#[test]
fn matches_independent_authentication_vector() {
    assert_eq!(authentication("senha", "SALT", "CHALLENGE"), AUTH);
}

struct Fake {
    port: u16,
    task: JoinHandle<Vec<Vec<String>>>,
}

impl Fake {
    async fn start(sessions: &[(bool, bool)], path: &str) -> Self {
        let sessions = sessions.to_vec();
        let path = path.to_owned();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let mut log = Vec::new();
            for (disabled, mut active) in sessions {
                let mut requests = Vec::new();
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(stream).await.unwrap();
                let frame = |value: Value| Message::Text(value.to_string().into());
                ws.send(frame(json!({"op": 0, "d": {
                    "rpcVersion": 1, "authentication": {"salt": "SALT", "challenge": "CHALLENGE"}
                }})))
                .await
                .unwrap();
                let received = ws.next().await.unwrap().unwrap();
                let identify: Value = serde_json::from_str(received.to_text().unwrap()).unwrap();
                assert_eq!(identify["op"], 1);
                assert_eq!(identify["d"]["eventSubscriptions"], 64);
                if identify["d"]["authentication"] != AUTH {
                    ws.close(Some(CloseFrame {
                        code: CloseCode::Library(4009),
                        reason: "refused".into(),
                    }))
                    .await
                    .unwrap();
                    log.push(requests);
                    continue;
                }
                ws.send(frame(json!({"op": 2, "d": {"negotiatedRpcVersion": 1}})))
                    .await
                    .unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let request: Value = serde_json::from_str(&text).unwrap();
                    let id = &request["d"]["requestId"];
                    let op = request["d"]["requestType"].as_str().unwrap();
                    requests.push(op.to_owned());
                    let (code, data) = match op {
                        "GetVersion" => (100, json!({"obsWebSocketVersion": "5.6.3"})),
                        "GetReplayBufferStatus" => (100, json!({"outputActive": active})),
                        "StartReplayBuffer" if disabled => (604, Value::Null),
                        "StartReplayBuffer" => {
                            active = true;
                            (100, Value::Null)
                        }
                        "SaveReplayBuffer" => {
                            assert!(active);
                            ws.send(frame(
                                json!({"op": 5, "d": {"eventType": "ReplayBufferSaved",
                                    "eventData": {"savedReplayPath": path}
                                }}),
                            ))
                            .await
                            .unwrap();
                            (100, Value::Null)
                        }
                        "GetLastReplayBufferReplay" => (100, json!({"savedReplayPath": path})),
                        "StopReplayBuffer" => {
                            assert!(active);
                            active = false;
                            (100, Value::Null)
                        }
                        "GetProfileParameter" => {
                            let request_data = &request["d"]["requestData"];
                            match request_data["parameterName"].as_str().unwrap() {
                                "Mode" => (100, json!({"parameterValue": "Simple"})),
                                "RecRBTime" => (100, json!({"parameterValue": "45"})),
                                "RecRB" => (
                                    100,
                                    json!({"parameterValue": if disabled {"false"} else {"true"}}),
                                ),
                                _ => unreachable!(),
                            }
                        }
                        _ => panic!("requisição inesperada: {op}"),
                    };
                    ws.send(frame(json!({"op": 7, "d": {"requestId": id, "requestType": op,
                        "requestStatus": {"result": code == 100, "code": code}, "responseData": data}
                    }))).await.unwrap();
                    if op == "GetLastReplayBufferReplay" && path == "disconnect" {
                        ws.close(None).await.unwrap();
                        break;
                    }
                }
                log.push(requests);
            }
            log
        });
        Self { port, task }
    }
}

#[tokio::test]
async fn starts_saves_and_stops_only_its_own_buffer() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("clip.mp4");
    let server = Fake::start(&[(false, false), (false, true)], path.to_str().unwrap()).await;
    let mut owned = Obs::connect(server.port, "senha").await.unwrap();
    owned.ensure_recording().await.unwrap();
    assert_eq!(
        owned.buffer_duration().await.unwrap().unwrap().as_secs(),
        45
    );
    assert_eq!(owned.save().await.unwrap(), path);
    owned.stop_owned().await.unwrap();
    drop(owned);
    let mut already_active = Obs::connect(server.port, "senha").await.unwrap();
    already_active.ensure_recording().await.unwrap();
    already_active.stop_owned().await.unwrap();
    drop(already_active);
    let log = server.task.await.unwrap();
    assert!(log[0].contains(&"StartReplayBuffer".into()));
    assert!(log[0].contains(&"StopReplayBuffer".into()));
    assert!(!log[1].contains(&"StartReplayBuffer".into()));
    assert!(!log[1].contains(&"StopReplayBuffer".into()));
}

#[tokio::test]
async fn reports_bad_password_and_disabled_buffer() {
    let server = Fake::start(&[(false, false), (true, false)], "").await;
    assert!(matches!(
        Obs::connect(server.port, "errada").await,
        Err(Error::BadPassword)
    ));
    let mut obs = Obs::connect(server.port, "senha").await.unwrap();
    assert!(matches!(
        obs.check_enabled().await,
        Err(Error::ReplayDisabled)
    ));
    assert!(matches!(
        obs.ensure_recording().await,
        Err(Error::ReplayDisabled)
    ));
    drop(obs);
    server.task.await.unwrap();
}

#[tokio::test]
async fn detects_disconnect_and_can_reconnect() {
    let server = Fake::start(&[(false, true), (false, true)], "disconnect").await;
    let mut obs = Obs::connect(server.port, "senha").await.unwrap();
    obs.save().await.unwrap();
    assert!(matches!(obs.active().await, Err(Error::Closed)));
    let mut next = Obs::connect(server.port, "senha").await.unwrap();
    assert!(next.active().await.unwrap());
    drop(next);
    server.task.await.unwrap();
}
