//! `ServiceClient`: RPCs do `csclient-service.exe` (serviço Windows, roda como SYSTEM).
//!
//! Nomes, params e prazos seguem a classe `ServiceClient` do `core/main/index.js`.
//! Onde o JS espera o formato do retorno ele é tipado aqui; onde o JS repassa o
//! objeto sem olhar dentro, o retorno é `serde_json::Value`.
//!
//! Cuidado: quase todos estes métodos mexem na máquina (undervolt, registro, kill de
//! processo, reboot). Nenhum é reenviado em caso de queda; ver [`ClientError::ConnectionLost`].

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::pipe::{ClientError, PipeClient, SERVICE_PIPE};

/// Eventos empurrados pelo serviço. O payload é repassado sem tipar.
pub mod events {
    pub const AMD_TUNING_STATE: &str = "amdTuning.state";
    pub const NV_TUNING_STATE: &str = "nvTuning.state";
    pub const RADEON_TUNING_STATE: &str = "radeonTuning.state";
}

const S10: Duration = Duration::from_secs(10);
const S15: Duration = Duration::from_secs(15);
const S30: Duration = Duration::from_secs(30);
const S60: Duration = Duration::from_secs(60);
const S65: Duration = Duration::from_secs(65);
const APP_STARTING: Duration = Duration::from_millis(250);

/// Prazo padrão de `service.uninstall` no JS (`uninstallSelf(timeout = 5000)`).
pub const UNINSTALL_TIMEOUT: Duration = Duration::from_secs(5);
/// Atraso padrão de `system.reboot` no JS (`rebootSystem(delaySecs = 10)`).
pub const DEFAULT_REBOOT_DELAY_SECS: u32 = 10;

/// O JS só manda `HKLM` ao serviço (`HKCU` é lido direto pelo próprio app).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Hive {
    #[serde(rename = "HKLM")]
    Hklm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum RegistryValueType {
    #[serde(rename = "REG_DWORD")]
    Dword,
    #[serde(rename = "REG_SZ")]
    Sz,
    #[serde(rename = "REG_BINARY")]
    Binary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AmdTuningMode {
    Quick,
    Complete,
}

/// Configuração de `backgroundApps.configure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundAppsSettings {
    pub enabled: bool,
    pub excluded_paths: Vec<String>,
}

/// Params de `backgroundApps.start`: as configurações mais `limits`, cujos itens o JS
/// só repassa.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BackgroundAppsStart {
    #[serde(flatten)]
    pub settings: BackgroundAppsSettings,
    pub limits: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackgroundAppsPhase {
    Off,
    Waiting,
    Active,
    Paused,
    NoSpareCores,
    Unavailable,
    RestorePending,
    /// Fase que o JS não conhece.
    #[serde(other)]
    Unknown,
}

/// Retorno de `backgroundApps.state`. O app acrescenta `settings` e `available` por cima.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundAppsState {
    pub phase: BackgroundAppsPhase,
    /// `spare-cores`, `spare-threads` ou `shared-game-cores`.
    #[serde(default)]
    pub tier: Option<String>,
    pub physical_cores: u32,
    #[serde(default)]
    pub logical_processors: Option<u32>,
    pub active_processes: u32,
    pub skipped_processes: u32,
}

/// Item de `backgroundApps.list`. O nome de exibição o app deriva do caminho.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundApplication {
    pub executable_path: String,
    pub process_count: u32,
}

/// `nvTuning.apply`/`nvTuning.save`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaUndervolt {
    pub voltage_mv: i32,
    pub clock_mhz: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_percent: Option<i32>,
}

/// `radeonTuning.apply`/`radeonTuning.save`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RadeonUndervolt {
    pub reduction_mv: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power_percent: Option<i32>,
}

/// Item de `nvidia.setSettings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NvidiaSetting {
    pub setting_id: u32,
    pub boost_value: u32,
}

/// Usuário enviado por `telemetry.setUser`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TelemetryUser {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ServiceClient {
    pipe: PipeClient,
}

impl ServiceClient {
    /// Conecta ao serviço real. Se o pipe não existe, falha com
    /// [`ClientError::PipeNotFound`] (a UI mostra "serviço necessário").
    pub async fn connect() -> Result<Self, ClientError> {
        Self::connect_to(SERVICE_PIPE).await
    }

    pub async fn connect_to(name: &str) -> Result<Self, ClientError> {
        Ok(Self {
            pipe: PipeClient::connect(name).await?,
        })
    }

    /// Para assinar eventos (`events::*`), observar a conexão e chamar métodos crus.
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

