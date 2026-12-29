//! Resolve `local://`, `csclient-media://` e `csclient-asset://` para arquivos locais,
//! sempre dentro das pastas permitidas.

use std::{
    io,
    path::{Path, PathBuf, absolute},
};

use percent_encoding::percent_decode_str;

#[derive(Debug, Clone)]
pub struct AssetRoots {
    pub app_dir: PathBuf,
    pub public_dir: PathBuf,
    pub user_data: PathBuf,
    pub clips: PathBuf,
    /// Pasta `config` do Steam, quando o Steam foi localizado.
    pub steam_config: Option<PathBuf>,
}

#[derive(Debug, thiserror::Error)]
pub enum AssetError {
    #[error("endereço de asset inválido")]
    InvalidUri,
    #[error("caminho fora das pastas permitidas")]
    Forbidden,
    #[error("arquivo não encontrado")]
    NotFound,
    #[error("falha ao acessar o arquivo: {0}")]
    Io(io::Error),
}

impl From<io::Error> for AssetError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self::NotFound,
            _ => Self::Io(e),
        }
    }
}

impl AssetRoots {
    pub fn resolve(&self, uri: &str) -> Result<PathBuf, AssetError> {
        let (scheme, rest) = uri.split_once("://").ok_or(AssetError::InvalidUri)?;
        match scheme.to_ascii_lowercase().as_str() {
            "local" => resolve_within(&file_path(rest)?, &[&self.app_dir, &self.user_data]),
            "csclient-media" => match rest.strip_prefix("clip/") {
                Some(name) => self.clip(&decode(strip_query(name))?),
                None => {
                    let mut roots = vec![self.user_data.as_path()];
                    roots.extend(self.steam_config.as_deref());
                    resolve_within(&file_path(rest)?, &roots)
                }
            },
            "csclient-asset" => {
                let path = self.public_dir.join(decode(strip_query(rest))?);
                resolve_within(&path, &[&self.public_dir])
            }
            _ => Err(AssetError::InvalidUri),
        }
    }

    fn clip(&self, name: &str) -> Result<PathBuf, AssetError> {
        if !is_clip_name(name) {
            return Err(AssetError::Forbidden);
        }
        resolve_within(&self.clips.join(name), &[&self.clips])
    }
}

