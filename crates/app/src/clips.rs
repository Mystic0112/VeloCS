use std::{
    collections::BTreeSet,
    io,
    path::PathBuf,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use chrono::Utc;
use csclient_backend::auth::{Dpapi, TokenCipher};
use csclient_clips::{
    gsi, hotkey,
    library::{self, Filters},
    obs::{self, Obs},
    trigger::{Highlight, Trigger},
    windows::{self as shell, HotkeyError, Registration},
};
use csclient_core::paths::AppPaths;
use csclient_steam::locate;
use csclient_store::{CLIPS_FILE, ClipStore, STORE_FILE, Store};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel, Weak};
use tokio::sync::mpsc;
use zeroize::Zeroizing;

use crate::{
    play::cs2_is_open,
    ui::{ClipItem, Clips, ClipsListState, ClipsState, MainWindow},
};

const NS: &str = "clips";
const PASSWORD: &str = "obs-password";
const GSI_INSTALL: &str = "gsi-install";
const DEFAULT_BUFFER: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_secs(2);

#[derive(Deserialize, Serialize)]
#[serde(default)]
struct Settings {
    enabled: bool,
    auto: bool,
    hotkey: String,
    port: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            auto: false,
            hotkey: "Alt+F8".into(),
            port: obs::DEFAULT_PORT,
        }
    }
}

enum Command {
    Enabled(bool),
    Auto(bool),
    Hotkey(hotkey::Hotkey),
    Obs(i32, Zeroizing<String>),
    Test,
    Save,
    MinKills(i32),
    Map(String),
    Origin(String),
    Period(String),
    Query(String),
    Select(String),
    Clear,
    Favorite(String),
    Rename(String, String),
    Open(String),
    Reveal(String),
    Copy,
    Delete,
    Refresh,
    Shutdown,
}

pub struct Worker {
    send: mpsc::UnboundedSender<Command>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.send.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn connect(ui: &MainWindow, paths: &AppPaths) -> Result<Worker> {
    let (send, recv) = mpsc::unbounded_channel();
    let weak = ui.as_weak();
    let paths = paths.clone();
    let commands = send.clone();
    let thread = thread::Builder::new().name("clips".into()).spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("Não foi possível iniciar o worker de Clips.")
            .and_then(|runtime| runtime.block_on(run(&paths, weak.clone(), recv, commands)));
        if result.is_err() {
            update(&weak, |clips| {
                clips.set_state(ClipsState::Error);
                clips.set_list_state(ClipsListState::Error);
                clips.set_message("Não foi possível abrir o armazenamento de Clips.".into());
            });
        }
    })?;
    let clips = ui.global::<Clips>();
    macro_rules! bind {
        ($callback:ident, $command:ident) => {{
            let send = send.clone();
            clips.$callback(move || { let _ = send.send(Command::$command); });
        }};
        ($callback:ident, $command:ident, $($arg:ident => $value:expr),+) => {{
            let send = send.clone();
            clips.$callback(move |$($arg),+| { let _ = send.send(Command::$command($($value),+)); });
        }};
    }
    bind!(on_set_enabled, Enabled, value => value);
    bind!(on_set_auto, Auto, value => value);
    bind!(on_set_obs, Obs, port => port, password => Zeroizing::new(password.to_string()));
    bind!(on_test_obs, Test);
    bind!(on_save_now, Save);
    bind!(on_set_filter_min_kills, MinKills, value => value);
    bind!(on_set_filter_map, Map, value => value.to_string());
    bind!(on_set_filter_origin, Origin, value => value.to_string());
    bind!(on_set_filter_period, Period, value => value.to_string());
    bind!(on_set_filter_query, Query, value => value.to_string());
    bind!(on_toggle_select, Select, id => id.to_string());
    bind!(on_clear_selection, Clear);
    bind!(on_toggle_favorite, Favorite, id => id.to_string());
    bind!(on_rename, Rename, id => id.to_string(), title => title.to_string());
    bind!(on_open, Open, id => id.to_string());
    bind!(on_reveal, Reveal, id => id.to_string());
    bind!(on_copy, Copy);
    bind!(on_delete_selected, Delete);
    bind!(on_refresh, Refresh);
    let hotkey = send.clone();
    clips.on_set_hotkey(move |value| {
        hotkey::parse(value.as_str()).is_some_and(|key| hotkey.send(Command::Hotkey(key)).is_ok())
    });
    Ok(Worker {
        send,
        thread: Some(thread),
    })
}

