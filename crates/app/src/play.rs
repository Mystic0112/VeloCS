use std::{
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use csclient_native::helper::{HelperClient, VibranceStart};
use csclient_steam::{
    locate::{CS2_APP_ID, STEAM_REGISTRY_KEY, active_process, steam_base_dir},
    play::{self, Action, Input, Machine, Outcome, POLL_INTERVAL, Reading, State, View},
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, Weak};
use tokio::{runtime::Handle, sync::mpsc, time};
use tracing::warn;
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_NO_MORE_FILES, HWND},
        System::Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
        UI::{
            Shell::ShellExecuteW,
            WindowsAndMessaging::{IsIconic, SW_SHOWNORMAL},
        },
    },
    core::{PCWSTR, PWSTR, w},
};
use windows_registry::CURRENT_USER;

use crate::{
    boosters::Access,
    ui::{GameMode, MainWindow, Play, PlayState, Settings},
};

enum Event {
    Input(Input),
    Finished {
        id: u64,
        action: Action,
        outcome: Outcome,
    },
}

struct Work {
    id: u64,
    action: Action,
    base: Option<PathBuf>,
    gamersclub: bool,
}

pub fn connect(ui: &MainWindow, runtime: &Handle, boosters: Access, apply: crate::apply::Control) {
    let (events, rx) = mpsc::unbounded_channel();
    let start = events.clone();
    let weak = ui.as_weak();
    ui.global::<Play>().on_start(move || {
        if let Some(ui) = weak.upgrade() {
            let gamersclub = ui.global::<Settings>().get_mode() == GameMode::Gamersclub;
            let _ = start.send(Event::Input(Input::Start { gamersclub }));
        }
    });
    let cancel = events.clone();
    ui.global::<Play>().on_cancel(move || {
        let _ = cancel.send(Event::Input(Input::Cancel));
    });

    let (work, commands) = mpsc::unbounded_channel();
    runtime.spawn(run(ui.as_weak(), rx, work));
    runtime.spawn(execute(ui.as_weak(), commands, events, boosters, apply));
}

async fn run(
    ui: Weak<MainWindow>,
    mut events: mpsc::UnboundedReceiver<Event>,
    work: mpsc::UnboundedSender<Work>,
) {
    let clock = Instant::now();
    let mut poll = time::interval(POLL_INTERVAL);
    poll.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut tick = time::interval(Duration::from_millis(100));
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut machine = Machine::default();
    let mut base = None;
    let mut id = 0;
    let mut displayed = None;
    let mut gamersclub = false;
    loop {
        let input = tokio::select! {
            _ = poll.tick() => match tokio::task::spawn_blocking(read_steam).await {
                Ok((reading, path)) => {
                    base = path;
                    Input::Poll(reading)
                }
                Err(error) => {
                    warn!(%error, "falha ao consultar a Steam");
                    continue;
                }
            },
            _ = tick.tick() => Input::Tick,
            event = events.recv() => match event {
                Some(Event::Input(input)) => input,
                Some(Event::Finished { id: completed, action, outcome }) if completed == id => {
                    Input::Finished { action, outcome }
                }
                Some(Event::Finished { .. }) => continue,
                None => return,
            },
        };
        let now = clock.elapsed();
        let action;
        (machine, action) = play::step(machine, input, now);
        if let Input::Start { gamersclub: mode } = input
            && matches!(action, Some(Action::Prepare | Action::OpenSteam { .. }))
        {
            gamersclub = mode;
        }
        let view = machine.view(now);
        if displayed.as_ref() != Some(&view) {
            if ui
                .upgrade_in_event_loop(move |ui| show_view(&ui, view))
                .is_err()
            {
                return;
            }
            displayed = Some(view);
        }
        if let Some(action) = action {
            id += 1;
            if work
                .send(Work {
                    id,
                    action,
                    base: base.clone(),
                    gamersclub,
                })
                .is_err()
            {
                return;
            }
        }
    }
}

fn show_view(ui: &MainWindow, view: View) {
    let play = ui.global::<Play>();
    play.set_state(ui_state(view.state));
    play.set_label(view.label.into());
    play.set_enabled(view.enabled);
    play.set_remaining(view.remaining as i32);
    play.set_error(view.error.into());
}

