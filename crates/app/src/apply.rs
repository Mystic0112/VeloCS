use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant, SystemTime},
};

use anyhow::{Context, Result, ensure};
use csclient_steam::{
    gamecfg, locate,
    session::{Config, Session},
    settings::Settings,
};
use csclient_store::{STORE_FILE, Store};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, Timer, TimerMode, Weak};
use tokio::{runtime::Handle, sync::oneshot};
use windows::Win32::{
    Foundation::{CloseHandle, ERROR_NO_MORE_FILES},
    System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    },
};

use crate::{
    pro_config::{self, ApplyStore},
    ui::{Apply, ApplyState, MainWindow},
};

const POLL: Duration = Duration::from_millis(200);
const DEBOUNCE: Duration = Duration::from_millis(800);
const STABLE: Duration = Duration::from_secs(2);
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Clone)]
pub struct Control(Sender<Request>);

#[derive(Default)]
pub struct Launch {
    pub args: Vec<String>,
    pub reflex: bool,
    pub exec: bool,
}

enum Request {
    Prepare(Option<PathBuf>, bool, oneshot::Sender<Launch>),
    Reset,
    Key(Option<String>),
    Keep(bool),
    Confirm,
    Dismiss,
    Shutdown,
}

impl Control {
    pub async fn prepare(&self, base: Option<PathBuf>, gamersclub: bool) -> Launch {
        let (tx, rx) = oneshot::channel();
        let _ = self.0.send(Request::Prepare(base, gamersclub, tx));
        rx.await.unwrap_or_default()
    }

    pub fn reset(&self) {
        let _ = self.0.send(Request::Reset);
    }

    pub fn shutdown(&self) {
        let _ = self.0.send(Request::Shutdown);
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Preferences {
    reload_key: Option<String>,
    keep_game_changes: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            reload_key: Some("f8".into()),
            keep_game_changes: true,
        }
    }
}

#[derive(Clone, PartialEq)]
struct View {
    state: ApplyState,
    message: String,
    video_pending: bool,
}

pub fn connect(
    ui: &MainWindow,
    runtime: &Handle,
    data: &Path,
    profiles: &Rc<pro_config::Session>,
) -> (Control, Timer) {
    let (tx, rx) = mpsc::channel();
    let apply = ui.global::<Apply>();
    let send = tx.clone();
    apply.on_set_reload_key(move |raw| set_key(&send, &raw));
    let send = tx.clone();
    apply.on_clear_reload_key(move || {
        let _ = send.send(Request::Key(None));
    });
    let send = tx.clone();
    apply.on_set_keep_game_changes(move |keep| {
        let _ = send.send(Request::Keep(keep));
    });
    let send = tx.clone();
    apply.on_confirm_command(move || {
        let _ = send.send(Request::Confirm);
    });
    let send = tx.clone();
    apply.on_dismiss(move || {
        let _ = send.send(Request::Dismiss);
    });
    let weak = ui.as_weak();
    apply.on_copy_command(move || {
        if let Err(error) =
            clipboard_win::set_clipboard(clipboard_win::formats::Unicode, "velocs_reload")
            && let Some(ui) = weak.upgrade()
        {
            ui.global::<Apply>()
                .set_message(format!("Falha ao copiar o comando: {error:?}").into());
        }
    });

    let changed = Arc::new(AtomicBool::new(false));
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, POLL, {
        let changed = changed.clone();
        let profiles = profiles.clone();
        let ui = ui.as_weak();
        move || {
            if changed.swap(false, Ordering::AcqRel)
                && let Some(ui) = ui.upgrade()
            {
                profiles.present_capture(&ui);
            }
        }
    });
    let worker = Worker::new(
        ui.as_weak(),
        data.to_owned(),
        profiles.apply_store(),
        changed,
    );
    runtime.spawn_blocking(move || worker.run(&rx));
    (Control(tx), timer)
}

fn set_key(send: &Sender<Request>, raw: &str) -> bool {
    gamecfg::key(raw).is_some_and(|key| send.send(Request::Key(Some(key))).is_ok())
}

type Fingerprints = Vec<Option<(u64, SystemTime)>>;