fn update(weak: &Weak<MainWindow>, change: impl FnOnce(Clips<'_>) + Send + 'static) {
    let _ = weak.upgrade_in_event_loop(move |ui| change(ui.global::<Clips>()));
}

struct Session {
    store: Store,
    library: ClipStore,
    ui: Weak<MainWindow>,
    settings: Settings,
    password: Zeroizing<String>,
    gsi: Option<(gsi::Server, Instant)>,
    install: Option<PathBuf>,
    needs_restart: bool,
    hotkey: Option<Registration>,
    hotkey_error: Option<HotkeyError>,
    obs: Option<Obs>,
    game_running: bool,
    recording: bool,
    buffer: Duration,
    trigger: Trigger,
    filters: Filters,
    selected: BTreeSet<String>,
    state: ClipsState,
    state_message: String,
}

async fn run(
    paths: &AppPaths,
    ui: Weak<MainWindow>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    send: mpsc::UnboundedSender<Command>,
) -> Result<()> {
    let store = Store::open(&paths.user_data.join(STORE_FILE))?;
    let settings = store.kv_get(NS, "settings")?.unwrap_or_default();
    let install = store.kv_get(NS, GSI_INSTALL)?;
    let library = ClipStore::open(&paths.clips.join(CLIPS_FILE))?;
    let password = load_password(&store);
    let mut session = Session {
        store,
        library,
        ui,
        settings,
        password: Zeroizing::default(),
        gsi: None,
        install,
        needs_restart: false,
        hotkey: None,
        hotkey_error: None,
        obs: None,
        game_running: false,
        recording: false,
        buffer: DEFAULT_BUFFER,
        trigger: Trigger::default(),
        filters: Filters::default(),
        selected: BTreeSet::new(),
        state: ClipsState::Off,
        state_message: String::new(),
    };
    let secret_error = password.is_err();
    if let Ok(value) = password {
        session.password = value;
    }
    session.publish_settings();
    if secret_error {
        session.message("Não foi possível ler a senha protegida do OBS.");
    }
    session.refresh();
    let (samples, mut events) = mpsc::channel(128);
    if session.settings.enabled {
        session.register(&send);
        session.start_gsi(&samples).await;
    } else if let Err(error) = session.remove_gsi() {
        session.status(ClipsState::Error, error.to_string());
    }
    let mut clock = tokio::time::interval(Duration::from_millis(100));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut next_poll = Instant::now();
    loop {
        tokio::select! {
            command = commands.recv() => {
                match command {
                    Some(Command::Shutdown) | None => break,
                    Some(command) => {
                        if let Err(error) = session.command(command, &samples, &send).await {
                            session.message(error.to_string());
                        }
                    }
                }
            }
            Some((now, sample)) = events.recv() => {
                if session.gsi.as_ref().is_some_and(|(_, started)| now >= *started) {
                    session.auto_save(now).await;
                    session.trigger.observe(now, sample, session.buffer);
                }
            }
            _ = clock.tick() => {
                let now = Instant::now();
                if now >= next_poll {
                    session.poll().await;
                    next_poll = Instant::now() + POLL;
                }
                session.auto_save(now).await;
            }
        }
    }
    session.hotkey.take();
    session.stop_obs().await;
    Ok(())
}

fn load_password(store: &Store) -> Result<Zeroizing<String>> {
    let Some(value) = store.secret_get(NS, PASSWORD)? else {
        return Ok(Zeroizing::default());
    };
    ensure!(
        value.scheme == "dpapi",
        "Proteção de senha do OBS desconhecida."
    );
    let mut bytes = Zeroizing::new(Dpapi.unprotect(value.value())?);
    match String::from_utf8(std::mem::take(&mut *bytes)) {
        Ok(password) => Ok(Zeroizing::new(password)),
        Err(error) => {
            *bytes = error.into_bytes();
            anyhow::bail!("Senha protegida do OBS inválida.")
        }
    }
}

impl Session {
    fn publish_settings(&self) {
        let enabled = self.settings.enabled;
        let auto = self.settings.auto;
        let hotkey = self.settings.hotkey.clone();
        let port = i32::from(self.settings.port);
        let has_password = !self.password.is_empty();
        let needs_restart = self.needs_restart;
        update(&self.ui, move |clips| {
            clips.set_enabled(enabled);
            clips.set_auto(auto);
            clips.set_hotkey_label(hotkey.into());
            clips.set_obs_port(port);
            clips.set_has_password(has_password);
            clips.set_needs_game_restart(needs_restart);
        });
    }

    fn status(&mut self, state: ClipsState, message: impl Into<String>) {
        self.state = state;
        self.state_message = message.into();
        self.publish_status();
    }

    fn publish_status(&self) {
        let (state, message) = match (&self.hotkey_error, self.state) {
            (Some(error), ClipsState::Recording | ClipsState::WaitingGame) => (
                if matches!(error, HotkeyError::Busy) {
                    ClipsState::HotkeyBusy
                } else {
                    ClipsState::Error
                },
                format!("{} {}", self.state_message, error),
            ),
            _ => (self.state, self.state_message.clone()),
        };
        update(&self.ui, move |clips| {
            clips.set_state(state);
            clips.set_message(message.into());
        });
    }

    fn message(&self, text: impl Into<SharedString>) {
        let text = text.into();
        update(&self.ui, move |clips| clips.set_message(text));
    }

    fn register(&mut self, commands: &mpsc::UnboundedSender<Command>) {
        self.hotkey.take();
        self.hotkey_error = None;
        if self.settings.enabled {
            let key = hotkey::parse(&self.settings.hotkey).or_else(|| hotkey::parse("Alt+F8"));
            if let Some(key) = key {
                let commands = commands.clone();
                match Registration::start(key, move || {
                    let _ = commands.send(Command::Save);
                }) {
                    Ok(registration) => self.hotkey = Some(registration),
                    Err(error) => self.hotkey_error = Some(error),
                }
            }
        }
        self.publish_status();
    }

    async fn start_gsi(&mut self, samples: &mpsc::Sender<(Instant, gsi::Sample)>) {
        if self.gsi.is_some() {
            return;
        }
        let result = (|| {
            let install = locate::cs2_install_dir(&locate::steam_base_dir()?)?;
            if self.install.as_ref() != Some(&install) {
                self.remove_gsi()?;
                self.store.kv_put(NS, GSI_INSTALL, &install)?;
                self.install = Some(install.clone());
            }
            let token = gsi::config_token(&install)?;
            Ok::<_, anyhow::Error>((install, token))
        })();
        let (install, token) = match result {
            Ok(value) => value,
            Err(error) => {
                self.status(ClipsState::Error, format!("Configuração do CS2: {error}"));
                return;
            }
        };
        let server = match gsi::Server::bind(gsi::PORT, token.clone(), samples.clone()).await {
            Ok(server) => server,
            Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
                self.status(ClipsState::PortBusy, "A porta GSI 47940 já está em uso.");
                return;
            }
            Err(error) => {
                self.status(ClipsState::Error, format!("Servidor GSI: {error}"));
                return;
            }
        };
        match gsi::write_config(&install, server.port, &token) {
            Ok(changed) => {
                self.needs_restart |= changed && cs2_is_open().unwrap_or(true);
                self.gsi = Some((server, Instant::now()));
                self.publish_settings();
                self.status(ClipsState::WaitingGame, "Aguardando o CS2.");
            }
            Err(error) => self.status(ClipsState::Error, format!("Configuração do CS2: {error}")),
        }
    }

    fn remove_gsi(&mut self) -> Result<()> {
        self.gsi.take();
        if let Some(install) = &self.install {
            self.needs_restart |= gsi::remove_config(install)
                .context("Não foi possível remover a configuração de Clips do CS2.")?
                && cs2_is_open().unwrap_or(true);
            self.store.kv_delete(NS, GSI_INSTALL)?;
            self.install = None;
            self.publish_settings();
        }
        Ok(())
    }

    async fn stop_obs(&mut self) {
        if let Some(mut obs) = self.obs.take()
            && let Err(error) = obs.stop_owned().await
        {
            self.obs_error(error);
        }
        self.recording = false;
    }

    async fn configure_obs(&mut self, port: i32, password: Zeroizing<String>) -> Result<()> {
        let port = u16::try_from(port)
            .ok()
            .filter(|port| *port > 0)
            .context("Porta OBS inválida.")?;
        if password.is_empty() {
            self.store.secret_delete(NS, PASSWORD)?;
        } else {
            let value = Dpapi
                .protect(password.as_bytes())
                .context("Não foi possível proteger a senha do OBS.")?;
            self.store.secret_put(NS, PASSWORD, "dpapi", &value)?;
        }
        self.stop_obs().await;
        self.settings.port = port;
        self.password = password;
        self.persist()?;
        self.poll().await;
        Ok(())
    }

    fn obs_error(&mut self, error: obs::Error) {
        self.recording = false;
        let state = match error {
            obs::Error::Closed => ClipsState::ObsClosed,
            obs::Error::BadPassword => ClipsState::BadPassword,
            obs::Error::ReplayDisabled => ClipsState::ReplayDisabled,
            _ => ClipsState::Error,
        };
        if matches!(
            error,
            obs::Error::Closed | obs::Error::BadPassword | obs::Error::Protocol
        ) {
            self.obs.take();
        }
        self.status(state, error.to_string());
    }

    async fn connect_obs(&mut self) -> Result<(), obs::Error> {
        if self.obs.is_none() {
            self.status(ClipsState::Connecting, "Conectando ao OBS.");
            self.obs = Some(Obs::connect(self.settings.port, &self.password).await?);
        }
        Ok(())
    }

    async fn test_obs(&mut self) -> Result<()> {
        ensure!(
            self.settings.enabled,
            "Ative Clips para testar a conexão com o OBS."
        );
        let result = async {
            self.connect_obs().await?;
            if let Some(obs) = &mut self.obs {
                obs.check_enabled().await?;
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) if self.recording => {
                self.status(ClipsState::Recording, "OBS conectado. Replay Buffer ativo.")
            }
            Ok(()) => self.status(ClipsState::WaitingGame, "OBS conectado. Aguardando o CS2."),
            Err(error) => self.obs_error(error),
        }
        Ok(())
    }

    async fn poll(&mut self) {
        if !self.settings.enabled || self.gsi.is_none() {
            if self.needs_restart && cs2_is_open().is_ok_and(|running| !running) {
                self.needs_restart = false;
                self.publish_settings();
            }
            return;
        }
        let running = match cs2_is_open() {
            Ok(running) => running,
            Err(_) => {
                self.status(
                    ClipsState::Error,
                    "Não foi possível verificar se o CS2 está aberto.",
                );
                return;
            }
        };
        if !running {
            let was_running = std::mem::replace(&mut self.game_running, false);
            if was_running {
                self.stop_obs().await;
                self.trigger = Trigger::default();
                self.status(ClipsState::WaitingGame, "Aguardando o CS2.");
            }
            if self.needs_restart {
                self.needs_restart = false;
                self.publish_settings();
            }
            return;
        }
        self.game_running = true;
        let result = async {
            self.connect_obs().await?;
            if let Some(obs) = &mut self.obs {
                obs.ensure_recording().await?;
                if !self.recording {
                    self.buffer = obs.buffer_duration().await?.unwrap_or(DEFAULT_BUFFER);
                }
            }
            Ok(())
        }
        .await;
        match result {
            Ok(()) if !self.recording => {
                self.trigger.discard_segments();
                self.recording = true;
                self.status(ClipsState::Recording, "OBS conectado. Replay Buffer ativo.");
            }
            Ok(()) => {}
            Err(error) => self.obs_error(error),
        }
    }

    async fn auto_save(&mut self, now: Instant) {
        for clip in self.trigger.ready(now, self.buffer) {
            if self.settings.auto
                && self.recording
                && clip.started.elapsed() < self.buffer
                && let Err(error) = self.save("auto", Some(clip)).await
            {
                self.message(error.to_string());
            }
        }
    }

    async fn save(&mut self, origin: &str, highlight: Option<Highlight>) -> Result<()> {
        ensure!(
            self.settings.enabled && self.game_running && self.recording,
            "O Replay Buffer do OBS precisa estar ativo durante o CS2."
        );
        let obs = self
            .obs
            .as_mut()
            .context("Conecte o OBS para salvar um clip.")?;
        let result = obs.save().await;
        match result {
            Ok(path) => {
                library::record(
                    &mut self.library,
                    path,
                    origin,
                    highlight,
                    Utc::now().timestamp_millis(),
                    Instant::now(),
                )?;
                self.refresh();
                self.message("Clip salvo.");
            }
            Err(error) => self.obs_error(error),
        }
        Ok(())
    }

    fn persist(&self) -> Result<()> {
        self.store.kv_put(NS, "settings", &self.settings)?;
        self.publish_settings();
        Ok(())
    }

    async fn command(
        &mut self,
        command: Command,
        samples: &mpsc::Sender<(Instant, gsi::Sample)>,
        commands: &mpsc::UnboundedSender<Command>,
    ) -> Result<()> {
        match command {
            Command::Enabled(true) => {
                self.settings.enabled = true;
                self.persist()?;
                self.register(commands);
                self.start_gsi(samples).await;
                self.poll().await;
                return Ok(());
            }
            Command::Enabled(false) => {
                self.settings.enabled = false;
                let saved = self.persist();
                self.hotkey.take();
                self.hotkey_error = None;
                self.gsi.take();
                self.stop_obs().await;
                self.game_running = false;
                self.trigger = Trigger::default();
                let removed = self.remove_gsi();
                self.publish_settings();
                if let Err(error) = saved.and(removed) {
                    self.status(ClipsState::Error, error.to_string());
                    return Ok(());
                }
                self.status(ClipsState::Off, "");
                return Ok(());
            }
            Command::Auto(value) => {
                if self.settings.auto != value {
                    self.trigger.discard_segments();
                }
                self.settings.auto = value;
                return self.persist();
            }
            Command::Hotkey(key) => {
                self.settings.hotkey = key.label;
                self.persist()?;
                self.register(commands);
                return Ok(());
            }
            Command::Obs(port, password) => return self.configure_obs(port, password).await,
            Command::Test => return self.test_obs().await,
            Command::Save => {
                return self
                    .save("hotkey", self.trigger.manual(Instant::now(), self.buffer))
                    .await;
            }
            Command::MinKills(value) => self.filters.min_kills = i64::from(value.max(0)),
            Command::Map(value) => self.filters.map = value,
            Command::Origin(value) => self.filters.origin = value,
            Command::Period(value) => self.filters.period = value,
            Command::Query(value) => self.filters.query = value,
            Command::Select(id) => {
                library::registered(&self.library, &id)?;
                if !self.selected.remove(&id) {
                    self.selected.insert(id);
                }
            }
            Command::Clear => self.selected.clear(),
            Command::Favorite(id) => {
                let clip = library::registered(&self.library, &id)?;
                self.library.set_favorite(&id, !clip.favorite)?;
            }
            Command::Rename(id, title) => {
                let clip = library::registered(&self.library, &id)?;
                self.library.set_title(&clip.id, title.trim())?;
            }
            Command::Open(id) => {
                let clip = library::registered(&self.library, &id)?;
                return shell::open(library::registered_path(&clip)?);
            }
            Command::Reveal(id) => {
                let clip = library::registered(&self.library, &id)?;
                return shell::reveal(library::registered_path(&clip)?);
            }
            Command::Copy => {
                ensure!(!self.selected.is_empty(), "Selecione os clips para copiar.");
                let mut paths = Vec::new();
                for id in &self.selected {
                    let clip = library::registered(&self.library, id)?;
                    library::registered_path(&clip)?;
                    paths.push(clip.path);
                }
                return shell::copy(&paths);
            }
            Command::Delete => return self.delete_selected(),
            Command::Refresh => {}
            Command::Shutdown => return Ok(()),
        }
        self.refresh();
        Ok(())
    }

    fn delete_selected(&mut self) -> Result<()> {
        let mut errors = 0;
        for id in self.selected.clone() {
            let result = (|| {
                let clip = library::registered(&self.library, &id)?;
                match std::fs::metadata(&clip.path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    _ => shell::recycle(library::registered_path(&clip)?)?,
                }
                self.library
                    .mark_deleted(&id, Utc::now().timestamp_millis())?;
                Ok::<_, anyhow::Error>(())
            })();
            if result.is_ok() {
                self.selected.remove(&id);
            } else {
                errors += 1;
            }
        }
        self.refresh();
        ensure!(errors == 0, "Não foi possível excluir {errors} clip(s).");
        Ok(())
    }

    fn refresh(&self) {
        let result = library::list(&self.library, &self.filters, Utc::now().timestamp_millis());
        let Ok(listing) = result else {
            update(&self.ui, |clips| {
                clips.set_list_state(ClipsListState::Error)
            });
            return;
        };
        let state = if listing.empty {
            ClipsListState::Empty
        } else if listing.items.is_empty() {
            ClipsListState::NoResults
        } else {
            ClipsListState::Ready
        };
        let items: Vec<_> = listing
            .items
            .iter()
            .map(|clip| ClipItem {
                id: clip.id.as_str().into(),
                title: library::title(clip).into(),
                map: clip.map.as_deref().unwrap_or_default().into(),
                kills: i32::try_from(clip.kills).unwrap_or(i32::MAX),
                headshots: i32::try_from(clip.headshots).unwrap_or(i32::MAX),
                origin: library::origin(clip).into(),
                date_label: library::date_label(clip.created_at).into(),
                size_label: library::size_label(clip.size_bytes).into(),
                favorite: clip.favorite,
                missing: clip.missing,
                selected: self.selected.contains(&clip.id),
            })
            .collect();
        let maps: Vec<SharedString> = listing.maps.into_iter().map(Into::into).collect();
        let count = i32::try_from(self.selected.len()).unwrap_or(i32::MAX);
        let min_kills = i32::try_from(self.filters.min_kills).unwrap_or(i32::MAX);
        let map = self.filters.map.clone();
        let origin = self.filters.origin.clone();
        let period = self.filters.period.clone();
        let query = self.filters.query.clone();
        update(&self.ui, move |clips| {
            clips.set_list_state(state);
            clips.set_items(ModelRc::from(Rc::new(VecModel::from(items))));
            clips.set_maps(ModelRc::from(Rc::new(VecModel::from(maps))));
            clips.set_selected_count(count);
            clips.set_min_kills(min_kills);
            clips.set_map(map.into());
            clips.set_origin(origin.into());
            clips.set_period(period.into());
            clips.set_query(query.into());
        });
    }
}
