//! `RecorderClient`: RPCs do `csclient-recorder.exe` (gravador de clips, nível usuário).
//!
//! Nomes, params e prazos seguem a classe do recorder no `core/main/index.js`. Os
//! formatos de `status`, `save`, `remux` e `render` não aparecem num schema; vêm de
//! como o JS usa o retorno (e de como o adaptador do OBS imita a mesma interface).
//!
//! `StartReplayBuffer`, `SaveReplayBuffer` e afins NÃO fazem parte deste pipe: são pedidos
//! do obs-websocket (OBS Studio), outro cliente, fora do escopo deste módulo.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::pipe::{ClientError, Event, PipeClient, RECORDER_PIPE};

pub mod events {
    pub const HOTKEY: &str = "recorder.hotkey";
    pub const REMUX_PROGRESS: &str = "recorder.remuxProgress";
}

/// Prazo padrão (`start`, `status`, `stop`, `setHotkey`, `shutdown`).
const DEFAULT: Duration = Duration::from_secs(10);
const SAVE: Duration = Duration::from_secs(60);
const REMUX: Duration = Duration::from_secs(600);
const RENDER: Duration = Duration::from_secs(1800);

/// Params de `recorder.start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStart {
    /// Executável do jogo a capturar (`cs2.exe`).
    pub exe: String,
    pub fps: u32,
    pub max_height: u32,
    pub kbps: u32,
    pub codec: String,
    pub buffer_seconds: u32,
    pub mic: bool,
    pub stretch: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hotkey: Option<String>,
}

/// Retorno de `recorder.status`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStatus {
    /// O JS compara com `failed`; o adaptador do OBS usa `recording`, `idle` e `failed`.
    pub state: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub encoder: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub buffered_ms: Option<u64>,
    #[serde(default)]
    pub hotkey_error: Option<String>,
}

/// Params de `recorder.save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveRequest {
    pub from_unix_ms: u64,
    pub to_unix_ms: u64,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail_path: Option<String>,
    /// Sempre enviado; `None` vira `null`.
    pub thumbnail_at_unix_ms: Option<u64>,
}

/// Retorno de `recorder.save`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedClip {
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub thumbnail_path: Option<String>,
    pub start_unix_ms: u64,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub codec: String,
}

/// Retorno de `recorder.setHotkey`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HotkeyResult {
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemuxSegment {
    pub path: String,
    pub from_ms: u64,
    pub to_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Thumbnail {
    pub path: String,
    pub at_ms: u64,
}

/// Params de `recorder.remux` (corte sem recodificar).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemuxRequest {
    pub segments: Vec<RemuxSegment>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<Thumbnail>,
}

/// Trecho de um segmento no arquivo remuxado.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemuxPiece {
    pub start_ms: u64,
    pub cut_ms: u64,
    pub duration_ms: u64,
}

/// Retorno de `recorder.remux`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemuxResult {
    pub path: String,
    #[serde(default)]
    pub thumbnail_path: Option<String>,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub codec: String,
    pub pieces: Vec<RemuxPiece>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransitionKind {
    Fade,
    Flash,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Transition {
    pub kind: TransitionKind,
    pub ms: u32,
}

/// Retângulo da câmera, em frações do vídeo (0 a 1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Camera {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Câmera na metade de baixo do layout vertical.
    pub bottom: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderSegment {
    pub path: String,
    pub from_ms: u64,
    pub to_ms: u64,
    pub speed: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition: Option<Transition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<Camera>,
}

/// Fundo do layout vertical.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Background {
    Blur {
        #[serde(skip_serializing_if = "Option::is_none")]
        amount: Option<f64>,
    },
    Webcam,
    Image {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenderLayout {
    pub zoom: f64,
    pub background: Background,
}

/// Params de `recorder.render` (recodifica).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenderRequest {
    pub segments: Vec<RenderSegment>,
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<RenderLayout>,
}

/// Retorno de `recorder.render`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderResult {
    pub path: String,
    pub duration_ms: u64,
    pub size_bytes: u64,
    pub width: u32,
    pub height: u32,
    /// Avisos do render; o JS só os registra.
    #[serde(default)]
    pub notes: Vec<Value>,
    /// `true` quando o recorder suporta layouts com câmera.
    #[serde(default)]
    pub cameras: Option<bool>,
    /// `true` quando o recorder suporta o layout vertical com zoom e fundo.
    #[serde(default)]
    pub layout: Option<bool>,
}

