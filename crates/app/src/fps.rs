//! Tela FPS+: lê o estado pelo serviço e o traduz para texto. Não altera nada.

use csclient_native::{
    pipe::ClientError,
    service::{BackgroundAppsPhase, BackgroundAppsState, ServiceClient},
    snapshot::{self, CpuStatus, Cs2, GpuStatus, GpuUndervolt, GpuVendor, Snapshot, TestPhase},
};
use slint::{ComponentHandle, ModelRc, VecModel};
use tokio::runtime::Handle;
use tracing::warn;
use windows_registry::LOCAL_MACHINE;

use crate::ui::{Fps, FpsView, MainWindow, StatusItem, Tone};

pub fn connect(ui: &MainWindow, runtime: Handle) {
    let weak = ui.as_weak();
    ui.global::<Fps>().on_refresh(move || {
        let Some(ui) = weak.upgrade() else { return };
        let fps = ui.global::<Fps>();
        if fps.get_busy() {
            return;
        }
        fps.set_busy(true);
        let weak = weak.clone();
        runtime.spawn(async move {
            let result = read().await;
            let queued = weak.upgrade_in_event_loop(move |ui| show(&ui.global::<Fps>(), result));
            if let Err(e) = queued {
                warn!("estado lido depois de a janela fechar: {e}");
            }
        });
    });
}

/// Abre uma conexão por leitura, para não ficar preso ao serviço com a tela parada.
async fn read() -> Result<Vec<StatusItem>, ClientError> {
    let service = ServiceClient::connect().await?;
    Ok(items(&snapshot::read(&service).await))
}

fn show(fps: &Fps, result: Result<Vec<StatusItem>, ClientError>) {
    match result {
        Ok(items) => {
            fps.set_items(ModelRc::new(VecModel::from(items)));
            fps.set_view(FpsView::Ready);
        }
        Err(e) if e.is_pipe_not_found() => fps.set_view(FpsView::ServiceMissing),
        Err(e) => {
            warn!("leitura do estado falhou: {e}");
            fps.set_error(e.to_string().into());
            fps.set_view(FpsView::Failed);
        }
    }
    fps.set_busy(false);
}

fn items(s: &Snapshot) -> Vec<StatusItem> {
    vec![
        item("Processador", &s.cpu, cpu),
        item("Placa de vídeo", &s.gpu, gpu),
        item("Plano de energia", &s.power_plan, |guid| {
            power_plan(guid.as_deref())
        }),
        item("Integridade de memória", &s.memory_integrity, |on| {
            memory_integrity(*on)
        }),
        item("Apps em segundo plano", &s.background_apps, background_apps),
        item("Counter-Strike 2", &s.cs2, |cs2| self::cs2(cs2.as_ref())),
    ]
}

/// Valor em destaque, explicação e tom.
type Texts = (String, String, Tone);

fn texts(value: impl Into<String>, detail: impl Into<String>, tone: Tone) -> Texts {
    (value.into(), detail.into(), tone)
}

fn item<T>(
    title: &str,
    reading: &Result<T, ClientError>,
    describe: impl FnOnce(&T) -> Texts,
) -> StatusItem {
    let (value, detail, tone) = match reading {
        Ok(value) => describe(value),
        Err(e) => {
            warn!("{title}: {e}");
            texts("Não foi possível ler", e.to_string(), Tone::Bad)
        }
    };
    StatusItem {
        title: title.into(),
        value: value.into(),
        detail: detail.into(),
        tone,
    }
}

fn cpu(cpu: &CpuStatus) -> Texts {
    if !cpu.supported {
        let reason = match (cpu.unsupported_reason.as_deref(), &cpu.other_tool) {
            (Some("otherTool"), Some(tool)) => format!("O {tool} já controla o undervolt."),
            (reason, _) => unsupported(reason),
        };
        return texts("Undervolt indisponível", reason, Tone::Neutral);
    }
    if let Some(running) = test_phase(cpu.phase) {
        return running;
    }
    let Some(profile) = &cpu.profile else {
        return texts("Sem undervolt", "Nenhum perfil criado.", Tone::Neutral);
    };
    let margins = match (profile.applied.iter().min(), profile.applied.iter().max()) {
        (Some(min), Some(max)) if min == max => format!("Curve Optimizer em {min}."),
        (Some(min), Some(max)) => format!("Curve Optimizer de {min} a {max}, por núcleo."),
        _ => String::new(),
    };
    match profile.status.as_str() {
        "active" => texts("Undervolt ativo", margins, Tone::Good),
        "adjusted" => texts(
            "Undervolt ativo, reduzido",
            format!("{margins} O serviço aliviou o ajuste por estabilidade."),
            Tone::Warn,
        ),
        "disabledAfterCrash" => texts(
            "Undervolt desligado",
            "O computador travou com ele ativo.",
            Tone::Warn,
        ),
        "disabledAfterErrors" => texts(
            "Undervolt desligado",
            "O Windows registrou erros de hardware com ele ativo.",
            Tone::Warn,
        ),
        other => texts("Perfil salvo", format!("Estado: {other}."), Tone::Neutral),
    }
}

