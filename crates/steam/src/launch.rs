//! Launch options do CS2 (AppID 730) em `userdata/<id>/config/localconfig.vdf` (T4.3).
//!
//! O app original só LÊ esse valor (e repassa como argumentos ao iniciar o
//! jogo). Aqui também gravamos, por pedido do projeto. A Steam regrava o
//! arquivo ao fechar, então a escrita é recusada com a Steam aberta.

use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{
    fsio::{read_optional, write_with_backup},
    vdf::{self, EditError, VdfError},
};

/// Caminho da chave dentro do `localconfig.vdf`.
pub const LAUNCH_OPTIONS_PATH: [&str; 7] = [
    "UserLocalConfigStore",
    "Software",
    "Valve",
    "Steam",
    "apps",
    "730",
    "LaunchOptions",
];

#[derive(Debug, thiserror::Error)]
pub enum LaunchOptionsError {
    #[error("a Steam está aberta e regrava o localconfig.vdf ao fechar; feche-a antes")]
    SteamRunning,
    #[error("as launch options não podem ter quebra de linha nem caractere nulo")]
    InvalidValue,
    #[error("falha de E/S em {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{path}: {source}")]
    Vdf {
        path: PathBuf,
        #[source]
        source: VdfError,
    },
    #[error("{path}: {source}")]
    Edit {
        path: PathBuf,
        #[source]
        source: EditError,
    },
}

/// Valor bruto de `LaunchOptions`; `None` se o arquivo ou a chave não existem.
pub fn read_launch_options(localconfig: &Path) -> Result<Option<String>, LaunchOptionsError> {
    let Some(bytes) = read_optional(localconfig).map_err(|source| LaunchOptionsError::Io {
        path: localconfig.to_path_buf(),
        source,
    })?
    else {
        return Ok(None);
    };
    let doc = vdf::parse_bytes(&bytes).map_err(|source| LaunchOptionsError::Vdf {
        path: localconfig.to_path_buf(),
        source,
    })?;
    Ok(doc.get_str(&LAUNCH_OPTIONS_PATH).map(str::to_string))
}

/// Separa por espaço em branco, como o app original (`trim().split(/\s+/)`):
/// sem tratar aspas.
pub fn launch_option_args(raw: &str) -> Vec<String> {
    raw.split_whitespace().map(str::to_string).collect()
}

pub(crate) fn thread_args(threads: u32) -> Vec<String> {
    vec!["-threads".into(), threads.to_string()]
}

