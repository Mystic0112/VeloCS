//! Benchmark com o jogo aberto pelo usuário: espera o CS2 escrever o resultado no
//! `console.log`. Só lê arquivos; não abre, fecha nem configura o jogo.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use csclient_steam::{
    benchmark::{self, LogWatcher, MAP_ID, MAP_NAME, Phase, Report, Status},
    locate,
};
use slint::{ComponentHandle, Weak};
use tracing::{info, warn};

use crate::{
    ui::{Benchmark, MainWindow, Tone},
    window,
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Falhas seguidas toleradas: o arquivo pode ficar preso enquanto o CS2 o recria.
const MAX_READ_FAILURES: u32 = 5;
const CS2_EXE: &str = "cs2.exe";

#[derive(Debug, Clone, PartialEq)]
struct View {
    status: String,
    detail: String,
    tone: Tone,
    result: Option<Report>,
    running: bool,
}

impl View {
    fn waiting(status: &str, detail: &str, tone: Tone) -> Self {
        Self {
            status: status.into(),
            detail: detail.into(),
            tone,
            result: None,
            running: true,
        }
    }

    fn finished(status: &str, detail: impl Into<String>, tone: Tone) -> Self {
        Self {
            running: false,
            ..Self::waiting(status, &detail.into(), tone)
        }
    }
}

pub fn connect(ui: &MainWindow) {
    let bench = ui.global::<Benchmark>();
    bench.set_command(format!("map_workshop {MAP_ID} {MAP_NAME}").into());

    // Cada início ou cancelamento troca o número; a medição anterior percebe e para.
    let current = Arc::new(AtomicU64::new(0));
    let weak = ui.as_weak();
    let runs = Arc::clone(&current);
    bench.on_start(move || {
        let Some(ui) = weak.upgrade() else { return };
        let run = Run {
            id: runs.fetch_add(1, Ordering::Relaxed) + 1,
            current: Arc::clone(&runs),
            ui: weak.clone(),
        };
        let first = View::waiting("Preparando…", "", Tone::Neutral);
        apply(&ui.global::<Benchmark>(), &first);
        // Thread própria, e não do tokio, para uma espera longa não segurar o fim do app.
        thread::spawn(move || run.measure());
    });

    let weak = ui.as_weak();
    bench.on_cancel(move || {
        let Some(ui) = weak.upgrade() else { return };
        current.fetch_add(1, Ordering::Relaxed);
        apply(
            &ui.global::<Benchmark>(),
            &View::finished("Medição cancelada", "", Tone::Neutral),
        );
    });
}

fn apply(bench: &Benchmark, view: &View) {
    bench.set_status(view.status.as_str().into());
    bench.set_detail(view.detail.as_str().into());
    bench.set_tone(view.tone);
    bench.set_running(view.running);
    let (average, low) = view
        .result
        .map(|r| (number(r.avg_fps), number(r.p1_fps)))
        .unwrap_or_default();
    bench.set_average(average.into());
    bench.set_low(low.into());
}

fn number(fps: f64) -> String {
    format!("{fps:.1}").replace('.', ",")
}

struct Run {
    id: u64,
    current: Arc<AtomicU64>,
    ui: Weak<MainWindow>,
}

impl Run {
    fn is_current(&self) -> bool {
        self.current.load(Ordering::Relaxed) == self.id
    }

    /// Devolve `false` quando a janela já fechou.
    fn show(&self, view: View) -> bool {
        let (id, current) = (self.id, Arc::clone(&self.current));
        self.ui
            .upgrade_in_event_loop(move |ui| {
                // O cancelamento pode ter vindo depois de este aviso entrar na fila.
                if current.load(Ordering::Relaxed) == id {
                    apply(&ui.global::<Benchmark>(), &view);
                }
            })
            .is_ok()
    }

    fn measure(&self) {
        let mut watcher = match find_log() {
            Ok(watcher) => watcher,
            Err(problem) => {
                self.show(problem);
                return;
            }
        };
        let mut shown = None;
        let mut left_game = false;
        let mut failures = 0;
        while self.is_current() {
            let view = match watcher.poll() {
                Ok(status) => {
                    failures = 0;
                    left_game = match status {
                        Status::Pending(Phase::Measuring) => {
                            left_game || window::foreground_exe().is_some_and(|e| e != CS2_EXE)
                        }
                        Status::Pending(_) | Status::NoLog => false,
                        Status::Done(_) | Status::Incomplete => left_game,
                    };
                    describe(status, left_game)
                }
                Err(_) if failures < MAX_READ_FAILURES => {
                    failures += 1;
                    thread::sleep(POLL_INTERVAL);
                    continue;
                }
                Err(e) => unreadable(&e),
            };
            let running = view.running;
            if shown.as_ref() != Some(&view) {
                info!("benchmark: {}", view.status);
                shown = Some(view.clone());
                if !self.show(view) {
                    return;
                }
            }
            if !running {
                return;
            }
            thread::sleep(POLL_INTERVAL);
        }
    }
}

fn unreadable(e: &std::io::Error) -> View {
    warn!("console.log: {e}");
    View::finished(
        "Não foi possível ler o console do CS2",
        e.to_string(),
        Tone::Bad,
    )
}

fn find_log() -> Result<LogWatcher, View> {
    let missing = |what: &str, e: locate::LocateError| {
        warn!("{what}: {e}");
        View::finished(what, e.to_string(), Tone::Bad)
    };
    let steam = locate::steam_base_dir().map_err(|e| missing("Steam não encontrada", e))?;
    let cs2: PathBuf =
        locate::cs2_install_dir(&steam).map_err(|e| missing("CS2 não encontrado", e))?;
    if !benchmark::is_map_installed(&steam) {
        return Err(View::finished(
            "Mapa de benchmark não instalado",
            "Assine o mapa CS2 FPS BENCHMARK DUST2, de Angel, na Oficina da Steam e espere baixar.",
            Tone::Warn,
        ));
    }
    LogWatcher::open(benchmark::console_log_path(&cs2)).map_err(|e| unreadable(&e))
}

fn describe(status: Status, left_game: bool) -> View {
    match status {
        Status::NoLog => View::waiting(
            "O CS2 não está gravando o console",
            "Abra o jogo com -condebug nas opções de inicialização. A medição começa sozinha.",
            Tone::Warn,
        ),
        Status::Pending(Phase::WaitingForMap) => View::waiting(
            "Esperando o mapa de benchmark",
            "Cole o comando no console do CS2. Se o mapa abrir e nada mudar aqui, confira o -condebug.",
            Tone::Neutral,
        ),
        Status::Pending(Phase::LoadingMap) => {
            View::waiting("Carregando o mapa…", "", Tone::Neutral)
        }
        Status::Pending(Phase::InMap) => {
            View::waiting("Mapa aberto", "Esperando o teste começar.", Tone::Neutral)
        }
        Status::Pending(Phase::Measuring) if left_game => View::waiting(
            "Medindo, mas você saiu do jogo",
            "Fora do CS2 o FPS cai. O resultado não vai ser confiável.",
            Tone::Warn,
        ),
        Status::Pending(Phase::Measuring) => {
            View::waiting("Medindo…", "Fique no jogo até o fim.", Tone::Neutral)
        }
        Status::Incomplete => View::finished(
            "Teste incompleto",
            "A medição durou menos de 90 segundos. Rode o mapa até o fim.",
            Tone::Warn,
        ),
        Status::Done(report) => {
            let (status, detail, tone) = if left_game {
                (
                    "Resultado pouco confiável",
                    "Você saiu do jogo durante o teste, o que derruba o FPS. Meça de novo.",
                    Tone::Warn,
                )
            } else if !report.map_confirmed {
                (
                    "Resultado sem mapa confirmado",
                    "O log não mostra qual mapa gerou estes números.",
                    Tone::Warn,
                )
            } else {
                (
                    "Teste concluído",
                    "Compare só com outros testes neste mesmo mapa.",
                    Tone::Good,
                )
            };
            View {
                result: Some(report),
                ..View::finished(status, detail, tone)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPORT: Report = Report {
        avg_fps: 517.34,
        p1_fps: 183.5,
        map_confirmed: true,
    };

    #[test]
    fn only_a_clean_run_is_presented_as_good() {
        let clean = describe(Status::Done(REPORT), false);
        assert_eq!((clean.tone, clean.running), (Tone::Good, false));
        assert_eq!(clean.result, Some(REPORT));

        assert_eq!(describe(Status::Done(REPORT), true).tone, Tone::Warn);
        let unknown_map = Report {
            map_confirmed: false,
            ..REPORT
        };
        assert_eq!(describe(Status::Done(unknown_map), false).tone, Tone::Warn);
    }

    #[test]
    fn keeps_waiting_until_there_is_a_report() {
        for status in [
            Status::NoLog,
            Status::Pending(Phase::WaitingForMap),
            Status::Pending(Phase::LoadingMap),
            Status::Pending(Phase::InMap),
            Status::Pending(Phase::Measuring),
        ] {
            let view = describe(status, false);
            assert!(view.running && view.result.is_none(), "{status:?}");
        }
        assert!(!describe(Status::Incomplete, false).running);
    }

    #[test]
    fn formats_numbers_in_portuguese() {
        assert_eq!(number(517.34), "517,3");
        assert_eq!(number(60.0), "60,0");
    }
}