fn ui_state(state: State) -> PlayState {
    match state {
        State::Updating => PlayState::Updating,
        State::SignIn => PlayState::SignIn,
        State::Install => PlayState::Install,
        State::Update => PlayState::Update,
        State::Running => PlayState::Running,
        State::WaitingSteam => PlayState::WaitingSteam,
        State::GamersClub => PlayState::Gamersclub,
        State::Preparing => PlayState::Preparing,
        State::Launching => PlayState::Launching,
        State::Ready => PlayState::Ready,
    }
}

fn read_steam() -> (Reading, Option<PathBuf>) {
    let base = steam_base_dir().ok();
    let mut reading = Reading::default();
    if let Ok(active) = active_process() {
        reading.steam_open = steam_pid_is_live(active.pid);
        reading.signed_in = reading.steam_open && active.active_user != 0;
    }
    play::read_apps(
        &mut reading,
        CURRENT_USER,
        STEAM_REGISTRY_KEY,
        base.as_deref(),
    );
    (reading, base)
}

fn steam_pid_is_live(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut buffer = [0u16; 1024];
    let mut len = buffer.len() as u32;
    // SAFETY: o buffer tem `len` unidades e o handle é fechado após a consulta.
    let result = unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result
    };
    result.is_ok()
        && String::from_utf16_lossy(&buffer[..len as usize])
            .rsplit('\\')
            .next()
            .is_some_and(|name| name.eq_ignore_ascii_case("steam.exe"))
}

async fn execute(
    ui: Weak<MainWindow>,
    mut commands: mpsc::UnboundedReceiver<Work>,
    events: mpsc::UnboundedSender<Event>,
    boosters: Access,
    apply: crate::apply::Control,
) {
    let mut hooks = Hooks::default();
    let mut profile = crate::apply::Launch::default();
    while let Some(Work {
        id,
        action,
        base,
        gamersclub,
    }) = commands.recv().await
    {
        let result = match action {
            Action::Prepare => {
                profile = apply.prepare(base.clone(), gamersclub).await;
                hooks.apply_saturation(&ui).await;
                Ok(())
            }
            Action::Detected => {
                hooks.minimize(&ui).await;
                hooks.apply_saturation(&ui).await;
                Ok(())
            }
            Action::Stopped | Action::Reset => {
                apply.reset();
                profile = crate::apply::Launch::default();
                hooks.restore(&ui).await;
                Ok(())
            }
            Action::OpenSteam { silent } => {
                steam_command(base.as_deref(), if silent { &["-silent"] } else { &[] })
                    .and_then(|mut command| command.spawn().map(drop).context("abrir Steam"))
            }
            Action::Launch | Action::LaunchUrl => {
                let child = with_launch_gate(&boosters, |args| {
                    let use_url = action == Action::LaunchUrl && args.is_empty() && !profile.exec;
                    let args = profile_args(args, &profile);
                    if use_url && args.is_empty() {
                        open_url(w!("steam://launch/730"))?;
                        return Ok(None);
                    }
                    launch_command(base.as_deref(), &args)?
                        .spawn()
                        .map(Some)
                        .context("executar -applaunch")
                });
                match child {
                    Ok(Some(child)) => wait_for_launch(child).await,
                    Ok(None) => Ok(()),
                    Err(error) => Err(error),
                }
            }
            Action::Install => open_url(w!("steam://install/730")),
            Action::Downloads => open_url(w!("steam://nav/downloads")),
        };
        if let Err(error) = &result {
            warn!(?action, %error, "falha ao executar ação da Steam");
        }
        if events
            .send(Event::Finished {
                id,
                action,
                outcome: launch_outcome(&result),
            })
            .is_err()
        {
            return;
        }
    }
}

fn profile_args(extra: &[String], profile: &crate::apply::Launch) -> Vec<String> {
    let mut fps_args = extra.iter();
    let mut args = Vec::new();
    let profile_threads = profile
        .args
        .iter()
        .any(|arg| arg.eq_ignore_ascii_case("-threads"));
    while let Some(arg) = fps_args.next() {
        if profile_threads && arg.eq_ignore_ascii_case("-threads") {
            // O FPS+ gera o par "-threads", valor.
            fps_args.next();
        } else {
            args.push(arg.clone());
        }
    }
    args.extend_from_slice(&profile.args);
    if profile.reflex {
        args.retain(|arg| !arg.eq_ignore_ascii_case("-noreflex"));
    }
    if profile.exec {
        args.extend(["+exec".into(), "velocs".into()]);
    }
    args
}

