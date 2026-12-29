//! `autoexec.cfg` e `gamestate_integration_*.cfg` (T4.2).
//!
//! O autoexec é do usuário: só mexemos num bloco entre marcadores nossos e o
//! resto do arquivo fica byte a byte igual (fim de linha, BOM, bytes que não
//! são UTF-8). Toda gravação é atômica e, se o arquivo já existia, faz backup
//! antes da primeira alteração.

use std::{
    io,
    path::{Path, PathBuf},
};

use crate::{
    fsio::{read_optional, write_with_backup},
    vdf::{self, Document, Entry, VdfError, detect_eol},
};

pub use crate::fsio::backup_path;

pub const AUTOEXEC_FILE: &str = "autoexec.cfg";
pub const BLOCK_BEGIN: &str =
    "// ---- CSCLIENT BEGIN (managed block, edits inside are overwritten) ----";
pub const BLOCK_END: &str = "// ---- CSCLIENT END ----";

pub const GSI_FILE_NAME: &str = "gamestate_integration_csclient.cfg";
pub const GSI_DEV_FILE_NAME: &str = "gamestate_integration_csclient_dev.cfg";
pub const GSI_DEFAULT_PORT: u16 = 47930;
pub const GSI_DEV_DEFAULT_PORT: u16 = 47931;

const GSI_PREFIX: &str = "gamestate_integration_";

#[derive(Debug, thiserror::Error)]
pub enum CfgError {
    #[error("nome de arquivo inválido: {name:?}")]
    InvalidFileName { name: String },
    #[error("a linha {index} do bloco tem quebra de linha ou é um marcador")]
    InvalidLine { index: usize },
    #[error("marcadores do bloco gerenciado inconsistentes (primeiro na linha {line})")]
    MalformedBlock { line: usize },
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
    #[error("integração de estado de jogo: campo {field} ausente ou inválido")]
    InvalidGsi { field: &'static str },
}

fn io_err(path: &Path) -> impl FnOnce(io::Error) -> CfgError + '_ {
    |source| CfgError::Io {
        path: path.to_path_buf(),
        source,
    }
}

// ---------------------------------------------------------------------------
// Nomes de arquivo
// ---------------------------------------------------------------------------

/// Aceita só um nome simples terminado em `.cfg`: sem separadores, `..`,
/// `:` (unidade ou stream alternativo), caracteres de controle ou nomes
/// reservados do Windows.
pub fn validate_cfg_file_name(name: &str) -> Result<(), CfgError> {
    let invalid = || CfgError::InvalidFileName {
        name: name.to_string(),
    };
    let lower = name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".cfg").filter(|s| !s.is_empty()) else {
        return Err(invalid());
    };
    let bad_char = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    if name.len() > 255 || name.chars().any(bad_char) || stem.ends_with(['.', ' ']) {
        return Err(invalid());
    }
    let device = stem.split('.').next().unwrap_or_default().trim_end();
    let reserved = matches!(device, "con" | "prn" | "aux" | "nul")
        || ["com", "lpt"].iter().any(|p| {
            device
                .strip_prefix(p)
                .is_some_and(|n| n.len() == 1 && n.chars().all(|c| c.is_ascii_digit()))
        });
    let mut components = Path::new(name).components();
    let single_normal = matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    );
    if reserved || !single_normal {
        return Err(invalid());
    }
    Ok(())
}

/// `gamestate_integration_<sufixo>.cfg` com sufixo `[A-Za-z0-9_-]+`.
pub fn validate_gsi_file_name(name: &str) -> Result<(), CfgError> {
    validate_cfg_file_name(name)?;
    let suffix = name
        .strip_prefix(GSI_PREFIX)
        .and_then(|rest| rest.strip_suffix(".cfg"))
        .filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        });
    match suffix {
        Some(_) => Ok(()),
        None => Err(CfgError::InvalidFileName {
            name: name.to_string(),
        }),
    }
}

// ---------------------------------------------------------------------------
// Bloco gerenciado (funções puras sobre bytes)
// ---------------------------------------------------------------------------

