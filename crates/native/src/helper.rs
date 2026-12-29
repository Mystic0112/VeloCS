//! `HelperClient`: RPCs do `csclient-helper.exe` (nível usuário, sem privilégio).
//!
//! Nomes, params e prazos seguem a classe do helper no `core/main/index.js`. O prazo
//! padrão do JS é 15 s; `elevate*` não tem prazo porque espera o usuário no UAC.
//! O JS não trata eventos neste pipe, então nada é exposto além de `pipe()`.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::pipe::{ClientError, HELPER_PIPE, PipeClient};

const DEFAULT: Option<Duration> = Some(Duration::from_secs(15));
const IS_FOCUSED: Option<Duration> = Some(Duration::from_secs(1));

/// Params de `vibrance.start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VibranceStart {
    pub process_name: String,
    pub vibrance_level: u32,
    /// Nível a restaurar quando o processo perde o foco ou fecha.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<u32>,
}

/// Balanço de cor de `vibrance.update`: três valores por grupo.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ColorBalance {
    pub contrast: [f64; 3],
    pub brightness: [f64; 3],
}

/// Retorno de `vibrance.getStatus`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct VibranceStatus {
    pub active: bool,
    /// Identificador do monitor em uso. O JS o guarda e devolve em `vibrance.setStatic`
    /// sem olhar dentro.
    #[serde(default)]
    pub monitor: Option<Value>,
}

/// Item de `resolution.list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

/// Retorno de `resolution.gpuScaling`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct GpuScaling {
    pub supported: bool,
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct HelperClient {
    pipe: PipeClient,
}

impl HelperClient {
    /// Conecta ao helper real. Se ele não está rodando, falha com
    /// [`ClientError::PipeNotFound`]; subir o processo é papel de quem chama.
    pub async fn connect() -> Result<Self, ClientError> {
        Self::connect_to(HELPER_PIPE).await
    }

    pub async fn connect_to(name: &str) -> Result<Self, ClientError> {
        Ok(Self {
            pipe: PipeClient::connect(name).await?,
        })
    }

    pub fn pipe(&self) -> &PipeClient {
        &self.pipe
    }

