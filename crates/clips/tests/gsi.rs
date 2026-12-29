use std::{fs, net::Ipv4Addr};

use csclient_clips::gsi::{self, Server};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::mpsc,
};

async fn post(port: u16, method: &str, length: usize, body: &str) -> String {
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    stream
        .write_all(
            format!("{method} / HTTP/1.1\r\nContent-Length: {length}\r\n\r\n{body}").as_bytes(),
        )
        .await
        .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response
}

fn payload(token: &str, player: &str) -> String {
    json!({
        "auth": {"token": token}, "provider": {"steamid": "123"},
        "player": {"steamid": player, "state": {"health": 100, "round_kills": 3, "round_killhs": 2}},
        "map": {"name": "de_nuke", "mode": "competitive", "round": 4},
        "round": {"phase": "live"}
    }).to_string()
}

#[tokio::test]
async fn validates_http_authentication_and_player() {
    let (tx, mut rx) = mpsc::channel(8);
    let server = Server::bind(0, "token".into(), tx.clone()).await.unwrap();
    let port = server.port;
    let busy = Server::bind(port, "token".into(), tx).await;
    assert!(busy.is_err_and(|error| error.kind() == std::io::ErrorKind::AddrInUse));

    let wrong = payload("tokem", "123");
    let spectator = payload("token", "456");
    for (method, length, body, code) in [
        ("GET", 0, "", "405"),
        ("POST", 256 * 1024 + 1, "", "413"),
        ("POST", 1, "{", "400"),
        ("POST", wrong.len(), &wrong, "403"),
        ("POST", spectator.len(), &spectator, "200"),
    ] {
        assert!(
            post(port, method, length, body)
                .await
                .starts_with(&format!("HTTP/1.1 {code}"))
        );
        assert!(rx.try_recv().is_err());
    }
    let own = payload("token", "123");
    assert!(
        post(port, "POST", own.len(), &own)
            .await
            .starts_with("HTTP/1.1 200")
    );
    let (_, sample) = rx.try_recv().unwrap();
    assert_eq!(
        (
            sample.map.name.as_str(),
            sample.map.round,
            sample.kills,
            sample.headshots
        ),
        ("de_nuke", 4, 3, 2)
    );
}

#[test]
fn creates_and_removes_only_managed_cfg() {
    let temp = tempfile::tempdir().unwrap();
    let cfg = temp.path().join("game/csgo/cfg");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(cfg.join("autoexec.cfg"), "original").unwrap();
    let token = gsi::config_token(temp.path()).unwrap();
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(gsi::write_config(temp.path(), gsi::PORT, &token).unwrap());
    assert!(!gsi::write_config(temp.path(), gsi::PORT, &token).unwrap());
    assert_eq!(gsi::config_token(temp.path()).unwrap(), token);
    let content = fs::read_to_string(cfg.join("gamestate_integration_velocs.cfg")).unwrap();
    for entry in [
        "127.0.0.1:47940",
        "5.0",
        "0.1",
        "30.0",
        "provider",
        "map",
        "round",
        "player_id",
        "player_state",
        "player_match_stats",
        "player_weapons",
    ] {
        assert!(content.contains(entry), "{entry}");
    }
    assert!(!content.contains("allplayers"));
    assert!(gsi::remove_config(temp.path()).unwrap());
    assert!(!gsi::remove_config(temp.path()).unwrap());
    assert_eq!(fs::read_dir(&cfg).unwrap().count(), 1);
    assert_eq!(
        fs::read_to_string(cfg.join("autoexec.cfg")).unwrap(),
        "original"
    );
}