fn gpu(gpu: &GpuStatus) -> Texts {
    let name = gpu.name.as_deref().unwrap_or(match gpu.vendor {
        Some(GpuVendor::Nvidia) => "NVIDIA",
        Some(GpuVendor::Amd) => "Radeon",
        None => "",
    });
    let with_name = |detail: String| match name {
        "" => detail,
        name => format!("{name}. {detail}").trim_end().to_owned(),
    };
    if !gpu.supported {
        let reason = match (&gpu.conflict, gpu.vendor) {
            (Some(tool), _) => format!("O {tool} já controla a placa."),
            (None, None) => unsupported(Some("noGpu")),
            (None, _) => unsupported(gpu.unsupported_reason.as_deref()),
        };
        return texts("Undervolt indisponível", with_name(reason), Tone::Neutral);
    }
    if let Some((value, detail, tone)) = test_phase(gpu.phase) {
        return (value, with_name(detail), tone);
    }
    match (gpu.applied, gpu.saved) {
        (Some(applied), _) => texts("Undervolt ativo", with_name(undervolt(applied)), Tone::Good),
        (None, Some(saved)) => texts(
            "Undervolt salvo, não aplicado",
            with_name(undervolt(saved)),
            Tone::Warn,
        ),
        (None, None) => texts("Sem undervolt", with_name(String::new()), Tone::Neutral),
    }
}

fn undervolt(undervolt: GpuUndervolt) -> String {
    let (main, power) = match undervolt {
        GpuUndervolt::Nvidia {
            voltage_mv,
            clock_mhz,
            power_percent,
        } => (format!("{clock_mhz} MHz a {voltage_mv} mV"), power_percent),
        GpuUndervolt::Amd {
            reduction_mv,
            power_percent,
        } => (format!("{} mV a menos", reduction_mv.abs()), power_percent),
    };
    match power {
        Some(percent) => format!("{main}, limite de energia em {percent}%."),
        None => format!("{main}."),
    }
}

/// Texto para um teste que merece destaque; `None` quando não há nada em curso.
fn test_phase(phase: TestPhase) -> Option<Texts> {
    match phase {
        TestPhase::Running => Some(texts(
            "Teste em andamento",
            "O ajuste automático está testando a estabilidade.",
            Tone::Warn,
        )),
        TestPhase::Interrupted => Some(texts(
            "Teste interrompido",
            "O ajuste automático parou antes do fim.",
            Tone::Warn,
        )),
        TestPhase::AwaitingPerCore => Some(texts(
            "Teste pausado",
            "Falta a etapa de ajuste por núcleo.",
            Tone::Warn,
        )),
        // Um teste que falhou não muda o que está aplicado, que é o que o cartão mostra.
        TestPhase::Idle | TestPhase::Done | TestPhase::Failed | TestPhase::Unknown => None,
    }
}

fn unsupported(reason: Option<&str>) -> String {
    match reason {
        Some("cpu") => "Este processador não é compatível.".into(),
        Some("coreMap") => "Não foi possível identificar os núcleos.".into(),
        Some("driver") => "O driver necessário não está disponível.".into(),
        Some("rebootRequired") => "É preciso reiniciar o computador.".into(),
        Some("otherTool" | "conflictingTool") => "Outro programa já controla o ajuste.".into(),
        Some("updateRequired") => "O serviço instalado é antigo e precisa ser atualizado.".into(),
        Some("noGpu") => "Nenhuma placa compatível encontrada.".into(),
        Some("generation") => "Esta geração de placa não é compatível.".into(),
        Some("curve") => "A curva de tensão da placa não pôde ser lida.".into(),
        Some("curveModified" | "tuningModified") => {
            "O ajuste da placa foi alterado por outro programa.".into()
        }
        Some(other) => format!("Motivo informado pelo serviço: {other}."),
        None => "O serviço não informou o motivo.".into(),
    }
}