struct Settling {
    start: Instant,
    since: Instant,
    files: Option<Fingerprints>,
}

struct Worker {
    ui: Weak<MainWindow>,
    data: PathBuf,
    profiles: Arc<Mutex<Option<ApplyStore>>>,
    changed: Arc<AtomicBool>,
    preferences: Preferences,
    journal: Option<Session>,
    blocked: bool,
    awaiting_game: bool,
    revision: u64,
    settling: Option<Settling>,
    pending: Option<(Config, Instant)>,
    processed: Option<Config>,
    reload_ready: bool,
    video_pending: bool,
    running: bool,
    failure: bool,
    message: String,
    displayed: Option<View>,
}

impl Worker {
    fn new(
        ui: Weak<MainWindow>,
        data: PathBuf,
        profiles: Arc<Mutex<Option<ApplyStore>>>,
        changed: Arc<AtomicBool>,
    ) -> Self {
        Self {
            ui,
            data,
            profiles,
            changed,
            preferences: Preferences::default(),
            journal: None,
            blocked: false,
            awaiting_game: false,
            revision: 0,
            settling: None,
            pending: None,
            processed: None,
            reload_ready: false,
            video_pending: false,
            running: false,
            failure: false,
            message: String::new(),
            displayed: None,
        }
    }

    fn run(mut self, requests: &Receiver<Request>) {
        let prefs = Store::open(&self.data.join(STORE_FILE));
        match &prefs {
            Ok(store) => match store.kv_get::<Preferences>("prefs", "pro-config-apply") {
                Ok(Some(mut prefs)) => {
                    prefs.reload_key = prefs.reload_key.as_deref().and_then(gamecfg::key);
                    self.preferences = prefs;
                }
                Ok(None) => {}
                Err(error) => self.failed(error),
            },
            Err(error) => self.failed(error),
        }
        self.publish_preferences();
        self.recover();
        self.poll();
        self.publish();
        loop {
            match requests.recv_timeout(POLL) {
                Ok(Request::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Request::Prepare(base, gamersclub, reply)) => {
                    let launch = match self.prepare(base.as_deref(), gamersclub) {
                        Ok(launch) => launch,
                        Err(error) => {
                            self.failed(error);
                            if !self.awaiting_game && self.journal.is_none() && !self.blocked {
                                let warning = self.message.clone();
                                self.recover();
                                if let Err(error) = self.rollback() {
                                    self.failed(format!(
                                        "{warning} Restauração pendente: {error:#}"
                                    ));
                                } else {
                                    self.message = warning;
                                }
                            }
                            Launch::default()
                        }
                    };
                    let _ = reply.send(launch);
                }
                Ok(Request::Reset) => {
                    self.awaiting_game = false;
                }
                Ok(Request::Key(key)) => {
                    self.preferences.reload_key = key;
                    self.save_preferences(prefs.as_ref().ok());
                }
                Ok(Request::Keep(keep)) => {
                    self.preferences.keep_game_changes = keep;
                    self.save_preferences(prefs.as_ref().ok());
                }
                Ok(Request::Confirm) => {
                    if let Some(journal) = &mut self.journal {
                        match journal.confirm_key(&self.data) {
                            Ok(()) => self.reload_ready = false,
                            Err(error) => self.failed(error),
                        }
                    }
                }
                Ok(Request::Dismiss) => {
                    self.failure = false;
                    self.message.clear();
                    if self.journal.as_ref().is_none_or(|journal| {
                        journal.confirmed_key() == journal.current().reload.as_deref()
                    }) {
                        self.reload_ready = false;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.poll();
            self.publish();
        }
    }

    fn recover(&mut self) {
        match Session::load(&self.data) {
            Ok(Some(journal)) => {
                self.message = journal.warnings().join(" ");
                self.reload_ready = journal.initial() != journal.current();
                self.journal = Some(journal);
            }
            Ok(None) => {}
            Err(error) => {
                self.blocked = true;
                self.failed(error);
            }
        }
    }

    fn prepare(&mut self, base: Option<&Path>, gamersclub: bool) -> Result<Launch> {
        ensure!(
            !self.blocked,
            "O diário de PRO Config precisa ser recuperado."
        );
        ensure!(
            self.journal.is_none(),
            "O PRO Config anterior ainda está em restauração."
        );
        let (config, revision) = {
            let store = self.profiles.lock().unwrap();
            let Some(store) = store.as_ref() else {
                return Ok(Launch::default());
            };
            let Some(config) =
                pro_config::config(store.data(), self.preferences.reload_key.clone())
            else {
                return Ok(Launch::default());
            };
            (config, store.revision())
        };
        ensure!(!cs2_running()?, "O CS2 já está aberto.");
        let base = base.context("Pasta da Steam indisponível.")?;
        let account = locate::active_process()?.active_user;
        ensure!(account != 0, "Conta ativa da Steam indisponível.");
        let user = locate::user_cs2_local_cfg_dir(base, account);
        let game = locate::cs2_cfg_dir(&locate::cs2_install_dir(base)?);
        let journal = Session::prepare(&self.data, user, game, config.clone(), gamersclub)?;
        let launch = Launch {
            args: gamecfg::launch_args(&config.settings),
            reflex: config
                .settings
                .video
                .r_low_latency
                .is_some_and(|latency| latency != 0),
            exec: !gamersclub,
        };
        self.message = journal.warnings().join(" ");
        if !self.message.is_empty() {
            tracing::warn!("{}", self.message);
        }
        self.journal = Some(journal);
        self.revision = revision;
        self.awaiting_game = true;
        self.failure = false;
        self.reload_ready = false;
        Ok(launch)
    }

    fn poll(&mut self) {
        let result = self.check();
        if let Err(error) = result {
            self.failed(error);
        }
    }

    fn check(&mut self) -> Result<()> {
        self.running = cs2_running()?;
        let Some(journal) = &mut self.journal else {
            return Ok(());
        };
        if self.running && journal.active() {
            self.awaiting_game = false;
            self.settling = None;
            let (mut config, edits) = {
                let store = self.profiles.lock().unwrap();
                let Some(store) = store.as_ref() else {
                    return Ok(());
                };
                let reload = self.preferences.reload_key.clone();
                let config = pro_config::config(store.data(), reload.clone()).unwrap_or(Config {
                    profile: journal.current().profile,
                    settings: Settings::default(),
                    unbound: Vec::new(),
                    reload,
                });
                (config, store.edits_since(self.revision))
            };
            journal.observe(&self.data, true, &edits)?;
            self.video_pending = config.settings.video != journal.initial().settings.video;
            config
                .settings
                .video
                .clone_from(&journal.initial().settings.video);
            config
                .settings
                .mouse
                .launch_options
                .clone_from(&journal.initial().settings.mouse.launch_options);
            let now = Instant::now();
            if journal.current() == &config {
                self.pending = None;
                self.processed = None;
            } else if self.processed.as_ref() == Some(&config) {
                self.pending = None;
            } else if self
                .pending
                .as_ref()
                .is_some_and(|(pending, _)| pending == &config)
            {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|(_, changed)| now.duration_since(*changed) >= DEBOUNCE)
                {
                    let changed = journal.reload(&self.data, config.clone())?;
                    self.pending = None;
                    self.processed = Some(config);
                    if changed {
                        self.reload_ready = true;
                    }
                }
            } else {
                self.pending = Some((config, now));
            }
        } else if !self.running && !self.awaiting_game {
            let now = Instant::now();
            if journal.active() {
                let files = journal.fingerprints().ok();
                let settling = self.settling.get_or_insert_with(|| Settling {
                    start: now,
                    since: now,
                    files: files.clone(),
                });
                if files.is_none() || files != settling.files {
                    settling.files = files;
                    settling.since = now;
                }
                if now.duration_since(settling.since) < STABLE
                    && now.duration_since(settling.start) < LIMIT
                {
                    return Ok(());
                }
            }
            self.rollback()?;
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<()> {
        let Some(journal) = &mut self.journal else {
            return Ok(());
        };
        ensure!(!cs2_running()?, "O CS2 ainda está aberto.");
        if journal.capture_due() {
            if self.preferences.keep_game_changes
                && let Some(store) = self.profiles.lock().unwrap().as_mut()
            {
                journal.observe(&self.data, false, &store.edits_since(self.revision))?;
                match store.capture(&journal.capture()) {
                    Ok(true) => self.changed.store(true, Ordering::Release),
                    Ok(false) => {}
                    Err(error) => {
                        self.failure = true;
                        self.message = format!("Falha ao salvar mudanças do jogo: {error}");
                    }
                }
            }
            journal.finish_capture(&self.data)?;
        }
        journal.restore(&self.data, || matches!(cs2_running(), Ok(false)))?;
        self.journal = None;
        self.pending = None;
        self.processed = None;
        self.settling = None;
        self.reload_ready = false;
        self.video_pending = false;
        Ok(())
    }

    fn save_preferences(&mut self, prefs: Option<&Store>) {
        if let Some(prefs) = prefs {
            if let Err(error) = prefs.kv_put("prefs", "pro-config-apply", &self.preferences) {
                self.failed(error);
            }
        } else {
            self.failed("Preferências de PRO Config indisponíveis.");
        }
        self.publish_preferences();
    }

    fn publish_preferences(&self) {
        let prefs = self.preferences.clone();
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let apply = ui.global::<Apply>();
            let key = prefs.reload_key.as_deref().unwrap_or_default();
            apply.set_reload_key(key.into());
            apply.set_reload_label(pro_config::key_label(key).into());
            apply.set_keep_game_changes(prefs.keep_game_changes);
        });
    }

    fn failed(&mut self, error: impl std::fmt::Display) {
        let message = format!("PRO Config: {error}");
        if self.message != message {
            tracing::warn!("{message}");
        }
        self.failure = true;
        self.message = message;
    }

    fn publish(&mut self) {
        let state = if self.failure || self.blocked {
            ApplyState::Failed
        } else if self.pending.is_some() || self.settling.is_some() {
            ApplyState::Syncing
        } else if let Some(journal) = self.journal.as_ref().filter(|journal| journal.active()) {
            let key = &journal.current().reload;
            if self.running && key.is_none() {
                ApplyState::ReadyNoKey
            } else if self.running && key.as_deref() != journal.confirmed_key() {
                ApplyState::ReadyNewKey
            } else if self.reload_ready {
                ApplyState::Ready
            } else {
                ApplyState::Applied
            }
        } else if self.running {
            ApplyState::Reopen
        } else {
            ApplyState::Idle
        };
        let view = View {
            state,
            message: self.message.clone(),
            video_pending: self.video_pending,
        };
        if self.displayed.as_ref() != Some(&view) {
            self.displayed = Some(view.clone());
            let _ = self.ui.upgrade_in_event_loop(move |ui| {
                let apply = ui.global::<Apply>();
                apply.set_state(view.state);
                apply.set_message(view.message.into());
                apply.set_video_pending(view.video_pending);
            });
        }
    }
}

fn cs2_running() -> Result<bool> {
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: a entrada tem o tamanho exigido e o snapshot é fechado abaixo.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)?;
        let mut next = Process32FirstW(snapshot, &mut entry);
        let result = loop {
            match next {
                Err(error) if error.code() == ERROR_NO_MORE_FILES.to_hresult() => break Ok(false),
                Err(error) => break Err(error),
                Ok(()) => {
                    let length = entry
                        .szExeFile
                        .iter()
                        .position(|&ch| ch == 0)
                        .unwrap_or(entry.szExeFile.len());
                    if String::from_utf16_lossy(&entry.szExeFile[..length])
                        .eq_ignore_ascii_case("cs2.exe")
                    {
                        break Ok(true);
                    }
                }
            }
            next = Process32NextW(snapshot, &mut entry);
        };
        let _ = CloseHandle(snapshot);
        Ok(result?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_key_without_changing_preferences() {
        let (send, requests) = mpsc::channel();
        assert_eq!(Preferences::default().reload_key.as_deref(), Some("f8"));
        assert!(!set_key(&send, "f8; quit"));
        assert!(!set_key(&send, "F13"));
        assert!(requests.try_recv().is_err());
        assert!(set_key(&send, "F9"));
        assert!(matches!(requests.try_recv(), Ok(Request::Key(Some(key))) if key == "f9"));
    }
}
