//! Leitura do estado da máquina para a tela FPS+. Só leitura: nada aqui altera hardware,
//! registro ou processo.
//!
//! O formato bruto vem dos `*.status` do serviço, antes de o app do JS transformá-los.
//! Pontos em que ele difere do schema da UI (`core/main/index.js`):
//! - CPU (`amdTuning.status`): traz `cpu` e `reports` a mais e não traz `coreCount`
//!   (o app tira os dois primeiros e soma o terceiro);
//! - NVIDIA (`nvTuning.status`): `test` pode faltar (o app assume `idle`) e o app
//!   acrescenta `vendor`/`radeon`;
//! - Radeon (`radeonTuning.status`): só conta se `supported` ou se o motivo existir e
//!   não for `noGpu`; o app embrulha o resultado no formato da NVIDIA.
//!
//! Tolerância: campo novo é ignorado, fase desconhecida vira [`TestPhase::Unknown`] e
//! inteiros podem chegar como `850.0`.

use std::time::Duration;

use serde::{Deserialize, Deserializer, de::Error as _};
use serde_json::Value;
use tokio::time::timeout;

use crate::{
    pipe::ClientError,
    service::{BackgroundAppsState, ServiceClient},
};

pub type Reading<T> = Result<T, ClientError>;

/// Prazo das leituras que o `ServiceClient` deixa sem timeout.
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const CS2_EXE: &str = "cs2.exe";
/// Motivo que o serviço dá quando não acha a GPU; também é o que o JS usa de gatilho
/// para tentar a Radeon.
const NO_GPU: &str = "noGpu";
/// Motivo que o JS dá quando o serviço instalado é velho demais para o método.
const UPDATE_REQUIRED: &str = "updateRequired";

