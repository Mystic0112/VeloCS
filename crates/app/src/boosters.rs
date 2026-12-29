use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use anyhow::{Context, Result};
use csclient_steam::boosters::{Engine, Journal};
use tokio::sync::Mutex;
use tracing::warn;
use windows::Win32::System::SystemInformation::{
    GetLogicalProcessorInformationEx, RelationProcessorCore,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX,
};

#[derive(Clone)]
pub(crate) struct Access {
    data: PathBuf,
    pub gate: Arc<Mutex<()>>,
    pub benchmark_gate: Arc<Mutex<()>>,
}

impl Access {
    pub fn new(data: &Path) -> Self {
        Self {
            data: data.into(),
            gate: Arc::new(Mutex::new(())),
            benchmark_gate: Arc::new(Mutex::new(())),
        }
    }

    pub fn data(&self) -> &Path {
        &self.data
    }

    pub fn engine(&self) -> Result<Engine> {
        open(&self.data.join("fps-boosters.json"))
    }

    pub fn launch_args(&self) -> Vec<String> {
        match self.engine() {
            Ok(engine) => engine.journal().launch_args(),
            Err(error) => {
                warn!("{error:#}");
                Vec::new()
            }
        }
    }
}

fn open(path: &Path) -> Result<Engine> {
    Engine::open(path.into(), decode, encode).context("Não foi possível abrir o diário do FPS+")
}

fn decode(bytes: &[u8]) -> io::Result<Journal> {
    serde_json::from_slice(bytes).map_err(io::Error::other)
}

fn encode(journal: &Journal) -> io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(journal).map_err(io::Error::other)
}

pub(crate) fn physical_cores() -> Option<u32> {
    let mut length = 0;
    // SAFETY: primeiro pedimos o tamanho; depois fornecemos um buffer alinhado com essa capacidade.
    unsafe {
        let _ = GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut length);
        let capacity = usize::try_from(length).ok()?;
        if capacity == 0 {
            return None;
        }
        let mut words = vec![0u64; capacity.div_ceil(size_of::<u64>())];
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(
                words
                    .as_mut_ptr()
                    .cast::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX>(),
            ),
            &mut length,
        )
        .ok()?;
        if length as usize > capacity {
            return None;
        }
        let bytes = std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), length as usize);
        count_cores(bytes)
    }
}

fn count_cores(mut bytes: &[u8]) -> Option<u32> {
    let mut cores = 0u32;
    while !bytes.is_empty() {
        let relation = u32::from_ne_bytes(bytes.get(..4)?.try_into().ok()?);
        let size = u32::from_ne_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
        if relation != RelationProcessorCore.0 as u32 || size < 8 {
            return None;
        }
        bytes = bytes.get(size..)?;
        cores = cores.checked_add(1)?;
    }
    (cores > 0).then_some(cores)
}

pub(crate) struct Worker {
    pub stop: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub handle: Option<thread::JoinHandle<()>>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.cancel.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            warn!("A thread do FPS+ terminou com erro.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_journal_disables_all_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fps-boosters.json");
        for invalid in [b"{".as_slice(), br#"{"version":1,"entries":[{"operation":"LaunchArgs","status":"Pending","reason":"","change":null}]}"#] {
            std::fs::write(&path, invalid).unwrap();
            assert!(open(&path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), invalid);
        }
    }

    #[test]
    fn counts_physical_records_and_rejects_broken_buffers() {
        let row = [0, 0, 0, 0, 12, 0, 0, 0, 1, 2, 3, 4];
        assert_eq!(count_cores(&[row, row].concat()), Some(2));
        assert_eq!(count_cores(&row[..8]), None);
        assert_eq!(count_cores(&[]), None);
    }

    #[test]
    fn reload_recovers_pending_video_before_and_after_the_write() {
        use csclient_steam::boosters::{Operation, Status};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fps-boosters.json");
        let video = dir.path().join("cs2_video.txt");
        let original = br#""video.cfg" { "setting.msaa_samples" "4" }"#;
        let written = br#""video.cfg" { "setting.msaa_samples" "1" }"#;
        let pending = serde_json::json!({
            "version": 1,
            "preset": null,
            "entries": [{
                "operation": "VideoConfig",
                "status": "Pending",
                "reason": "",
                "change": {
                    "target": { "VideoConfig": {
                        "path": video,
                        "preset": "Performance",
                        "keys": [{"key": "setting.msaa_samples", "original": "4", "written": "1"}],
                    }},
                    "undoing": false,
                },
            }],
        });
        for (bytes, status) in [
            (original.as_slice(), Status::Failed),
            (written.as_slice(), Status::Applied),
        ] {
            std::fs::write(&path, serde_json::to_vec(&pending).unwrap()).unwrap();
            std::fs::write(&video, bytes).unwrap();
            open(&path).unwrap().recover().unwrap();
            let reloaded = open(&path).unwrap();
            assert_eq!(
                reloaded
                    .journal()
                    .entry(Operation::VideoConfig)
                    .unwrap()
                    .status,
                status
            );
            assert_eq!(std::fs::read(&video).unwrap(), bytes);
        }
    }
}
