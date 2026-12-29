use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use windows_registry::CURRENT_USER;

use crate::{fsio, registry::is_missing, vdf};

const GPU_KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const DPI_KEY: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Preset {
    #[default]
    Balanced,
    Performance,
    Competitive,
}

impl Preset {
    fn video(self) -> &'static [(&'static str, &'static str)] {
        // VSync desligado nos dois; MSAA 1x para custo menor ou 2x para contornos.
        match self {
            Self::Balanced => &[],
            Self::Performance => &[("setting.mat_vsync", "0"), ("setting.msaa_samples", "1")],
            Self::Competitive => &[("setting.mat_vsync", "0"), ("setting.msaa_samples", "2")],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    GpuPreference,
    DpiAwareness,
    VideoConfig,
    LaunchArgs,
}

impl Operation {
    pub const ALL: [Self; 4] = [
        Self::GpuPreference,
        Self::DpiAwareness,
        Self::VideoConfig,
        Self::LaunchArgs,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Status {
    Pending,
    Applied,
    Skipped,
    Failed,
    Undone,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Target {
    GpuPreference(String),
    DpiAwareness(String),
    VideoConfig {
        path: PathBuf,
        preset: Preset,
        keys: Vec<VideoKey>,
    },
    LaunchArgs(u32),
}

impl Target {
    fn operation(&self) -> Operation {
        match self {
            Self::GpuPreference(_) => Operation::GpuPreference,
            Self::DpiAwareness(_) => Operation::DpiAwareness,
            Self::VideoConfig { .. } => Operation::VideoConfig,
            Self::LaunchArgs(_) => Operation::LaunchArgs,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VideoKey {
    key: String,
    original: String,
    written: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original: Option<Vec<u8>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    written: Vec<u8>,
    undoing: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub operation: Operation,
    pub status: Status,
    pub reason: String,
    change: Option<Change>,
}

impl Entry {
    pub fn holds_change(&self) -> bool {
        self.change.is_some()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Journal {
    version: u32,
    entries: Vec<Entry>,
    preset: Option<Preset>,
}

impl Journal {
    pub fn entry(&self, operation: Operation) -> Option<&Entry> {
        self.entries
            .iter()
            .find(|entry| entry.operation == operation)
    }

    pub fn applied_preset(&self) -> Option<Preset> {
        self.preset
    }

    fn validate(&self) -> io::Result<()> {
        let valid = self.version == 1
            && Operation::ALL.iter().all(|op| {
                self.entries
                    .iter()
                    .filter(|entry| entry.operation == *op)
                    .count()
                    <= 1
            })
            && self.entries.iter().all(|entry| match &entry.change {
                Some(change) => {
                    change.target.operation() == entry.operation
                        && entry.status != Status::Undone
                        && match &change.target {
                            Target::LaunchArgs(n) => {
                                *n > 1 && change.original.is_none() && change.written.is_empty()
                            }
                            Target::VideoConfig { path, preset, keys } => {
                                path.file_name().is_some_and(|name| name == "cs2_video.txt")
                                    && change.original.is_none()
                                    && change.written.is_empty()
                                    && !keys.is_empty()
                                    && keys.iter().enumerate().all(|(i, key)| {
                                        key.original != key.written
                                            && preset
                                                .video()
                                                .contains(&(key.key.as_str(), key.written.as_str()))
                                            && keys[..i].iter().all(|old| old.key != key.key)
                                    })
                            }
                            Target::GpuPreference(name) | Target::DpiAwareness(name) => {
                                !name.is_empty() && decode_string(&change.written).is_ok()
                            }
                        }
                }
                None => !matches!(entry.status, Status::Pending | Status::Applied),
            });
        if valid {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "diário inválido",
            ))
        }
    }

    pub fn launch_args(&self) -> Vec<String> {
        match self.entry(Operation::LaunchArgs) {
            Some(Entry {
                status: Status::Applied,
                change:
                    Some(Change {
                        target: Target::LaunchArgs(threads),
                        ..
                    }),
                ..
            }) => crate::launch::thread_args(*threads),
            _ => Vec::new(),
        }
    }
}

pub struct Engine {
    path: PathBuf,
    encode: fn(&Journal) -> io::Result<Vec<u8>>,
    journal: Journal,
    gpu_key: String,
    dpi_key: String,
}

pub struct Inputs<'a> {
    pub exe: Option<&'a str>,
    pub video: Option<&'a Path>,
    pub cs2_open: &'a dyn Fn() -> io::Result<bool>,
    pub physical_cores: Option<u32>,
    pub preset: Preset,
}

impl Engine {
    pub fn open(
        path: PathBuf,
        decode: fn(&[u8]) -> io::Result<Journal>,
        encode: fn(&Journal) -> io::Result<Vec<u8>>,
    ) -> io::Result<Self> {
        let journal = match fsio::read_optional(&path)? {
            Some(bytes) => {
                let journal = decode(&bytes)?;
                journal.validate()?;
                journal
            }
            None => Journal {
                version: 1,
                entries: Vec::new(),
                preset: None,
            },
        };
        Ok(Self {
            path,
            encode,
            journal,
            gpu_key: GPU_KEY.into(),
            dpi_key: DPI_KEY.into(),
        })
    }

    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    pub fn verify_applied(&self) -> io::Result<()> {
        for entry in &self.journal.entries {
            let Some(change) = &entry.change else {
                continue;
            };
            if entry.status != Status::Applied {
                continue;
            }
            if let Target::VideoConfig { path, keys, .. } = &change.target {
                let current = read_video(path)?;
                let changed = video_keys_where(keys, |key| {
                    video_value(current.as_ref(), key) != Some(&key.written)
                });
                if !changed.is_empty() {
                    return Err(video_conflict(&changed));
                }
            } else if !matches!(change.target, Target::LaunchArgs(_))
                && self.read_registry(&change.target)?.as_deref() != Some(&change.written)
            {
                return Err(io::Error::other(
                    "Um ajuste do FPS+ foi alterado fora do VeloCS.",
                ));
            }
        }
        Ok(())
    }

    fn save(&self) -> io::Result<()> {
        fsio::write_atomic(&self.path, &(self.encode)(&self.journal)?)
    }

    fn save_preset(&mut self, preset: Option<Preset>) -> io::Result<()> {
        if self.journal.preset == preset {
            return Ok(());
        }
        let old = std::mem::replace(&mut self.journal.preset, preset);
        if let Err(error) = self.save() {
            self.journal.preset = old;
            return Err(error);
        }
        Ok(())
    }

    fn record(&mut self, entry: Entry) -> io::Result<()> {
        let index = self
            .journal
            .entries
            .iter()
            .position(|old| old.operation == entry.operation);
        if let Some(index) = index {
            let old = std::mem::replace(&mut self.journal.entries[index], entry);
            if let Err(error) = self.save() {
                self.journal.entries[index] = old;
                return Err(error);
            }
        } else {
            self.journal.entries.push(entry);
            if let Err(error) = self.save() {
                self.journal.entries.pop();
                return Err(error);
            }
        }
        Ok(())
    }

    fn video_blocked(&self) -> io::Result<bool> {
        crate::session::Session::journal_exists(self.path.parent().unwrap_or(Path::new("")))
    }

    // Reconcilia só o diário: nunca repete uma escrita durante a abertura.
    pub fn recover(&mut self) -> io::Result<()> {
        self.recover_pending(self.video_blocked()?)
    }

    fn recover_pending(&mut self, video_blocked: bool) -> io::Result<()> {
        for index in 0..self.journal.entries.len() {
            let entry = &self.journal.entries[index];
            if entry.status != Status::Pending
                || (video_blocked && entry.operation == Operation::VideoConfig)
            {
                continue;
            }
            let change = entry.change.as_ref().expect("pendência sem captura");
            if let Target::VideoConfig { path, preset, keys } = &change.target {
                let current = match read_video(path) {
                    Ok(current) => current,
                    Err(error) => {
                        self.finish(index, Status::Failed, &error.to_string(), true)?;
                        continue;
                    }
                };
                let value = |key: &VideoKey| video_value(current.as_ref(), key);
                let changed = video_keys_where(keys, |key| {
                    value(key) != Some(&key.written)
                        && (!change.undoing || value(key) != Some(&key.original))
                });
                let (status, reason, keep) =
                    if keys.iter().all(|key| value(key) == Some(&key.written)) {
                        (Status::Applied, String::new(), true)
                    } else if keys.iter().all(|key| value(key) == Some(&key.original)) {
                        if change.undoing {
                            (Status::Undone, String::new(), false)
                        } else {
                            (
                                Status::Failed,
                                "A aplicação foi interrompida antes da escrita.".into(),
                                false,
                            )
                        }
                    } else if changed.is_empty() {
                        (
                            Status::Failed,
                            "A restauração do vídeo foi interrompida.".into(),
                            true,
                        )
                    } else {
                        (Status::Failed, video_conflict(&changed).to_string(), true)
                    };
                if change.undoing && status == Status::Failed {
                    let remaining = keys
                        .iter()
                        .filter(|key| value(key) != Some(&key.original))
                        .cloned()
                        .collect();
                    self.record(video_undo_conflict(path, *preset, remaining, reason))?;
                } else {
                    self.finish(index, status, &reason, keep)?;
                }
                continue;
            }
            let (status, reason, keep) = if matches!(change.target, Target::LaunchArgs(_)) {
                // Para argumentos de lançamento, o diário é o estado real.
                if change.undoing {
                    (Status::Undone, "", false)
                } else {
                    (
                        Status::Failed,
                        "A ativação foi interrompida antes de gravar os argumentos.",
                        false,
                    )
                }
            } else {
                let current = self.read_registry(&change.target)?;
                if current.as_deref() == Some(change.written.as_slice()) {
                    (Status::Applied, "", true)
                } else if current == change.original {
                    if change.undoing {
                        (Status::Undone, "", false)
                    } else {
                        (
                            Status::Failed,
                            "A aplicação foi interrompida antes da escrita.",
                            false,
                        )
                    }
                } else {
                    (Status::Failed, "O valor foi alterado fora do VeloCS.", true)
                }
            };
            self.finish(index, status, reason, keep)?;
        }
        Ok(())
    }

    pub fn apply(&mut self, inputs: &Inputs<'_>) -> io::Result<()> {
        let video_blocked = self.video_blocked()?;
        self.recover_pending(video_blocked)?;
        for operation in Operation::ALL {
            if operation == Operation::VideoConfig && video_blocked {
                self.skip_video()?;
                continue;
            }
            if operation == Operation::VideoConfig
                && inputs.preset == Preset::Balanced
                && self
                    .journal
                    .entry(operation)
                    .is_some_and(Entry::holds_change)
            {
                self.finish(
                    self.index(operation),
                    Status::Skipped,
                    "Remova o ajuste de vídeo anterior para usar o Equilibrado.",
                    true,
                )?;
                continue;
            }
            if self.refresh_change(operation)? {
                let entry = self.journal.entry(operation).expect("operação ativa");
                if operation == Operation::VideoConfig {
                    let change = entry.change.as_ref().expect("captura verificada");
                    let same_preset = matches!(&change.target, Target::VideoConfig { path, preset, .. }
                        if Some(path.as_path()) == inputs.video && *preset == inputs.preset);
                    if !same_preset {
                        self.remove_one(operation, inputs.cs2_open)?;
                        if self
                            .journal
                            .entry(operation)
                            .is_some_and(Entry::holds_change)
                        {
                            continue;
                        }
                    } else {
                        continue;
                    }
                } else {
                    continue;
                }
            }

            let prepared = self.prepare(operation, inputs);
            let (status, reason, change) = match prepared {
                Ok(Ok(change)) => (Status::Pending, String::new(), Some(change)),
                Ok(Err(reason)) => (Status::Skipped, reason.into(), None),
                Err(error) => (Status::Failed, error.to_string(), None),
            };
            self.record(Entry {
                operation,
                status,
                reason,
                change,
            })?;
            if status == Status::Pending {
                let index = self.index(operation);
                let change = self.journal.entries[index]
                    .change
                    .as_ref()
                    .expect("captura verificada");
                let result = match &change.target {
                    Target::LaunchArgs(_) => Ok(()),
                    Target::VideoConfig { path, keys, .. } => {
                        replace_video(path, keys, false, inputs.cs2_open).map(drop)
                    }
                    _ => self.replace_registry(
                        &change.target,
                        change.original.as_deref(),
                        Some(&change.written),
                    ),
                };
                match result {
                    Ok(()) => self.finish(index, Status::Applied, "", true)?,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        self.finish(index, Status::Skipped, &error.to_string(), false)?;
                    }
                    Err(error) => self.finish(index, Status::Failed, &error.to_string(), true)?,
                }
            }
        }
        self.save_preset(Some(inputs.preset))
    }

    fn refresh_change(&mut self, operation: Operation) -> io::Result<bool> {
        let Some(entry) = self.journal.entry(operation) else {
            return Ok(false);
        };
        let Some(change) = &entry.change else {
            return Ok(false);
        };
        if matches!(change.target, Target::LaunchArgs(_)) {
            return Ok(true);
        }
        let index = self.index(operation);
        if let Target::VideoConfig { path, keys, .. } = &change.target {
            match read_video(path) {
                Ok(current) => {
                    let value = |key: &VideoKey| video_value(current.as_ref(), key);
                    if keys.iter().all(|key| value(key) == Some(&key.written)) {
                        if entry.status != Status::Applied {
                            self.finish(index, Status::Applied, "", true)?;
                        }
                    } else if (entry.status == Status::Failed || entry.reason == PRO_CONFIG_VIDEO)
                        && keys.iter().all(|key| value(key) == Some(&key.original))
                    {
                        self.finish(index, Status::Undone, "", false)?;
                        return Ok(false);
                    } else {
                        let changed = video_keys_where(keys, |key| {
                            value(key) != Some(&key.written)
                                && (!change.undoing || value(key) != Some(&key.original))
                        });
                        let reason = if changed.is_empty() {
                            "A restauração do vídeo foi interrompida.".into()
                        } else {
                            video_conflict(&changed).to_string()
                        };
                        self.finish(index, Status::Failed, &reason, true)?;
                    }
                }
                Err(error) => self.finish(index, Status::Failed, &error.to_string(), true)?,
            }
            return Ok(true);
        }
        match self.read_registry(&change.target) {
            Ok(current) if current.as_deref() == Some(&change.written) => {
                if entry.status != Status::Applied {
                    self.finish(index, Status::Applied, "", true)?;
                }
                Ok(true)
            }
            Ok(current) if current == change.original && entry.status == Status::Failed => {
                self.finish(index, Status::Undone, "", false)?;
                Ok(false)
            }
            Ok(_) => {
                self.finish(
                    index,
                    Status::Failed,
                    "O valor foi alterado fora do VeloCS.",
                    true,
                )?;
                Ok(true)
            }
            Err(error) => {
                self.finish(index, Status::Failed, &error.to_string(), true)?;
                Ok(true)
            }
        }
    }

    pub fn remove(&mut self, cs2_open: &dyn Fn() -> io::Result<bool>) -> io::Result<()> {
        let video_blocked = self.video_blocked()?;
        self.recover_pending(video_blocked)?;
        for operation in Operation::ALL.into_iter().rev() {
            if operation == Operation::VideoConfig && video_blocked {
                self.skip_video()?;
            } else {
                self.remove_one(operation, cs2_open)?;
            }
        }
        self.save_preset(None)
    }

    fn skip_video(&mut self) -> io::Result<()> {
        let operation = Operation::VideoConfig;
        if self.journal.entry(operation).is_some() {
            self.finish(
                self.index(operation),
                Status::Skipped,
                PRO_CONFIG_VIDEO,
                true,
            )
        } else {
            self.record(Entry {
                operation,
                status: Status::Skipped,
                reason: PRO_CONFIG_VIDEO.into(),
                change: None,
            })
        }
    }

    fn index(&self, operation: Operation) -> usize {
        self.journal
            .entries
            .iter()
            .position(|entry| entry.operation == operation)
            .expect("operação já registrada")
    }

    fn finish(&mut self, index: usize, status: Status, reason: &str, keep: bool) -> io::Result<()> {
        let entry = &mut self.journal.entries[index];
        let old_status = std::mem::replace(&mut entry.status, status);
        let old_reason = std::mem::replace(&mut entry.reason, reason.into());
        let removed = if keep { None } else { entry.change.take() };
        if let Err(error) = self.save() {
            let entry = &mut self.journal.entries[index];
            entry.status = old_status;
            entry.reason = old_reason;
            if removed.is_some() {
                entry.change = removed;
            }
            return Err(error);
        }
        Ok(())
    }

    fn remove_one(
        &mut self,
        operation: Operation,
        cs2_open: &dyn Fn() -> io::Result<bool>,
    ) -> io::Result<()> {
        let Some(index) = self
            .journal
            .entries
            .iter()
            .position(|entry| entry.operation == operation)
        else {
            return Ok(());
        };
        let Some(change) = &self.journal.entries[index].change else {
            return self.finish(index, Status::Undone, "", false);
        };
        if operation == Operation::VideoConfig && cs2_open()? {
            return self.finish(
                index,
                Status::Skipped,
                "Feche o CS2 para restaurar o vídeo.",
                true,
            );
        }
        if matches!(
            change.target,
            Target::GpuPreference(_) | Target::DpiAwareness(_)
        ) {
            match self.read_registry(&change.target) {
                Ok(current) if current == change.original => {
                    return self.finish(
                        index,
                        Status::Undone,
                        "O valor original já estava restaurado.",
                        false,
                    );
                }
                Ok(current) if current.as_deref() == Some(&change.written) => {}
                Ok(_) => {
                    return self.finish(
                        index,
                        Status::Failed,
                        "O valor foi alterado fora do VeloCS.",
                        true,
                    );
                }
                Err(error) => return self.finish(index, Status::Failed, &error.to_string(), true),
            }
        }
        let entry = &mut self.journal.entries[index];
        let change = entry.change.as_mut().expect("captura verificada");
        let was_undoing = std::mem::replace(&mut change.undoing, true);
        if let Err(error) = self.finish(index, Status::Pending, "", true) {
            self.journal.entries[index]
                .change
                .as_mut()
                .expect("captura verificada")
                .undoing = was_undoing;
            return Err(error);
        }
        let change = self.journal.entries[index]
            .change
            .as_ref()
            .expect("captura verificada");
        let result = match &change.target {
            Target::LaunchArgs(_) => Ok(()),
            Target::VideoConfig { path, preset, keys } => {
                match replace_video(path, keys, true, cs2_open) {
                    Ok(changed) if changed.is_empty() => Ok(()),
                    Ok(changed) => {
                        let reason = video_conflict(&changed).to_string();
                        let remaining = keys
                            .iter()
                            .filter(|key| changed.contains(&key.key.as_str()))
                            .cloned()
                            .collect();
                        return self.record(video_undo_conflict(path, *preset, remaining, reason));
                    }
                    Err(error) => Err(error),
                }
            }
            _ => self.replace_registry(
                &change.target,
                Some(&change.written),
                change.original.as_deref(),
            ),
        };
        match result {
            Ok(()) => self.finish(index, Status::Undone, "", false),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.finish(index, Status::Skipped, &error.to_string(), true)
            }
            Err(error) => self.finish(index, Status::Failed, &error.to_string(), true),
        }
    }

    fn prepare(
        &self,
        operation: Operation,
        inputs: &Inputs<'_>,
    ) -> io::Result<Result<Change, &'static str>> {
        let target = match operation {
            Operation::GpuPreference | Operation::DpiAwareness => {
                let Some(exe) = inputs.exe else {
                    return Ok(Err("Executável do CS2 não encontrado."));
                };
                if operation == Operation::GpuPreference {
                    Target::GpuPreference(exe.into())
                } else {
                    Target::DpiAwareness(exe.into())
                }
            }
            Operation::VideoConfig => {
                if inputs.preset.video().is_empty() {
                    return Ok(Err("O preset Equilibrado mantém o vídeo."));
                }
                if (inputs.cs2_open)()? {
                    return Ok(Err("Feche o CS2 para alterar o vídeo."));
                }
                let Some(path) = inputs.video else {
                    return Ok(Err("Conta ativa da Steam não encontrada."));
                };
                match fs::metadata(path) {
                    Ok(meta) if meta.permissions().readonly() => {
                        return Ok(Err("O arquivo de vídeo é somente leitura."));
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        return Ok(Err("Arquivo de vídeo não encontrado."));
                    }
                    Err(e) => return Err(e),
                }
                let Some(video) = read_video(path)? else {
                    return Ok(Err("Arquivo de vídeo não encontrado."));
                };
                let keys = capture_video_keys(&video, inputs.preset);
                if keys.is_empty() {
                    return Ok(Err("Nenhum valor precisa ser alterado."));
                }
                return Ok(Ok(Change {
                    target: Target::VideoConfig {
                        path: path.into(),
                        preset: inputs.preset,
                        keys,
                    },
                    original: None,
                    written: Vec::new(),
                    undoing: false,
                }));
            }
            Operation::LaunchArgs => {
                let Some(threads) = inputs
                    .physical_cores
                    .filter(|n| *n > 0)
                    .and_then(|n| n.checked_add(1))
                else {
                    return Ok(Err("Não foi possível contar os núcleos físicos."));
                };
                Target::LaunchArgs(threads)
            }
        };

        let original = if matches!(target, Target::LaunchArgs(_)) {
            None
        } else {
            self.read_registry(&target)?
        };
        let written = match &target {
            Target::GpuPreference(_) => encode_string(&gpu_string(
                &original
                    .as_deref()
                    .map(decode_string)
                    .transpose()?
                    .unwrap_or_default(),
            )),
            Target::DpiAwareness(_) => {
                let old = original
                    .as_deref()
                    .map(decode_string)
                    .transpose()?
                    .unwrap_or_default();
                let Some(new) = dpi_string(&old) else {
                    return Ok(Err("O executável já tem uma configuração de DPI."));
                };
                encode_string(&new)
            }
            Target::VideoConfig { .. } => unreachable!("vídeo já capturado"),
            Target::LaunchArgs(_) => Vec::new(),
        };
        if original.as_deref() == Some(&written) {
            return Ok(Err("Nenhum valor precisa ser alterado."));
        }
        Ok(Ok(Change {
            target,
            original,
            written,
            undoing: false,
        }))
    }

    fn registry_target<'a, 'b>(&'a self, target: &'b Target) -> (&'a str, &'b str) {
        match target {
            Target::GpuPreference(name) => (&self.gpu_key, name),
            Target::DpiAwareness(name) => (&self.dpi_key, name),
            _ => unreachable!("alvo do Registro"),
        }
    }

    fn read_registry(&self, target: &Target) -> io::Result<Option<Vec<u8>>> {
        let (key, name) = self.registry_target(target);
        match CURRENT_USER
            .open(key)
            .and_then(|key| key.get_value(name))
            .map_err(io::Error::from)
        {
            Ok(value) if value.ty() == windows_registry::Type::String => {
                decode_string(value.as_ref())?;
                Ok(Some(value.as_ref().to_vec()))
            }
            Ok(_) => Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "O valor do Registro não é REG_SZ.",
            )),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn replace_registry(
        &self,
        target: &Target,
        expected: Option<&[u8]>,
        value: Option<&[u8]>,
    ) -> io::Result<()> {
        if self.read_registry(target)?.as_deref() != expected {
            return Err(io::Error::other("O valor foi alterado fora do VeloCS."));
        }
        let (key, name) = self.registry_target(target);
        if let Some(bytes) = value {
            CURRENT_USER
                .create(key)?
                .set_string(name, &decode_string(bytes)?)?;
        } else {
            match CURRENT_USER
                .create(key)
                .and_then(|key| key.remove_value(name))
                .map_err(io::Error::from)
            {
                Ok(()) => {}
                Err(error) if is_missing(&error) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

const PRO_CONFIG_VIDEO: &str = "O PRO Config tem uma sessão ativa e mantém o controle do vídeo.";

fn encode_string(value: &str) -> Vec<u8> {
    value
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn decode_string(bytes: &[u8]) -> io::Result<String> {
    let (words, tail) = bytes.as_chunks::<2>();
    if !tail.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "REG_SZ com tamanho inválido.",
        ));
    }
    let mut units: Vec<_> = words.iter().copied().map(u16::from_le_bytes).collect();
    if units.pop() != Some(0) || units.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "REG_SZ com terminador inválido.",
        ));
    }
    String::from_utf16(&units).map_err(io::Error::other)
}

fn gpu_string(old: &str) -> String {
    let mut updated = String::new();
    let mut replaced = false;
    for (index, part) in old.split(';').enumerate() {
        if index > 0 {
            updated.push(';');
        }
        if part
            .split_once('=')
            .is_some_and(|(key, _)| key.trim().eq_ignore_ascii_case("GpuPreference"))
        {
            updated.push_str("GpuPreference=2");
            replaced = true;
        } else {
            updated.push_str(part);
        }
    }
    if !replaced {
        if !updated.is_empty() && !updated.ends_with(';') {
            updated.push(';');
        }
        updated.push_str("GpuPreference=2;");
    }
    updated
}

fn dpi_string(old: &str) -> Option<String> {
    if old.split_whitespace().any(|flag| {
        [
            "HIGHDPIAWARE",
            "DPIUNAWARE",
            "GDIDPISCALING",
            "SYSTEMDPIAWARE",
            "PERMONITORDPIAWARE",
            "PERMONITORV2",
            "PERPROCESSSYSTEMDPI",
            "DISABLEPERPROCESSSYSTEMDPI",
            "PERPROCESSSYSTEMDPIFORCEOFF",
            "PERPROCESSSYSTEMDPIFORCEON",
        ]
        .iter()
        .any(|dpi| flag.eq_ignore_ascii_case(dpi))
    }) {
        return None;
    }
    Some(if old.trim().is_empty() {
        "~ HIGHDPIAWARE".into()
    } else if old.ends_with(char::is_whitespace) {
        format!("{old}HIGHDPIAWARE")
    } else {
        format!("{old} HIGHDPIAWARE")
    })
}

fn read_video(path: &Path) -> io::Result<Option<vdf::Document>> {
    fsio::read_optional(path)?
        .map(|bytes| vdf::parse_bytes(&bytes).map_err(io::Error::other))
        .transpose()
}

fn capture_video_keys(video: &vdf::Document, preset: Preset) -> Vec<VideoKey> {
    preset
        .video()
        .iter()
        .filter_map(|&(key, written)| {
            let original = video.get_str(&["video.cfg", key])?;
            (original != written).then(|| VideoKey {
                key: key.into(),
                original: original.into(),
                written: written.into(),
            })
        })
        .collect()
}

fn video_value<'a>(video: Option<&'a vdf::Document>, key: &VideoKey) -> Option<&'a str> {
    video?.get_str(&["video.cfg", &key.key])
}

