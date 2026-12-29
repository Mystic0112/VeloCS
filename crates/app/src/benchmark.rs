//! Benchmark com o jogo aberto pelo usuário: espera o CS2 escrever o resultado no
//! `console.log`. Só lê arquivos; não abre, fecha nem configura o jogo.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use csclient_steam::{
    benchmark::{
        self, AutoError, AutoInput, AutoPhase, AutoRun, BenchmarkCfg, LogWatcher, MAP_ID, MAP_NAME,
        Phase, Report, Status,
    },
    boosters::Preset,
    locate,
};
use csclient_store::Store;
use slint::{ComponentHandle, ModelRc, VecModel, Weak};
use tracing::{info, warn};
use windows::Win32::System::SystemInformation::GetSystemTime;

use crate::{
    fps, play,
    ui::{Benchmark, Fps2, FpsBenchPhase, FpsComparison, FpsHistoryItem, MainWindow, Tone},
    window,
};

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// Falhas seguidas toleradas: o arquivo pode ficar preso enquanto o CS2 o recria.
const MAX_READ_FAILURES: u32 = 5;
const CS2_EXE: &str = "cs2.exe";

const HISTORY_NS: &str = "fps-plus";
const HISTORY_KEY: &str = "benchmark-history";
const HISTORY_LIMIT: usize = 100;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct HistoryEntry {
    with_booster: bool,
    preset: Preset,
    date: String,
    average: f64,
    low: f64,
}

pub(crate) fn history(store: &Store) -> anyhow::Result<Vec<HistoryEntry>> {
    let mut history = store
        .kv_get::<Vec<_>>(HISTORY_NS, HISTORY_KEY)?
        .unwrap_or_default();
    history.truncate(HISTORY_LIMIT);
    Ok(history)
}

pub(crate) fn record(
    store: &Store,
    with_booster: bool,
    preset: Preset,
    report: Report,
) -> anyhow::Result<Vec<HistoryEntry>> {
    // SAFETY: GetSystemTime devolve a data UTC preenchida pelo Windows.
    let date = unsafe { GetSystemTime() };
    let date = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        date.wYear, date.wMonth, date.wDay, date.wHour, date.wMinute, date.wSecond,
    );
    let mut history = history(store)?;
    history.insert(
        0,
        HistoryEntry {
            with_booster,
            preset,
            date,
            average: report.avg_fps,
            low: report.p1_fps,
        },
    );
    history.truncate(HISTORY_LIMIT);
    store.kv_put(HISTORY_NS, HISTORY_KEY, &history)?;
    Ok(history)
}

fn gain(before: f64, after: f64) -> Option<i32> {
    if before <= 0.0 || after < 0.0 {
        return None;
    }
    let percent = ((after - before) / before * 100.0).round();
    (percent.is_finite() && percent >= f64::from(i32::MIN) && percent <= f64::from(i32::MAX))
        .then_some(percent as i32)
}

fn comparison(preset: Preset, history: &[HistoryEntry]) -> FpsComparison {
    let find = |with_booster| {
        history
            .iter()
            .find(|entry| entry.preset == preset && entry.with_booster == with_booster)
    };
    let (Some(before), Some(after)) = (find(false), find(true)) else {
        return FpsComparison::default();
    };
    let (Some(average_gain), Some(low_gain)) = (
        gain(before.average, after.average),
        gain(before.low, after.low),
    ) else {
        return FpsComparison::default();
    };
    FpsComparison {
        valid: true,
        before_average: number(before.average).into(),
        before_low: number(before.low).into(),
        after_average: number(after.average).into(),
        after_low: number(after.low).into(),
        average_gain: average_gain.to_string().into(),
        low_gain: low_gain.to_string().into(),
        worse: after.average < before.average,
    }
}

pub(crate) fn show_history(model: &Fps2, preset: Preset, history: &[HistoryEntry]) {
    let (average, low) = history
        .first()
        .map(|entry| (number(entry.average), number(entry.low)))
        .unwrap_or_default();
    model.set_last_average(average.into());
    model.set_last_low(low.into());
    model.set_comparison(comparison(preset, history));
    model.set_history(ModelRc::new(VecModel::from(
        history
            .iter()
            .map(|entry| FpsHistoryItem {
                with_booster: entry.with_booster,
                preset: fps::preset_to_ui(entry.preset),
                date: entry.date.as_str().into(),
                average: entry.average as f32,
                low: entry.low as f32,
            })
            .collect::<Vec<_>>(),
    )));
}