fn steam_command(base: Option<&Path>, args: &[&str]) -> Result<Command> {
    let path = base
        .context("pasta da Steam não encontrada")?
        .join("steam.exe");
    let mut command = Command::new(path);
    command.args(args);
    Ok(command)
}

pub(crate) fn launch_command(base: Option<&Path>, extra_args: &[String]) -> Result<Command> {
    let app_id = CS2_APP_ID.to_string();
    let mut command = steam_command(base, &["-applaunch", &app_id])?;
    command.args(extra_args);
    Ok(command)
}

async fn wait_for_launch(mut child: Child) -> Result<()> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "a Steam retornou {status}");
            return Ok(());
        }
        if started.elapsed() >= POLL_INTERVAL {
            return Ok(());
        }
        time::sleep(Duration::from_millis(100)).await;
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{}", play::FPS_BUSY)]
struct FpsBusy;

fn with_launch_gate<T>(boosters: &Access, start: impl FnOnce(&[String]) -> Result<T>) -> Result<T> {
    let _guard = boosters.gate.try_lock().map_err(|_| FpsBusy)?;
    start(&boosters.launch_args())
}

fn launch_outcome(result: &Result<()>) -> Outcome {
    match result {
        Ok(()) => Outcome::Succeeded,
        Err(error) if error.is::<FpsBusy>() => Outcome::FpsBusy,
        Err(_) => Outcome::Failed,
    }
}

pub(crate) fn open_url(url: PCWSTR) -> Result<()> {
    // SAFETY: as URLs são literais UTF-16 terminados em NUL e os opcionais são nulos.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            url,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize <= 32 {
        bail!(
            "o Windows recusou o protocolo Steam ({})",
            result.0 as isize
        );
    }
    Ok(())
}

pub(crate) fn cs2_is_open() -> Result<bool> {
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: a captura é local e a estrutura tem o tamanho exigido pela API.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut next = Process32FirstW(snapshot, &mut entry);
        while next.is_ok() {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..end]).eq_ignore_ascii_case("cs2.exe") {
                CloseHandle(snapshot)?;
                return Ok(true);
            }
            next = Process32NextW(snapshot, &mut entry);
        }
        CloseHandle(snapshot)?;
        match next {
            Err(e) if e.code() == ERROR_NO_MORE_FILES.to_hresult() => Ok(false),
            other => Ok(other.map(|()| false)?),
        }
    }
}

#[derive(Default)]
struct Hooks {
    helper: Option<HelperClient>,
    saturation_checked: bool,
    minimized: bool,
}

impl Hooks {
    async fn apply_saturation(&mut self, ui: &Weak<MainWindow>) {
        if self.saturation_checked {
            return;
        }
        self.saturation_checked = true;
        let level = on_ui(ui, |ui| ui.global::<Settings>().get_saturation())
            .await
            .unwrap_or_default();
        if level <= 0 {
            return;
        }
        let helper = match HelperClient::connect().await {
            Ok(helper) => helper,
            Err(error) => {
                warn!(%error, "helper indisponível para aplicar a saturação");
                return;
            }
        };
        let fallback = match helper.vibrance_current().await {
            Ok(level) => Some(level),
            Err(error) => {
                warn!(%error, "não foi possível ler a saturação atual");
                None
            }
        };
        let start = VibranceStart {
            process_name: "cs2.exe".into(),
            vibrance_level: level as u32,
            fallback,
        };
        if let Err(error) = helper.vibrance_start(&start).await {
            warn!(%error, "falha ao aplicar a saturação");
        }
        self.helper = Some(helper);
    }

    async fn minimize(&mut self, ui: &Weak<MainWindow>) {
        self.minimized = on_ui(ui, |ui| {
            let window = ui.window();
            if ui.global::<Settings>().get_minimize_with_game() && !is_minimized(window) {
                window.set_minimized(true);
                true
            } else {
                false
            }
        })
        .await
        .unwrap_or_default();
    }

    async fn restore(&mut self, ui: &Weak<MainWindow>) {
        self.saturation_checked = false;
        if std::mem::take(&mut self.minimized) {
            let _ = on_ui(ui, |ui| ui.window().set_minimized(false)).await;
        }
        if let Some(helper) = self.helper.take()
            && let Err(error) = helper.vibrance_stop().await
        {
            warn!(%error, "falha ao restaurar a saturação");
        }
    }
}

