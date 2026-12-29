use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::{Deserialize, Serialize};

use crate::{cfg::AUTOEXEC_FILE, fsio, gamecfg, settings::Settings, vdf};

const CFG: &str = "velocs.cfg";
const EXEC: &[u8] = b"exec velocs";
const JOURNAL: &str = "pro-config-session.json";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("Diário da sessão inválido: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Vdf(#[from] vdf::EditError),
    #[error("{0}")]
    Parse(#[from] vdf::VdfError),
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub profile: u64,
    pub settings: Settings,
    pub unbound: Vec<String>,
    pub reload: Option<String>,
}

type Values = BTreeMap<String, String>;

fn valid_key(key: &str) -> bool {
    gamecfg::key(key).as_deref() == Some(key)
}

#[derive(Default)]
pub struct Commands {
    pub convars: Values,
    pub binds: Values,
}

impl Config {
    fn script(&self) -> String {
        gamecfg::generate(&self.settings, &self.unbound, self.reload.as_deref())
    }

    pub fn commands(&self) -> Commands {
        let mut commands = Commands::default();
        for line in self.script().lines() {
            let (name, args) = line.split_once(' ').expect("comando gerado");
            let mut quoted = args.split('"').skip(1).step_by(2);
            match name {
                "bind" | "unbind" => {
                    if let Some(key) = quoted.next() {
                        commands
                            .binds
                            .insert(key.into(), quoted.next().unwrap_or("<unbound>").into());
                    }
                }
                "alias" => {}
                _ => {
                    if let Some(value) = quoted.next() {
                        commands.convars.insert(name.into(), value.into());
                    }
                }
            }
        }
        commands
    }

    pub fn video(&self) -> BTreeMap<&'static str, String> {
        gamecfg::video_keys(&self.settings.video)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum File {
    User,
    Machine,
    Keys,
    Video,
}

impl File {
    const VCFG: [Self; 3] = [Self::User, Self::Machine, Self::Keys];

    fn name(self) -> &'static str {
        match self {
            Self::User => "cs2_user_convars_0_slot0.vcfg",
            Self::Machine => "cs2_machine_convars.vcfg",
            Self::Keys => "cs2_user_keys_0_slot0.vcfg",
            Self::Video => "cs2_video.txt",
        }
    }

    fn block(self) -> &'static [&'static str] {
        match self {
            Self::User | Self::Machine => &["config", "convars"],
            Self::Keys => &["config", "bindings"],
            Self::Video => &["video.cfg"],
        }
    }

    fn key(self, raw: &str) -> String {
        if self == Self::Keys
            && let Some(key) = gamecfg::key(raw)
        {
            return key;
        }
        if matches!(self, Self::User | Self::Machine)
            && let Some((name, version)) = raw.rsplit_once('$')
            && version.parse::<u64>().is_ok()
        {
            return name.to_ascii_lowercase();
        }
        raw.to_ascii_lowercase()
    }

    fn entries(self, doc: &vdf::Document) -> Result<&[vdf::Entry], Error> {
        doc.get_path(self.block())
            .and_then(vdf::Value::as_block)
            .ok_or_else(|| invalid(format!("Bloco inválido em {}.", self.name())))
    }

    fn decode(self, bytes: &[u8]) -> Result<vdf::Document, Error> {
        let doc = vdf::parse_bytes(bytes)?;
        self.entries(&doc)?;
        Ok(doc)
    }
}

fn read_slots(file: File, bytes: Option<&[u8]>) -> Result<Values, Error> {
    let mut values = Values::new();
    if let Some(bytes) = bytes {
        let doc = file.decode(bytes)?;
        for entry in file.entries(&doc)? {
            if let Some(value) = entry.value.as_str() {
                values.insert(entry.key.clone(), value.into());
            }
        }
    }
    Ok(values)
}

#[derive(Debug, Serialize, Deserialize)]
struct SavedFile {
    file: File,
    backed_up: bool,
    originals: BTreeMap<String, Values>,
}

struct VideoEdit {
    saved: SavedFile,
    original: Vec<u8>,
    next: Option<Vec<u8>>,
}

impl SavedFile {
    fn path(&self, user: &Path) -> PathBuf {
        user.join(self.file.name())
    }

    fn backup(&self, user: &Path) -> PathBuf {
        user.join(format!("{}.velocs.bak", self.file.name()))
    }

