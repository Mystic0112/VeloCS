use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Duration,
};

use anyhow::{Result, anyhow, ensure};
use csclient_steam::{
    boosters::{Engine, Entry, Inputs, Journal, Operation, Preset, Status},
    locate,
    session::Session,
};
use csclient_store::{STORE_FILE, Store};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, ModelRc, Weak};
use windows::core::w;

use crate::{
    benchmark::{self, HistoryEntry},
    boosters::{self, Access, Worker},
    play,
    ui::{
        Fps, Fps2, FpsBenchPhase, FpsOperation, FpsOperationStatus, FpsPreset, FpsStatus, FpsView,
        MainWindow, Play, PlayState, StatusItem, Tone,
    },
};

const NS: &str = "fps-plus";

#[derive(Clone, Copy)]
enum Request {
    Refresh,
    Preset(Preset),
    Apply,
    Remove,
    Benchmark(bool),
    Workshop,
    FinishSetup,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct Setup {
    preset: Preset,
    done: bool,
}

pub(crate) fn connect(ui: &MainWindow, access: Access) -> Result<Worker> {
    let (send, receive) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = Arc::new(AtomicBool::new(false));
    let model = ui.global::<Fps2>();
    model.set_busy(true);

    let dispatch = dispatcher(ui.as_weak(), send.clone());
    let apply = dispatch.clone();
    model.on_apply(move || apply(Request::Apply));
    let remove = dispatch.clone();
    model.on_remove(move || remove(Request::Remove));
    let preset = dispatch.clone();
    model.on_set_preset(move |value| preset(Request::Preset(preset_from_ui(value))));
    let finish = dispatch.clone();
    model.on_finish_setup(move || finish(Request::FinishSetup));
    model.on_open_workshop_map(move || dispatch(Request::Workshop));

    let refresh = send.clone();
    ui.global::<Fps>().on_refresh(move || {
        let _ = refresh.send(Request::Refresh);
    });
    let weak = ui.as_weak();
    let cancellation = cancel.clone();
    model.on_start_benchmark(move |with_booster| {
        let Some(ui) = weak.upgrade() else { return };
        let model = ui.global::<Fps2>();
        if model.get_busy() {
            return;
        }
        if matches!(
            ui.global::<Play>().get_state(),
            PlayState::Launching | PlayState::WaitingSteam
        ) {
            model.set_bench_error("Aguarde o lançamento do CS2 terminar.".into());
            return;
        }
        cancellation.store(false, Ordering::Release);
        model.set_busy(true);
        model.set_bench_error("".into());
        model.set_bench_detail("".into());
        model.set_bench_phase(FpsBenchPhase::Opening);
        model.set_bench_progress(0.0);
        let _ = send.send(Request::Benchmark(with_booster));
    });
    let cancellation = cancel.clone();
    model.on_cancel_benchmark(move || cancellation.store(true, Ordering::Release));

    let view = ui.as_weak();
    let stopped = stop.clone();
    let cancelled = cancel.clone();
    let handle = thread::Builder::new()
        .name("fps-plus".into())
        .spawn(move || {
            run(view, &access, &receive, &stopped, &cancelled);
        })?;
    Ok(Worker {
        stop,
        cancel,
        handle: Some(handle),
    })
}

fn dispatcher(weak: Weak<MainWindow>, sender: Sender<Request>) -> impl Fn(Request) + Clone {
    move |request| {
        let Some(ui) = weak.upgrade() else { return };
        let model = ui.global::<Fps2>();
        if !model.get_busy() {
            model.set_busy(true);
            let _ = sender.send(request);
        }
    }
}

fn run(
    ui: Weak<MainWindow>,
    access: &Access,
    receive: &Receiver<Request>,
    stop: &AtomicBool,
    cancel: &AtomicBool,
) {
    let store = Store::open(&access.data().join(STORE_FILE));
    let setup = store
        .as_ref()
        .map_err(|e| anyhow!("{e}"))
        .and_then(|store| Ok(store.kv_get::<Setup>(NS, "setup")?.unwrap_or_default()));
    let (mut setup, mut store_error) = match setup {
        Ok(setup) => (setup, None),
        Err(e) => (Setup::default(), Some(e.to_string())),
    };
    let mut needs_restart = false;
    let mut engine = access.engine();
    let recovered = match &mut engine {
        Ok(engine) => {
            let _guard = access.gate.blocking_lock();
            engine.recover().map_err(Into::into)
        }
        Err(_) => Ok(()),
    };
    show(
        &ui,
        setup,
        &engine,
        recovered,
        store_error.as_deref(),
        needs_restart,
        true,
    );
    if let Ok(store) = &store {
        match benchmark::history(store) {
            Ok(history) => show_history(&ui, setup.preset, history),
            Err(error) => {
                let error = format!("Não foi possível ler o histórico do benchmark. {error}");
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    ui.global::<Fps2>().set_bench_error(error.into())
                });
            }
        }
    }
    while !stop.load(Ordering::Acquire) {
        let request = match receive.recv_timeout(Duration::from_millis(500)) {
            Ok(request) => request,
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                if let Ok(open) = play::cs2_is_open() {
                    needs_restart &= open;
                    let _ = ui.upgrade_in_event_loop(move |ui| {
                        let model = ui.global::<Fps2>();
                        model.set_cs2_open(open);
                        if !open {
                            model.set_needs_restart(false);
                        }
                        legacy(&ui);
                    });
                }
                continue;
            }
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        let mut result = Ok(());
        match request {
            Request::Apply | Request::Remove => {
                let _guard = access.gate.blocking_lock();
                engine = access.engine();
                if let Ok(engine) = &mut engine {
                    let before = restart_status(engine.journal());
                    result =
                        apply_or_remove(engine, setup.preset, matches!(request, Request::Apply));
                    let after = restart_status(engine.journal());
                    if before.iter().zip(after).any(|(before, after)| {
                        *before != after && matches!(after, Some(Status::Applied | Status::Undone))
                    }) {
                        needs_restart |= play::cs2_is_open().unwrap_or(true);
                    }
                }
            }
            Request::Preset(_) | Request::FinishSetup => {
                let new = match request {
                    Request::Preset(preset) => Setup { preset, ..setup },
                    _ => Setup {
                        done: true,
                        ..setup
                    },
                };
                result = store.as_ref().map_err(|e| anyhow!("{e}")).and_then(|s| {
                    s.kv_put(NS, "setup", &new)?;
                    Ok(())
                });
                if result.is_ok() {
                    setup = new;
                    store_error = None;
                    if let Ok(store) = &store {
                        match benchmark::history(store) {
                            Ok(history) => show_history(&ui, setup.preset, history),
                            Err(error) => result = Err(error),
                        }
                    }
                }
            }
            Request::Workshop => {
                result = play::open_url(w!("steam://url/CommunityFilePage/3240880604"));
            }
            Request::Refresh => {
                engine = access.engine();
            }
            Request::Benchmark(with_booster) => {
                let _benchmark = access.benchmark_gate.blocking_lock();
                let _guard = access.gate.blocking_lock();
                let measured = store
                    .as_ref()
                    .map_err(|e| anyhow!("{e}"))
                    .and_then(|store| {
                        ensure!(
                            !Session::journal_exists(access.data())?,
                            "Aguarde a restauração do PRO Config antes de iniciar o benchmark."
                        );
                        let engine = access.engine()?;
                        let args = benchmark_args(engine.journal(), with_booster, setup.preset)?;
                        engine.verify_applied()?;
                        let (report, cleanup_error) = benchmark::automatic(&ui, args, cancel)?;
                        let history = benchmark::record(store, with_booster, setup.preset, report)?;
                        Ok((history, cleanup_error))
                    });
                let succeeded = measured.is_ok();
                let error = match measured {
                    Ok((history, cleanup_error)) => {
                        show_history(&ui, setup.preset, history);
                        cleanup_error.unwrap_or_default()
                    }
                    Err(error) => format!("{error:#}"),
                };
                let open = play::cs2_is_open().unwrap_or(true);
                let _ = ui.upgrade_in_event_loop(move |ui| {
                    let model = ui.global::<Fps2>();
                    model.set_bench_phase(FpsBenchPhase::Completed);
                    model.set_bench_progress(if succeeded { 1.0 } else { 0.0 });
                    model.set_bench_error(error.into());
                    model.set_bench_detail(
                        if open {
                            "Feche o CS2 para continuar."
                        } else {
                            ""
                        }
                        .into(),
                    );
                });
            }
        }
        show(
            &ui,
            setup,
            &engine,
            result,
            store_error.as_deref(),
            needs_restart,
            !matches!(request, Request::Refresh),
        );
    }
}