/// `[exports/]<nome>.(mp4|jpg)`, com nome em `[A-Za-z0-9_-]+`.
fn is_clip_name(name: &str) -> bool {
    let name = name.strip_prefix("exports/").unwrap_or(name);
    name.rsplit_once('.').is_some_and(|(stem, ext)| {
        matches!(ext, "mp4" | "jpg")
            && !stem.is_empty()
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn decode(value: &str) -> Result<String, AssetError> {
    percent_decode_str(value)
        .decode_utf8()
        .map(Into::into)
        .map_err(|_| AssetError::InvalidUri)
}

fn strip_query(value: &str) -> &str {
    value.split(['?', '#']).next().unwrap_or_default()
}

/// Aceita `C:/x`, `/C:/x` e `c/x` (forma que o Chromium produz ao normalizar a URL).
fn file_path(rest: &str) -> Result<PathBuf, AssetError> {
    let path = decode(rest)?;
    let path = path.strip_prefix('/').unwrap_or(&path);
    Ok(match path.as_bytes() {
        [drive, b'/', ..] if drive.is_ascii_alphabetic() => {
            format!("{}:{}", &path[..1], &path[1..]).into()
        }
        _ => path.into(),
    })
}

/// Confere o caminho duas vezes: antes de tocar no disco, para não acessar nada fora das
/// raízes, e depois de resolver links simbólicos e junctions.
fn resolve_within(path: &Path, roots: &[&Path]) -> Result<PathBuf, AssetError> {
    if !path.is_absolute() {
        return Err(AssetError::Forbidden);
    }
    let path = absolute(path)?;
    for root in roots {
        if !is_inside(&path, &absolute(root)?) {
            continue;
        }
        let real = path.canonicalize()?;
        if is_inside(&real, &root.canonicalize()?) {
            return Ok(real);
        }
    }
    Err(AssetError::Forbidden)
}

/// Compara componente a componente, sem diferenciar maiúsculas, como o Windows.
fn is_inside(path: &Path, root: &Path) -> bool {
    let mut path = path.components();
    root.components().all(|expected| {
        path.next().is_some_and(|found| {
            found.as_os_str().to_string_lossy().to_lowercase()
                == expected.as_os_str().to_string_lossy().to_lowercase()
        })
    })
}

#[cfg(test)]
mod tests {
    use std::{fs, process::Command};

    use super::*;

    struct Fixture {
        dir: tempfile::TempDir,
        roots: AssetRoots,
    }

    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let at = |p: &str| dir.path().join(p);
        for file in [
            "app/public/maps/de dust2.png",
            "data/clips/ace-1.mp4",
            "data/clips/exports/ace-1.mp4",
            "data/secret.sqlite",
            "data-outra/fora.txt",
            "steam/config/avatar.png",
            "steam/fora.txt",
        ] {
            fs::create_dir_all(at(file).parent().unwrap()).unwrap();
            fs::write(at(file), "x").unwrap();
        }
        let roots = AssetRoots {
            app_dir: at("app"),
            public_dir: at("app/public"),
            user_data: at("data"),
            clips: at("data/clips"),
            steam_config: Some(at("steam/config")),
        };
        Fixture { dir, roots }
    }

    impl Fixture {
        fn uri(&self, scheme: &str, path: &str) -> String {
            let path = self.dir.path().join(path);
            format!("{scheme}://{}", path.to_str().unwrap().replace('\\', "/"))
        }
    }

    #[test]
    fn serves_files_inside_the_roots() {
        let f = fixture();
        for uri in [
            "csclient-asset://maps/de%20dust2.png?v=1".into(),
            "csclient-media://clip/ace-1.mp4".into(),
            "csclient-media://clip/exports/ace-1.mp4".into(),
            f.uri("csclient-media", "steam/config/avatar.png"),
            f.uri("local", "app/public/maps/de%20dust2.png"),
            f.uri("local", "DATA/clips/ace-1.mp4"),
        ] {
            assert!(f.roots.resolve(&uri).is_ok(), "{uri}");
        }
    }

    #[test]
    fn accepts_the_drive_letter_without_colon() {
        let f = fixture();
        let uri = f.uri("csclient-media", "steam/config/avatar.png");
        let (scheme, path) = uri.split_once("://").unwrap();
        let normalized = format!("{scheme}://{}", path.replacen(":/", "/", 1));
        assert!(f.roots.resolve(&normalized).is_ok(), "{normalized}");
    }

    #[test]
    fn blocks_everything_outside_the_roots() {
        let f = fixture();
        for uri in [
            "csclient-asset://maps/../../../data/secret.sqlite".into(),
            "csclient-asset://maps/%2e%2e/%2e%2e/%2e%2e/data/secret.sqlite".into(),
            "csclient-asset://C:/Windows/win.ini".into(),
            "csclient-media://clip/../secret.sqlite".into(),
            "csclient-media://clip/ace-1.sqlite".into(),
            f.uri("csclient-media", "steam/fora.txt"),
            f.uri("local", "data/../data-outra/fora.txt"),
            // Prefixo igual não significa estar dentro da pasta.
            f.uri("local", "data-outra/fora.txt"),
            f.uri("local", "steam/config/avatar.png"),
            "local:////servidor/share/x.png".into(),
            "local://relativo.txt".into(),
        ] {
            assert!(
                matches!(f.roots.resolve(&uri), Err(AssetError::Forbidden)),
                "{uri}"
            );
        }
    }

    #[test]
    fn blocks_junctions_that_leave_the_root() {
        let f = fixture();
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(f.dir.path().join("data").join("link"))
            .arg(f.dir.path().join("steam"))
            .status()
            .unwrap();
        assert!(status.success());
        let uri = f.uri("local", "data/link/fora.txt");
        assert!(matches!(f.roots.resolve(&uri), Err(AssetError::Forbidden)));
    }

    #[test]
    fn distinguishes_missing_and_invalid() {
        let f = fixture();
        assert!(matches!(
            f.roots.resolve("csclient-media://clip/nada.mp4"),
            Err(AssetError::NotFound)
        ));
        assert!(matches!(
            f.roots.resolve("file:///C:/x"),
            Err(AssetError::InvalidUri)
        ));
    }
}