    fn remember(&mut self, keys: impl IntoIterator<Item = String>, values: &Values) {
        for key in keys {
            self.originals.entry(key.clone()).or_insert_with(|| {
                values
                    .iter()
                    .filter(|(raw, _)| self.file.key(raw) == key)
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect()
            });
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Autoexec {
    existed: bool,
    offset: usize,
    separator: Vec<u8>,
    eol: Vec<u8>,
}

impl Autoexec {
    fn plan(bytes: Option<&[u8]>) -> Option<Self> {
        let content = bytes.unwrap_or_default();
        if content.split(|byte| *byte == b'\n').any(is_exec) {
            return None;
        }
        let eol = if content.windows(2).any(|pair| pair == b"\r\n") {
            b"\r\n".as_slice()
        } else {
            b"\n"
        };
        let separator = if content.is_empty() || content.ends_with(b"\n") {
            Vec::new()
        } else if content.ends_with(b"\r") {
            b"\n".to_vec()
        } else {
            eol.to_vec()
        };
        Some(Self {
            existed: bytes.is_some(),
            offset: content.len(),
            separator,
            eol: eol.to_vec(),
        })
    }

    fn suffix(&self) -> Vec<u8> {
        [&self.separator, EXEC, &self.eol].concat()
    }

    fn remove(&self, path: &Path) -> Result<(), Error> {
        let Some(mut bytes) = fsio::read_optional(path)? else {
            return Ok(());
        };
        let suffix = self.suffix();
        if bytes
            .get(self.offset..)
            .is_some_and(|tail| tail.starts_with(&suffix))
            && (self.offset + suffix.len() == bytes.len() || self.separator.is_empty())
        {
            bytes.drain(self.offset..self.offset + suffix.len());
        } else {
            let mut offset = 0;
            let mut lines = bytes
                .split_inclusive(|byte| *byte == b'\n')
                .filter_map(|line| {
                    let start = offset;
                    offset += line.len();
                    is_exec(line).then_some(start..offset)
                });
            let Some(range) = lines.next() else {
                return Ok(());
            };
            if lines.next().is_some() {
                return Err(invalid("Há mais de uma linha exec velocs no autoexec.cfg."));
            }
            bytes.drain(range);
        }
        if !self.existed && bytes.is_empty() {
            remove(path)?;
        } else {
            write(path, &bytes)?;
        }
        Ok(())
    }
}

fn is_exec(line: &[u8]) -> bool {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line) == EXEC
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Phase {
    BackingUp,
    Active,
    Cleanup,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Session {
    version: u8,
    phase: Phase,
    user: PathBuf,
    game: PathBuf,
    autoexec: Option<Autoexec>,
    files: Vec<SavedFile>,
    initial: Config,
    current: Config,
    retired_keys: BTreeSet<String>,
    warnings: Vec<String>,
    #[serde(default)]
    started: bool,
    #[serde(default)]
    edited: BTreeMap<u64, BTreeSet<String>>,
    #[serde(default)]
    capture_done: bool,
    #[serde(default)]
    pending_reload: Option<Reload>,
    #[serde(default)]
    confirmed_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Reload {
    config: Config,
    retired: BTreeSet<String>,
}

pub struct Capture {
    pub initial: Config,
    pub current: Config,
    pub convars: Values,
    pub video: Values,
    pub binds: Option<Values>,
    pub original_binds: Values,
    pub edited: BTreeMap<u64, BTreeSet<String>>,
}

impl Session {
    pub fn journal_exists(data: &Path) -> io::Result<bool> {
        data.join(JOURNAL).try_exists()
    }

    pub fn load(data: &Path) -> Result<Option<Self>, Error> {
        let Some(bytes) = fsio::read_optional(&data.join(JOURNAL))? else {
            return Ok(None);
        };
        let mut session: Self = serde_json::from_slice(&bytes)?;
        if session.version != 1
            || !session.user.is_absolute()
            || !session.game.is_absolute()
            || !session.user.ends_with("730/local/cfg")
            || !session.game.ends_with("game/csgo/cfg")
            || session
                .initial
                .reload
                .iter()
                .chain(&session.current.reload)
                .chain(&session.confirmed_key)
                .chain(&session.retired_keys)
                .any(|key| !valid_key(key))
            || session.pending_reload.as_ref().is_some_and(|reload| {
                reload
                    .config
                    .reload
                    .iter()
                    .chain(&reload.retired)
                    .any(|key| !valid_key(key))
            })
            || !session.files.iter().map(|file| file.file).eq(File::VCFG
                .into_iter()
                .chain(session.files.get(3).map(|_| File::Video)))
            || session.autoexec.as_ref().is_some_and(|auto| {
                !matches!(auto.separator.as_slice(), b"" | b"\n" | b"\r\n")
                    || !matches!(auto.eol.as_slice(), b"\n" | b"\r\n")
            })
        {
            return Err(invalid("Diário da sessão inválido."));
        }
        if session.active()
            && let Some(reload) = session.pending_reload.take()
        {
            let on_disk = fsio::read_optional(&session.game.join(CFG))?;
            if on_disk.as_deref() == Some(session.reload_script(&reload).as_bytes()) {
                session.current = reload.config;
                session.retired_keys = reload.retired;
            }
        }
        Ok(Some(session))
    }

    fn save(&self, data: &Path) -> Result<(), Error> {
        write(&data.join(JOURNAL), &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }

    pub fn prepare(
        data: &Path,
        user: PathBuf,
        game: PathBuf,
        config: Config,
        gamersclub: bool,
    ) -> Result<Self, Error> {
        if Self::journal_exists(data)? {
            return Err(invalid("Já há um diário de sessão."));
        }
        if game.join(CFG).try_exists()? {
            return Err(invalid("Já existe um velocs.cfg na pasta do jogo."));
        }
        let autoexec = if gamersclub {
            fsio::read_optional(&game.join(AUTOEXEC_FILE))?
        } else {
            None
        };
        let confirmed_key = config.reload.clone();
        let mut session = Self {
            version: 1,
            phase: Phase::BackingUp,
            user,
            game,
            autoexec: gamersclub
                .then(|| Autoexec::plan(autoexec.as_deref()))
                .flatten(),
            files: Vec::new(),
            initial: config.clone(),
            current: config,
            retired_keys: BTreeSet::new(),
            warnings: Vec::new(),
            started: false,
            edited: BTreeMap::new(),
            capture_done: false,
            pending_reload: None,
            confirmed_key,
        };
        let commands = session.current.commands();
        let mut backups = Vec::new();
        for file in File::VCFG {
            let bytes = fsio::read_optional(&session.user.join(file.name()))?;
            let values = read_slots(file, bytes.as_deref())?;
            let mut saved = SavedFile {
                file,
                backed_up: bytes.is_some(),
                originals: BTreeMap::new(),
            };
            let keys = if file == File::Keys {
                &commands.binds
            } else {
                &commands.convars
            };
            saved.remember(keys.keys().cloned(), &values);
            backups.push(bytes);
            session.files.push(saved);
        }
        let mut video = None;
        if !session.current.video().is_empty() {
            match session.plan_video() {
                Ok(Some(VideoEdit {
                    saved,
                    original,
                    next,
                })) => {
                    session.files.push(saved);
                    backups.push(Some(original));
                    video = next;
                }
                Ok(None) => {}
                Err(error) => session.warnings.push(format!("Vídeo ignorado: {error}")),
            }
        }
        for file in &session.files {
            if file.backup(&session.user).try_exists()? {
                return Err(invalid(format!(
                    "Já existe uma cópia de {}.",
                    file.file.name()
                )));
            }
        }
        session.save(data)?;
        for (file, backup) in session.files.iter().zip(backups) {
            if let Some(bytes) = backup {
                write_backup(&file.backup(&session.user), &bytes)?;
            }
        }
        session.phase = Phase::Active;
        session.save(data)?;
        write(&session.game.join(CFG), session.current.script().as_bytes())?;
        if let Some(plan) = &session.autoexec {
            let mut bytes = autoexec.unwrap_or_default();
            bytes.extend(plan.suffix());
            write(&session.game.join(AUTOEXEC_FILE), &bytes)?;
        }
        if let Some(video) = video {
            write(&session.user.join(File::Video.name()), &video)?;
        }
        Ok(session)
    }

    fn plan_video(&self) -> Result<Option<VideoEdit>, Error> {
        let file = File::Video;
        let path = self.user.join(file.name());
        if fs::metadata(&path)?.permissions().readonly() {
            return Err(invalid("cs2_video.txt está somente para leitura."));
        }
        fs::OpenOptions::new().write(true).open(&path)?;
        let original = fs::read(path)?;
        let values = read_slots(file, Some(&original))?;
        let mut saved = SavedFile {
            file,
            backed_up: true,
            originals: BTreeMap::new(),
        };
        let mut next = original.clone();
        for (key, value) in self.current.video() {
            if let Some((raw, old)) = values.iter().find(|(raw, _)| raw.eq_ignore_ascii_case(key)) {
                saved.remember([key.to_owned()], &values);
                if old != &value {
                    next = vdf::set_string(&next, &["video.cfg", raw], &value)?;
                }
            }
        }
        Ok((!saved.originals.is_empty()).then_some(VideoEdit {
            saved,
            next: (original != next).then_some(next),
            original,
        }))
    }

    pub fn active(&self) -> bool {
        self.phase == Phase::Active
    }

    pub fn current(&self) -> &Config {
        &self.current
    }

    pub fn initial(&self) -> &Config {
        &self.initial
    }

    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    pub fn confirmed_key(&self) -> Option<&str> {
        self.confirmed_key.as_deref()
    }

    pub fn confirm_key(&mut self, data: &Path) -> Result<(), Error> {
        if self.confirmed_key != self.current.reload {
            let previous = std::mem::replace(&mut self.confirmed_key, self.current.reload.clone());
            if let Err(error) = self.save(data) {
                self.confirmed_key = previous;
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn capture_due(&self) -> bool {
        self.active() && self.started && !self.capture_done
    }

    pub fn finish_capture(&mut self, data: &Path) -> Result<(), Error> {
        self.capture_done = true;
        if let Err(error) = self.save(data) {
            self.capture_done = false;
            return Err(error);
        }
        Ok(())
    }

    pub fn observe(
        &mut self,
        data: &Path,
        running: bool,
        edited: &BTreeMap<u64, BTreeSet<String>>,
    ) -> Result<(), Error> {
        let mut merged = self.edited.clone();
        for (profile, fields) in edited {
            merged
                .entry(*profile)
                .or_default()
                .extend(fields.iter().cloned());
        }
        let started = self.started || running;
        if started != self.started || merged != self.edited {
            let previous = std::mem::replace(&mut self.edited, merged);
            let was_started = std::mem::replace(&mut self.started, started);
            if let Err(error) = self.save(data) {
                self.edited = previous;
                self.started = was_started;
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn reload(&mut self, data: &Path, config: Config) -> Result<bool, Error> {
        if !self.active() {
            return Err(invalid("A sessão não está ativa."));
        }
        let mut retired = self.retired_keys.clone();
        if self.current.reload != config.reload
            && let Some(old) = &self.current.reload
        {
            retired.insert(old.clone());
        }
        let reload = Reload { config, retired };
        let script = self.reload_script(&reload);
        let path = self.game.join(CFG);
        if fsio::read_optional(&path)?.as_deref() == Some(script.as_bytes()) {
            return Ok(false);
        }
        let commands = reload.config.commands();
        for saved in self
            .files
            .iter_mut()
            .filter(|saved| saved.file != File::Video)
        {
            let keys = if saved.file == File::Keys {
                &commands.binds
            } else {
                &commands.convars
            };
            if keys.keys().any(|key| !saved.originals.contains_key(key)) {
                let values = fsio::read_optional(&saved.path(&self.user))?;
                let values = read_slots(saved.file, values.as_deref())?;
                saved.remember(keys.keys().cloned(), &values);
            }
        }
        self.pending_reload = Some(reload);
        self.save(data)?;
        write(&path, script.as_bytes())?;
        let reload = self.pending_reload.take().expect("recarga registrada");
        self.current = reload.config;
        self.retired_keys = reload.retired;
        self.save(data)?;
        Ok(true)
    }

    fn reload_script(&self, reload: &Reload) -> String {
        let mut script = reload.config.script();
        let commands = reload.config.commands();
        for key in reload
            .retired
            .iter()
            .filter(|key| !commands.binds.contains_key(*key))
        {
            if let Some(value) = self.original_binding(key).filter(|value| {
                gamecfg::safe_value(value) && !value.is_empty() && *value != "<unbound>"
            }) {
                script.push_str(&format!("bind \"{key}\" \"{value}\"\n"));
            } else {
                script.push_str(&format!("unbind \"{key}\"\n"));
            }
        }
        script
    }

    fn original_binding(&self, key: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|file| file.file == File::Keys)?
            .originals
            .get(key)?
            .values()
            .next()
            .map(String::as_str)
    }

    pub fn fingerprints(&self) -> Result<Vec<Option<(u64, SystemTime)>>, Error> {
        File::VCFG
            .into_iter()
            .map(|file| match fs::metadata(self.user.join(file.name())) {
                Ok(meta) => Ok(Some((meta.len(), meta.modified()?))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
            })
            .collect()
    }

    pub fn capture(&self) -> Capture {
        let mut capture = Capture {
            initial: self.initial.clone(),
            current: self.current.clone(),
            convars: Values::new(),
            binds: None,
            video: Values::new(),
            original_binds: Values::new(),
            edited: self.edited.clone(),
        };
        let mut ranks = BTreeMap::new();
        for saved in &self.files {
            let Ok(Some(bytes)) = fsio::read_optional(&saved.path(&self.user)) else {
                continue;
            };
            let Ok(values) = read_slots(saved.file, Some(&bytes)) else {
                continue;
            };
            if saved.file == File::Keys {
                capture.binds = Some(normalized_binds(values));
                if let Ok(bytes) = fsio::read_optional(&saved.backup(&self.user))
                    && let Ok(before) = read_slots(File::Keys, bytes.as_deref())
                {
                    capture.original_binds = normalized_binds(before);
                }
                continue;
            }
            for key in saved.originals.keys() {
                let Some((name, value)) = latest(saved.file, &values, key) else {
                    continue;
                };
                if saved.file == File::Video {
                    capture.video.insert(key.clone(), value.clone());
                } else {
                    let audio =
                        key == "volume" || key.starts_with("snd_") || key.starts_with("voice_");
                    let rank = if audio {
                        (version(name), saved.file == File::Machine)
                    } else {
                        (None, saved.file == File::User)
                    };
                    if ranks.get(key).is_none_or(|previous| rank > *previous) {
                        ranks.insert(key.clone(), rank);
                        capture.convars.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        capture
    }

    pub fn restore(&mut self, data: &Path, closed: impl Fn() -> bool) -> Result<(), Error> {
        if !closed() {
            return Err(invalid(
                "O CS2 ainda está aberto ou o processo não pôde ser consultado.",
            ));
        }
        if self.phase == Phase::Active {
            for saved in &self.files {
                ensure_closed(&closed)?;
                restore_file(saved, &self.user, &closed)?;
            }
            ensure_closed(&closed)?;
            if let Some(autoexec) = &self.autoexec {
                autoexec.remove(&self.game.join(AUTOEXEC_FILE))?;
            }
            ensure_closed(&closed)?;
            remove(&self.game.join(CFG))?;
        }
        self.phase = Phase::Cleanup;
        self.save(data)?;
        for saved in &self.files {
            if saved.backed_up {
                remove(&saved.backup(&self.user))?;
            }
        }
        remove(&data.join(JOURNAL))?;
        Ok(())
    }
}

fn normalized_binds(raw: Values) -> Values {
    raw.into_iter()
        .filter_map(|(key, value)| Some((gamecfg::key(&key)?, value)))
        .collect()
}

pub fn equivalent(a: &str, b: &str) -> bool {
    let number = |text: &str| match text {
        "true" => Some(1.0),
        "false" => Some(0.0),
        _ => text.parse::<f64>().ok().filter(|number| number.is_finite()),
    };
    a == b
        || number(a)
            .zip(number(b))
            .is_some_and(|(a, b)| (a - b).abs() <= 0.000001)
}

fn latest<'a>(file: File, values: &'a Values, key: &str) -> Option<(&'a String, &'a String)> {
    values
        .iter()
        .filter(|(raw, _)| file.key(raw) == key)
        .max_by_key(|(raw, _)| version(raw))
}

fn version(raw: &str) -> Option<u64> {
    raw.rsplit_once('$')
        .and_then(|(_, version)| version.parse().ok())
}

fn ensure_closed(closed: &impl Fn() -> bool) -> Result<(), Error> {
    if !closed() {
        return Err(invalid("O CS2 abriu durante a restauração."));
    }
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    tests::checkpoint()?;
    fsio::write_atomic(path, bytes)?;
    #[cfg(test)]
    tests::checkpoint()?;
    Ok(())
}

fn write_backup(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(test)]
    tests::checkpoint()?;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("Pasta de backup ausente."))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path).map_err(|error| error.error)?;
    #[cfg(test)]
    tests::checkpoint()?;
    Ok(())
}

fn remove(path: &Path) -> io::Result<()> {
    #[cfg(test)]
    tests::checkpoint()?;
    let result = remove_file(path);
    #[cfg(test)]
    tests::checkpoint()?;
    result
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn restore_file(saved: &SavedFile, user: &Path, closed: &impl Fn() -> bool) -> Result<(), Error> {
    if saved.originals.is_empty() {
        return Ok(());
    }
    let path = saved.path(user);
    let original = fsio::read_optional(&saved.backup(user))?;
    if saved.backed_up && original.is_none() {
        return Err(invalid(format!("Cópia de {} ausente.", saved.file.name())));
    }
    let (current, doc) = match fs::read(&path) {
        Ok(bytes) => match saved.file.decode(&bytes) {
            Ok(doc) => (bytes, doc),
            Err(_) => return restore_backup(&path, original.as_deref(), closed),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound || original.is_some() => {
            return restore_backup(&path, original.as_deref(), closed);
        }
        Err(error) => return Err(error.into()),
    };
    let restored = restore_values(saved, &current, doc, original.as_deref())?;
    if current != restored {
        ensure_closed(closed)?;
        write(&path, &restored)?;
    }
    Ok(())
}

fn restore_backup(
    path: &Path,
    original: Option<&[u8]>,
    closed: &impl Fn() -> bool,
) -> Result<(), Error> {
    if let Some(bytes) = original {
        ensure_closed(closed)?;
        write(path, bytes)?;
    } else if path.try_exists()? {
        return Err(invalid(format!(
            "Arquivo ilegível sem cópia: {}.",
            path.display()
        )));
    }
    Ok(())
}

fn restore_values(
    saved: &SavedFile,
    current: &[u8],
    mut doc: vdf::Document,
    backup: Option<&[u8]>,
) -> Result<Vec<u8>, Error> {
    let file = saved.file;
    let mut bytes = current.to_vec();
    let mut entries = &mut doc.entries;
    for key in file.block() {
        let Some(entry) = entries
            .iter_mut()
            .rev()
            .find(|entry| entry.key.eq_ignore_ascii_case(key))
        else {
            return Err(invalid("Bloco ausente na restauração."));
        };
        let vdf::Value::Block(block) = &mut entry.value else {
            return Err(invalid("Bloco inválido na restauração."));
        };
        entries = block;
    }
    let len = entries.len();
    entries.retain(|entry| {
        saved
            .originals
            .get(&file.key(&entry.key))
            .is_none_or(|originals| originals.contains_key(&entry.key))
    });
    let removed = entries.len() != len;
    for originals in saved.originals.values() {
        for (key, value) in originals {
            if let Some(entry) = entries.iter_mut().rev().find(|entry| entry.key == *key) {
                if entry.value.as_str() == Some(value) {
                    continue;
                }
                entry.value = vdf::Value::Str(value.clone());
            } else {
                entries.push(vdf::Entry::string(key, value));
            }
            if !removed {
                let path: Vec<_> = file.block().iter().copied().chain([key.as_str()]).collect();
                bytes = vdf::set_string(&bytes, &path, value)?;
            }
        }
    }
    if let Some(backup) = backup {
        let original = file.decode(backup)?;
        if doc == original {
            return Ok(backup.to_vec());
        }
    }
    if removed {
        Ok(vdf::to_string(&doc)?.into_bytes())
    } else {
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    thread_local! {
        static INTERRUPT: Cell<Option<usize>> = const { Cell::new(None) };
    }

    pub(super) fn checkpoint() -> io::Result<()> {
        INTERRUPT.with(|point| match point.get() {
            Some(0) => Err(io::Error::other("queda simulada")),
            Some(next) => {
                point.set(Some(next - 1));
                Ok(())
            }
            None => Ok(()),
        })
    }

    const VIDEO: &[u8] = b"\"video.cfg\"\r\n{\r\n\t\"setting.defaultres\" \"1920\"\r\n\t\"setting.mat_vsync\" \"0\"\r\n}\r\n";
    const USER: &[u8] =
        b"\"config\" { \"convars\" { \"sensitivity$1\" \"1.5\" \"unrelated\" \"a\" } }\n";
    const MACHINE: &[u8] = b"\"config\" { \"convars\" { \"volume\" \"0.25\" } }";
    const KEYS: &[u8] = b"\"config\" { \"bindings\" { \"SPACE\" \"+duck\" } }";

    struct Project {
        _root: tempfile::TempDir,
        data: PathBuf,
        user: PathBuf,
        game: PathBuf,
    }

    impl Project {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let data = root.path().join("data");
            let user = root.path().join("userdata/123/730/local/cfg");
            let game = root.path().join("CS2/game/csgo/cfg");
            for path in [&data, &user, &game] {
                fs::create_dir_all(path).unwrap();
            }
            for (file, bytes) in [
                (File::User, USER),
                (File::Machine, MACHINE),
                (File::Keys, KEYS),
                (File::Video, VIDEO),
            ] {
                fs::write(user.join(file.name()), bytes).unwrap();
            }
            Self {
                _root: root,
                data,
                user,
                game,
            }
        }

        fn prepare(&self, gamersclub: bool) -> Result<Session, Error> {
            Session::prepare(
                &self.data,
                self.user.clone(),
                self.game.clone(),
                config(),
                gamersclub,
            )
        }

        fn recover(&self) {
            if let Some(mut session) = Session::load(&self.data).unwrap() {
                session.restore(&self.data, || true).unwrap();
            }
        }

        fn pristine(&self) {
            assert!(!self.data.join(JOURNAL).exists());
            assert!(!self.game.join(CFG).exists());
            for (file, bytes) in [
                (File::User, USER),
                (File::Machine, MACHINE),
                (File::Keys, KEYS),
                (File::Video, VIDEO),
            ] {
                assert_eq!(fs::read(self.user.join(file.name())).unwrap(), bytes);
                assert!(
                    !self
                        .user
                        .join(format!("{}.velocs.bak", file.name()))
                        .exists()
                );
            }
        }
    }

    fn config() -> Config {
        let mut config = Config {
            profile: 1,
            reload: Some("f8".into()),
            ..Default::default()
        };
        config.settings.mouse.sensitivity = Some(2.);
        config.settings.mouse.volume = Some(0.5);
        config.settings.video.defaultres = Some(1280);
        config.settings.video.msaa_samples = Some(4);
        config.settings.binds.insert("space".into(), "+jump".into());
        config
    }

    #[test]
    fn normal_session_restores_bytes_and_leaves_autoexec_alone() {
        let project = Project::new();
        let autoexec = project.game.join(AUTOEXEC_FILE);
        fs::write(&autoexec, b"echo teste").unwrap();
        let mut session = project.prepare(false).unwrap();
        assert!(
            fs::read_to_string(project.game.join(CFG))
                .unwrap()
                .contains("sensitivity \"2\"")
        );
        let video = fs::read(project.user.join(File::Video.name())).unwrap();
        let parsed = vdf::parse_bytes(&video).unwrap();
        assert_eq!(
            parsed.get_str(&["video.cfg", "setting.defaultres"]),
            Some("1280")
        );
        assert_eq!(parsed.get_str(&["video.cfg", "setting.msaa_samples"]), None);
        assert_eq!(fs::read(&autoexec).unwrap(), b"echo teste");
        assert!(session.restore(&project.data, || false).is_err());
        session.restore(&project.data, || true).unwrap();
        assert_eq!(fs::read(&autoexec).unwrap(), b"echo teste");
        project.pristine();
    }

    #[test]
    fn gamersclub_adds_only_one_line_and_preserves_final_newlines() {
        for previous in [
            None,
            Some(b"".as_slice()),
            Some(b"echo a"),
            Some(b"echo a\n"),
            Some(b"echo a\r\necho b"),
            Some(b"echo a\r\n"),
            Some(b"exec velocs\r\n"),
        ] {
            let project = Project::new();
            let path = project.game.join(AUTOEXEC_FILE);
            if let Some(bytes) = previous {
                fs::write(&path, bytes).unwrap();
            }
            project.prepare(true).unwrap();
            let applied = fs::read(&path).unwrap();
            assert_eq!(
                applied
                    .split(|&b| b == b'\n')
                    .filter(|line| is_exec(line))
                    .count(),
                1
            );
            if previous.is_some_and(|bytes| bytes.windows(2).any(|pair| pair == b"\r\n")) {
                assert!(applied.ends_with(b"exec velocs\r\n"));
            }
            project.recover();
            assert_eq!(fsio::read_optional(&path).unwrap().as_deref(), previous);
            project.pristine();
        }

        let project = Project::new();
        let path = project.game.join(AUTOEXEC_FILE);
        fs::write(&path, b"echo a").unwrap();
        project.prepare(true).unwrap();
        fs::write(&path, b"echo a\nexec velocs\necho b\n").unwrap();
        project.recover();
        assert_eq!(fs::read(path).unwrap(), b"echo a\necho b\n");
    }

    #[test]
    fn restores_only_profile_values_and_uses_backup_for_bad_files() {
        let project = Project::new();
        let session = project.prepare(false).unwrap();
        let user = project.user.join(File::User.name());
        let video = project.user.join(File::Video.name());
        let machine = project.user.join(File::Machine.name());
        let keys = project.user.join(File::Keys.name());
        fs::write(
            &user,
            b"config { convars { sensitivity$2 3.0 unrelated b newvar 7 } }",
        )
        .unwrap();
        fs::write(
            &video,
            b"video.cfg { setting.defaultres 1600 setting.mat_vsync 1 }",
        )
        .unwrap();
        fs::write(&machine, b"}").unwrap();
        fs::write(
            &keys,
            b"config { bindings { SPACE <unbound> F8 velocs_reload F +jump } }",
        )
        .unwrap();
        let captured = session.capture();
        assert_eq!(captured.convars["sensitivity"], "3.0");
        assert_eq!(captured.video["setting.defaultres"], "1600");
        assert_eq!(captured.binds.unwrap()["f"], "+jump");
        project.recover();

        let values = read_slots(File::User, Some(&fs::read(user).unwrap())).unwrap();
        assert_eq!(values["sensitivity$1"], "1.5");
        assert!(!values.contains_key("sensitivity$2"));
        assert_eq!(values["unrelated"], "b");
        assert_eq!(values["newvar"], "7");
        let values = read_slots(File::Video, Some(&fs::read(video).unwrap())).unwrap();
        assert_eq!(values["setting.defaultres"], "1920");
        assert_eq!(values["setting.mat_vsync"], "1");
        assert_eq!(fs::read(machine).unwrap(), MACHINE);
        let values = read_slots(File::Keys, Some(&fs::read(keys).unwrap())).unwrap();
        assert_eq!(values["SPACE"], "+duck");
        assert_eq!(values["F"], "+jump");
        assert!(!values.contains_key("F8"));
    }

    #[test]
    fn skips_bad_missing_and_readonly_video() {
        for input in [None, Some(b"invalid".as_slice()), Some(VIDEO)] {
            let project = Project::new();
            let path = project.user.join(File::Video.name());
            let readonly = input == Some(VIDEO);
            if let Some(bytes) = input {
                fs::write(&path, bytes).unwrap();
                if readonly {
                    let mut permissions = fs::metadata(&path).unwrap().permissions();
                    permissions.set_readonly(true);
                    fs::set_permissions(&path, permissions).unwrap();
                }
            } else {
                fs::remove_file(&path).unwrap();
            }
            let session = project.prepare(false).unwrap();
            assert_eq!(session.warnings().len(), 1);
            assert!(!path.with_file_name("cs2_video.txt.velocs.bak").exists());
            project.recover();
            assert_eq!(fsio::read_optional(&path).unwrap().as_deref(), input);
            if readonly {
                fs::remove_file(path).ok();
            }
        }
    }

    #[test]
    fn corrupted_journal_leaves_backups_and_prevents_preparation() {
        let project = Project::new();
        project.prepare(false).unwrap();
        let path = project.data.join(JOURNAL);
        fs::write(&path, b"{").unwrap();
        assert!(Session::load(&project.data).is_err());
        assert!(project.prepare(false).is_err());
        assert_eq!(
            fs::read(project.user.join("cs2_video.txt.velocs.bak")).unwrap(),
            VIDEO
        );
        assert_eq!(fs::read(&path).unwrap(), b"{");
    }

    #[test]
    fn existing_backup_is_preserved_even_without_a_diary() {
        let project = Project::new();
        let backup = project.user.join("cs2_machine_convars.vcfg.velocs.bak");
        fs::write(&backup, b"backup anterior").unwrap();
        assert!(project.prepare(false).is_err());
        assert_eq!(fs::read(backup).unwrap(), b"backup anterior");
        assert!(!project.game.join(CFG).exists());
        assert!(!project.data.join(JOURNAL).exists());
    }

    #[test]
    fn identical_reload_does_not_write_and_new_keys_get_originals() {
        let project = Project::new();
        let mut session = project.prepare(false).unwrap();
        INTERRUPT.set(Some(0));
        assert!(!session.reload(&project.data, config()).unwrap());
        INTERRUPT.set(None);

        let user = project.user.join(File::User.name());
        let path = project.game.join(CFG);
        fs::write(
            &user,
            b"config { convars { sensitivity$1 2 cl_crosshairdot 0 unrelated b } }",
        )
        .unwrap();
        let mut next = config();
        next.settings.crosshair.cl_crosshairdot = Some(true);
        next.reload = Some("f9".into());
        assert!(session.reload(&project.data, next.clone()).unwrap());
        assert!(!session.reload(&project.data, next).unwrap());
        let script = fs::read_to_string(path).unwrap();
        assert!(script.contains("bind \"f9\" \"velocs_reload\""));
        assert!(script.contains("unbind \"f8\""));
        fs::write(
            &user,
            b"config { convars { sensitivity$1 2 cl_crosshairdot 1 unrelated b } }",
        )
        .unwrap();
        project.recover();
        let values = read_slots(File::User, Some(&fs::read(user).unwrap())).unwrap();
        assert_eq!(values["cl_crosshairdot"], "0");
        assert_eq!(values["sensitivity$1"], "1.5");
        assert_eq!(values["unrelated"], "b");
    }

    #[test]
    fn recovers_before_and_after_every_atomic_prepare_write() {
        for step in 0..18 {
            let project = Project::new();
            fs::write(project.game.join(AUTOEXEC_FILE), b"echo a").unwrap();
            INTERRUPT.set(Some(step));
            let result = project.prepare(true);
            INTERRUPT.set(None);
            assert!(result.is_err(), "etapa {step}");
            project.recover();
            assert_eq!(
                fs::read(project.game.join(AUTOEXEC_FILE)).unwrap(),
                b"echo a"
            );
            project.pristine();
        }
    }

    #[test]
    fn recovers_before_and_after_every_reload_write() {
        for step in 0..6 {
            let project = Project::new();
            let mut session = project.prepare(false).unwrap();
            let mut next = config();
            next.reload = Some("f9".into());
            INTERRUPT.set(Some(step));
            let result = session.reload(&project.data, next);
            INTERRUPT.set(None);
            assert!(result.is_err(), "etapa {step}");
            let recovered = Session::load(&project.data).unwrap().unwrap();
            assert_eq!(
                recovered.current().reload.as_deref(),
                Some(if step < 3 { "f8" } else { "f9" })
            );
            project.recover();
            project.pristine();
        }
    }

    #[test]
    fn interrupted_restore_can_be_repeated_at_every_step() {
        for step in 0..18 {
            let project = Project::new();
            let mut session = project.prepare(true).unwrap();
            INTERRUPT.set(Some(step));
            let result = session.restore(&project.data, || true);
            INTERRUPT.set(None);
            assert!(result.is_err(), "etapa {step}");
            project.recover();
            assert!(!project.game.join(AUTOEXEC_FILE).exists());
            project.pristine();
        }
    }
}