    async fn value(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value, ClientError> {
        self.pipe.call(method, &params, timeout).await
    }

    // Registro. Sem prazo no JS.

    pub async fn registry_get_value(
        &self,
        hive: Hive,
        key: &str,
        value: &str,
    ) -> Result<Option<String>, ClientError> {
        let params = json!({"hive": hive, "key": key, "value": value});
        self.pipe
            .call_field("registry.getValue", &params, None, "value")
            .await
    }

    pub async fn registry_set_value(
        &self,
        hive: Hive,
        key: &str,
        value: &str,
        value_type: RegistryValueType,
        data: &str,
    ) -> Result<(), ClientError> {
        let params = json!({
            "hive": hive,
            "key": key,
            "value": value,
            "valueType": value_type,
            "data": data,
        });
        self.run("registry.setValue", params, None).await
    }

    pub async fn registry_delete_value(
        &self,
        hive: Hive,
        key: &str,
        value: &str,
    ) -> Result<(), ClientError> {
        let params = json!({"hive": hive, "key": key, "value": value});
        self.run("registry.deleteValue", params, None).await
    }

    // Processos. Sem prazo no JS.

    pub async fn process_is_running(&self, name: &str) -> Result<bool, ClientError> {
        self.pipe
            .call_field("process.isRunning", &json!({"name": name}), None, "running")
            .await
    }

    pub async fn process_kill(&self, name: &str) -> Result<(), ClientError> {
        self.run("process.kill", json!({"name": name}), None).await
    }

    /// O JS transforma qualquer erro em `null`; aqui o erro chega ao chamador, que pode
    /// fazer o mesmo com `.ok().flatten()`.
    pub async fn process_get_affinity(&self, name: &str) -> Result<Option<u64>, ClientError> {
        self.pipe
            .call_field("process.getAffinity", &json!({"name": name}), None, "mask")
            .await
    }

    pub async fn process_set_affinity(&self, name: &str, mask: u64) -> Result<(), ClientError> {
        let params = json!({"name": name, "mask": mask});
        self.run("process.setAffinity", params, None).await
    }

    pub async fn process_enforce_affinity(&self, name: &str, mask: u64) -> Result<(), ClientError> {
        let params = json!({"name": name, "mask": mask});
        self.run("process.enforceAffinity", params, None).await
    }

    pub async fn process_stop_enforce_affinity(&self, name: &str) -> Result<(), ClientError> {
        self.run("process.stopEnforceAffinity", json!({"name": name}), None)
            .await
    }

    pub async fn monitor_start(&self, name: &str) -> Result<(), ClientError> {
        self.run("monitor.start", json!({"name": name}), None).await
    }

    pub async fn monitor_stop(&self, name: &str) -> Result<(), ClientError> {
        self.run("monitor.stop", json!({"name": name}), None).await
    }

    // Ciclo de vida do app.

    pub async fn lifecycle_arm_session_cleanup(&self, active: bool) -> Result<(), ClientError> {
        let params = json!({"active": active});
        self.run("lifecycle.armSessionCleanup", params, None).await
    }

    pub async fn lifecycle_set_app_path(&self, path: &str) -> Result<(), ClientError> {
        self.run("lifecycle.setAppPath", json!({"path": path}), None)
            .await
    }

    pub async fn lifecycle_app_starting(&self) -> Result<(), ClientError> {
        self.run("lifecycle.appStarting", json!({}), Some(APP_STARTING))
            .await
    }

    /// `user: None` limpa o usuário (o JS manda `null`). O serviço esquece o usuário ao
    /// reconectar, então quem chama deve reenviar quando a conexão voltar.
    pub async fn telemetry_set_user(
        &self,
        user: Option<&TelemetryUser>,
        channel: &str,
    ) -> Result<(), ClientError> {
        let params = json!({"user": user, "channel": channel});
        self.run("telemetry.setUser", params, None).await
    }

    // Apps em segundo plano.

    pub async fn background_apps_start(
        &self,
        start: &BackgroundAppsStart,
    ) -> Result<(), ClientError> {
        self.pipe
            .call("backgroundApps.start", start, Some(S30))
            .await
            .map(drop)
    }

    pub async fn background_apps_configure(
        &self,
        settings: &BackgroundAppsSettings,
    ) -> Result<(), ClientError> {
        self.pipe
            .call("backgroundApps.configure", settings, Some(S30))
            .await
            .map(drop)
    }

    pub async fn background_apps_stop(&self) -> Result<(), ClientError> {
        self.run("backgroundApps.stop", json!({}), Some(S30)).await
    }

    pub async fn background_apps_state(&self) -> Result<BackgroundAppsState, ClientError> {
        self.pipe
            .call_as("backgroundApps.state", &json!({}), Some(S10))
            .await
    }

    pub async fn background_apps_list(&self) -> Result<Vec<BackgroundApplication>, ClientError> {
        self.pipe
            .call_as("backgroundApps.list", &json!({}), Some(S10))
            .await
    }

    // Ryzen Curve Optimizer.

    pub async fn ryzen_co_set_co(&self, dll_dir: &str, value: i32) -> Result<(), ClientError> {
        let params = json!({"dllDir": dll_dir, "value": value});
        self.run("ryzenCo.setCo", params, None).await
    }

    pub async fn ryzen_co_set_co_ccd(
        &self,
        dll_dir: &str,
        ccd_index: u32,
        core_mask: u32,
        value: i32,
    ) -> Result<(), ClientError> {
        let params = json!({
            "dllDir": dll_dir,
            "ccdIndex": ccd_index,
            "coreMask": core_mask,
            "value": value,
        });
        self.run("ryzenCo.setCoCcd", params, None).await
    }

    pub async fn ryzen_co_clear_co(&self, dll_dir: &str) -> Result<(), ClientError> {
        self.run("ryzenCo.clearCo", json!({"dllDir": dll_dir}), None)
            .await
    }

    /// Devolve o campo `status` do resultado; o JS não olha dentro dele.
    pub async fn ryzen_co_ensure_driver(&self, dll_dir: &str) -> Result<Value, ClientError> {
        self.pipe
            .call_field(
                "ryzenCo.ensureDriver",
                &json!({"dllDir": dll_dir}),
                Some(S60),
                "status",
            )
            .await
    }

    // Tuning de CPU AMD. O formato do status está no schema da UI (`fy` no JS) e é
    // transformado pelo app antes de chegar lá, então fica como `Value`.

    pub async fn amd_tuning_status(&self) -> Result<Value, ClientError> {
        self.value("amdTuning.status", json!({}), Some(S10)).await
    }

    pub async fn amd_tuning_start(
        &self,
        mode: AmdTuningMode,
        dll_dir: &str,
        stress_path: &str,
    ) -> Result<(), ClientError> {
        let params = json!({"mode": mode, "dllDir": dll_dir, "stressPath": stress_path});
        self.run("amdTuning.start", params, Some(S30)).await
    }

    pub async fn amd_tuning_cancel(&self) -> Result<(), ClientError> {
        self.run("amdTuning.cancel", json!({}), Some(S30)).await
    }

    pub async fn amd_tuning_continue(&self) -> Result<(), ClientError> {
        self.run("amdTuning.continue", json!({}), Some(S30)).await
    }

    pub async fn amd_tuning_finish(&self) -> Result<(), ClientError> {
        self.run("amdTuning.finish", json!({}), Some(S30)).await
    }

    pub async fn amd_tuning_delete_profile(&self) -> Result<(), ClientError> {
        self.run("amdTuning.deleteProfile", json!({}), Some(S30))
            .await
    }

    pub async fn amd_tuning_set_kill_switch(&self, disabled: bool) -> Result<(), ClientError> {
        let params = json!({"disabled": disabled});
        self.run("amdTuning.setKillSwitch", params, Some(S10)).await
    }

    /// `id` vem de `reports[].id` do status e volta sem alteração; o JS não diz o tipo.
    pub async fn amd_tuning_ack_report(&self, id: &Value) -> Result<(), ClientError> {
        self.run("amdTuning.ackReport", json!({"id": id}), Some(S10))
            .await
    }

    // Tuning de GPU NVIDIA.

    pub async fn nv_tuning_status(&self) -> Result<Value, ClientError> {
        self.value("nvTuning.status", json!({}), Some(S15)).await
    }

    /// `None` manda `{}` (o JS usa isso para apagar o valor salvo).
    pub async fn nv_tuning_save(
        &self,
        undervolt: Option<NvidiaUndervolt>,
    ) -> Result<(), ClientError> {
        let params = undervolt.map_or_else(|| json!({}), |u| json!({"undervolt": u}));
        self.run("nvTuning.save", params, Some(S15)).await
    }

    pub async fn nv_tuning_apply(&self, undervolt: NvidiaUndervolt) -> Result<Value, ClientError> {
        self.pipe
            .call("nvTuning.apply", &undervolt, Some(S15))
            .await
    }

    pub async fn nv_tuning_reset(&self) -> Result<(), ClientError> {
        self.run("nvTuning.reset", json!({}), Some(S15)).await
    }

    pub async fn nv_tuning_start_test(&self, stress_path: &str) -> Result<(), ClientError> {
        let params = json!({"stressPath": stress_path});
        self.run("nvTuning.startTest", params, Some(S30)).await
    }

    pub async fn nv_tuning_cancel_test(&self) -> Result<(), ClientError> {
        self.run("nvTuning.cancelTest", json!({}), Some(S30)).await
    }

    pub async fn nv_tuning_continue_test(&self, stress_path: &str) -> Result<(), ClientError> {
        let params = json!({"stressPath": stress_path});
        self.run("nvTuning.continueTest", params, Some(S30)).await
    }

    pub async fn nv_tuning_delete_result(&self) -> Result<(), ClientError> {
        self.run("nvTuning.deleteResult", json!({}), Some(S15))
            .await
    }

    pub async fn nv_tuning_set_kill_switch(&self, disabled: bool) -> Result<(), ClientError> {
        let params = json!({"disabled": disabled});
        self.run("nvTuning.setKillSwitch", params, Some(S15)).await
    }

    pub async fn nv_tuning_ack_fallback(&self) -> Result<(), ClientError> {
        self.run("nvTuning.ackFallback", json!({}), Some(S15)).await
    }

    // Tuning de GPU Radeon. O JS não tem `setKillSwitch` aqui.

    pub async fn radeon_tuning_status(&self) -> Result<Value, ClientError> {
        self.value("radeonTuning.status", json!({}), Some(S15))
            .await
    }

    pub async fn radeon_tuning_save(
        &self,
        undervolt: Option<RadeonUndervolt>,
    ) -> Result<(), ClientError> {
        let params = undervolt.map_or_else(|| json!({}), |u| json!({"undervolt": u}));
        self.run("radeonTuning.save", params, Some(S15)).await
    }

    pub async fn radeon_tuning_apply(
        &self,
        undervolt: RadeonUndervolt,
    ) -> Result<Value, ClientError> {
        self.pipe
            .call("radeonTuning.apply", &undervolt, Some(S15))
            .await
    }

    pub async fn radeon_tuning_reset(&self) -> Result<(), ClientError> {
        self.run("radeonTuning.reset", json!({}), Some(S15)).await
    }

    pub async fn radeon_tuning_start_test(&self, stress_path: &str) -> Result<(), ClientError> {
        let params = json!({"stressPath": stress_path});
        self.run("radeonTuning.startTest", params, Some(S30)).await
    }

    pub async fn radeon_tuning_cancel_test(&self) -> Result<(), ClientError> {
        self.run("radeonTuning.cancelTest", json!({}), Some(S30))
            .await
    }

    pub async fn radeon_tuning_continue_test(&self, stress_path: &str) -> Result<(), ClientError> {
        let params = json!({"stressPath": stress_path});
        self.run("radeonTuning.continueTest", params, Some(S30))
            .await
    }

    pub async fn radeon_tuning_delete_result(&self) -> Result<(), ClientError> {
        self.run("radeonTuning.deleteResult", json!({}), Some(S15))
            .await
    }

    pub async fn radeon_tuning_ack_fallback(&self) -> Result<(), ClientError> {
        self.run("radeonTuning.ackFallback", json!({}), Some(S15))
            .await
    }

    // Perfil de driver NVIDIA.

    /// O JS transforma qualquer erro em `false`; aqui o erro chega ao chamador.
    pub async fn nvidia_is_available(&self) -> Result<bool, ClientError> {
        self.pipe
            .call_field("nvidia.isAvailable", &json!({}), None, "available")
            .await
    }

    /// Devolve o campo `value`; o JS não diz o tipo.
    pub async fn nvidia_get_setting(
        &self,
        profile_name: &str,
        setting_id: u32,
    ) -> Result<Value, ClientError> {
        let params = json!({"profileName": profile_name, "settingId": setting_id});
        self.pipe
            .call_field("nvidia.getSetting", &params, None, "value")
            .await
    }

    pub async fn nvidia_set_settings(
        &self,
        profile_name: &str,
        settings: &[NvidiaSetting],
    ) -> Result<(), ClientError> {
        let params = json!({"profileName": profile_name, "settings": settings});
        self.run("nvidia.setSettings", params, None).await
    }

    // Planos de energia.

    /// Devolve o GUID do plano.
    pub async fn power_plan_ensure(&self, kind: &str) -> Result<String, ClientError> {
        self.pipe
            .call_field("powerPlan.ensure", &json!({"kind": kind}), None, "guid")
            .await
    }

    pub async fn power_plan_set_active(&self, guid: &str) -> Result<(), ClientError> {
        self.run("powerPlan.setActive", json!({"guid": guid}), None)
            .await
    }

    pub async fn power_plan_safe_delete(&self, guid: &str) -> Result<(), ClientError> {
        self.run("powerPlan.safeDelete", json!({"guid": guid}), None)
            .await
    }

    /// O JS transforma qualquer erro em `null`; aqui o erro chega ao chamador.
    pub async fn power_plan_get_active(&self) -> Result<Option<String>, ClientError> {
        self.pipe
            .call_field("powerPlan.getActive", &json!({}), None, "guid")
            .await
    }

    // Integridade de memória (HVCI).

    pub async fn integrity_get(&self) -> Result<bool, ClientError> {
        self.pipe
            .call_field("integrity.get", &json!({}), None, "enabled")
            .await
    }

    pub async fn integrity_set(&self, enabled: bool) -> Result<(), ClientError> {
        self.run("integrity.set", json!({"enabled": enabled}), None)
            .await
    }

    // Serviços do Windows e o próprio serviço.

    /// Use [`UNINSTALL_TIMEOUT`] para o prazo padrão do JS.
    pub async fn service_uninstall(&self, timeout: Duration) -> Result<(), ClientError> {
        self.run("service.uninstall", json!({}), Some(timeout))
            .await
    }

    pub async fn service_start(&self, name: &str) -> Result<(), ClientError> {
        self.run("service.start", json!({"name": name}), None).await
    }

    pub async fn service_stop(&self, name: &str) -> Result<(), ClientError> {
        self.run("service.stop", json!({"name": name}), None).await
    }

    pub async fn service_is_running(&self, name: &str) -> Result<bool, ClientError> {
        self.pipe
            .call_field("service.isRunning", &json!({"name": name}), None, "running")
            .await
    }

    // Atualização do agente e agente de sessão. O JS repassa o resultado sem olhar.

    pub async fn agent_update_request(&self) -> Result<Value, ClientError> {
        self.value("agentUpdate.request", json!({}), Some(S65))
            .await
    }

    pub async fn session_agent_enable(&self, channel: &str) -> Result<Value, ClientError> {
        self.value("sessionAgent.enable", json!({"channel": channel}), None)
            .await
    }

    pub async fn session_agent_disable(&self) -> Result<Value, ClientError> {
        self.value("sessionAgent.disable", json!({}), None).await
    }

    // Frame trace (FPS).

    pub async fn frame_trace_start(&self, pid: u32) -> Result<(), ClientError> {
        self.run("frameTrace.start", json!({"pid": pid}), Some(S30))
            .await
    }

    /// O formato do resultado (o trace) o JS só repassa.
    pub async fn frame_trace_stop(&self) -> Result<Value, ClientError> {
        self.value("frameTrace.stop", json!({}), Some(S30)).await
    }

    /// Reinicia a máquina. O JS usa 10 s por padrão: [`DEFAULT_REBOOT_DELAY_SECS`].
    pub async fn system_reboot(&self, delay_secs: u32) -> Result<(), ClientError> {
        self.run("system.reboot", json!({"delaySecs": delay_secs}), None)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{FakeServer, exchange};

    type Call<'a> = std::pin::Pin<Box<dyn Future<Output = Result<(), ClientError>> + 'a>>;

    fn boxed<'a>(call: impl Future<Output = Result<(), ClientError>> + 'a) -> Call<'a> {
        Box::pin(call)
    }

