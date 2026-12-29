//! `remote-features.json` e `core/manifest.json`.

use std::{
    fs::{self, File},
    io::Write,
    path::Path,
};

use serde::Serialize;
use serde_json::Value;

use crate::error::{Result, StoreError};

pub const REMOTE_FEATURES_FILE: &str = "remote-features.json";

/// Flags remotas e kill-switch. O `Default` (sem features, sem kill) vale
/// para arquivo ausente ou corrompido.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RemoteFeatures {
    pub features: Vec<String>,
    pub kill: bool,
}

impl RemoteFeatures {
    /// Lê `<user_data>/remote-features.json`. Nunca falha: ausente,
    /// ilegível ou corrompido vira o `Default`. Como no original, itens de
    /// `features` que não são string são descartados e `kill` só vale se for
    /// exatamente `true`.
    pub fn load(user_data: &Path) -> Self {
        let path = user_data.join(REMOTE_FEATURES_FILE);
        let raw = match fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    tracing::warn!(path = %path.display(), error = %e, "remote-features ilegível");
                }
                return Self::default();
            }
        };
        match serde_json::from_str::<Value>(&raw) {
            Ok(value) => Self::from_value(&value),
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "remote-features corrompido");
                Self::default()
            }
        }
    }

    fn from_value(value: &Value) -> Self {
        let features = value
            .get("features")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let kill = value.get("kill") == Some(&Value::Bool(true));
        Self { features, kill }
    }

    /// Grava `<user_data>/remote-features.json` de forma atômica: escreve num
    /// temporário na mesma pasta e renomeia por cima.
    pub fn save(&self, user_data: &Path) -> Result<()> {
        let path = user_data.join(REMOTE_FEATURES_FILE);
        let tmp = user_data.join(format!("{REMOTE_FEATURES_FILE}.tmp"));
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |source| StoreError::Io { path, source }
        };
        fs::create_dir_all(user_data).map_err(io(user_data))?;
        let body = serde_json::to_vec(self).map_err(|e| StoreError::Io {
            path: path.clone(),
            source: e.into(),
        })?;
        let written = File::create(&tmp).and_then(|mut f| {
            f.write_all(&body)?;
            f.sync_all()
        });
        if let Err(source) = written {
            let _ = fs::remove_file(&tmp);
            return Err(StoreError::Io { path: tmp, source });
        }
        if let Err(source) = fs::rename(&tmp, &path) {
            let _ = fs::remove_file(&tmp);
            return Err(StoreError::Io { path, source });
        }
        Ok(())
    }
}

/// Campo `version` de `<user_data>/core/manifest.json`, se o arquivo existe,
/// é JSON e a versão é um inteiro não negativo. O manifest só serve ao
/// updater do original; nenhum outro campo é lido.
pub fn core_manifest_version(user_data: &Path) -> Option<u64> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        version: Option<Value>,
    }
    let raw = fs::read_to_string(user_data.join("core").join("manifest.json")).ok()?;
    let manifest: Manifest = serde_json::from_str(&raw).ok()?;
    manifest.version?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, body: &str) {
        fs::write(dir.join(REMOTE_FEATURES_FILE), body).unwrap();
    }

    #[test]
    fn reads_reference_sample() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), r#"{"features":["clips"],"kill":false}"#);
        let f = RemoteFeatures::load(dir.path());
        assert_eq!(f.features, ["clips"]);
        assert!(!f.kill);
    }

    #[test]
    fn missing_file_is_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(RemoteFeatures::load(dir.path()), RemoteFeatures::default());
        assert_eq!(
            RemoteFeatures::load(&dir.path().join("nao-existe")),
            RemoteFeatures::default()
        );
    }

    #[test]
    fn corrupt_or_odd_files_are_default_or_filtered() {
        let dir = tempfile::tempdir().unwrap();
        for body in [
            "",
            "{",
            "\u{0}\u{1}garbage",
            "[]",
            "null",
            "42",
            r#"{"features":"clips"}"#,
        ] {
            write(dir.path(), body);
            assert_eq!(
                RemoteFeatures::load(dir.path()),
                RemoteFeatures::default(),
                "{body}"
            );
        }
        fs::write(dir.path().join(REMOTE_FEATURES_FILE), [0xff, 0xfe, 0x00]).unwrap();
        assert_eq!(RemoteFeatures::load(dir.path()), RemoteFeatures::default());

        write(dir.path(), r#"{"features":["a",1,null,"b"],"kill":"true"}"#);
        let f = RemoteFeatures::load(dir.path());
        assert_eq!(f.features, ["a", "b"]);
        assert!(!f.kill, "só `true` literal liga o kill");
        write(dir.path(), r#"{"kill":true}"#);
        assert!(RemoteFeatures::load(dir.path()).kill);
    }

    #[test]
    fn directory_in_place_of_file_does_not_panic() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(REMOTE_FEATURES_FILE)).unwrap();
        assert_eq!(RemoteFeatures::load(dir.path()), RemoteFeatures::default());
    }

    #[test]
    fn save_writes_reference_format_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let f = RemoteFeatures {
            features: vec!["clips".into()],
            kill: false,
        };
        f.save(dir.path()).unwrap();
        let raw = fs::read_to_string(dir.path().join(REMOTE_FEATURES_FILE)).unwrap();
        assert_eq!(raw, r#"{"features":["clips"],"kill":false}"#);
        assert_eq!(RemoteFeatures::load(dir.path()), f);
    }

    #[test]
    fn save_replaces_existing_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "lixo");
        let f = RemoteFeatures {
            features: vec![],
            kill: true,
        };
        f.save(dir.path()).unwrap();
        assert_eq!(RemoteFeatures::load(dir.path()), f);
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from(REMOTE_FEATURES_FILE)]);
    }

    #[test]
    fn save_creates_missing_dir_and_errors_when_blocked() {
        let dir = tempfile::tempdir().unwrap();
        RemoteFeatures::default()
            .save(&dir.path().join("a/b"))
            .unwrap();
        assert!(dir.path().join("a/b").join(REMOTE_FEATURES_FILE).is_file());

        // Um arquivo no lugar da pasta: erro tipado, sem pânico.
        let blocker = dir.path().join("arquivo");
        fs::write(&blocker, "x").unwrap();
        assert!(matches!(
            RemoteFeatures::default().save(&blocker),
            Err(StoreError::Io { .. })
        ));
    }

    #[test]
    fn manifest_version_is_read_when_present() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(core_manifest_version(dir.path()), None);
        fs::create_dir(dir.path().join("core")).unwrap();
        let m = dir.path().join("core").join("manifest.json");
        fs::write(&m, r#"{"version":90,"installId":"x","files":{"a":"sha"}}"#).unwrap();
        assert_eq!(core_manifest_version(dir.path()), Some(90));
        fs::write(&m, r#"{"installId":"x"}"#).unwrap();
        assert_eq!(core_manifest_version(dir.path()), None);
        fs::write(&m, r#"{"version":"90"}"#).unwrap();
        assert_eq!(core_manifest_version(dir.path()), None);
        fs::write(&m, "{corrompido").unwrap();
        assert_eq!(core_manifest_version(dir.path()), None);
    }
}