#[derive(Debug)]
pub struct Snapshot {
    /// `None` = cs2.exe fechado.
    pub cs2: Reading<Option<Cs2>>,
    pub cpu: Reading<CpuStatus>,
    pub gpu: Reading<GpuStatus>,
    /// GUID do plano ativo.
    pub power_plan: Reading<Option<String>>,
    pub memory_integrity: Reading<bool>,
    pub background_apps: Reading<BackgroundAppsState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cs2 {
    pub affinity: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestPhase {
    Idle,
    Running,
    Interrupted,
    AwaitingPerCore,
    Done,
    Failed,
    Unknown,
}

impl TestPhase {
    fn parse(phase: &str) -> Self {
        match phase {
            "idle" => Self::Idle,
            "running" => Self::Running,
            "interrupted" => Self::Interrupted,
            "awaitingPerCore" => Self::AwaitingPerCore,
            "done" => Self::Done,
            "failed" => Self::Failed,
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuStatus {
    pub supported: bool,
    pub unsupported_reason: Option<String>,
    pub other_tool: Option<String>,
    pub phase: TestPhase,
    pub profile: Option<CpuProfile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CpuProfile {
    /// `active`, `adjusted`, `disabledAfterCrash`... Fica texto para aceitar valor novo.
    pub status: String,
    /// Margem por núcleo, na ordem de `cores`.
    pub applied: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuStatus {
    /// `None` = nenhuma GPU suportada encontrada.
    pub vendor: Option<GpuVendor>,
    pub name: Option<String>,
    pub supported: bool,
    pub unsupported_reason: Option<String>,
    pub conflict: Option<String>,
    pub phase: TestPhase,
    pub applied: Option<GpuUndervolt>,
    pub saved: Option<GpuUndervolt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuUndervolt {
    Nvidia {
        voltage_mv: i64,
        clock_mhz: i64,
        power_percent: Option<i64>,
    },
    Amd {
        reduction_mv: i64,
        power_percent: Option<i64>,
    },
}

/// Lê tudo ao mesmo tempo; a falha de um item não derruba os outros.
pub async fn read(service: &ServiceClient) -> Snapshot {
    read_with(service, READ_TIMEOUT).await
}

/// O prazo é parâmetro para os testes não esperarem 5 s de relógio.
async fn read_with(service: &ServiceClient, deadline: Duration) -> Snapshot {
    let (cs2, cpu, gpu, power_plan, memory_integrity, background_apps) = tokio::join!(
        read_cs2(service, deadline),
        read_cpu(service),
        read_gpu(service),
        bounded(
            "powerPlan.getActive",
            deadline,
            service.power_plan_get_active()
        ),
        bounded("integrity.get", deadline, service.integrity_get()),
        // `backgroundApps.state` já tem prazo próprio no `ServiceClient`.
        service.background_apps_state(),
    );
    Snapshot {
        cs2,
        cpu,
        gpu,
        power_plan,
        memory_integrity,
        background_apps,
    }
}

/// Impõe prazo a uma leitura. Descartar a chamada a tira da fila de pendentes do pipe.
async fn bounded<T>(
    method: &str,
    after: Duration,
    call: impl Future<Output = Reading<T>>,
) -> Reading<T> {
    match timeout(after, call).await {
        Ok(result) => result,
        Err(_) => Err(ClientError::Timeout {
            method: method.to_owned(),
            after,
        }),
    }
}

async fn read_cs2(service: &ServiceClient, deadline: Duration) -> Reading<Option<Cs2>> {
    let running = bounded(
        "process.isRunning",
        deadline,
        service.process_is_running(CS2_EXE),
    )
    .await?;
    if !running {
        return Ok(None);
    }
    // A máscara é um extra: sem ela o jogo continua rodando, como no JS (erro vira null).
    let affinity = bounded(
        "process.getAffinity",
        deadline,
        service.process_get_affinity(CS2_EXE),
    )
    .await
    .ok()
    .flatten();
    Ok(Some(Cs2 { affinity }))
}

async fn read_cpu(service: &ServiceClient) -> Reading<CpuStatus> {
    match service.amd_tuning_status().await {
        Ok(raw) => parse_cpu(raw),
        Err(e) if e.is_method_not_found() => Ok(CpuStatus {
            supported: false,
            unsupported_reason: Some(UPDATE_REQUIRED.to_owned()),
            other_tool: None,
            phase: TestPhase::Idle,
            profile: None,
        }),
        Err(e) => Err(e),
    }
}

/// Mesma escolha do JS: NVIDIA primeiro; só com `noGpu` tenta a Radeon.
async fn read_gpu(service: &ServiceClient) -> Reading<GpuStatus> {
    let nvidia = match service.nv_tuning_status().await {
        Ok(raw) => parse_nvidia(raw)?,
        Err(e) if e.is_method_not_found() => {
            return Ok(GpuStatus {
                vendor: None,
                name: None,
                supported: false,
                unsupported_reason: Some(UPDATE_REQUIRED.to_owned()),
                conflict: None,
                phase: TestPhase::Idle,
                applied: None,
                saved: None,
            });
        }
        Err(e) => return Err(e),
    };
    if nvidia.supported || nvidia.unsupported_reason.as_deref() != Some(NO_GPU) {
        return Ok(nvidia);
    }
    // Sem NVIDIA: o resultado final, se não houver Radeon, é o "noGpu" da NVIDIA.
    let none_found = GpuStatus {
        vendor: None,
        ..nvidia
    };
    match service.radeon_tuning_status().await {
        Ok(raw) => {
            let radeon = parse_radeon(raw)?;
            let present = radeon.supported
                || radeon
                    .unsupported_reason
                    .as_deref()
                    .is_some_and(|reason| reason != NO_GPU);
            Ok(if present { radeon } else { none_found })
        }
        // Serviço sem suporte a Radeon conta como "sem Radeon".
        Err(e) if e.is_method_not_found() => Ok(none_found),
        Err(e) => Err(e),
    }
}

/// Inteiro que aceita `850` e `850.0`.
#[derive(Debug, Clone, Copy)]
struct Int(i64);

impl<'de> Deserialize<'de> for Int {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Abaixo de 2^53 todo inteiro é exato em f64.
        const EXACT: f64 = 9_007_199_254_740_992.0;
        let number = serde_json::Number::deserialize(deserializer)?;
        if let Some(int) = number.as_i64() {
            return Ok(Self(int));
        }
        match number.as_f64() {
            Some(float) if float.is_finite() && float.abs() < EXACT => {
                // Intervalo conferido acima, então o corte é exato.
                Ok(Self(float.round() as i64))
            }
            _ => Err(D::Error::custom(format!(
                "inteiro fora do intervalo: {number}"
            ))),
        }
    }
}

/// `test`/`state` do serviço; só a fase interessa.
#[derive(Deserialize)]
struct RawPhase {
    phase: Option<String>,
}

fn phase_of(raw: Option<RawPhase>) -> TestPhase {
    match raw {
        // Sem o objeto o JS assume ocioso.
        None => TestPhase::Idle,
        Some(raw) => raw
            .phase
            .as_deref()
            .map_or(TestPhase::Unknown, TestPhase::parse),
    }
}

fn decode<T: for<'de> Deserialize<'de>>(method: &str, raw: Value) -> Reading<T> {
    serde_json::from_value(raw).map_err(|source| ClientError::Decode {
        method: method.to_owned(),
        source,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawCpu {
    supported: bool,
    unsupported_reason: Option<String>,
    other_tool: Option<String>,
    state: Option<RawPhase>,
    profile: Option<RawCpuProfile>,
}

#[derive(Deserialize)]
struct RawCpuProfile {
    status: String,
    #[serde(default)]
    cores: Vec<RawCore>,
}

#[derive(Deserialize)]
struct RawCore {
    applied: Int,
}

fn parse_cpu(raw: Value) -> Reading<CpuStatus> {
    let raw: RawCpu = decode("amdTuning.status", raw)?;
    Ok(CpuStatus {
        supported: raw.supported,
        unsupported_reason: raw.unsupported_reason,
        other_tool: raw.other_tool,
        phase: phase_of(raw.state),
        profile: raw.profile.map(|profile| CpuProfile {
            status: profile.status,
            applied: profile
                .cores
                .into_iter()
                .map(|core| saturate_i32(core.applied.0))
                .collect(),
        }),
    })
}

fn saturate_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawGpu<U> {
    supported: bool,
    unsupported_reason: Option<String>,
    conflict: Option<String>,
    gpu_name: Option<String>,
    test: Option<RawPhase>,
    applied: Option<U>,
    saved: Option<U>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawNvidiaUndervolt {
    voltage_mv: Int,
    clock_mhz: Int,
    power_percent: Option<Int>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRadeonUndervolt {
    reduction_mv: Int,
    power_percent: Option<Int>,
}

impl From<RawNvidiaUndervolt> for GpuUndervolt {
    fn from(raw: RawNvidiaUndervolt) -> Self {
        Self::Nvidia {
            voltage_mv: raw.voltage_mv.0,
            clock_mhz: raw.clock_mhz.0,
            power_percent: raw.power_percent.map(|p| p.0),
        }
    }
}

impl From<RawRadeonUndervolt> for GpuUndervolt {
    fn from(raw: RawRadeonUndervolt) -> Self {
        Self::Amd {
            reduction_mv: raw.reduction_mv.0,
            power_percent: raw.power_percent.map(|p| p.0),
        }
    }
}

fn gpu_status<U: Into<GpuUndervolt>>(raw: RawGpu<U>, vendor: GpuVendor) -> GpuStatus {
    GpuStatus {
        vendor: Some(vendor),
        name: raw.gpu_name,
        supported: raw.supported,
        unsupported_reason: raw.unsupported_reason,
        conflict: raw.conflict,
        phase: phase_of(raw.test),
        applied: raw.applied.map(Into::into),
        saved: raw.saved.map(Into::into),
    }
}

fn parse_nvidia(raw: Value) -> Reading<GpuStatus> {
    let raw: RawGpu<RawNvidiaUndervolt> = decode("nvTuning.status", raw)?;
    Ok(gpu_status(raw, GpuVendor::Nvidia))
}

fn parse_radeon(raw: Value) -> Reading<GpuStatus> {
    let raw: RawGpu<RawRadeonUndervolt> = decode("radeonTuning.status", raw)?;
    Ok(gpu_status(raw, GpuVendor::Amd))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;
    use crate::test_support::FakeServer;

    /// O que o servidor falso faz com um pedido.
    enum Reply {
        Result(Value),
        Error(&'static str),
        /// Nunca responde.
        Silent,
        /// Fecha o pipe, sem responder.
        Hangup,
    }

    /// Únicos métodos que `read` pode chamar. Qualquer outro derruba o teste.
    const ALLOWED: [&str; 8] = [
        "process.isRunning",
        "process.getAffinity",
        "amdTuning.status",
        "nvTuning.status",
        "radeonTuning.status",
        "powerPlan.getActive",
        "integrity.get",
        "backgroundApps.state",
    ];

    fn ok(value: Value) -> Reply {
        Reply::Result(value)
    }

    /// Roda `read_with` contra o servidor falso e devolve o resultado com os métodos
    /// recebidos, em ordem de chegada. Confere a lista de métodos permitidos.
    async fn scenario(
        deadline: Duration,
        script: impl Fn(&str) -> Reply + Send + 'static,
    ) -> (Snapshot, Vec<String>) {
        let mut server = FakeServer::new("snapshot");
        let service = ServiceClient::connect_to(&server.name).await.unwrap();
        let methods = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&methods);
        let serving = tokio::spawn(async move {
            let mut conn = server.accept().await;
            loop {
                let request = conn.recv().await;
                let method = request["method"].as_str().unwrap().to_owned();
                log.lock().unwrap().push(method.clone());
                let id = request["id"].clone();
                match script(&method) {
                    Reply::Result(result) => conn.send(&json!({"id": id, "result": result})).await,
                    Reply::Error(code) => {
                        let error = json!({"code": code, "message": code});
                        conn.send(&json!({"id": id, "error": error})).await;
                    }
                    Reply::Silent => {}
                    Reply::Hangup => return,
                }
            }
        });

        let snapshot = read_with(&service, deadline).await;
        serving.abort();
        let _ = serving.await;
        let methods = methods.lock().unwrap().clone();
        for method in &methods {
            assert!(
                ALLOWED.contains(&method.as_str()),
                "método fora da lista de leitura: {method}"
            );
        }
        (snapshot, methods)
    }

    const LONG: Duration = Duration::from_secs(30);

    fn cpu_raw() -> Value {
        json!({
            "supported": true,
            "state": {"phase": "awaitingPerCore", "allCoreMargin": -15},
            "profile": {
                "cores": [
                    {"index": 0, "ccd": 0, "slot": 0, "found": -30, "applied": -25},
                    {"index": 1, "ccd": 0, "slot": 1, "found": -28.0, "applied": -20.0}
                ],
                "fixedOffsetPassed": true,
                "createdAt": "2026-01-01T00:00:00Z",
                "status": "adjusted"
            },
            "cpu": {"brand": "AMD Ryzen 7 7800X3D"},
            "reports": [],
            "novoCampo": 1
        })
    }

    fn nvidia_raw() -> Value {
        json!({
            "supported": true,
            "gpuName": "NVIDIA GeForce RTX 4070",
            "conflict": "msi-afterburner",
            "applied": {"voltageMv": 850.0, "clockMhz": 2700, "powerPercent": 100},
            "saved": {"voltageMv": 875, "clockMhz": 2715.0},
            "test": {"phase": "interrupted", "voltageMv": 850},
            "canTest": true,
            "presets": {}
        })
    }

    fn radeon_raw() -> Value {
        json!({
            "supported": true,
            "gpuName": "AMD Radeon RX 7800 XT",
            "applied": {"reductionMv": 60.0, "powerPercent": -5},
            "saved": {"reductionMv": 50},
            "test": {"phase": "running", "stage": "search"},
            "presets": {},
            "savedFromTest": false
        })
    }

    fn base(method: &str) -> Reply {
        match method {
            "process.isRunning" => ok(json!({"running": false})),
            "amdTuning.status" => ok(cpu_raw()),
            "powerPlan.getActive" => ok(json!({"guid": "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"})),
            "integrity.get" => ok(json!({"enabled": true})),
            "backgroundApps.state" => ok(json!({
                "phase": "active", "physicalCores": 8, "activeProcesses": 3, "skippedProcesses": 1
            })),
            other => panic!("o roteiro não cobre {other}"),
        }
    }

    #[tokio::test]
    async fn nvidia_with_cs2_running() {
        let (snap, methods) = scenario(LONG, |method| match method {
            "process.isRunning" => ok(json!({"running": true})),
            "process.getAffinity" => ok(json!({"mask": 255})),
            "nvTuning.status" => ok(nvidia_raw()),
            other => base(other),
        })
        .await;

        assert_eq!(
            snap.cs2.unwrap(),
            Some(Cs2 {
                affinity: Some(255)
            })
        );
        let cpu = snap.cpu.unwrap();
        assert!(cpu.supported);
        assert_eq!(cpu.phase, TestPhase::AwaitingPerCore);
        assert_eq!(
            cpu.profile,
            Some(CpuProfile {
                status: "adjusted".to_owned(),
                applied: vec![-25, -20]
            })
        );
        let gpu = snap.gpu.unwrap();
        assert_eq!(gpu.vendor, Some(GpuVendor::Nvidia));
        assert_eq!(gpu.name.as_deref(), Some("NVIDIA GeForce RTX 4070"));
        assert_eq!(gpu.conflict.as_deref(), Some("msi-afterburner"));
        assert_eq!(gpu.phase, TestPhase::Interrupted);
        assert_eq!(
            gpu.applied,
            Some(GpuUndervolt::Nvidia {
                voltage_mv: 850,
                clock_mhz: 2700,
                power_percent: Some(100)
            })
        );
        assert_eq!(
            gpu.saved,
            Some(GpuUndervolt::Nvidia {
                voltage_mv: 875,
                clock_mhz: 2715,
                power_percent: None
            })
        );
        assert_eq!(
            snap.power_plan.unwrap().as_deref(),
            Some("8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c")
        );
        assert!(snap.memory_integrity.unwrap());
        assert_eq!(snap.background_apps.unwrap().physical_cores, 8);
        // NVIDIA aceita: não se pergunta pela Radeon.
        assert!(!methods.iter().any(|m| m == "radeonTuning.status"));
    }

    #[tokio::test]
    async fn radeon_when_nvidia_says_no_gpu() {
        let (snap, methods) = scenario(LONG, |method| match method {
            "nvTuning.status" => ok(json!({"supported": false, "unsupportedReason": "noGpu"})),
            "radeonTuning.status" => ok(radeon_raw()),
            other => base(other),
        })
        .await;

        let gpu = snap.gpu.unwrap();
        assert_eq!(gpu.vendor, Some(GpuVendor::Amd));
        assert_eq!(gpu.name.as_deref(), Some("AMD Radeon RX 7800 XT"));
        assert!(gpu.supported);
        assert_eq!(gpu.phase, TestPhase::Running);
        assert_eq!(
            gpu.applied,
            Some(GpuUndervolt::Amd {
                reduction_mv: 60,
                power_percent: Some(-5)
            })
        );
        assert_eq!(
            gpu.saved,
            Some(GpuUndervolt::Amd {
                reduction_mv: 50,
                power_percent: None
            })
        );
        assert!(methods.iter().any(|m| m == "radeonTuning.status"));
    }

    #[tokio::test]
    async fn unsupported_radeon_still_counts_as_radeon() {
        let (snap, _) = scenario(LONG, |method| match method {
            "nvTuning.status" => ok(json!({"supported": false, "unsupportedReason": "noGpu"})),
            "radeonTuning.status" => ok(json!({
                "supported": false, "unsupportedReason": "generation", "gpuName": "RX 580"
            })),
            other => base(other),
        })
        .await;

        let gpu = snap.gpu.unwrap();
        assert_eq!(gpu.vendor, Some(GpuVendor::Amd));
        assert!(!gpu.supported);
        assert_eq!(gpu.unsupported_reason.as_deref(), Some("generation"));
    }

    #[tokio::test]
    async fn unsupported_nvidia_is_not_replaced_by_radeon() {
        let (snap, methods) = scenario(LONG, |method| match method {
            "nvTuning.status" => ok(json!({
                "supported": false, "unsupportedReason": "conflictingTool", "conflict": "x"
            })),
            other => base(other),
        })
        .await;

        let gpu = snap.gpu.unwrap();
        assert_eq!(gpu.vendor, Some(GpuVendor::Nvidia));
        assert_eq!(gpu.unsupported_reason.as_deref(), Some("conflictingTool"));
        assert!(!methods.iter().any(|m| m == "radeonTuning.status"));
    }

    #[tokio::test]
    async fn no_gpu_when_radeon_is_absent_or_empty() {
        // Radeon que também diz noGpu, e serviço sem o método da Radeon.
        for radeon in [
            ok(json!({"supported": false, "unsupportedReason": "noGpu"})),
            ok(json!({"supported": false})),
            Reply::Error("METHOD_NOT_FOUND"),
        ] {
            let radeon = Arc::new(Mutex::new(Some(radeon)));
            let (snap, _) = scenario(LONG, move |method| match method {
                "nvTuning.status" => ok(json!({"supported": false, "unsupportedReason": "noGpu"})),
                "radeonTuning.status" => radeon.lock().unwrap().take().unwrap(),
                other => base(other),
            })
            .await;

            let gpu = snap.gpu.unwrap();
            assert_eq!(gpu.vendor, None);
            assert!(!gpu.supported);
            assert_eq!(gpu.unsupported_reason.as_deref(), Some("noGpu"));
            assert_eq!(gpu.applied, None);
        }
    }

    #[tokio::test]
    async fn radeon_failure_other_than_missing_method_is_an_error() {
        let (snap, _) = scenario(LONG, |method| match method {
            "nvTuning.status" => ok(json!({"supported": false, "unsupportedReason": "noGpu"})),
            "radeonTuning.status" => Reply::Error("INTERNAL"),
            other => base(other),
        })
        .await;

        assert!(matches!(snap.gpu, Err(ClientError::Rpc(_))));
        assert!(snap.cpu.is_ok());
    }

    #[tokio::test]
    async fn old_service_reports_update_required() {
        let (snap, methods) = scenario(LONG, |method| match method {
            "amdTuning.status" | "nvTuning.status" => Reply::Error("METHOD_NOT_FOUND"),
            other => base(other),
        })
        .await;

        let cpu = snap.cpu.unwrap();
        assert!(!cpu.supported);
        assert_eq!(cpu.unsupported_reason.as_deref(), Some("updateRequired"));
        assert_eq!(cpu.phase, TestPhase::Idle);
        let gpu = snap.gpu.unwrap();
        assert!(!gpu.supported);
        assert_eq!(gpu.vendor, None);
        assert_eq!(gpu.unsupported_reason.as_deref(), Some("updateRequired"));
        // Como no JS, NVIDIA velha não leva a consultar a Radeon.
        assert!(!methods.iter().any(|m| m == "radeonTuning.status"));
        assert!(snap.memory_integrity.is_ok());
    }

    #[tokio::test]
    async fn one_failure_does_not_take_the_others_down() {
        let (snap, _) = scenario(LONG, |method| match method {
            "amdTuning.status" => Reply::Error("INTERNAL"),
            "nvTuning.status" => ok(nvidia_raw()),
            other => base(other),
        })
        .await;

        assert!(matches!(snap.cpu, Err(ClientError::Rpc(_))));
        assert_eq!(snap.cs2.unwrap(), None);
        assert!(snap.gpu.unwrap().supported);
        assert!(snap.power_plan.unwrap().is_some());
        assert!(snap.memory_integrity.unwrap());
        assert!(snap.background_apps.is_ok());
    }

    #[tokio::test]
    async fn closed_cs2_does_not_ask_for_affinity() {
        let (snap, methods) = scenario(LONG, |method| match method {
            "nvTuning.status" => ok(nvidia_raw()),
            other => base(other),
        })
        .await;

        assert_eq!(snap.cs2.unwrap(), None);
        assert!(!methods.iter().any(|m| m == "process.getAffinity"));
    }

    #[tokio::test]
    async fn affinity_failure_becomes_none() {
        let (snap, methods) = scenario(LONG, |method| match method {
            "process.isRunning" => ok(json!({"running": true})),
            "process.getAffinity" => Reply::Error("ACCESS_DENIED"),
            "nvTuning.status" => ok(nvidia_raw()),
            other => base(other),
        })
        .await;

        assert_eq!(snap.cs2.unwrap(), Some(Cs2 { affinity: None }));
        assert!(methods.iter().any(|m| m == "process.getAffinity"));
    }

    #[tokio::test]
    async fn unanswered_reads_time_out() {
        let (snap, _) = scenario(Duration::from_millis(150), |method| match method {
            "process.isRunning" | "powerPlan.getActive" | "integrity.get" => Reply::Silent,
            "nvTuning.status" => ok(nvidia_raw()),
            other => base(other),
        })
        .await;

        for (method, got) in [
            ("process.isRunning", snap.cs2.err()),
            ("powerPlan.getActive", snap.power_plan.err()),
            ("integrity.get", snap.memory_integrity.err()),
        ] {
            match got {
                Some(ClientError::Timeout { method: m, after }) => {
                    assert_eq!(m, method);
                    assert_eq!(after, Duration::from_millis(150));
                }
                other => panic!("{method}: esperava Timeout, veio {other:?}"),
            }
        }
        assert!(snap.cpu.is_ok());
        assert!(snap.gpu.is_ok());
        assert!(snap.background_apps.is_ok());
    }

    #[tokio::test]
    async fn dropped_connection_fails_every_item() {
        let (snap, _) = scenario(LONG, |_| Reply::Hangup).await;

        assert!(snap.cs2.is_err());
        assert!(snap.cpu.is_err());
        assert!(snap.gpu.is_err());
        assert!(snap.power_plan.is_err());
        assert!(snap.memory_integrity.is_err());
        assert!(snap.background_apps.is_err());
    }

    /// Guarda de segurança: o conjunto de métodos de uma leitura completa é exatamente
    /// este. `scenario` já recusa qualquer método fora de `ALLOWED`.
    #[tokio::test]
    async fn read_only_calls_the_allowed_methods() {
        let (_, mut methods) = scenario(LONG, |method| match method {
            "process.isRunning" => ok(json!({"running": true})),
            "process.getAffinity" => ok(json!({"mask": 1})),
            "nvTuning.status" => ok(json!({"supported": false, "unsupportedReason": "noGpu"})),
            "radeonTuning.status" => ok(radeon_raw()),
            other => base(other),
        })
        .await;

        methods.sort();
        let mut expected = ALLOWED.map(str::to_owned).to_vec();
        expected.sort();
        assert_eq!(methods, expected);
    }

    #[test]
    fn minimal_payloads_decode_with_absent_fields_as_none() {
        let cpu = parse_cpu(json!({"supported": false})).unwrap();
        assert_eq!(cpu.phase, TestPhase::Idle);
        assert_eq!(
            (cpu.unsupported_reason, cpu.other_tool, cpu.profile),
            (None, None, None)
        );

        let gpu = parse_nvidia(json!({"supported": true})).unwrap();
        assert_eq!(gpu.phase, TestPhase::Idle);
        assert_eq!(
            (gpu.name, gpu.conflict, gpu.applied, gpu.saved),
            (None, None, None, None)
        );

        let gpu = parse_radeon(json!({"supported": true, "applied": null})).unwrap();
        assert_eq!(gpu.applied, None);
    }

    #[test]
    fn unknown_phases_and_extra_fields_are_tolerated() {
        let cpu = parse_cpu(json!({
            "supported": true,
            "state": {"phase": "calibrating", "extra": [1, 2]},
            "otherTool": "ryzen-master",
            "profile": {"status": "disabledAfterCrash", "cores": [], "novo": true}
        }))
        .unwrap();
        assert_eq!(cpu.phase, TestPhase::Unknown);
        assert_eq!(cpu.other_tool.as_deref(), Some("ryzen-master"));
        assert_eq!(cpu.profile.unwrap().applied, Vec::<i32>::new());

        for (phase, expected) in [
            ("idle", TestPhase::Idle),
            ("running", TestPhase::Running),
            ("interrupted", TestPhase::Interrupted),
            ("awaitingPerCore", TestPhase::AwaitingPerCore),
            ("done", TestPhase::Done),
            ("failed", TestPhase::Failed),
        ] {
            let gpu = parse_nvidia(json!({"supported": true, "test": {"phase": phase}})).unwrap();
            assert_eq!(gpu.phase, expected);
        }
        let gpu = parse_nvidia(json!({"supported": true, "test": {}})).unwrap();
        assert_eq!(gpu.phase, TestPhase::Unknown);
    }

    #[test]
    fn malformed_payload_is_a_decode_error() {
        let err = parse_nvidia(json!({"supported": "sim"})).unwrap_err();
        assert!(
            matches!(err, ClientError::Decode { ref method, .. } if method == "nvTuning.status")
        );
        // Número não inteiro demais para caber: erro, não pânico.
        let err = parse_nvidia(json!({
            "supported": true, "applied": {"voltageMv": 1e300, "clockMhz": 1}
        }))
        .unwrap_err();
        assert!(matches!(err, ClientError::Decode { .. }));
    }
}