fn power_plan(guid: Option<&str>) -> Texts {
    let Some(guid) = guid else {
        return texts("Desconhecido", "", Tone::Neutral);
    };
    let known = match guid.trim_matches(['{', '}']).to_ascii_lowercase().as_str() {
        "381b4222-f694-41f0-9685-ff5bb260df2e" => "Equilibrado",
        "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c" => "Alto desempenho",
        "a1841308-3541-4fab-bc81-f71556f20b4a" => "Economia de energia",
        "e9a42b02-d5df-448d-aa00-03f14749eb61" => "Desempenho máximo",
        _ => {
            return match custom_plan_name(guid) {
                Some(name) => texts(name, "Plano personalizado.", Tone::Neutral),
                None => texts("Personalizado", guid, Tone::Neutral),
            };
        }
    };
    texts(known, "", Tone::Neutral)
}

/// Nome que o Windows guarda para um plano criado pelo usuário ou por outro programa.
fn custom_plan_name(guid: &str) -> Option<String> {
    let guid = guid.trim_matches(['{', '}']);
    let name = LOCAL_MACHINE
        .open(format!(
            r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes\{guid}"
        ))
        .and_then(|key| key.get_string("FriendlyName"))
        .ok()?;
    plan_label(&name)
}

/// Planos com nome traduzível vêm como `@arquivo.dll,-código,Nome`.
fn plan_label(name: &str) -> Option<String> {
    let label = match name.strip_prefix('@') {
        Some(resource) => resource.splitn(3, ',').nth(2)?,
        None => name,
    };
    Some(label.trim().to_owned()).filter(|label| !label.is_empty())
}

fn memory_integrity(on: bool) -> Texts {
    if on {
        texts(
            "Ativada",
            "Protege o Windows, mas pode custar alguns FPS.",
            Tone::Neutral,
        )
    } else {
        texts(
            "Desativada",
            "Favorece o FPS, mas deixa o Windows menos protegido.",
            Tone::Warn,
        )
    }
}

fn background_apps(state: &BackgroundAppsState) -> Texts {
    let (value, detail, tone) = match state.phase {
        BackgroundAppsPhase::Off => ("Desligado", "Os apps usam todos os núcleos.", Tone::Neutral),
        BackgroundAppsPhase::Waiting => ("Ligado", "Esperando o CS2 abrir.", Tone::Neutral),
        BackgroundAppsPhase::Active => {
            let detail = format!(
                "{} processos afastados dos núcleos do jogo.",
                state.active_processes
            );
            return texts("Ativo", detail, Tone::Good);
        }
        BackgroundAppsPhase::Paused => ("Pausado", "", Tone::Neutral),
        BackgroundAppsPhase::NoSpareCores => (
            "Indisponível",
            "O processador tem poucos núcleos para separar os apps do jogo.",
            Tone::Neutral,
        ),
        BackgroundAppsPhase::Unavailable => ("Indisponível", "", Tone::Neutral),
        BackgroundAppsPhase::RestorePending => (
            "Restaurando",
            "Falta devolver os núcleos a alguns apps.",
            Tone::Warn,
        ),
        BackgroundAppsPhase::Unknown => ("Desconhecido", "", Tone::Neutral),
    };
    texts(value, detail, tone)
}

fn cs2(cs2: Option<&Cs2>) -> Texts {
    match cs2 {
        None => texts("Fechado", "", Tone::Neutral),
        Some(Cs2 { affinity: None }) => texts("Aberto", "", Tone::Good),
        Some(Cs2 {
            affinity: Some(mask),
        }) => texts(
            "Aberto",
            match mask.count_ones() {
                1 => "Usa 1 processador lógico.".into(),
                n => format!("Usa {n} processadores lógicos."),
            },
            Tone::Good,
        ),
    }
}

#[cfg(test)]
mod tests {
    use csclient_native::snapshot::CpuProfile;

    use super::*;

    fn cpu_status() -> CpuStatus {
        CpuStatus {
            supported: true,
            unsupported_reason: None,
            other_tool: None,
            phase: TestPhase::Idle,
            profile: None,
        }
    }