struct BlockSpan {
    /// Início da linha do marcador BEGIN.
    start: usize,
    /// Fim da linha do marcador END, já com o fim de linha (se houver).
    end: usize,
    /// Fim de linha que o arquivo usa no marcador BEGIN.
    eol: &'static [u8],
    /// Fim de linha que seguia o marcador END (vazio no fim do arquivo).
    end_terminator: Vec<u8>,
    /// Corpo entre os marcadores.
    body: std::ops::Range<usize>,
}

fn marker_kind(line: &[u8]) -> Option<bool> {
    let text = std::str::from_utf8(line).ok()?.trim();
    if text == BLOCK_BEGIN {
        Some(true)
    } else if text == BLOCK_END {
        Some(false)
    } else {
        None
    }
}

fn find_block(content: &[u8]) -> Result<Option<BlockSpan>, CfgError> {
    // (início da linha, fim sem o `\n`, início da próxima linha, é BEGIN?)
    let mut markers = Vec::new();
    let mut start = 0;
    for (line_no, raw) in content.split_inclusive(|&b| b == b'\n').enumerate() {
        let next = start + raw.len();
        let text = raw.strip_suffix(b"\n").unwrap_or(raw);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        if let Some(is_begin) = marker_kind(text) {
            markers.push((line_no + 1, start, next, is_begin));
        }
        start = next;
    }

    match markers.as_slice() {
        [] => Ok(None),
        [(_, b_start, b_next, true), (_, e_start, e_next, false)] => {
            let tail = content.get(*e_start..*e_next).unwrap_or_default();
            let terminator = if tail.ends_with(b"\r\n") {
                b"\r\n".to_vec()
            } else if tail.ends_with(b"\n") {
                b"\n".to_vec()
            } else {
                Vec::new()
            };
            let begin_line = content.get(*b_start..*b_next).unwrap_or_default();
            Ok(Some(BlockSpan {
                start: *b_start,
                end: *e_next,
                eol: if begin_line.ends_with(b"\r\n") {
                    b"\r\n"
                } else {
                    b"\n"
                },
                end_terminator: terminator,
                body: *b_next..*e_start,
            }))
        }
        [(line, ..), ..] => Err(CfgError::MalformedBlock { line: *line }),
    }
}

fn validate_lines<S: AsRef<str>>(lines: &[S]) -> Result<(), CfgError> {
    for (index, line) in lines.iter().enumerate() {
        let line = line.as_ref();
        if line.contains(['\n', '\r']) || marker_kind(line.as_bytes()).is_some() {
            return Err(CfgError::InvalidLine { index });
        }
    }
    Ok(())
}

fn render_block<S: AsRef<str>>(lines: &[S], eol: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in std::iter::once(BLOCK_BEGIN)
        .chain(lines.iter().map(AsRef::as_ref))
        .chain(std::iter::once(BLOCK_END))
    {
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(eol);
    }
    out
}

/// Linhas do bloco gerenciado, se existir.
pub fn managed_block_lines(content: &[u8]) -> Result<Option<Vec<String>>, CfgError> {
    Ok(find_block(content)?.map(|span| {
        let body = content.get(span.body).unwrap_or_default();
        String::from_utf8_lossy(body)
            .lines()
            .map(str::to_string)
            .collect()
    }))
}

/// Põe `lines` no bloco gerenciado: troca o bloco se existe, senão acrescenta
/// no fim. Aplicar duas vezes o mesmo conteúdo dá os mesmos bytes.
pub fn apply_managed_block<S: AsRef<str>>(
    content: &[u8],
    lines: &[S],
) -> Result<Vec<u8>, CfgError> {
    validate_lines(lines)?;
    let Some(span) = find_block(content)? else {
        // Arquivo novo ou sem fim de linha: usa CRLF, o padrão do Windows.
        let eol = detect_eol(content, b"\r\n");
        let mut out = content.to_vec();
        if !out.is_empty() && !out.ends_with(b"\n") {
            out.extend_from_slice(eol);
        }
        out.extend(render_block(lines, eol));
        return Ok(out);
    };

    let mut block = render_block(lines, span.eol);
    // O último marcador mantém o terminador que tinha (talvez nenhum, no fim do arquivo).
    block.truncate(block.len().saturating_sub(span.eol.len()));
    block.extend_from_slice(&span.end_terminator);

    let mut out = content.get(..span.start).unwrap_or_default().to_vec();
    out.extend(block);
    out.extend_from_slice(content.get(span.end..).unwrap_or_default());
    Ok(out)
}