/// Eventos do recorder já decodificados.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecorderEvent {
    /// O atalho de salvar clip foi apertado.
    Hotkey {
        at_unix_ms: u64,
    },
    RemuxProgress {
        path: String,
        done_ms: u64,
    },
}

impl RecorderEvent {
    /// `None` para evento de outro nome ou com payload fora do formato.
    pub fn parse(event: &Event) -> Option<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Hotkey {
            at_unix_ms: u64,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Progress {
            path: String,
            done_ms: u64,
        }
        match event.name.as_str() {
            events::HOTKEY => {
                let Hotkey { at_unix_ms } = serde_json::from_value(event.data.clone()).ok()?;
                Some(Self::Hotkey { at_unix_ms })
            }
            events::REMUX_PROGRESS => {
                let Progress { path, done_ms } = serde_json::from_value(event.data.clone()).ok()?;
                Some(Self::RemuxProgress { path, done_ms })
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RecorderClient {
    pipe: PipeClient,
}

impl RecorderClient {
    /// Conecta ao recorder real. Se ele não está rodando, falha com
    /// [`ClientError::PipeNotFound`]; subir o processo é papel de quem chama.
    pub async fn connect() -> Result<Self, ClientError> {
        Self::connect_to(RECORDER_PIPE).await
    }

    pub async fn connect_to(name: &str) -> Result<Self, ClientError> {
        Ok(Self {
            pipe: PipeClient::connect(name).await?,
        })
    }

    /// Para assinar eventos (`events::*`, [`RecorderEvent::parse`]) e observar a conexão.
    pub fn pipe(&self) -> &PipeClient {
        &self.pipe
    }

    pub async fn start(&self, start: &RecorderStart) -> Result<(), ClientError> {
        self.pipe
            .call("recorder.start", start, Some(DEFAULT))
            .await
            .map(drop)
    }

    /// Sem conexão não há o que parar: não faz nada, como o JS.
    pub async fn stop(&self) -> Result<(), ClientError> {
        if !self.pipe.is_connected() {
            return Ok(());
        }
        self.pipe
            .call("recorder.stop", &json!({}), Some(DEFAULT))
            .await
            .map(drop)
    }

    pub async fn status(&self) -> Result<RecorderStatus, ClientError> {
        self.pipe
            .call_as("recorder.status", &json!({}), Some(DEFAULT))
            .await
    }

    pub async fn save(&self, request: &SaveRequest) -> Result<SavedClip, ClientError> {
        self.pipe
            .call_as("recorder.save", request, Some(SAVE))
            .await
    }

    /// `None` remove o atalho. Sem conexão, remover é um no-op que devolve `error: None`,
    /// como o JS.
    pub async fn set_hotkey(&self, hotkey: Option<&str>) -> Result<HotkeyResult, ClientError> {
        let params = match hotkey {
            Some(hotkey) => json!({"hotkey": hotkey}),
            None if !self.pipe.is_connected() => return Ok(HotkeyResult { error: None }),
            None => json!({}),
        };
        self.pipe
            .call_as("recorder.setHotkey", &params, Some(DEFAULT))
            .await
    }

    /// Erros `[BUSY]`, `[RECORDING]` e `[MISMATCH]` chegam como [`RpcError`](crate::RpcError)
    /// com esse código.
    pub async fn remux(&self, request: &RemuxRequest) -> Result<RemuxResult, ClientError> {
        self.pipe
            .call_as("recorder.remux", request, Some(REMUX))
            .await
    }

    pub async fn render(&self, request: &RenderRequest) -> Result<RenderResult, ClientError> {
        self.pipe
            .call_as("recorder.render", request, Some(RENDER))
            .await
    }

    pub async fn shutdown(&self) -> Result<(), ClientError> {
        self.pipe
            .call("shutdown", &json!({}), Some(DEFAULT))
            .await
            .map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        pipe::Options,
        test_support::{FakeServer, exchange},
    };

    async fn setup(label: &str) -> (RecorderClient, FakeServer, crate::test_support::FakeConn) {
        let mut server = FakeServer::new(label);
        let recorder = RecorderClient::connect_to(&server.name).await.unwrap();
        let conn = server.accept().await;
        (recorder, server, conn)
    }

    #[tokio::test]
    async fn start_status_stop_and_hotkey_wire_format() {
        let (recorder, _server, mut conn) = setup("rec-basic").await;

        let start = RecorderStart {
            exe: "cs2.exe".into(),
            fps: 60,
            max_height: 1080,
            kbps: 12000,
            codec: "h264".into(),
            buffer_seconds: 60,
            mic: false,
            stretch: true,
            hotkey: Some("F9".into()),
        };
        exchange(
            &mut conn,
            recorder.start(&start),
            "recorder.start",
            json!({"exe": "cs2.exe", "fps": 60, "maxHeight": 1080, "kbps": 12000,
                   "codec": "h264", "bufferSeconds": 60, "mic": false, "stretch": true,
                   "hotkey": "F9"}),
            Value::Null,
        )
        .await
        .unwrap();

        let status = exchange(
            &mut conn,
            recorder.status(),
            "recorder.status",
            json!({}),
            json!({"state": "failed", "error": "no hardware encoder", "encoder": null,
                   "width": 1920, "height": 1080, "bufferedMs": 5000, "hotkeyError": "taken"}),
        )
        .await
        .unwrap();
        assert_eq!(
            status,
            RecorderStatus {
                state: "failed".into(),
                error: Some("no hardware encoder".into()),
                encoder: None,
                width: Some(1920),
                height: Some(1080),
                buffered_ms: Some(5000),
                hotkey_error: Some("taken".into()),
            }
        );
        let status = exchange(
            &mut conn,
            recorder.status(),
            "recorder.status",
            json!({}),
            json!({"state": "recording"}),
        )
        .await
        .unwrap();
        assert_eq!(status.error, None);

        let result = exchange(
            &mut conn,
            recorder.set_hotkey(Some("F9")),
            "recorder.setHotkey",
            json!({"hotkey": "F9"}),
            json!({"error": null}),
        )
        .await
        .unwrap();
        assert_eq!(result.error, None);
        let result = exchange(
            &mut conn,
            recorder.set_hotkey(None),
            "recorder.setHotkey",
            json!({}),
            json!({"error": "taken"}),
        )
        .await
        .unwrap();
        assert_eq!(result.error.as_deref(), Some("taken"));

        exchange(
            &mut conn,
            recorder.stop(),
            "recorder.stop",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            recorder.shutdown(),
            "shutdown",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn save_and_remux_wire_format() {
        let (recorder, _server, mut conn) = setup("rec-save").await;

        let save = SaveRequest {
            from_unix_ms: 1000,
            to_unix_ms: 9000,
            path: r"C:\clips\a.mp4".into(),
            thumbnail_path: Some(r"C:\clips\a.jpg".into()),
            thumbnail_at_unix_ms: None,
        };
        let saved = exchange(
            &mut conn,
            recorder.save(&save),
            "recorder.save",
            json!({"fromUnixMs": 1000, "toUnixMs": 9000, "path": r"C:\clips\a.mp4",
                   "thumbnailPath": r"C:\clips\a.jpg", "thumbnailAtUnixMs": null}),
            json!({"path": r"C:\clips\a.mp4", "thumbnailPath": null, "startUnixMs": 1200,
                   "durationMs": 7800, "sizeBytes": 123456, "width": 1920, "height": 1080,
                   "codec": "h264"}),
        )
        .await
        .unwrap();
        assert_eq!(saved.start_unix_ms, 1200);
        assert_eq!(saved.thumbnail_path, None);
        assert_eq!(saved.codec, "h264");

        let remux = RemuxRequest {
            segments: vec![RemuxSegment {
                path: r"C:\clips\a.mp4".into(),
                from_ms: 100,
                to_ms: 5000,
            }],
            path: r"C:\clips\exports\x.mp4".into(),
            thumbnail: None,
        };
        let result = exchange(
            &mut conn,
            recorder.remux(&remux),
            "recorder.remux",
            json!({"segments": [{"path": r"C:\clips\a.mp4", "fromMs": 100, "toMs": 5000}],
                   "path": r"C:\clips\exports\x.mp4"}),
            json!({"path": r"C:\clips\exports\x.mp4", "durationMs": 4900, "sizeBytes": 10,
                   "width": 1920, "height": 1080, "codec": "h264",
                   "pieces": [{"startMs": 0, "cutMs": 120, "durationMs": 4880}]}),
        )
        .await
        .unwrap();
        assert_eq!(
            result.pieces,
            vec![RemuxPiece {
                start_ms: 0,
                cut_ms: 120,
                duration_ms: 4880
            }]
        );
        assert_eq!(result.thumbnail_path, None);

        let with_thumbnail = RemuxRequest {
            thumbnail: Some(Thumbnail {
                path: "t.jpg".into(),
                at_ms: 50,
            }),
            ..remux
        };
        exchange(
            &mut conn,
            recorder.remux(&with_thumbnail),
            "recorder.remux",
            json!({"segments": [{"path": r"C:\clips\a.mp4", "fromMs": 100, "toMs": 5000}],
                   "path": r"C:\clips\exports\x.mp4",
                   "thumbnail": {"path": "t.jpg", "atMs": 50}}),
            json!({"path": "p", "thumbnailPath": "t.jpg", "durationMs": 1, "sizeBytes": 1,
                   "width": 1, "height": 1, "codec": "h264", "pieces": []}),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn render_wire_format() {
        let (recorder, _server, mut conn) = setup("rec-render").await;

        let plain = RenderRequest {
            segments: vec![RenderSegment {
                path: "a.mp4".into(),
                from_ms: 0,
                to_ms: 1000,
                speed: 1.0,
                transition: None,
                camera: None,
            }],
            path: "out.mp4".into(),
            width: 1920,
            height: 1080,
            fps: 60,
            layout: None,
        };
        let result = exchange(
            &mut conn,
            recorder.render(&plain),
            "recorder.render",
            json!({"segments": [{"path": "a.mp4", "fromMs": 0, "toMs": 1000, "speed": 1.0}],
                   "path": "out.mp4", "width": 1920, "height": 1080, "fps": 60}),
            json!({"path": "out.mp4", "durationMs": 1000, "sizeBytes": 5, "width": 1920,
                   "height": 1080}),
        )
        .await
        .unwrap();
        assert!(result.notes.is_empty());
        assert_eq!((result.cameras, result.layout), (None, None));

        let vertical = RenderRequest {
            segments: vec![RenderSegment {
                path: "a.mp4".into(),
                from_ms: 0,
                to_ms: 1000,
                speed: 0.5,
                transition: Some(Transition {
                    kind: TransitionKind::Fade,
                    ms: 400,
                }),
                camera: Some(Camera {
                    x: 0.0,
                    y: 0.5,
                    width: 0.25,
                    height: 0.25,
                    bottom: true,
                }),
            }],
            width: 1080,
            height: 1920,
            layout: Some(RenderLayout {
                zoom: 2.0,
                background: Background::Blur { amount: Some(0.5) },
            }),
            ..plain
        };
        let result = exchange(
            &mut conn,
            recorder.render(&vertical),
            "recorder.render",
            json!({"segments": [{"path": "a.mp4", "fromMs": 0, "toMs": 1000, "speed": 0.5,
                                 "transition": {"kind": "fade", "ms": 400},
                                 "camera": {"x": 0.0, "y": 0.5, "width": 0.25, "height": 0.25,
                                            "bottom": true}}],
                   "path": "out.mp4", "width": 1080, "height": 1920, "fps": 60,
                   "layout": {"zoom": 2.0, "background": {"kind": "blur", "amount": 0.5}}}),
            json!({"path": "out.mp4", "durationMs": 2000, "sizeBytes": 5, "width": 1080,
                   "height": 1920, "notes": ["n1"], "cameras": true, "layout": true}),
        )
        .await
        .unwrap();
        assert_eq!(result.notes, vec![json!("n1")]);
        assert_eq!((result.cameras, result.layout), (Some(true), Some(true)));
    }

    #[test]
    fn background_variants_match_the_js_shapes() {
        let blur = serde_json::to_value(Background::Blur { amount: None }).unwrap();
        assert_eq!(blur, json!({"kind": "blur"}));
        let webcam = serde_json::to_value(Background::Webcam).unwrap();
        assert_eq!(webcam, json!({"kind": "webcam"}));
        let image = serde_json::to_value(Background::Image {
            path: "bg.png".into(),
        })
        .unwrap();
        assert_eq!(image, json!({"kind": "image", "path": "bg.png"}));
    }

    #[tokio::test]
    async fn busy_remux_keeps_its_code() {
        let (recorder, _server, mut conn) = setup("rec-busy").await;
        let request = RemuxRequest {
            segments: vec![],
            path: "x".into(),
            thumbnail: None,
        };
        let (result, ()) = tokio::join!(recorder.remux(&request), async {
            let req = conn.recv().await;
            conn.send(
                &json!({"id": req["id"], "error": {"code": "BUSY", "message": "recorder busy"}}),
            )
            .await;
        });
        let ClientError::Rpc(rpc) = result.unwrap_err() else {
            panic!("esperava Rpc");
        };
        assert_eq!(rpc.code, "BUSY");
    }

    #[tokio::test]
    async fn hotkey_and_remux_progress_events_are_decoded() {
        let (recorder, _server, mut conn) = setup("rec-events").await;
        let mut events = recorder.pipe().subscribe();
        conn.send(&json!({"event": "recorder.hotkey", "data": {"atUnixMs": 1700000000000u64}}))
            .await;
        conn.send(
            &json!({"event": "recorder.remuxProgress", "data": {"path": "x.mp4", "doneMs": 250}}),
        )
        .await;
        conn.send(&json!({"event": "recorder.other", "data": {}}))
            .await;
        conn.send(&json!({"event": "recorder.hotkey", "data": {"errado": 1}}))
            .await;

        let mut parsed = Vec::new();
        for _ in 0..4 {
            parsed.push(RecorderEvent::parse(&events.recv().await.unwrap()));
        }
        assert_eq!(
            parsed,
            vec![
                Some(RecorderEvent::Hotkey {
                    at_unix_ms: 1_700_000_000_000
                }),
                Some(RecorderEvent::RemuxProgress {
                    path: "x.mp4".into(),
                    done_ms: 250
                }),
                None,
                None,
            ]
        );
    }

    #[tokio::test]
    async fn stop_and_hotkey_removal_do_nothing_while_disconnected() {
        let mut server = FakeServer::new("rec-offline");
        let pipe = PipeClient::connect_with(
            &server.name,
            Options {
                backoff_initial: Duration::from_secs(30),
                ..Options::default()
            },
        )
        .await
        .unwrap();
        let recorder = RecorderClient { pipe };
        drop(server.accept().await);
        let mut state = recorder.pipe().connection();
        state
            .wait_for(|s| *s != crate::pipe::Connection::Connected)
            .await
            .unwrap();

        recorder.stop().await.unwrap();
        let result = recorder.set_hotkey(None).await.unwrap();
        assert_eq!(result.error, None);
        // Registrar um atalho é uma chamada de verdade e falha sem conexão.
        let error = recorder.set_hotkey(Some("F9")).await.unwrap_err();
        assert!(matches!(error, ClientError::NotConnected));
    }

    #[tokio::test]
    async fn missing_pipe_is_reported_as_such() {
        let name = crate::test_support::unique_pipe("rec-missing");
        assert!(
            RecorderClient::connect_to(&name)
                .await
                .unwrap_err()
                .is_pipe_not_found()
        );
    }
}