    fn gpu_status() -> GpuStatus {
        GpuStatus {
            vendor: Some(GpuVendor::Nvidia),
            name: Some("RTX 4070".into()),
            supported: true,
            unsupported_reason: None,
            conflict: None,
            phase: TestPhase::Idle,
            applied: None,
            saved: None,
        }
    }

    #[test]
    fn one_failed_reading_does_not_hide_the_others() {
        let snapshot = Snapshot {
            cs2: Ok(None),
            cpu: Err(ClientError::NotConnected),
            gpu: Ok(gpu_status()),
            power_plan: Ok(None),
            memory_integrity: Ok(true),
            background_apps: Err(ClientError::ConnectionLost),
        };
        let items = items(&snapshot);
        assert_eq!(items.len(), 6);
        let failed: Vec<_> = items.iter().filter(|i| i.tone == Tone::Bad).collect();
        assert_eq!(failed.len(), 2);
        assert!(failed.iter().all(|i| !i.detail.is_empty()));
        assert_eq!(items[3].value, "Ativada");
    }

    #[test]
    fn describes_the_cpu_profile() {
        let with = |status: &str, applied: &[i32]| {
            cpu(&CpuStatus {
                profile: Some(CpuProfile {
                    status: status.into(),
                    applied: applied.into(),
                }),
                ..cpu_status()
            })
        };
        assert_eq!(cpu(&cpu_status()).0, "Sem undervolt");
        assert_eq!(
            with("active", &[-30, -20, -25]).1,
            "Curve Optimizer de -30 a -20, por núcleo."
        );
        assert_eq!(with("active", &[-20, -20]).1, "Curve Optimizer em -20.");
        assert_eq!(with("disabledAfterCrash", &[-20]).2, Tone::Warn);
        // Estado que esta versão não conhece não pode virar "ativo".
        assert_eq!(with("novo", &[-20]).2, Tone::Neutral);
    }

    #[test]
    fn a_running_test_comes_before_the_profile() {
        let status = CpuStatus {
            phase: TestPhase::Running,
            ..cpu_status()
        };
        assert_eq!(cpu(&status).0, "Teste em andamento");
    }

    #[test]
    fn explains_unsupported_hardware() {
        let status = CpuStatus {
            supported: false,
            unsupported_reason: Some("otherTool".into()),
            other_tool: Some("Ryzen Master".into()),
            ..cpu_status()
        };
        assert_eq!(cpu(&status).1, "O Ryzen Master já controla o undervolt.");

        let none = GpuStatus {
            vendor: None,
            name: None,
            supported: false,
            ..gpu_status()
        };
        assert_eq!(gpu(&none).1, "Nenhuma placa compatível encontrada.");
    }

    #[test]
    fn tells_applied_from_saved_gpu_undervolt() {
        let undervolt = GpuUndervolt::Nvidia {
            voltage_mv: 900,
            clock_mhz: 2700,
            power_percent: Some(90),
        };
        let applied = gpu(&GpuStatus {
            applied: Some(undervolt),
            saved: Some(undervolt),
            ..gpu_status()
        });
        assert_eq!(applied.0, "Undervolt ativo");
        assert_eq!(
            applied.1,
            "RTX 4070. 2700 MHz a 900 mV, limite de energia em 90%."
        );
        let saved = gpu(&GpuStatus {
            saved: Some(undervolt),
            ..gpu_status()
        });
        assert_eq!(saved.2, Tone::Warn);
        assert_eq!(gpu(&gpu_status()).1, "RTX 4070.");
    }

    #[test]
    fn recognizes_power_plans_in_any_guid_form() {
        assert_eq!(
            power_plan(Some("{8C5E7FDA-E8BF-4A96-9A85-A6E23A8C635C}")).0,
            "Alto desempenho"
        );
        assert_eq!(power_plan(Some("1234")).0, "Personalizado");
    }

    #[test]
    fn extracts_the_power_plan_name() {
        assert_eq!(
            plan_label("Meu plano, rápido").as_deref(),
            Some("Meu plano, rápido")
        );
        assert_eq!(
            plan_label("@%SystemRoot%\\system32\\powrprof.dll,-15,Balanced").as_deref(),
            Some("Balanced")
        );
        assert_eq!(plan_label("@powrprof.dll,-15"), None);
        assert_eq!(plan_label(" "), None);
    }
}
