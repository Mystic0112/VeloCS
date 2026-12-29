use std::{
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use windows_registry::CURRENT_USER;

use crate::{fsio, vdf};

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
    VideoConfig(PathBuf),
    LaunchArgs(u32),
}

impl Target {
    fn operation(&self) -> Operation {
        match self {
            Self::GpuPreference(_) => Operation::GpuPreference,
            Self::DpiAwareness(_) => Operation::DpiAwareness,
            Self::VideoConfig(_) => Operation::VideoConfig,
            Self::LaunchArgs(_) => Operation::LaunchArgs,
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    target: Target,
    original: Option<Vec<u8>>,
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
                            Target::VideoConfig(path) => {
                                path.file_name().is_some_and(|name| name == "cs2_video.txt")
                                    && change.original.is_some()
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
            if let Some(change) = &entry.change
                && entry.status == Status::Applied
                && !matches!(change.target, Target::LaunchArgs(_))
                && self.read(&change.target)?.as_deref() != Some(&change.written)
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

    // Reconcilia só o diário: nunca repete uma escrita durante a abertura.
    pub fn recover(&mut self) -> io::Result<()> {
        for index in 0..self.journal.entries.len() {
            let entry = &self.journal.entries[index];
            if entry.status != Status::Pending {
                continue;
            }
            let change = entry.change.as_ref().expect("pendência sem captura");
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
                let current = self.read(&change.target)?;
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
        self.recover()?;
        for operation in Operation::ALL {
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
                    let same_video = matches!(&change.target, Target::VideoConfig(path)
                        if Some(path.as_path()) == inputs.video);
                    let same_preset = same_video
                        && !inputs.preset.video().is_empty()
                        && video_bytes(&change.written, inputs.preset)? == change.written;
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
                let result = if matches!(change.target, Target::LaunchArgs(_)) {
                    Ok(())
                } else {
                    self.replace(
                        &change.target,
                        change.original.as_deref(),
                        Some(&change.written),
                        inputs.cs2_open,
                    )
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
        match self.read(&change.target) {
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
        self.recover()?;
        for operation in Operation::ALL.into_iter().rev() {
            self.remove_one(operation, cs2_open)?;
        }
        self.save_preset(None)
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
        let launch = matches!(change.target, Target::LaunchArgs(_));
        if !launch {
            match self.read(&change.target) {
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
        change.undoing = true;
        if let Err(error) = self.finish(index, Status::Pending, "", true) {
            self.journal.entries[index]
                .change
                .as_mut()
                .expect("captura verificada")
                .undoing = false;
            return Err(error);
        }
        let change = self.journal.entries[index]
            .change
            .as_ref()
            .expect("captura verificada");
        let result = if launch {
            Ok(())
        } else {
            self.replace(
                &change.target,
                Some(&change.written),
                change.original.as_deref(),
                cs2_open,
            )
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
                Target::VideoConfig(path.into())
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

        let original = self.read(&target)?;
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
            Target::VideoConfig(_) => {
                let Some(old) = &original else {
                    return Ok(Err("Arquivo de vídeo não encontrado."));
                };
                video_bytes(old, inputs.preset)?
            }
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

    fn read(&self, target: &Target) -> io::Result<Option<Vec<u8>>> {
        match target {
            Target::VideoConfig(path) => fsio::read_optional(path),
            Target::LaunchArgs(_) => Ok(None),
            _ => {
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
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(e) => Err(e),
                }
            }
        }
    }

    fn replace(
        &self,
        target: &Target,
        expected: Option<&[u8]>,
        value: Option<&[u8]>,
        cs2_open: &dyn Fn() -> io::Result<bool>,
    ) -> io::Result<()> {
        if self.read(target)?.as_deref() != expected {
            return Err(io::Error::other("O valor foi alterado fora do VeloCS."));
        }
        match target {
            Target::VideoConfig(path) => {
                if cs2_open()? {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Feche o CS2 para alterar o vídeo.",
                    ));
                }
                if fs::metadata(path)?.permissions().readonly() {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "O arquivo de vídeo é somente leitura.",
                    ));
                }
                fsio::write_atomic(path, value.expect("vídeo existente"))
            }
            Target::LaunchArgs(_) => unreachable!("argumentos ficam no diário"),
            _ => {
                let (key, name) = self.registry_target(target);
                match value {
                    Some(bytes) => CURRENT_USER
                        .create(key)?
                        .set_string(name, &decode_string(bytes)?)?,
                    None => CURRENT_USER.create(key)?.remove_value(name)?,
                }
                Ok(())
            }
        }
    }
}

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

fn video_bytes(original: &[u8], preset: Preset) -> io::Result<Vec<u8>> {
    let video = vdf::parse_bytes(original).map_err(io::Error::other)?;
    let mut updated = original.to_vec();
    for &(key, value) in preset.video() {
        let path = ["video.cfg", key];
        if video.get_str(&path).is_some_and(|old| old != value) {
            updated = vdf::set_string(&updated, &path, value).map_err(io::Error::other)?;
        }
    }
    Ok(updated)
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: &[u8] = b"\"video.cfg\"\r\n{\r\n  \"setting.msaa_samples\" \"4\" // original\r\n  \"setting.defaultres\" \"1280\"\r\n}\r\n";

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
        fs::write(&video, VIDEO).unwrap();
        let mut engine = engine(tmp.path());
        let input = inputs(Some(&video));
        engine.apply(&input).unwrap();
        let external = b"\"video.cfg\" { \"setting.msaa_samples\" \"8\" }";
        fs::write(&video, external).unwrap();
        assert!(engine.verify_applied().is_err());
        engine.remove(&|| Ok(false)).unwrap();
        engine.apply(&input).unwrap();
        assert_eq!(fs::read(video).unwrap(), external);
        let entry = engine.journal().entry(Operation::VideoConfig).unwrap();
        assert_eq!(entry.status, Status::Failed);
        assert!(entry.reason.contains("alterado fora"));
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
                video_bytes(VIDEO, Preset::Performance).unwrap(),
                Status::Applied,
            ),
            (true, VIDEO.to_vec(), Status::Undone),
            (
                true,
                video_bytes(VIDEO, Preset::Performance).unwrap(),
                Status::Applied,
            ),
            (true, b"alternativo".to_vec(), Status::Failed),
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

    struct TestRegistry(String);

    impl Drop for TestRegistry {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.0);
        }
    }

    #[test]
    fn hkcu_capture_restore_missing_value_and_external_change() {
        let tmp = tempfile::tempdir().unwrap();
        let registry = TestRegistry(format!(
            r"Software\VeloCS_Boosters_Test_{}_{}",
            std::process::id(),
            tmp.path().file_name().unwrap().to_string_lossy()
        ));
        let mut engine = engine(tmp.path());
        engine.gpu_key = format!(r"{}\Gpu", registry.0);
        engine.dpi_key = format!(r"{}\Layers", registry.0);
        let gpu = CURRENT_USER.create(&engine.gpu_key).unwrap();
        let dpi = CURRENT_USER.create(&engine.dpi_key).unwrap();
        let exe = tmp.path().join("cs2.exe");
        let exe = exe.to_str().unwrap();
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
        assert_eq!(
            io::Error::from(dpi.get_string(exe).unwrap_err()).kind(),
            io::ErrorKind::NotFound
        );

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