/// Tira o bloco gerenciado (inclusive os marcadores); sem bloco, devolve igual.
pub fn remove_managed_block(content: &[u8]) -> Result<Vec<u8>, CfgError> {
    let Some(span) = find_block(content)? else {
        return Ok(content.to_vec());
    };
    let mut out = content.get(..span.start).unwrap_or_default().to_vec();
    out.extend_from_slice(content.get(span.end..).unwrap_or_default());
    Ok(out)
}

// ---------------------------------------------------------------------------
// autoexec.cfg em disco
// ---------------------------------------------------------------------------

/// Linhas do bloco nosso no `autoexec.cfg` de `cfg_dir`; `None` se não há arquivo ou bloco.
pub fn read_autoexec_block(cfg_dir: &Path) -> Result<Option<Vec<String>>, CfgError> {
    let path = cfg_dir.join(AUTOEXEC_FILE);
    match read_optional(&path).map_err(io_err(&path))? {
        Some(content) => managed_block_lines(&content),
        None => Ok(None),
    }
}

/// Devolve `true` se o arquivo mudou.
pub fn write_autoexec_block<S: AsRef<str>>(cfg_dir: &Path, lines: &[S]) -> Result<bool, CfgError> {
    let path = cfg_dir.join(AUTOEXEC_FILE);
    let current = read_optional(&path).map_err(io_err(&path))?;
    let new = apply_managed_block(current.as_deref().unwrap_or_default(), lines)?;
    write_with_backup(&path, &new).map_err(io_err(&path))
}

/// Devolve `true` se removeu algo.
pub fn remove_autoexec_block(cfg_dir: &Path) -> Result<bool, CfgError> {
    let path = cfg_dir.join(AUTOEXEC_FILE);
    let Some(current) = read_optional(&path).map_err(io_err(&path))? else {
        return Ok(false);
    };
    let new = remove_managed_block(&current)?;
    write_with_backup(&path, &new).map_err(io_err(&path))
}

// ---------------------------------------------------------------------------
// gamestate_integration_*.cfg
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GsiSettings {
    pub port: u16,
    pub token: String,
}

/// Dados que o jogo manda. O escritor original é nativo e não está no bundle:
/// esta lista é a mais comum do formato, não uma cópia.
const GSI_PLAYER_DATA: &[&str] = &[
    "provider",
    "map",
    "round",
    "player_id",
    "player_state",
    "player_weapons",
    "player_match_stats",
];

const GSI_EXTRA_DATA: &[&str] = &[
    "allplayers_id",
    "allplayers_state",
    "allplayers_match_stats",
    "bomb",
    "phase_countdowns",
];

fn gsi_document<'a>(
    settings: &GsiSettings,
    name: &str,
    data: impl Iterator<Item = &'a str>,
) -> Document {
    Document {
        entries: vec![Entry::block(
            name,
            vec![
                Entry::string("uri", format!("http://127.0.0.1:{}", settings.port)),
                Entry::string("timeout", "5.0"),
                Entry::string("buffer", "0.1"),
                Entry::string("throttle", "0.1"),
                Entry::string("heartbeat", "30.0"),
                Entry::block("auth", vec![Entry::string("token", &settings.token)]),
                Entry::block("data", data.map(|key| Entry::string(key, "1")).collect()),
            ],
        )],
    }
}

/// Grava o cfg de integração em `cfg_dir`. Devolve `true` se o arquivo mudou.
pub fn write_gsi_config(
    cfg_dir: &Path,
    file_name: &str,
    settings: &GsiSettings,
) -> Result<bool, CfgError> {
    validate_gsi_file_name(file_name)?;
    if settings.token.is_empty() {
        return Err(CfgError::InvalidGsi { field: "token" });
    }
    let path = cfg_dir.join(file_name);
    let data = GSI_PLAYER_DATA.iter().chain(GSI_EXTRA_DATA).copied();
    let text = vdf::to_string(&gsi_document(settings, "CSClient Integration", data)).map_err(
        |source| CfgError::Vdf {
            path: path.clone(),
            source,
        },
    )?;
    write_with_backup(&path, text.as_bytes()).map_err(io_err(&path))
}