fn restart_status(journal: &Journal) -> [Option<Status>; 3] {
    [
        Operation::GpuPreference,
        Operation::DpiAwareness,
        Operation::LaunchArgs,
    ]
    .map(|op| journal.entry(op).map(|entry| entry.status))
}

fn apply_or_remove(engine: &mut Engine, preset: Preset, apply: bool) -> Result<()> {
    let cs2_open = || play::cs2_is_open().map_err(std::io::Error::other);
    if !apply {
        return Ok(engine.remove(&cs2_open)?);
    }
    let steam = locate::steam_base_dir().ok();
    let exe = steam
        .as_deref()
        .and_then(|base| locate::cs2_install_dir(base).ok())
        .map(|install| install.join("game/bin/win64/cs2.exe"))
        .filter(|exe| exe.is_file())
        .and_then(|exe| exe.to_str().map(|path| path.replace('/', "\\")));
    let video = steam.as_deref().and_then(|base| {
        let account = locate::active_process().ok()?.active_user;
        (account != 0).then(|| locate::user_cs2_local_cfg_dir(base, account).join("cs2_video.txt"))
    });
    engine.apply(&Inputs {
        exe: exe.as_deref(),
        video: video.as_deref(),
        cs2_open: &cs2_open,
        physical_cores: boosters::physical_cores(),
        preset,
    })?;
    Ok(())
}