    async fn run(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<(), ClientError> {
        self.pipe.call(method, &params, timeout).await.map(drop)
    }

    // Digital vibrance.

    pub async fn vibrance_start(&self, start: &VibranceStart) -> Result<(), ClientError> {
        self.pipe
            .call("vibrance.start", start, DEFAULT)
            .await
            .map(drop)
    }

    pub async fn vibrance_stop(&self) -> Result<(), ClientError> {
        self.run("vibrance.stop", json!({}), DEFAULT).await
    }

    pub async fn vibrance_status(&self) -> Result<VibranceStatus, ClientError> {
        self.pipe
            .call_as("vibrance.getStatus", &json!({}), DEFAULT)
            .await
    }

    /// `color_balance: None` omite o campo, como o JS faz com `undefined`.
    pub async fn vibrance_update(
        &self,
        level: u32,
        color_balance: Option<&ColorBalance>,
    ) -> Result<(), ClientError> {
        let params = match color_balance {
            Some(balance) => json!({"level": level, "colorBalance": balance}),
            None => json!({"level": level}),
        };
        self.run("vibrance.update", params, DEFAULT).await
    }

    pub async fn vibrance_current(&self) -> Result<u32, ClientError> {
        self.pipe
            .call_field("vibrance.getCurrent", &json!({}), DEFAULT, "level")
            .await
    }

    /// `monitor: None` manda `null`, como o JS.
    pub async fn vibrance_set_static(
        &self,
        level: u32,
        monitor: Option<&Value>,
    ) -> Result<(), ClientError> {
        let params = json!({"level": level, "monitor": monitor});
        self.run("vibrance.setStatic", params, DEFAULT).await
    }

    // Processo.

    pub async fn process_is_focused(&self, name: &str) -> Result<bool, ClientError> {
        self.pipe
            .call_field(
                "process.isFocused",
                &json!({"name": name}),
                IS_FOCUSED,
                "focused",
            )
            .await
    }

    // Resolução e escalonamento da GPU.

    pub async fn resolution_list(&self) -> Result<Vec<DisplayMode>, ClientError> {
        self.pipe
            .call_as("resolution.list", &json!({}), DEFAULT)
            .await
    }

    /// Falhas do driver chegam como erro RPC com código `RESOLUTION_ERROR`.
    pub async fn resolution_create(
        &self,
        width: u32,
        height: u32,
        refresh_hz: u32,
    ) -> Result<(), ClientError> {
        let params = json!({"width": width, "height": height, "refreshHz": refresh_hz});
        self.run("resolution.create", params, DEFAULT).await
    }

    /// Devolve quantas resoluções forçadas foram removidas.
    pub async fn resolution_drop_forced(
        &self,
        width: u32,
        height: u32,
    ) -> Result<u32, ClientError> {
        let params = json!({"width": width, "height": height});
        self.pipe
            .call_field("resolution.dropForced", &params, DEFAULT, "removed")
            .await
    }

    pub async fn resolution_gpu_scaling(&self) -> Result<GpuScaling, ClientError> {
        self.pipe
            .call_as("resolution.gpuScaling", &json!({}), DEFAULT)
            .await
    }

    pub async fn resolution_set_gpu_scaling(&self, enabled: bool) -> Result<(), ClientError> {
        self.run(
            "resolution.setGpuScaling",
            json!({"enabled": enabled}),
            DEFAULT,
        )
        .await
    }

    // Elevação (UAC). Sem prazo: a chamada fica esperando o usuário.

    pub async fn elevate_install_service(
        &self,
        reregister: bool,
        agent_package: bool,
    ) -> Result<(), ClientError> {
        let params = json!({"reregister": reregister, "agentPackage": agent_package});
        self.run("elevateInstallService", params, None).await
    }

    pub async fn elevate_repair_service(&self) -> Result<(), ClientError> {
        self.run("elevateRepairService", json!({}), None).await
    }

    // Saúde e ciclo de vida.

    pub async fn ping(&self) -> Result<(), ClientError> {
        self.run("ping", json!({}), DEFAULT).await
    }

    pub async fn shutdown(&self) -> Result<(), ClientError> {
        self.run("shutdown", json!({}), DEFAULT).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeServer, exchange};

    #[tokio::test]
    async fn vibrance_wire_format() {
        let mut server = FakeServer::new("hlp-vib");
        let helper = HelperClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;

        let start = VibranceStart {
            process_name: "cs2.exe".into(),
            vibrance_level: 70,
            fallback: None,
        };
        exchange(
            &mut conn,
            helper.vibrance_start(&start),
            "vibrance.start",
            json!({"processName": "cs2.exe", "vibranceLevel": 70}),
            Value::Null,
        )
        .await
        .unwrap();
        let start = VibranceStart {
            fallback: Some(50),
            ..start
        };
        exchange(
            &mut conn,
            helper.vibrance_start(&start),
            "vibrance.start",
            json!({"processName": "cs2.exe", "vibranceLevel": 70, "fallback": 50}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            helper.vibrance_stop(),
            "vibrance.stop",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();

        let status = exchange(
            &mut conn,
            helper.vibrance_status(),
            "vibrance.getStatus",
            json!({}),
            json!({"active": true, "monitor": "\\\\.\\DISPLAY1"}),
        )
        .await
        .unwrap();
        assert!(status.active);
        assert_eq!(status.monitor, Some(json!("\\\\.\\DISPLAY1")));
        let status = exchange(
            &mut conn,
            helper.vibrance_status(),
            "vibrance.getStatus",
            json!({}),
            json!({"active": false}),
        )
        .await
        .unwrap();
        assert_eq!(status.monitor, None);

        exchange(
            &mut conn,
            helper.vibrance_update(60, None),
            "vibrance.update",
            json!({"level": 60}),
            Value::Null,
        )
        .await
        .unwrap();
        let balance = ColorBalance {
            contrast: [0.8, 0.85, 1.0],
            brightness: [0.97, 0.97, 1.0],
        };
        exchange(
            &mut conn,
            helper.vibrance_update(60, Some(&balance)),
            "vibrance.update",
            json!({"level": 60, "colorBalance": {"contrast": [0.8, 0.85, 1.0], "brightness": [0.97, 0.97, 1.0]}}),
            Value::Null,
        )
        .await
        .unwrap();
        let level = exchange(
            &mut conn,
            helper.vibrance_current(),
            "vibrance.getCurrent",
            json!({}),
            json!({"level": 50}),
        )
        .await;
        assert_eq!(level.unwrap(), 50);
        exchange(
            &mut conn,
            helper.vibrance_set_static(50, None),
            "vibrance.setStatic",
            json!({"level": 50, "monitor": null}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            helper.vibrance_set_static(50, Some(&json!("m1"))),
            "vibrance.setStatic",
            json!({"level": 50, "monitor": "m1"}),
            Value::Null,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn resolution_process_and_lifecycle_wire_format() {
        let mut server = FakeServer::new("hlp-res");
        let helper = HelperClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;

        let focused = exchange(
            &mut conn,
            helper.process_is_focused("cs2.exe"),
            "process.isFocused",
            json!({"name": "cs2.exe"}),
            json!({"focused": true}),
        )
        .await;
        assert!(focused.unwrap());

        let modes = exchange(
            &mut conn,
            helper.resolution_list(),
            "resolution.list",
            json!({}),
            json!([{"width": 1920, "height": 1080, "refreshHz": 240, "extra": 1}]),
        )
        .await
        .unwrap();
        assert_eq!(
            modes,
            vec![DisplayMode {
                width: 1920,
                height: 1080,
                refresh_hz: 240
            }]
        );
        exchange(
            &mut conn,
            helper.resolution_create(1280, 960, 240),
            "resolution.create",
            json!({"width": 1280, "height": 960, "refreshHz": 240}),
            Value::Null,
        )
        .await
        .unwrap();
        let removed = exchange(
            &mut conn,
            helper.resolution_drop_forced(1280, 960),
            "resolution.dropForced",
            json!({"width": 1280, "height": 960}),
            json!({"removed": 2}),
        )
        .await;
        assert_eq!(removed.unwrap(), 2);
        let scaling = exchange(
            &mut conn,
            helper.resolution_gpu_scaling(),
            "resolution.gpuScaling",
            json!({}),
            json!({"supported": true, "enabled": false}),
        )
        .await
        .unwrap();
        assert_eq!(
            scaling,
            GpuScaling {
                supported: true,
                enabled: Some(false)
            }
        );
        exchange(
            &mut conn,
            helper.resolution_set_gpu_scaling(true),
            "resolution.setGpuScaling",
            json!({"enabled": true}),
            Value::Null,
        )
        .await
        .unwrap();

        exchange(
            &mut conn,
            helper.elevate_install_service(false, true),
            "elevateInstallService",
            json!({"reregister": false, "agentPackage": true}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            helper.elevate_repair_service(),
            "elevateRepairService",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(&mut conn, helper.ping(), "ping", json!({}), Value::Null)
            .await
            .unwrap();
        exchange(
            &mut conn,
            helper.shutdown(),
            "shutdown",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn driver_failure_keeps_its_code() {
        let mut server = FakeServer::new("hlp-err");
        let helper = HelperClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;
        let (result, ()) = tokio::join!(helper.resolution_create(1, 1, 1), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "error": {"code": "RESOLUTION_ERROR", "message": "driver recusou"}}))
                .await;
        });
        let ClientError::Rpc(rpc) = result.unwrap_err() else {
            panic!("esperava Rpc");
        };
        assert_eq!(rpc.code, "RESOLUTION_ERROR");
    }

    #[tokio::test]
    async fn missing_pipe_is_reported_as_such() {
        let name = crate::test_support::unique_pipe("hlp-missing");
        assert!(
            HelperClient::connect_to(&name)
                .await
                .unwrap_err()
                .is_pipe_not_found()
        );
    }
}