fn video_keys_where(keys: &[VideoKey], predicate: impl Fn(&VideoKey) -> bool) -> Vec<&str> {
    keys.iter()
        .filter(|key| predicate(key))
        .map(|key| key.key.as_str())
        .collect()
}

fn video_conflict(keys: &[&str]) -> io::Error {
    io::Error::other(format!(
        "O vídeo foi alterado fora do VeloCS nas chaves: {}.",
        keys.join(", ")
    ))
}

fn video_undo_conflict(path: &Path, preset: Preset, keys: Vec<VideoKey>, reason: String) -> Entry {
    Entry {
        operation: Operation::VideoConfig,
        status: Status::Failed,
        reason,
        change: Some(Change {
            target: Target::VideoConfig {
                path: path.into(),
                preset,
                keys,
            },
            original: None,
            written: Vec::new(),
            undoing: true,
        }),
    }
}

fn replace_video<'a>(
    path: &Path,
    keys: &'a [VideoKey],
    undoing: bool,
    cs2_open: &dyn Fn() -> io::Result<bool>,
) -> io::Result<Vec<&'a str>> {
    if cs2_open()? {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Feche o CS2 para alterar o vídeo.",
        ));
    }
    let Some(current) = fsio::read_optional(path)? else {
        return Err(video_conflict(&video_keys_where(keys, |_| true)));
    };
    let video = vdf::parse_bytes(&current).map_err(io::Error::other)?;
    let value = |key: &VideoKey| video_value(Some(&video), key);
    let changed = video_keys_where(keys, |key| {
        value(key) != Some(&key.original) && (!undoing || value(key) != Some(&key.written))
    });
    if !undoing && !changed.is_empty() {
        return Err(video_conflict(&changed));
    }
    let mut updated = None;
    for key in keys {
        let (expected, new) = if undoing {
            (&key.written, &key.original)
        } else {
            (&key.original, &key.written)
        };
        if value(key) == Some(expected) {
            updated = Some(
                vdf::set_string(
                    updated.as_deref().unwrap_or(&current),
                    &["video.cfg", &key.key],
                    new,
                )
                .map_err(io::Error::other)?,
            );
        }
    }
    if let Some(updated) = updated {
        if fs::metadata(path)?.permissions().readonly() {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "O arquivo de vídeo é somente leitura.",
            ));
        }
        fsio::write_atomic(path, &updated)?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: &[u8] = b"\"video.cfg\"\r\n{\r\n  \"setting.msaa_samples\" \"4\" // original\r\n  \"setting.defaultres\" \"1280\"\r\n}\r\n";

    fn video_bytes(original: &[u8], preset: Preset) -> io::Result<Vec<u8>> {
        let video = vdf::parse_bytes(original).map_err(io::Error::other)?;
        capture_video_keys(&video, preset)
            .iter()
            .try_fold(original.to_vec(), |bytes, key| {
                vdf::set_string(&bytes, &["video.cfg", &key.key], &key.written)
                    .map_err(io::Error::other)
            })
    }

    fn engine(dir: &Path) -> Engine {
        Engine::open(
            dir.join("journal"),
            |_| unreachable!(),
            |_| Ok(b"test".to_vec()),
        )
        .unwrap()
    }

    fn inputs(video: Option<&Path>) -> Inputs<'_> {
        Inputs {
            exe: None,
            video,
            cs2_open: &|| Ok(false),
            physical_cores: Some(8),
            preset: Preset::Performance,
        }
    }

    #[test]
    fn video_and_launch_restore_and_double_apply_keeps_capture() {
        let tmp = tempfile::tempdir().unwrap();
        let video = tmp.path().join("cs2_video.txt");
        fs::write(&video, VIDEO).unwrap();
        let mut engine = engine(tmp.path());
        engine.apply(&inputs(Some(&video))).unwrap();
        let modified = fs::read(&video).unwrap();
        assert_eq!(modified, video_bytes(VIDEO, Preset::Performance).unwrap());
        assert_eq!(engine.journal().launch_args(), ["-threads", "9"]);
        engine.apply(&inputs(Some(&video))).unwrap();
        engine
            .apply(&Inputs {
                preset: Preset::Competitive,
                ..inputs(Some(&video))
            })
            .unwrap();
        let competitive = video_bytes(VIDEO, Preset::Competitive).unwrap();
        assert_eq!(fs::read(&video).unwrap(), competitive);
        engine
            .apply(&Inputs {
                preset: Preset::Balanced,
                ..inputs(Some(&video))
            })
            .unwrap();
        assert_eq!(fs::read(&video).unwrap(), competitive);
        assert_eq!(
            engine
                .journal()
                .entry(Operation::VideoConfig)
                .unwrap()
                .status,
            Status::Skipped
        );
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(fs::read(&video).unwrap(), VIDEO);
        assert_eq!(
            engine
                .journal()
                .entry(Operation::VideoConfig)
                .unwrap()
                .status,
            Status::Undone
        );
        assert!(engine.journal().launch_args().is_empty());
    }

    #[test]
    fn pro_config_journal_skips_video_apply_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let session = tmp.path().join("pro-config-session.json");
        let video = tmp.path().join("cs2_video.txt");
        fs::write(&video, VIDEO).unwrap();
        let mut engine = engine(tmp.path());
        let input = inputs(Some(&video));
        let assert_skipped = |engine: &Engine, expected: &[u8], captured: bool| {
            let entry = engine.journal().entry(Operation::VideoConfig).unwrap();
            assert_eq!(entry.status, Status::Skipped);
            assert_eq!(entry.reason, PRO_CONFIG_VIDEO);
            assert_eq!(entry.holds_change(), captured);
            assert_eq!(fs::read(&video).unwrap(), expected);
        };

        fs::write(&session, b"{}").unwrap();
        engine.apply(&input).unwrap();
        assert_skipped(&engine, VIDEO, false);
        assert_eq!(engine.journal().launch_args(), ["-threads", "9"]);

        fs::remove_file(&session).unwrap();
        engine.apply(&input).unwrap();
        let boosted = fs::read(&video).unwrap();
        assert_ne!(boosted, VIDEO);

        fs::write(&session, b"{}").unwrap();
        let profile_video = video_bytes(VIDEO, Preset::Competitive).unwrap();
        fs::write(&video, &profile_video).unwrap();
        engine.apply(&input).unwrap();
        assert_skipped(&engine, &profile_video, true);
        engine.remove(&|| Ok(false)).unwrap();
        assert_skipped(&engine, &profile_video, true);
        assert!(engine.journal().launch_args().is_empty());

        fs::write(&video, boosted).unwrap();
        fs::remove_file(&session).unwrap();
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(fs::read(&video).unwrap(), VIDEO);
    }

    #[test]
    fn video_skips_missing_open_and_readonly() {
        let tmp = tempfile::tempdir().unwrap();
        let video = tmp.path().join("cs2_video.txt");
        let mut engine = engine(tmp.path());
        for open in [false, true, false] {
            if open {
                fs::write(&video, VIDEO).unwrap();
                let mut permissions = fs::metadata(&video).unwrap().permissions();
                permissions.set_readonly(true);
                fs::set_permissions(&video, permissions).unwrap();
            }
            engine
                .apply(&Inputs {
                    cs2_open: &|| Ok(open),
                    physical_cores: None,
                    ..inputs(Some(&video))
                })
                .unwrap();
            let entry = engine.journal().entry(Operation::VideoConfig).unwrap();
            assert_eq!(entry.status, Status::Skipped);
            assert!(!entry.reason.is_empty());
            assert!(engine.journal().launch_args().is_empty());
        }
    }

    #[test]
    fn undo_and_reapply_preserve_external_video_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let video = tmp.path().join("cs2_video.txt");
        fs::write(
            &video,
            br#""video.cfg" { "setting.msaa_samples" "4" "setting.mat_vsync" "1" }"#,
        )
        .unwrap();
        let mut engine = engine(tmp.path());
        let input = inputs(Some(&video));
        engine.apply(&input).unwrap();
        let rewritten = b"\xef\xbb\xbf\"video.cfg\"\r\n{\r\n\"setting.mat_vsync\" \"0\" // \xff\r\n\"setting.msaa_samples\" \"1\"\r\n\"setting.defaultres\" \"1920\"\r\n}";
        fs::write(&video, rewritten).unwrap();
        engine.verify_applied().unwrap();
        engine.apply(&input).unwrap();
        assert_eq!(fs::read(&video).unwrap(), rewritten);

        let external = b"\xef\xbb\xbf\"video.cfg\"\r\n{\r\n\"setting.mat_vsync\" \"0\" // \xff\r\n\"setting.msaa_samples\" \"8\"\r\n\"setting.defaultres\" \"1920\"\r\n}";
        let restored = b"\xef\xbb\xbf\"video.cfg\"\r\n{\r\n\"setting.mat_vsync\" \"1\" // \xff\r\n\"setting.msaa_samples\" \"8\"\r\n\"setting.defaultres\" \"1920\"\r\n}";
        fs::write(&video, external).unwrap();
        let error = engine.verify_applied().unwrap_err().to_string();
        assert!(error.contains("setting.msaa_samples"));
        assert!(!error.contains("setting.mat_vsync"));
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(fs::read(&video).unwrap(), restored);
        engine.apply(&input).unwrap();
        assert_eq!(fs::read(&video).unwrap(), restored);
        let entry = engine.journal().entry(Operation::VideoConfig).unwrap();
        assert_eq!(entry.status, Status::Failed);
        assert!(entry.reason.contains("alterado fora"));
        assert!(entry.reason.contains("setting.msaa_samples"));
        assert!(!entry.reason.contains("setting.mat_vsync"));

        fs::write(&video, external).unwrap();
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(fs::read(video).unwrap(), external);
    }

    #[test]
    fn recovery_distinguishes_before_write_after_write_and_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let video = tmp.path().join("cs2_video.txt");
        fs::write(&video, VIDEO).unwrap();
        let mut engine = engine(tmp.path());
        let input = inputs(Some(&video));
        for (undoing, current, expected) in [
            (false, VIDEO.to_vec(), Status::Failed),
            (
                false,
                br#""video.cfg" { "setting.defaultres" "1920" "setting.msaa_samples" "1" }"#
                    .to_vec(),
                Status::Applied,
            ),
            (
                true,
                br#""video.cfg" { "setting.msaa_samples" "4" "setting.defaultres" "1920" }"#
                    .to_vec(),
                Status::Undone,
            ),
            (
                true,
                video_bytes(VIDEO, Preset::Performance).unwrap(),
                Status::Applied,
            ),
            (
                true,
                br#""video.cfg" { "setting.defaultres" "1920" }"#.to_vec(),
                Status::Failed,
            ),
        ] {
            fs::write(&video, VIDEO).unwrap();
            let mut change = engine
                .prepare(Operation::VideoConfig, &input)
                .unwrap()
                .unwrap();
            change.undoing = undoing;
            engine
                .record(Entry {
                    operation: Operation::VideoConfig,
                    status: Status::Pending,
                    reason: String::new(),
                    change: Some(change),
                })
                .unwrap();
            fs::write(&video, &current).unwrap();
            engine.recover().unwrap();
            assert_eq!(
                engine
                    .journal()
                    .entry(Operation::VideoConfig)
                    .unwrap()
                    .status,
                expected
            );
            assert_eq!(fs::read(&video).unwrap(), current);
        }
    }

    #[test]
    fn recovery_reports_conflicts_and_keeps_the_remaining_video_changes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("cs2_video.txt");
        let original = br#""video.cfg" { "setting.mat_vsync" "1" "setting.msaa_samples" "4" }"#;
        let current = br#""video.cfg" { "setting.mat_vsync" "1" "setting.msaa_samples" "8" }"#;
        fs::write(&path, original).unwrap();
        let mut engine = engine(tmp.path());
        let mut change = engine
            .prepare(Operation::VideoConfig, &inputs(Some(&path)))
            .unwrap()
            .unwrap();
        change.undoing = true;
        engine
            .record(Entry {
                operation: Operation::VideoConfig,
                status: Status::Pending,
                reason: String::new(),
                change: Some(change),
            })
            .unwrap();
        fs::write(&path, current).unwrap();

        engine.recover().unwrap();
        let entry = engine.journal().entry(Operation::VideoConfig).unwrap();
        assert_eq!(entry.status, Status::Failed);
        assert!(entry.reason.contains("setting.msaa_samples"));
        assert!(!entry.reason.contains("setting.mat_vsync"));
        assert_eq!(fs::read(&path).unwrap(), current);

        let rewritten = br#""video.cfg" { "setting.mat_vsync" "0" "setting.msaa_samples" "1" }"#;
        fs::write(&path, rewritten).unwrap();
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            br#""video.cfg" { "setting.mat_vsync" "0" "setting.msaa_samples" "4" }"#
        );
    }

    #[test]
    fn only_the_allowed_existing_video_keys_change() {
        assert!(Preset::Balanced.video().is_empty());
        for preset in [Preset::Balanced, Preset::Performance, Preset::Competitive] {
            for &(key, _) in preset.video() {
                assert!(["setting.msaa_samples", "setting.mat_vsync"].contains(&key));
            }
            let expected = match preset {
                Preset::Balanced => "4",
                Preset::Performance => "1",
                Preset::Competitive => "2",
            };
            let updated = video_bytes(VIDEO, preset).unwrap();
            assert_eq!(
                updated,
                String::from_utf8_lossy(VIDEO)
                    .replace("\"4\"", &format!("\"{expected}\""))
                    .as_bytes()
            );
        }
    }

    #[test]
    fn parses_registry_settings_without_dropping_unrelated_flags() {
        assert_eq!(
            gpu_string("Other=1;gpuPreference=1;X=3;"),
            "Other=1;GpuPreference=2;X=3;"
        );
        assert_eq!(gpu_string("Other=1"), "Other=1;GpuPreference=2;");
        assert_eq!(
            dpi_string("~ WIN8RTM ").as_deref(),
            Some("~ WIN8RTM HIGHDPIAWARE")
        );
        assert_eq!(dpi_string("~ gdidpiscaling DPIUNAWARE"), None);
    }

    #[test]
    fn hkcu_capture_restore_missing_value_and_external_change() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = crate::registry::TestKey::new("boosters");
        let mut engine = engine(tmp.path());
        engine.gpu_key = format!(r"{}\Gpu", registry.0);
        engine.dpi_key = format!(r"{}\Layers", registry.0);
        let exe = tmp.path().join("cs2.exe");
        let exe = exe.to_str().unwrap();
        assert_eq!(
            engine
                .read_registry(&Target::GpuPreference(exe.into()))
                .unwrap(),
            None
        );
        let gpu = CURRENT_USER.create(&engine.gpu_key).unwrap();
        let dpi = CURRENT_USER.create(&engine.dpi_key).unwrap();
        let original = "Outra=ação;GpuPreference=1;";
        gpu.set_string(exe, original).unwrap();
        let input = Inputs {
            exe: Some(exe),
            preset: Preset::Balanced,
            ..inputs(None)
        };
        engine.apply(&input).unwrap();
        assert_eq!(gpu.get_string(exe).unwrap(), "Outra=ação;GpuPreference=2;");
        assert_eq!(dpi.get_string(exe).unwrap(), "~ HIGHDPIAWARE");
        engine.apply(&input).unwrap();
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(gpu.get_string(exe).unwrap(), original);
        assert!(is_missing(&io::Error::from(
            dpi.get_string(exe).unwrap_err()
        )));

        dpi.set_string(exe, "~ WIN7RTM").unwrap();
        engine.apply(&input).unwrap();
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(dpi.get_string(exe).unwrap(), "~ WIN7RTM");
        dpi.set_string(exe, "~ DPIUNAWARE").unwrap();
        engine.apply(&input).unwrap();
        assert_eq!(
            engine
                .journal()
                .entry(Operation::DpiAwareness)
                .unwrap()
                .status,
            Status::Skipped
        );
        gpu.set_string(exe, "GpuPreference=0;").unwrap();
        engine.remove(&|| Ok(false)).unwrap();
        assert_eq!(gpu.get_string(exe).unwrap(), "GpuPreference=0;");
        assert_eq!(
            engine
                .journal()
                .entry(Operation::GpuPreference)
                .unwrap()
                .status,
            Status::Failed
        );
    }
}