fn benchmark_args(journal: &Journal, with_booster: bool, preset: Preset) -> Result<Vec<String>> {
    let entries = Operation::ALL.map(|op| journal.entry(op));
    let active = entries.iter().flatten().any(|entry| entry.holds_change());
    if with_booster {
        ensure!(
            entries
                .iter()
                .flatten()
                .any(|entry| entry.status == Status::Applied)
                && !entries.iter().flatten().any(|entry| matches!(
                    entry.status,
                    Status::Failed | Status::Pending
                ) || entry.holds_change()
                    && entry.status != Status::Applied),
            "Aplique os boosters antes do benchmark com booster."
        );
        ensure!(
            journal.applied_preset() == Some(preset),
            "Aplique o preset selecionado antes de medir."
        );
        Ok(journal.launch_args())
    } else {
        ensure!(
            !active,
            "Remova os boosters antes do benchmark sem booster."
        );
        Ok(Vec::new())
    }
}

#[derive(Clone)]
struct OperationView {
    name: &'static str,
    detail: &'static str,
    status: Option<Status>,
    active: bool,
    reason: String,
}

fn operations(engine: &Result<Engine>) -> [OperationView; 4] {
    Operation::ALL.map(|op| {
        let (name, detail) = match op {
            Operation::GpuPreference => {
                ("Preferência de GPU", "GPU de alto desempenho para o CS2.")
            }
            Operation::DpiAwareness => (
                "Compatibilidade de DPI",
                "Configuração de DPI do executável do CS2.",
            ),
            Operation::VideoConfig => (
                "Vídeo do CS2",
                "Chaves de vídeo existentes na conta ativa da Steam.",
            ),
            Operation::LaunchArgs => (
                "Threads do CS2",
                "Argumento usado no lançamento pelo VeloCS.",
            ),
        };
        let entry = engine
            .as_ref()
            .ok()
            .and_then(|engine| engine.journal().entry(op));
        OperationView {
            name,
            detail,
            status: entry.map(|entry| entry.status),
            active: entry.is_some_and(Entry::holds_change),
            reason: entry.map_or_else(String::new, |entry| entry.reason.clone()),
        }
    })
}

fn group_status(group: &[OperationView], error: bool) -> FpsStatus {
    if error || group.iter().any(|op| op.status == Some(Status::Failed)) {
        FpsStatus::Error
    } else if group.iter().all(|op| op.status == Some(Status::Applied)) {
        FpsStatus::On
    } else if group.iter().any(|op| op.active) {
        FpsStatus::Partial
    } else {
        FpsStatus::Off
    }
}