    #[tokio::test]
    async fn registry_and_process_wire_format() {
        let mut server = FakeServer::new("svc-reg");
        let svc = ServiceClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;

        let got = exchange(
            &mut conn,
            svc.registry_get_value(Hive::Hklm, r"SOFTWARE\X", "V"),
            "registry.getValue",
            json!({"hive": "HKLM", "key": r"SOFTWARE\X", "value": "V"}),
            json!({"value": "0x1"}),
        )
        .await;
        assert_eq!(got.unwrap().as_deref(), Some("0x1"));

        let got = exchange(
            &mut conn,
            svc.registry_get_value(Hive::Hklm, "K", "V"),
            "registry.getValue",
            json!({"hive": "HKLM", "key": "K", "value": "V"}),
            json!({"value": null}),
        )
        .await;
        assert_eq!(got.unwrap(), None);

        exchange(
            &mut conn,
            svc.registry_set_value(Hive::Hklm, "K", "V", RegistryValueType::Dword, "1"),
            "registry.setValue",
            json!({"hive": "HKLM", "key": "K", "value": "V", "valueType": "REG_DWORD", "data": "1"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.registry_set_value(Hive::Hklm, "K", "V", RegistryValueType::Sz, "a"),
            "registry.setValue",
            json!({"hive": "HKLM", "key": "K", "value": "V", "valueType": "REG_SZ", "data": "a"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.registry_set_value(Hive::Hklm, "K", "V", RegistryValueType::Binary, "00"),
            "registry.setValue",
            json!({"hive": "HKLM", "key": "K", "value": "V", "valueType": "REG_BINARY", "data": "00"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.registry_delete_value(Hive::Hklm, "K", "V"),
            "registry.deleteValue",
            json!({"hive": "HKLM", "key": "K", "value": "V"}),
            Value::Null,
        )
        .await
        .unwrap();

        let running = exchange(
            &mut conn,
            svc.process_is_running("cs2.exe"),
            "process.isRunning",
            json!({"name": "cs2.exe"}),
            json!({"running": true}),
        )
        .await;
        assert!(running.unwrap());
        exchange(
            &mut conn,
            svc.process_kill("x.exe"),
            "process.kill",
            json!({"name": "x.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        let mask = exchange(
            &mut conn,
            svc.process_get_affinity("cs2.exe"),
            "process.getAffinity",
            json!({"name": "cs2.exe"}),
            json!({"mask": 255}),
        )
        .await;
        assert_eq!(mask.unwrap(), Some(255));
        exchange(
            &mut conn,
            svc.process_set_affinity("cs2.exe", 15),
            "process.setAffinity",
            json!({"name": "cs2.exe", "mask": 15}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.process_enforce_affinity("cs2.exe", 15),
            "process.enforceAffinity",
            json!({"name": "cs2.exe", "mask": 15}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.process_stop_enforce_affinity("cs2.exe"),
            "process.stopEnforceAffinity",
            json!({"name": "cs2.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.monitor_start("cs2.exe"),
            "monitor.start",
            json!({"name": "cs2.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.monitor_stop("cs2.exe"),
            "monitor.stop",
            json!({"name": "cs2.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn lifecycle_telemetry_and_background_apps_wire_format() {
        let mut server = FakeServer::new("svc-life");
        let svc = ServiceClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;

        exchange(
            &mut conn,
            svc.lifecycle_arm_session_cleanup(true),
            "lifecycle.armSessionCleanup",
            json!({"active": true}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.lifecycle_set_app_path(r"C:\App\csclient.exe"),
            "lifecycle.setAppPath",
            json!({"path": r"C:\App\csclient.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.lifecycle_app_starting(),
            "lifecycle.appStarting",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();

        let user = TelemetryUser {
            id: "u1".into(),
            email: None,
            username: Some("neo".into()),
        };
        exchange(
            &mut conn,
            svc.telemetry_set_user(Some(&user), "stable"),
            "telemetry.setUser",
            json!({"user": {"id": "u1", "username": "neo"}, "channel": "stable"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.telemetry_set_user(None, "stable"),
            "telemetry.setUser",
            json!({"user": null, "channel": "stable"}),
            Value::Null,
        )
        .await
        .unwrap();

        let settings = BackgroundAppsSettings {
            enabled: true,
            excluded_paths: vec![r"c:\a.exe".into()],
        };
        exchange(
            &mut conn,
            svc.background_apps_configure(&settings),
            "backgroundApps.configure",
            json!({"enabled": true, "excludedPaths": [r"c:\a.exe"]}),
            Value::Null,
        )
        .await
        .unwrap();
        let start = BackgroundAppsStart {
            settings,
            limits: vec![json!({"x": 1})],
        };
        exchange(
            &mut conn,
            svc.background_apps_start(&start),
            "backgroundApps.start",
            json!({"enabled": true, "excludedPaths": [r"c:\a.exe"], "limits": [{"x": 1}]}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.background_apps_stop(),
            "backgroundApps.stop",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();

        let state = exchange(
            &mut conn,
            svc.background_apps_state(),
            "backgroundApps.state",
            json!({}),
            json!({"phase": "no-spare-cores", "tier": "spare-threads", "physicalCores": 8,
                   "logicalProcessors": 16, "activeProcesses": 3, "skippedProcesses": 1,
                   "campoNovo": true}),
        )
        .await
        .unwrap();
        assert_eq!(
            state,
            BackgroundAppsState {
                phase: BackgroundAppsPhase::NoSpareCores,
                tier: Some("spare-threads".into()),
                physical_cores: 8,
                logical_processors: Some(16),
                active_processes: 3,
                skipped_processes: 1,
            }
        );
        let state = exchange(
            &mut conn,
            svc.background_apps_state(),
            "backgroundApps.state",
            json!({}),
            json!({"phase": "fase-futura", "physicalCores": 4, "activeProcesses": 0, "skippedProcesses": 0}),
        )
        .await
        .unwrap();
        assert_eq!(state.phase, BackgroundAppsPhase::Unknown);
        assert_eq!(state.tier, None);

        let apps = exchange(
            &mut conn,
            svc.background_apps_list(),
            "backgroundApps.list",
            json!({}),
            json!([{"executablePath": r"C:\x\a.exe", "processCount": 2}]),
        )
        .await
        .unwrap();
        assert_eq!(
            apps,
            vec![BackgroundApplication {
                executable_path: r"C:\x\a.exe".into(),
                process_count: 2
            }]
        );
    }

    #[tokio::test]
    async fn tuning_wire_format() {
        let mut server = FakeServer::new("svc-tune");
        let svc = ServiceClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;

        exchange(
            &mut conn,
            svc.ryzen_co_set_co("C:/smu", -30),
            "ryzenCo.setCo",
            json!({"dllDir": "C:/smu", "value": -30}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.ryzen_co_set_co_ccd("C:/smu", 0, 5, -20),
            "ryzenCo.setCoCcd",
            json!({"dllDir": "C:/smu", "ccdIndex": 0, "coreMask": 5, "value": -20}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.ryzen_co_clear_co("C:/smu"),
            "ryzenCo.clearCo",
            json!({"dllDir": "C:/smu"}),
            Value::Null,
        )
        .await
        .unwrap();
        let status = exchange(
            &mut conn,
            svc.ryzen_co_ensure_driver("C:/smu"),
            "ryzenCo.ensureDriver",
            json!({"dllDir": "C:/smu"}),
            json!({"status": "ready"}),
        )
        .await;
        assert_eq!(status.unwrap(), json!("ready"));

        let status = exchange(
            &mut conn,
            svc.amd_tuning_status(),
            "amdTuning.status",
            json!({}),
            json!({"supported": true}),
        )
        .await;
        assert_eq!(status.unwrap(), json!({"supported": true}));
        exchange(
            &mut conn,
            svc.amd_tuning_start(AmdTuningMode::Quick, "C:/smu", "C:/stress.exe"),
            "amdTuning.start",
            json!({"mode": "quick", "dllDir": "C:/smu", "stressPath": "C:/stress.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.amd_tuning_start(AmdTuningMode::Complete, "d", "s"),
            "amdTuning.start",
            json!({"mode": "complete", "dllDir": "d", "stressPath": "s"}),
            Value::Null,
        )
        .await
        .unwrap();
        let calls: Vec<(&str, Call)> = vec![
            ("amdTuning.cancel", boxed(svc.amd_tuning_cancel())),
            ("amdTuning.continue", boxed(svc.amd_tuning_continue())),
            ("amdTuning.finish", boxed(svc.amd_tuning_finish())),
            (
                "amdTuning.deleteProfile",
                boxed(svc.amd_tuning_delete_profile()),
            ),
            ("nvTuning.reset", boxed(svc.nv_tuning_reset())),
            ("nvTuning.cancelTest", boxed(svc.nv_tuning_cancel_test())),
            (
                "nvTuning.deleteResult",
                boxed(svc.nv_tuning_delete_result()),
            ),
            ("nvTuning.ackFallback", boxed(svc.nv_tuning_ack_fallback())),
            ("radeonTuning.reset", boxed(svc.radeon_tuning_reset())),
            (
                "radeonTuning.cancelTest",
                boxed(svc.radeon_tuning_cancel_test()),
            ),
            (
                "radeonTuning.deleteResult",
                boxed(svc.radeon_tuning_delete_result()),
            ),
            (
                "radeonTuning.ackFallback",
                boxed(svc.radeon_tuning_ack_fallback()),
            ),
        ];
        for (method, call) in calls {
            exchange(&mut conn, call, method, json!({}), Value::Null)
                .await
                .unwrap();
        }
        exchange(
            &mut conn,
            svc.amd_tuning_set_kill_switch(true),
            "amdTuning.setKillSwitch",
            json!({"disabled": true}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.amd_tuning_ack_report(&json!("r-1")),
            "amdTuning.ackReport",
            json!({"id": "r-1"}),
            Value::Null,
        )
        .await
        .unwrap();

        exchange(
            &mut conn,
            svc.nv_tuning_status(),
            "nvTuning.status",
            json!({}),
            json!({"supported": false}),
        )
        .await
        .unwrap();
        let nv = NvidiaUndervolt {
            voltage_mv: 850,
            clock_mhz: 1900,
            power_percent: None,
        };
        exchange(
            &mut conn,
            svc.nv_tuning_save(Some(nv)),
            "nvTuning.save",
            json!({"undervolt": {"voltageMv": 850, "clockMhz": 1900}}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.nv_tuning_save(None),
            "nvTuning.save",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
        let nv = NvidiaUndervolt {
            power_percent: Some(90),
            ..nv
        };
        exchange(
            &mut conn,
            svc.nv_tuning_apply(nv),
            "nvTuning.apply",
            json!({"voltageMv": 850, "clockMhz": 1900, "powerPercent": 90}),
            json!({"ok": 1}),
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.nv_tuning_start_test("C:/gpu-stress.exe"),
            "nvTuning.startTest",
            json!({"stressPath": "C:/gpu-stress.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.nv_tuning_continue_test("C:/gpu-stress.exe"),
            "nvTuning.continueTest",
            json!({"stressPath": "C:/gpu-stress.exe"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.nv_tuning_set_kill_switch(false),
            "nvTuning.setKillSwitch",
            json!({"disabled": false}),
            Value::Null,
        )
        .await
        .unwrap();

        exchange(
            &mut conn,
            svc.radeon_tuning_status(),
            "radeonTuning.status",
            json!({}),
            json!({"supported": true}),
        )
        .await
        .unwrap();
        let radeon = RadeonUndervolt {
            reduction_mv: 40,
            power_percent: Some(-5),
        };
        exchange(
            &mut conn,
            svc.radeon_tuning_save(Some(radeon)),
            "radeonTuning.save",
            json!({"undervolt": {"reductionMv": 40, "powerPercent": -5}}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.radeon_tuning_save(None),
            "radeonTuning.save",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.radeon_tuning_apply(radeon),
            "radeonTuning.apply",
            json!({"reductionMv": 40, "powerPercent": -5}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.radeon_tuning_start_test("s"),
            "radeonTuning.startTest",
            json!({"stressPath": "s"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.radeon_tuning_continue_test("s"),
            "radeonTuning.continueTest",
            json!({"stressPath": "s"}),
            Value::Null,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn system_wire_format() {
        let mut server = FakeServer::new("svc-sys");
        let svc = ServiceClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;

        let available = exchange(
            &mut conn,
            svc.nvidia_is_available(),
            "nvidia.isAvailable",
            json!({}),
            json!({"available": true}),
        )
        .await;
        assert!(available.unwrap());
        let value = exchange(
            &mut conn,
            svc.nvidia_get_setting("", 0x1095_DEF8),
            "nvidia.getSetting",
            json!({"profileName": "", "settingId": 0x1095_DEF8u32}),
            json!({"value": 3}),
        )
        .await;
        assert_eq!(value.unwrap(), json!(3));
        exchange(
            &mut conn,
            svc.nvidia_set_settings(
                "cs2",
                &[NvidiaSetting {
                    setting_id: 7,
                    boost_value: 1,
                }],
            ),
            "nvidia.setSettings",
            json!({"profileName": "cs2", "settings": [{"settingId": 7, "boostValue": 1}]}),
            Value::Null,
        )
        .await
        .unwrap();

        let guid = exchange(
            &mut conn,
            svc.power_plan_ensure("cs"),
            "powerPlan.ensure",
            json!({"kind": "cs"}),
            json!({"guid": "abc"}),
        )
        .await;
        assert_eq!(guid.unwrap(), "abc");
        exchange(
            &mut conn,
            svc.power_plan_set_active("abc"),
            "powerPlan.setActive",
            json!({"guid": "abc"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.power_plan_safe_delete("abc"),
            "powerPlan.safeDelete",
            json!({"guid": "abc"}),
            Value::Null,
        )
        .await
        .unwrap();
        let active = exchange(
            &mut conn,
            svc.power_plan_get_active(),
            "powerPlan.getActive",
            json!({}),
            json!({"guid": null}),
        )
        .await;
        assert_eq!(active.unwrap(), None);

        let enabled = exchange(
            &mut conn,
            svc.integrity_get(),
            "integrity.get",
            json!({}),
            json!({"enabled": false}),
        )
        .await;
        assert!(!enabled.unwrap());
        exchange(
            &mut conn,
            svc.integrity_set(true),
            "integrity.set",
            json!({"enabled": true}),
            Value::Null,
        )
        .await
        .unwrap();

        exchange(
            &mut conn,
            svc.service_uninstall(UNINSTALL_TIMEOUT),
            "service.uninstall",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.service_start("Spooler"),
            "service.start",
            json!({"name": "Spooler"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.service_stop("Spooler"),
            "service.stop",
            json!({"name": "Spooler"}),
            Value::Null,
        )
        .await
        .unwrap();
        let running = exchange(
            &mut conn,
            svc.service_is_running("Spooler"),
            "service.isRunning",
            json!({"name": "Spooler"}),
            json!({"running": false}),
        )
        .await;
        assert!(!running.unwrap());

        let out = exchange(
            &mut conn,
            svc.agent_update_request(),
            "agentUpdate.request",
            json!({}),
            json!({"status": "x"}),
        )
        .await;
        assert_eq!(out.unwrap(), json!({"status": "x"}));
        exchange(
            &mut conn,
            svc.session_agent_enable("stable"),
            "sessionAgent.enable",
            json!({"channel": "stable"}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.session_agent_disable(),
            "sessionAgent.disable",
            json!({}),
            Value::Null,
        )
        .await
        .unwrap();
        exchange(
            &mut conn,
            svc.frame_trace_start(4242),
            "frameTrace.start",
            json!({"pid": 4242}),
            Value::Null,
        )
        .await
        .unwrap();
        let trace = exchange(
            &mut conn,
            svc.frame_trace_stop(),
            "frameTrace.stop",
            json!({}),
            json!({"frames": []}),
        )
        .await;
        assert_eq!(trace.unwrap(), json!({"frames": []}));
        exchange(
            &mut conn,
            svc.system_reboot(DEFAULT_REBOOT_DELAY_SECS),
            "system.reboot",
            json!({"delaySecs": 10}),
            Value::Null,
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn missing_pipe_is_reported_as_such() {
        let name = crate::test_support::unique_pipe("svc-missing");
        let error = ServiceClient::connect_to(&name).await.unwrap_err();
        assert!(error.is_pipe_not_found());
    }

    #[tokio::test]
    async fn old_service_answers_method_not_found() {
        let mut server = FakeServer::new("svc-old");
        let svc = ServiceClient::connect_to(&server.name).await.unwrap();
        let mut conn = server.accept().await;
        let (result, ()) = tokio::join!(svc.nv_tuning_status(), async {
            let request = conn.recv().await;
            conn.send(&json!({"id": request["id"], "error": {"code": "METHOD_NOT_FOUND", "message": "nvTuning.status"}}))
                .await;
        });
        assert!(result.unwrap_err().is_method_not_found());
    }
}