pub fn write_clips_gsi_config(
    cfg_dir: &Path,
    file_name: &str,
    settings: &GsiSettings,
) -> Result<bool, CfgError> {
    validate_gsi_file_name(file_name)?;
    if settings.token.is_empty() {
        return Err(CfgError::InvalidGsi { field: "token" });
    }
    let path = cfg_dir.join(file_name);
    let text = vdf::to_string(&gsi_document(
        settings,
        "VeloCS Clips",
        GSI_PLAYER_DATA.iter().copied(),
    ))
    .map_err(|source| CfgError::Vdf {
        path: path.clone(),
        source,
    })?;
    if read_optional(&path).map_err(io_err(&path))?.as_deref() == Some(text.as_bytes()) {
        return Ok(false);
    }
    crate::fsio::write_atomic(&path, text.as_bytes()).map_err(io_err(&path))?;
    Ok(true)
}

/// Lê porta e token do cfg; `None` se o arquivo não existe.
pub fn read_gsi_config(cfg_dir: &Path, file_name: &str) -> Result<Option<GsiSettings>, CfgError> {
    validate_gsi_file_name(file_name)?;
    let path = cfg_dir.join(file_name);
    let Some(bytes) = read_optional(&path).map_err(io_err(&path))? else {
        return Ok(None);
    };
    let doc = vdf::parse_bytes(&bytes).map_err(|source| CfgError::Vdf {
        path: path.clone(),
        source,
    })?;
    let root = doc
        .entries
        .iter()
        .find(|e| e.value.as_block().is_some())
        .ok_or(CfgError::InvalidGsi { field: "root" })?;
    let field = |name: &[&str]| {
        let mut entries = root.value.as_block()?;
        let (last, parents) = name.split_last()?;
        for key in parents {
            entries = vdf::find(entries, key)?.value.as_block()?;
        }
        vdf::find(entries, last)?.value.as_str()
    };
    let port = field(&["uri"])
        .and_then(|uri| uri.rsplit_once(':'))
        .and_then(|(_, port)| port.trim_end_matches('/').parse().ok())
        .ok_or(CfgError::InvalidGsi { field: "uri" })?;
    let token = field(&["auth", "token"])
        .filter(|t| !t.is_empty())
        .ok_or(CfgError::InvalidGsi { field: "token" })?;
    Ok(Some(GsiSettings {
        port,
        token: token.to_string(),
    }))
}

