//! Identidade do build, lida de `resources/build_info.json`.

use std::{fs, io, path::Path};

use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildInfo {
    pub version: String,
    pub release_channel: String,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildInfoError {
    #[error("não foi possível ler build_info.json: {0}")]
    Read(#[from] io::Error),
    #[error("build_info.json inválido: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("valor inválido em build_info.json: {0:?}")]
    InvalidValue(String),
}

impl BuildInfo {
    /// Sem o arquivo, o build é de desenvolvimento e usa uma pasta de dados separada
    /// da do CSClient instalado.
    pub fn load(resources_dir: &Path) -> Result<Self, BuildInfoError> {
        match fs::read_to_string(resources_dir.join("build_info.json")) {
            Ok(json) => Self::parse(&json),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::dev()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn dev() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION").into(),
            release_channel: "dev".into(),
        }
    }

    fn parse(json: &str) -> Result<Self, BuildInfoError> {
        let info: Self = serde_json::from_str(json)?;
        // Os dois campos viram nome de pasta.
        for value in [&info.version, &info.release_channel] {
            if !is_safe_component(value) {
                return Err(BuildInfoError::InvalidValue(value.clone()));
            }
        }
        Ok(info)
    }

    /// Nome da pasta em `%APPDATA%`: `csclient` no canal stable, `csclient_<canal>` nos demais.
    pub fn data_dir_name(&self) -> String {
        match self.release_channel.as_str() {
            "stable" => "csclient".into(),
            channel => format!("csclient_{channel}"),
        }
    }
}

fn is_safe_component(value: &str) -> bool {
    value.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !value.ends_with('.')
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_original_format() {
        let info =
            BuildInfo::parse(r#"{"version":"0.1.276","releaseChannel":"stable","coreVersion":90}"#)
                .unwrap();
        assert_eq!(info.version, "0.1.276");
        assert_eq!(info.data_dir_name(), "csclient");
    }

    #[test]
    fn missing_file_means_dev_channel() {
        let dir = tempfile::tempdir().unwrap();
        let info = BuildInfo::load(dir.path()).unwrap();
        assert_eq!(info.data_dir_name(), "csclient_dev");
    }

    #[test]
    fn rejects_values_that_escape_the_folder() {
        for channel in ["../x", "a/b", "a\\\\b", "", ".."] {
            let json = format!(r#"{{"version":"1.0.0","releaseChannel":"{channel}"}}"#);
            assert!(
                matches!(
                    BuildInfo::parse(&json),
                    Err(BuildInfoError::InvalidValue(_))
                ),
                "{channel}"
            );
        }
    }
}