fn is_minimized(window: &slint::Window) -> bool {
    let handle = window.window_handle();
    let Ok(RawWindowHandle::Win32(handle)) = handle.window_handle().map(|handle| handle.as_raw())
    else {
        return false;
    };
    // SAFETY: o handle é da janela viva emprestada por `window`.
    unsafe { IsIconic(HWND(handle.hwnd.get() as *mut _)).as_bool() }
}

async fn on_ui<T: Send + 'static>(
    ui: &Weak<MainWindow>,
    f: impl FnOnce(MainWindow) -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    ui.upgrade_in_event_loop(move |ui| {
        let _ = tx.send(f(ui));
    })
    .ok()?;
    rx.await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_fps_gate_reports_the_error_and_retries_after_releasing_the_gate() {
        use slint::platform::{
            Platform, WindowAdapter,
            software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        };
        use std::rc::Rc;

        struct Headless;
        impl Platform for Headless {
            fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
                Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
            }
        }
        slint::platform::set_platform(Box::new(Headless)).unwrap();
        let ui = MainWindow::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let boosters = Access::new(dir.path());
        let guard = boosters.gate.try_lock().unwrap();
        let result = with_launch_gate(&boosters, |_| panic!("lançamento com o FPS+ ocupado"));
        let outcome = launch_outcome(&result);
        assert_eq!(result.unwrap_err().to_string(), "O FPS+ está ocupado.");

        let now = Duration::ZERO;
        let (machine, _) = play::step(
            Machine::default(),
            Input::Poll(Reading {
                steam_open: true,
                signed_in: true,
                installed: true,
                ..Reading::default()
            }),
            now,
        );
        let (machine, _) = play::step(machine, Input::Start { gamersclub: false }, now);
        let (machine, action) = play::step(
            machine,
            Input::Finished {
                action: Action::Prepare,
                outcome: Outcome::Succeeded,
            },
            now,
        );
        assert_eq!(action, Some(Action::Launch));

        let (machine, action) = play::step(
            machine,
            Input::Finished {
                action: Action::Launch,
                outcome,
            },
            now,
        );
        assert_eq!(action, None);
        show_view(&ui, machine.view(now));
        assert_eq!(ui.global::<Play>().get_error(), "O FPS+ está ocupado.");
        assert_eq!(play::step(machine, Input::Tick, now).1, None);
        drop(guard);

        let (machine, action) = play::step(machine, Input::Tick, POLL_INTERVAL);
        assert_eq!(action, Some(Action::Launch));
        let result = with_launch_gate(&boosters, |args| {
            assert!(args.is_empty());
            assert!(boosters.gate.try_lock().is_err());
            Ok(())
        });
        let _guard_during_wait = boosters.gate.try_lock().unwrap();
        let (machine, _) = play::step(
            machine,
            Input::Finished {
                action: Action::Launch,
                outcome: launch_outcome(&result),
            },
            POLL_INTERVAL,
        );
        show_view(&ui, machine.view(POLL_INTERVAL));
        assert_eq!(ui.global::<Play>().get_error(), "");
    }

    #[test]
    fn passes_each_extra_argument_once_without_a_shell() {
        let base = Path::new(r"C:\Steam de teste");
        let args = ["-novid".into(), "+exemplo".into(), "com espaço".into()];
        let command = launch_command(Some(base), &args).unwrap();
        assert_eq!(command.get_program(), base.join("steam.exe").as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["-applaunch", "730", "-novid", "+exemplo", "com espaço"]
        );
    }

    #[test]
    fn profile_exec_is_last_and_reflex_filters_extra_arguments() {
        let profile = crate::apply::Launch {
            args: vec![
                "-NOREFLEX".into(),
                "-THREADS".into(),
                "6".into(),
                "+exec".into(),
                "outro".into(),
            ],
            reflex: true,
            exec: true,
        };
        assert_eq!(
            profile_args(
                &[
                    "-threads".into(),
                    "9".into(),
                    "-noreflex".into(),
                    "-novid".into()
                ],
                &profile
            ),
            [
                "-novid", "-THREADS", "6", "+exec", "outro", "+exec", "velocs"
            ]
        );
    }
}