/// Apaga o cfg de integração. Devolve `true` se existia.
pub fn remove_gsi_config(cfg_dir: &Path, file_name: &str) -> Result<bool, CfgError> {
    validate_gsi_file_name(file_name)?;
    let path = cfg_dir.join(file_name);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(&path)(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn block_text(eol: &str, lines: &[&str]) -> String {
        let mut s = format!("{BLOCK_BEGIN}{eol}");
        for l in lines {
            s.push_str(&format!("{l}{eol}"));
        }
        s.push_str(&format!("{BLOCK_END}{eol}"));
        s
    }

    #[test]
    fn appends_block_keeping_user_bytes_and_eol() {
        let user = b"// meu cfg\r\nbind \"f\" \"x\"\r\n\xFF\xFE sem utf8\r\n".to_vec();
        let out = apply_managed_block(&user, &["cl_showfps 1"]).unwrap();
        assert!(out.starts_with(&user));
        assert_eq!(
            &out[user.len()..],
            block_text("\r\n", &["cl_showfps 1"]).as_bytes()
        );
    }

    #[test]
    fn appending_uses_lf_when_the_file_uses_lf_and_fixes_missing_final_eol() {
        let out = apply_managed_block(b"a 1\nb 2", &["x"]).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            format!("a 1\nb 2\n{}", block_text("\n", &["x"]))
        );
    }

    #[test]
    fn empty_file_gets_just_the_block_with_crlf() {
        let out = apply_managed_block(b"", &["x"]).unwrap();
        assert_eq!(out, block_text("\r\n", &["x"]).as_bytes());
    }

    #[test]
    fn is_idempotent_and_replaces_in_place() {
        let user = b"antes\r\nexec foo\r\n".to_vec();
        let once = apply_managed_block(&user, &["a", "b"]).unwrap();
        assert_eq!(apply_managed_block(&once, &["a", "b"]).unwrap(), once);

        let mut with_tail = once.clone();
        with_tail.extend_from_slice(b"depois \xFF\r\n");
        let changed = apply_managed_block(&with_tail, &["c"]).unwrap();
        let mut want = user.clone();
        want.extend_from_slice(block_text("\r\n", &["c"]).as_bytes());
        want.extend_from_slice(b"depois \xFF\r\n");
        assert_eq!(changed, want);
        assert_eq!(
            managed_block_lines(&changed).unwrap(),
            Some(vec!["c".into()])
        );
    }

    #[test]
    fn block_at_eof_without_final_eol_is_stable() {
        let mut content = b"x\n".to_vec();
        content.extend_from_slice(format!("{BLOCK_BEGIN}\nold\n{BLOCK_END}").as_bytes());
        let out = apply_managed_block(&content, &["new"]).unwrap();
        assert_eq!(
            String::from_utf8(out.clone()).unwrap(),
            format!("x\n{BLOCK_BEGIN}\nnew\n{BLOCK_END}")
        );
        assert_eq!(apply_managed_block(&out, &["new"]).unwrap(), out);
    }

    #[test]
    fn removal_restores_the_original_bytes() {
        let user = b"// x\r\n\xFFbind a b\r\n".to_vec();
        let with = apply_managed_block(&user, &["l"]).unwrap();
        assert_eq!(remove_managed_block(&with).unwrap(), user);
        assert_eq!(remove_managed_block(&user).unwrap(), user);
    }

    #[test]
    fn empty_body_is_allowed() {
        let out = apply_managed_block(b"", &[] as &[&str]).unwrap();
        assert_eq!(managed_block_lines(&out).unwrap(), Some(vec![]));
    }

    #[test]
    fn broken_markers_are_refused_not_guessed() {
        for content in [
            format!("{BLOCK_BEGIN}\nx\n"),
            format!("{BLOCK_END}\n"),
            format!("{BLOCK_END}\n{BLOCK_BEGIN}\n"),
            block_text("\n", &["a"]).repeat(2),
        ] {
            assert!(matches!(
                apply_managed_block(content.as_bytes(), &["z"]),
                Err(CfgError::MalformedBlock { line: 1 })
            ));
        }
    }

    #[test]
    fn lines_that_would_break_the_block_are_refused() {
        for bad in ["a\nb", "a\rb", BLOCK_END, BLOCK_BEGIN] {
            assert!(matches!(
                apply_managed_block(b"", &["ok", bad]),
                Err(CfgError::InvalidLine { index: 1 })
            ));
        }
    }

    #[test]
    fn autoexec_on_disk_backs_up_once_and_skips_noop_writes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(AUTOEXEC_FILE);
        let original = b"// do usuario\r\nsensitivity 2\r\n\xFF".to_vec();
        fs::write(&file, &original).unwrap();

        assert!(write_autoexec_block(dir.path(), &["a"]).unwrap());
        assert!(!write_autoexec_block(dir.path(), &["a"]).unwrap());
        assert!(write_autoexec_block(dir.path(), &["b"]).unwrap());
        assert_eq!(fs::read(backup_path(&file)).unwrap(), original);
        assert_eq!(
            read_autoexec_block(dir.path()).unwrap(),
            Some(vec!["b".into()])
        );

        assert!(remove_autoexec_block(dir.path()).unwrap());
        assert!(!remove_autoexec_block(dir.path()).unwrap());
        // Voltou ao original, com o `\xFF` final agora seguido do fim de linha adicionado.
        let mut restored = original.clone();
        restored.extend_from_slice(b"\r\n");
        assert_eq!(fs::read(&file).unwrap(), restored);
    }

    #[test]
    fn autoexec_missing_file_is_created_without_backup() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_autoexec_block(dir.path()).unwrap(), None);
        assert!(!remove_autoexec_block(dir.path()).unwrap());
        assert!(write_autoexec_block(dir.path(), &["x"]).unwrap());
        assert!(!backup_path(&dir.path().join(AUTOEXEC_FILE)).exists());
    }

    #[test]
    fn file_names_block_path_traversal_and_reserved_names() {
        for ok in ["autoexec.cfg", "csclient_pro.cfg", "A.CFG"] {
            validate_cfg_file_name(ok).unwrap();
        }
        for bad in [
            "",
            ".cfg",
            "autoexec",
            "autoexec.txt",
            "../autoexec.cfg",
            "..\\autoexec.cfg",
            "sub/x.cfg",
            "sub\\x.cfg",
            "C:x.cfg",
            "C:\\x.cfg",
            "/etc/x.cfg",
            "x.cfg:stream",
            "a\0b.cfg",
            "a\nb.cfg",
            "con.cfg",
            "NUL.cfg",
            "com1.cfg",
            "lpt9.cfg",
            "x .cfg",
            "x..cfg",
            "x?.cfg",
            &format!("{}.cfg", "a".repeat(260)),
        ] {
            assert!(
                matches!(
                    validate_cfg_file_name(bad),
                    Err(CfgError::InvalidFileName { .. })
                ),
                "{bad:?} deveria ser recusado"
            );
        }
    }

    #[test]
    fn gsi_file_names_need_the_prefix_and_a_safe_suffix() {
        validate_gsi_file_name(GSI_FILE_NAME).unwrap();
        validate_gsi_file_name(GSI_DEV_FILE_NAME).unwrap();
        for bad in [
            "autoexec.cfg",
            "gamestate_integration_.cfg",
            "gamestate_integration_a b.cfg",
            "gamestate_integration_../x.cfg",
            "gamestate_integration_x.txt",
        ] {
            assert!(validate_gsi_file_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn gsi_round_trips_and_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let settings = GsiSettings {
            port: GSI_DEFAULT_PORT,
            token: "ab".repeat(32),
        };
        assert_eq!(read_gsi_config(dir.path(), GSI_FILE_NAME).unwrap(), None);
        assert!(write_gsi_config(dir.path(), GSI_FILE_NAME, &settings).unwrap());
        assert!(!write_gsi_config(dir.path(), GSI_FILE_NAME, &settings).unwrap());
        assert_eq!(
            read_gsi_config(dir.path(), GSI_FILE_NAME).unwrap(),
            Some(settings.clone())
        );

        let text = fs::read_to_string(dir.path().join(GSI_FILE_NAME)).unwrap();
        assert!(
            text.contains("\"uri\"\t\t\"http://127.0.0.1:47930\""),
            "{text}"
        );

        let moved = GsiSettings {
            port: 50000,
            ..settings
        };
        assert!(write_gsi_config(dir.path(), GSI_FILE_NAME, &moved).unwrap());
        assert_eq!(
            read_gsi_config(dir.path(), GSI_FILE_NAME).unwrap(),
            Some(moved)
        );

        assert!(remove_gsi_config(dir.path(), GSI_FILE_NAME).unwrap());
        assert!(!remove_gsi_config(dir.path(), GSI_FILE_NAME).unwrap());
    }

    #[test]
    fn gsi_rejects_bad_names_empty_token_and_broken_files() {
        let dir = tempfile::tempdir().unwrap();
        let ok = GsiSettings {
            port: 1,
            token: "t".into(),
        };
        assert!(write_gsi_config(dir.path(), "../gamestate_integration_x.cfg", &ok).is_err());
        let empty = GsiSettings {
            token: String::new(),
            ..ok
        };
        assert!(matches!(
            write_gsi_config(dir.path(), GSI_FILE_NAME, &empty),
            Err(CfgError::InvalidGsi { field: "token" })
        ));

        fs::write(dir.path().join(GSI_FILE_NAME), "\"a\" {").unwrap();
        assert!(matches!(
            read_gsi_config(dir.path(), GSI_FILE_NAME),
            Err(CfgError::Vdf { .. })
        ));
        fs::write(dir.path().join(GSI_FILE_NAME), "\"a\" { \"uri\" \"x\" }").unwrap();
        assert!(matches!(
            read_gsi_config(dir.path(), GSI_FILE_NAME),
            Err(CfgError::InvalidGsi { field: "uri" })
        ));
    }
}