pub(crate) fn automatic(
    ui: &Weak<MainWindow>,
    extra_args: Vec<String>,
    cancel: &AtomicBool,
) -> anyhow::Result<(Report, Option<String>)> {
    let started = Instant::now();
    cancelled(cancel)?;
    ensure!(
        !play::cs2_is_open()?,
        "Feche o CS2 antes de iniciar o benchmark."
    );
    let steam = locate::steam_base_dir().context("Steam não encontrada")?;
    let install = locate::cs2_install_dir(&steam).context("CS2 não encontrado")?;
    if !benchmark::is_map_installed(&steam) {
        return Err(AutoError::MapMissing.into());
    }

    let mut log = LogWatcher::open_auto(benchmark::console_log_path(&install))
        .context("Não foi possível abrir o console do CS2")?;
    let cfg =
        BenchmarkCfg::create(&install).context("Não foi possível criar velocs_benchmark.cfg")?;
    let measured = (|| {
        cancelled(cancel)?;
        ensure!(
            !play::cs2_is_open()?,
            "Feche o CS2 antes de iniciar o benchmark."
        );
        let args: Vec<_> = benchmark::AUTO_ARGS
            .iter()
            .map(|arg| (*arg).to_owned())
            .chain(extra_args)
            .collect();
        let mut launcher = play::launch_command(Some(&steam), &args)?
            .spawn()
            .context("Não foi possível abrir o CS2 para o benchmark")?;
        let mut state = AutoRun::default();
        let mut read_failures = 0;
        loop {
            cancelled(cancel)?;
            let cs2_open = play::cs2_is_open()?;
            if let Some(exit) = launcher.try_wait()? {
                ensure!(
                    exit.success() || cs2_open,
                    "A Steam recusou o lançamento do CS2 ({exit})."
                );
            }
            let log = match log.poll_auto() {
                Ok(log) => {
                    read_failures = 0;
                    log
                }
                Err(_) if read_failures < MAX_READ_FAILURES => {
                    read_failures += 1;
                    benchmark::AutoLog::default()
                }
                Err(e) => return Err(e).context("Não foi possível ler o console do CS2"),
            };
            let elapsed = started.elapsed();
            state.step(AutoInput {
                elapsed,
                cs2_open,
                map_installed: true,
                cancelled: cancel.load(Ordering::Acquire),
                log,
            });
            if let Some(result) = state.result {
                return Ok(result?);
            }
            let phase = match state.phase() {
                AutoPhase::Opening => FpsBenchPhase::Opening,
                AutoPhase::LoadingMap => FpsBenchPhase::LoadingMap,
                AutoPhase::WaitingForStart => FpsBenchPhase::WaitingForStart,
                AutoPhase::Measuring => FpsBenchPhase::Measuring,
                AutoPhase::Completed => FpsBenchPhase::Completed,
            };
            let progress = state.progress(elapsed);
            if ui
                .upgrade_in_event_loop(move |ui| {
                    let model = ui.global::<Fps2>();
                    model.set_bench_phase(phase);
                    model.set_bench_progress(progress);
                    model.set_cs2_open(cs2_open);
                })
                .is_err()
            {
                return Err(AutoError::Cancelled.into());
            }
            thread::sleep(Duration::from_millis(250));
        }
    })();
    let cleanup = cfg
        .remove()
        .context("Não foi possível remover velocs_benchmark.cfg");
    match (measured, cleanup) {
        (Ok(report), cleanup) => Ok((report, cleanup.err().map(|error| format!("{error:#}")))),
        (Err(error), Ok(())) => Err(error),
        (Err(error), Err(cleanup)) => Err(anyhow::anyhow!("{error:#}\n{cleanup:#}")),
    }
}

fn cancelled(cancel: &AtomicBool) -> anyhow::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(AutoError::Cancelled.into());
    }
    Ok(())
}

#[cfg(test)]
mod automatic_tests {
    use super::*;

    #[test]
    fn gain_rounds_and_comparison_requires_a_complete_pair() {
        assert_eq!(gain(100.0, 100.0), Some(0));
        assert_eq!(gain(0.0, 100.0), None);
        assert_eq!(gain(100.0, 0.0), Some(-100));
        assert_eq!(gain(200.0, 201.0), Some(1));
        assert_eq!(gain(200.0, 199.0), Some(-1));
        let before = HistoryEntry {
            with_booster: false,
            preset: Preset::Performance,
            date: String::new(),
            average: 100.0,
            low: 60.0,
        };
        let after = HistoryEntry {
            with_booster: true,
            average: 99.9,
            low: 66.0,
            ..before.clone()
        };
        assert!(!comparison(Preset::Performance, std::slice::from_ref(&before)).valid);
        let pair = [after, before];
        assert!(!comparison(Preset::Competitive, &pair).valid);
        let compared = comparison(Preset::Performance, &pair);
        assert!(compared.valid);
        assert!(compared.worse);
        assert_eq!(compared.average_gain.as_str(), "0");
        assert_eq!(compared.low_gain.as_str(), "10");
    }

    #[test]
    fn record_caps_history_at_one_hundred() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("store.sqlite")).unwrap();
        let report = Report {
            avg_fps: 100.0,
            p1_fps: 50.0,
            map_confirmed: true,
        };
        for index in 0..=HISTORY_LIMIT {
            record(&store, index % 2 == 0, Preset::Balanced, report).unwrap();
        }
        let saved = history(&store).unwrap();
        assert_eq!(saved.len(), HISTORY_LIMIT);
        assert!(saved[0].with_booster);
        assert!(!saved[HISTORY_LIMIT - 1].with_booster);
        assert!(saved.iter().all(|entry| entry.date.ends_with('Z')));
    }
}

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