fn show(
    ui: &Weak<MainWindow>,
    setup: Setup,
    engine: &Result<Engine>,
    result: Result<()>,
    store_error: Option<&str>,
    needs_restart: bool,
    release: bool,
) {
    let error = result
        .as_ref()
        .err()
        .or_else(|| engine.as_ref().err())
        .map(|error| format!("{error:#}"))
        .or_else(|| store_error.map(str::to_owned))
        .unwrap_or_default();
    let ops = operations(engine);
    let engine_error = engine.is_err()
        || result.is_err() && ops.iter().any(|op| op.status == Some(Status::Pending));
    let cs2_open = play::cs2_is_open().ok();
    let _ = ui.upgrade_in_event_loop(move |ui| {
        let model = ui.global::<Fps2>();
        model.set_preset(preset_to_ui(setup.preset));
        model.set_setup_done(setup.done);
        model.set_system_status(group_status(&ops[..2], engine_error));
        let cs2_group = if setup.preset == Preset::Balanced
            && !ops[2].active
            && matches!(ops[2].status, None | Some(Status::Skipped | Status::Undone))
        {
            &ops[3..]
        } else {
            &ops[2..]
        };
        model.set_cs2_status(group_status(cs2_group, engine_error));
        model.set_operations(ModelRc::new(slint::VecModel::from(
            ops.map(operation_to_ui).to_vec(),
        )));
        if let Some(open) = cs2_open {
            model.set_cs2_open(open);
            model.set_needs_restart(needs_restart && open);
        }
        model.set_error(error.into());
        if release {
            model.set_busy(false);
        }
        legacy(&ui);
    });
}

fn operation_to_ui(op: OperationView) -> FpsOperation {
    FpsOperation {
        name: op.name.into(),
        detail: op.detail.into(),
        status: match op.status {
            None => FpsOperationStatus::Idle,
            Some(Status::Pending) => FpsOperationStatus::Pending,
            Some(Status::Applied) => FpsOperationStatus::Applied,
            Some(Status::Skipped) => FpsOperationStatus::Skipped,
            Some(Status::Failed) => FpsOperationStatus::Failed,
            Some(Status::Undone) => FpsOperationStatus::Undone,
        },
        reason: op.reason.into(),
    }
}

fn legacy(ui: &MainWindow) {
    let fps = ui.global::<Fps>();
    let model = ui.global::<Fps2>();
    fps.set_busy(model.get_busy());
    let error = model.get_error();
    if !error.is_empty() {
        fps.set_error(error);
        fps.set_view(FpsView::Failed);
        return;
    }
    let item = |title: &str, status| {
        let (value, tone) = match status {
            FpsStatus::Off => ("Desligado", Tone::Neutral),
            FpsStatus::On => ("Ligado", Tone::Good),
            FpsStatus::Partial => ("Parcial", Tone::Warn),
            FpsStatus::Error => ("Erro", Tone::Bad),
        };
        StatusItem {
            title: title.into(),
            value: value.into(),
            detail: "".into(),
            tone,
        }
    };
    fps.set_items(ModelRc::new(slint::VecModel::from(vec![
        item("Sistema", model.get_system_status()),
        item("Counter-Strike 2", model.get_cs2_status()),
        StatusItem {
            title: "Apps em segundo plano".into(),
            value: model.get_background_apps_status(),
            detail: "".into(),
            tone: Tone::Neutral,
        },
    ])));
    fps.set_view(FpsView::Ready);
}

fn show_history(ui: &Weak<MainWindow>, preset: Preset, history: Vec<HistoryEntry>) {
    let _ = ui.upgrade_in_event_loop(move |ui| {
        benchmark::show_history(&ui.global::<Fps2>(), preset, &history);
    });
}

pub(crate) fn preset_to_ui(preset: Preset) -> FpsPreset {
    match preset {
        Preset::Balanced => FpsPreset::Balanced,
        Preset::Performance => FpsPreset::Performance,
        Preset::Competitive => FpsPreset::Competitive,
    }
}

fn preset_from_ui(preset: FpsPreset) -> Preset {
    match preset {
        FpsPreset::Balanced => Preset::Balanced,
        FpsPreset::Performance => Preset::Performance,
        FpsPreset::Competitive => Preset::Competitive,
    }
}
