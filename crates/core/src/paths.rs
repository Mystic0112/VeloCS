//! Pastas do app, equivalentes ao `userData` do Electron.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use crate::build_info::BuildInfo;

#[derive(Debug, Clone)]
pub struct AppPaths {
    pub user_data: PathBuf,
    /// Dados que valem só para esta versão.
    pub versioned: PathBuf,
    pub logs: PathBuf,
    pub clips: PathBuf,
}

#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    #[error("a variável APPDATA não está definida")]
    NoAppData,
    #[error("recusado: pasta de dados no perfil SYSTEM ({0})")]
    SystemProfile(PathBuf),
    #[error("não foi possível criar {0}: {1}")]
    Create(PathBuf, io::Error),
}

impl AppPaths {
    /// Usa `USER_DATA_DIR` como base, se definida; senão `%APPDATA%`.
    pub fn from_env(build: &BuildInfo) -> Result<Self, PathsError> {
        let base = ["USER_DATA_DIR", "APPDATA"]
            .into_iter()
            .filter_map(env::var_os)
            .find(|v| !v.is_empty())
            .ok_or(PathsError::NoAppData)?;
        Self::new(Path::new(&base), build)
    }

    pub fn new(base: &Path, build: &BuildInfo) -> Result<Self, PathsError> {
        let user_data = base.join(build.data_dir_name());
        if is_system_profile(&user_data) {
            return Err(PathsError::SystemProfile(user_data));
        }
        Ok(Self {
            versioned: user_data.join(&build.version),
            logs: user_data.join("logs"),
            clips: user_data.join("clips"),
            user_data,
        })
    }

    pub fn create_dirs(&self) -> Result<(), PathsError> {
        for dir in [&self.versioned, &self.logs] {
            fs::create_dir_all(dir).map_err(|e| PathsError::Create(dir.clone(), e))?;
        }
        Ok(())
    }
}

fn is_system_profile(path: &Path) -> bool {
    let path = path.to_string_lossy().replace('/', "\\").to_lowercase();
    path.contains("\\windows\\system32\\config\\systemprofile\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_creates_the_layout() {
        let base = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(base.path(), &BuildInfo::dev()).unwrap();
        paths.create_dirs().unwrap();
        assert_eq!(paths.user_data, base.path().join("csclient_dev"));
        assert!(paths.logs.is_dir());
        assert!(paths.versioned.is_dir());
    }

    #[test]
    fn refuses_the_system_profile() {
        let base = Path::new("C:/Windows/System32/config/systemprofile/AppData/Roaming");
        assert!(matches!(
            AppPaths::new(base, &BuildInfo::dev()),
            Err(PathsError::SystemProfile(_))
        ));
    }
}