/// Define as launch options, preservando o resto do arquivo byte a byte.
///
/// `is_steam_running` é consultada antes de qualquer leitura ou escrita; se a
/// Steam estiver aberta, devolve [`LaunchOptionsError::SteamRunning`]. Se o
/// arquivo já existia, faz backup antes da primeira alteração. Devolve `true`
/// se o arquivo mudou. `""` limpa as opções.
pub fn set_launch_options(
    localconfig: &Path,
    options: &str,
    is_steam_running: impl FnOnce() -> bool,
) -> Result<bool, LaunchOptionsError> {
    if options.contains(['\n', '\r', '\0']) {
        return Err(LaunchOptionsError::InvalidValue);
    }
    if is_steam_running() {
        return Err(LaunchOptionsError::SteamRunning);
    }
    let io_err = |source| LaunchOptionsError::Io {
        path: localconfig.to_path_buf(),
        source,
    };
    let current = read_optional(localconfig).map_err(io_err)?.ok_or_else(|| {
        io_err(io::Error::new(
            io::ErrorKind::NotFound,
            "localconfig.vdf não existe",
        ))
    })?;
    let new = vdf::set_string(&current, &LAUNCH_OPTIONS_PATH, options).map_err(|source| {
        LaunchOptionsError::Edit {
            path: localconfig.to_path_buf(),
            source,
        }
    })?;
    write_with_backup(localconfig, &new).map_err(io_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsio::backup_path;
    use std::fs;

    const FIXTURE: &str = "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"440\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-tf2\"\n\t\t\t\t\t}\n\t\t\t\t\t\"730\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid  -console\"\n\t\t\t\t\t\t\"Playtime\"\t\t\"9\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n\t\"friends\"\n\t{\n\t\t\"nome\"\t\t\"\u{e9}\"\n\t}\n}\n";

    fn fixture_file(content: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("localconfig.vdf");
        fs::write(&file, content).unwrap();
        (dir, file)
    }

    #[test]
    fn reads_raw_value_and_splits_like_the_original() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        let raw = read_launch_options(&file).unwrap().unwrap();
        assert_eq!(raw, "-novid  -console");
        assert_eq!(launch_option_args(&raw), ["-novid", "-console"]);
        assert!(launch_option_args("  \t ").is_empty());
    }

    #[test]
    fn missing_file_or_key_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            read_launch_options(&dir.path().join("x.vdf")).unwrap(),
            None
        );
        let (_d, file) = fixture_file(b"\"UserLocalConfigStore\" { }");
        assert_eq!(read_launch_options(&file).unwrap(), None);
    }

    #[test]
    fn malformed_file_is_a_typed_error() {
        let (_d, file) = fixture_file(b"\"UserLocalConfigStore\"\n{\n");
        assert!(matches!(
            read_launch_options(&file),
            Err(LaunchOptionsError::Vdf {
                source: VdfError::UnclosedBlock { line: 1 },
                ..
            })
        ));
    }

    #[test]
    fn writes_only_the_730_value_and_backs_up_the_original() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        assert!(set_launch_options(&file, "-novid -w 1280", || false).unwrap());

        let written = fs::read_to_string(&file).unwrap();
        assert_eq!(
            written,
            FIXTURE.replace("\"-novid  -console\"", "\"-novid -w 1280\"")
        );
        assert_eq!(fs::read_to_string(backup_path(&file)).unwrap(), FIXTURE);
        assert_eq!(
            read_launch_options(&file).unwrap().as_deref(),
            Some("-novid -w 1280")
        );
        // O app 440 continua com as dele.
        assert!(written.contains("\"-tf2\""));
    }

    #[test]
    fn is_idempotent_and_keeps_the_first_backup() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        assert!(set_launch_options(&file, "-a", || false).unwrap());
        assert!(!set_launch_options(&file, "-a", || false).unwrap());
        assert!(set_launch_options(&file, "-b", || false).unwrap());
        assert_eq!(fs::read_to_string(backup_path(&file)).unwrap(), FIXTURE);
    }

    #[test]
    fn preserves_crlf_and_non_utf8_bytes_elsewhere() {
        let mut content = FIXTURE.replace('\n', "\r\n").into_bytes();
        content.extend_from_slice(b"\xFF\xFE tail");
        let (_dir, file) = fixture_file(&content);
        set_launch_options(&file, "-x", || false).unwrap();

        let written = fs::read(&file).unwrap();
        let old = b"\"-novid  -console\"";
        let at = content.windows(old.len()).position(|w| w == old).unwrap();
        let mut want = content[..at].to_vec();
        want.extend_from_slice(b"\"-x\"");
        want.extend_from_slice(&content[at + old.len()..]);
        assert_eq!(written, want);
    }

    #[test]
    fn creates_the_key_when_the_app_has_none() {
        let src = FIXTURE.replace(
            "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid  -console\"\n",
            "",
        );
        let (_dir, file) = fixture_file(src.as_bytes());
        assert_eq!(read_launch_options(&file).unwrap(), None);
        set_launch_options(&file, "-novid", || false).unwrap();
        assert_eq!(
            read_launch_options(&file).unwrap().as_deref(),
            Some("-novid")
        );
    }

    #[test]
    fn refuses_to_write_while_steam_is_running() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        let err = set_launch_options(&file, "-x", || true).unwrap_err();
        assert!(matches!(err, LaunchOptionsError::SteamRunning));
        assert_eq!(fs::read_to_string(&file).unwrap(), FIXTURE);
        assert!(!backup_path(&file).exists());
    }

    #[test]
    fn steam_check_runs_first_and_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut calls = 0;
        // Arquivo inexistente: se a checagem vem antes, o erro é SteamRunning.
        let err = set_launch_options(&dir.path().join("nope.vdf"), "-x", || {
            calls += 1;
            true
        })
        .unwrap_err();
        assert!(matches!(err, LaunchOptionsError::SteamRunning));
        assert_eq!(calls, 1);
    }

    #[test]
    fn missing_localconfig_is_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("localconfig.vdf");
        assert!(matches!(
            set_launch_options(&file, "-x", || false),
            Err(LaunchOptionsError::Io { .. })
        ));
        assert!(!file.exists());
    }

    #[test]
    fn rejects_values_that_would_break_the_file() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        for bad in ["a\nb", "a\rb", "a\0b"] {
            assert!(matches!(
                set_launch_options(&file, bad, || false),
                Err(LaunchOptionsError::InvalidValue)
            ));
        }
    }

    #[test]
    fn quotes_and_backslashes_survive_a_round_trip() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        let value = r#"+exec "meu cfg" -path C:\jogos"#;
        set_launch_options(&file, value, || false).unwrap();
        assert_eq!(read_launch_options(&file).unwrap().as_deref(), Some(value));
    }

    #[test]
    fn empty_string_clears_the_options() {
        let (_dir, file) = fixture_file(FIXTURE.as_bytes());
        set_launch_options(&file, "", || false).unwrap();
        assert_eq!(read_launch_options(&file).unwrap().as_deref(), Some(""));
    }
}
