//! Onde a Steam, as bibliotecas, o CS2 e os usuários estão.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use windows_registry::{CURRENT_USER, Key};

use crate::vdf::{self, VdfError};

pub const CS2_APP_ID: u32 = 730;
/// Chave da Steam em HKCU.
pub const STEAM_REGISTRY_KEY: &str = r"Software\Valve\Steam";

/// SteamID64 = esta base + AccountID (conta individual, universo público).
const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;

#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error("não foi possível ler {name} da chave {key} do registro: {source}")]
    Registry {
        key: String,
        name: &'static str,
        #[source]
        source: io::Error,
    },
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
    #[error("instalação do CS2 não encontrada nas bibliotecas da Steam")]
    Cs2NotFound,
    #[error("arquivo da Steam sem o campo esperado: {path} ({field})")]
    MissingField { path: PathBuf, field: &'static str },
}

// ---------------------------------------------------------------------------
// Registro
// ---------------------------------------------------------------------------

fn registry_err(key: &str, name: &'static str, source: io::Error) -> LocateError {
    LocateError::Registry {
        key: key.to_string(),
        name,
        source,
    }
}

/// `SteamPath` do HKCU real.
pub fn steam_base_dir() -> Result<PathBuf, LocateError> {
    steam_base_dir_in(CURRENT_USER, STEAM_REGISTRY_KEY)
}

/// Como [`steam_base_dir`], com a raiz do registro e o caminho da chave injetáveis.
pub fn steam_base_dir_in(root: &Key, steam_key: &str) -> Result<PathBuf, LocateError> {
    let value = root
        .open(steam_key)
        .and_then(|key| key.get_string("SteamPath"))
        .map_err(|e| registry_err(steam_key, "SteamPath", e.into()))?;
    if value.is_empty() {
        return Err(registry_err(
            steam_key,
            "SteamPath",
            io::Error::new(io::ErrorKind::InvalidData, "valor vazio"),
        ));
    }
    Ok(PathBuf::from(value))
}

/// `HKCU\...\Steam\ActiveProcess`: processo da Steam e conta logada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveProcess {
    /// PID gravado pela Steam; pode sobrar de uma sessão que caiu, então não
    /// prova que a Steam está aberta sem checar o processo.
    pub pid: u32,
    /// AccountID da conta logada; 0 se ninguém está logado.
    pub active_user: u32,
}

pub fn active_process() -> Result<ActiveProcess, LocateError> {
    active_process_in(CURRENT_USER, STEAM_REGISTRY_KEY)
}

pub fn active_process_in(root: &Key, steam_key: &str) -> Result<ActiveProcess, LocateError> {
    let key_path = format!(r"{steam_key}\ActiveProcess");
    let key = root
        .open(&key_path)
        .map_err(|e| registry_err(&key_path, "(chave)", e.into()))?;
    let read = |name: &'static str| {
        key.get_u32(name)
            .map_err(|e| registry_err(&key_path, name, e.into()))
    };
    Ok(ActiveProcess {
        pid: read("pid")?,
        active_user: read("ActiveUser")?,
    })
}

// ---------------------------------------------------------------------------
// Bibliotecas e instalação do CS2
// ---------------------------------------------------------------------------

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// `parseInt(key, 10)` do JS não dá NaN: ignora espaços e aceita sinal, mas
/// precisa começar por dígito. Filtra chaves como `contentstatsid`.
fn starts_like_integer(key: &str) -> bool {
    let key = key.trim_start();
    let key = key.strip_prefix(['+', '-']).unwrap_or(key);
    key.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Pasta base da Steam mais as bibliotecas de `steamapps/libraryfolders.vdf`
/// que existem em disco. Arquivo ilegível ou malformado não é erro: fica só a
/// base (e um aviso no log), como no app original.
pub fn library_folders(base: &Path) -> Vec<PathBuf> {
    let mut libraries = vec![base.to_path_buf()];
    let file = base.join("steamapps").join("libraryfolders.vdf");
    let doc = match fs::read(&file) {
        Ok(bytes) => vdf::parse_bytes(&bytes).map_err(|e| e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return libraries,
        Err(e) => Err(e.to_string()),
    };
    let doc = match doc {
        Ok(doc) => doc,
        Err(error) => {
            tracing::warn!(file = %file.display(), %error, "falha ao ler libraryfolders.vdf");
            return libraries;
        }
    };
    let Some(entries) = doc.get("libraryfolders").and_then(vdf::Value::as_block) else {
        return libraries;
    };
    for entry in entries.iter().filter(|e| starts_like_integer(&e.key)) {
        let path = entry
            .value
            .as_block()
            .and_then(|b| b.iter().find(|e| e.key == "path"))
            .and_then(|e| e.value.as_str());
        if let Some(path) = path.map(PathBuf::from).filter(|p| p.exists())
            && !libraries.iter().any(|l| same_dir(l, &path))
        {
            libraries.push(path);
        }
    }
    libraries
}

/// `<biblioteca>/steamapps/common/<installdir>` do `appmanifest_730.acf`, na
/// primeira biblioteca que o tem.
pub fn cs2_install_dir(base: &Path) -> Result<PathBuf, LocateError> {
    for library in library_folders(base) {
        let steamapps = library.join("steamapps");
        let manifest = steamapps.join(format!("appmanifest_{CS2_APP_ID}.acf"));
        let doc = match fs::read(&manifest) {
            Ok(bytes) => vdf::parse_bytes(&bytes).map_err(|e| e.to_string()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => Err(e.to_string()),
        };
        let doc = match doc {
            Ok(doc) => doc,
            Err(error) => {
                tracing::warn!(file = %manifest.display(), %error, "falha ao ler o manifest do CS2");
                continue;
            }
        };
        let Some(dir) = doc
            .get_str(&["AppState", "installdir"])
            .filter(|d| is_plain_dir_name(d))
        else {
            continue;
        };
        let install = steamapps.join("common").join(dir);
        if install.is_dir() {
            return Ok(install);
        }
    }
    Err(LocateError::Cs2NotFound)
}

/// O manifest é da Steam, mas `installdir` vira caminho: só aceita um nome simples.
fn is_plain_dir_name(name: &str) -> bool {
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    ) && !name.contains(['/', '\\', ':'])
}

/// `<instalação>/game/csgo/cfg`: onde o app original grava `autoexec.cfg`,
/// o cfg da sessão e `gamestate_integration_*.cfg`.
pub fn cs2_cfg_dir(install: &Path) -> PathBuf {
    install.join("game").join("csgo").join("cfg")
}

// ---------------------------------------------------------------------------
// Usuários
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamUser {
    pub steam_id64: u64,
    pub account_id: u32,
    pub persona_name: Option<String>,
    /// `MostRecent "1"` no `loginusers.vdf`.
    pub most_recent: bool,
    /// Existe `userdata/<account_id>/730`.
    pub has_cs2_userdata: bool,
}

pub fn account_id(steam_id64: u64) -> Option<u32> {
    steam_id64
        .checked_sub(STEAM_ID64_BASE)
        .and_then(|id| u32::try_from(id).ok())
}

pub fn userdata_dir(base: &Path, account_id: u32) -> PathBuf {
    base.join("userdata").join(account_id.to_string())
}

/// `userdata/<id>/config/localconfig.vdf`: onde ficam as launch options.
pub fn localconfig_path(base: &Path, account_id: u32) -> PathBuf {
    userdata_dir(base, account_id)
        .join("config")
        .join("localconfig.vdf")
}

/// `userdata/<id>/730/local/cfg`: vídeo, convars e teclas do usuário. Não é
/// onde o app original grava `autoexec.cfg` (veja [`cs2_cfg_dir`]).
pub fn user_cs2_local_cfg_dir(base: &Path, account_id: u32) -> PathBuf {
    userdata_dir(base, account_id)
        .join("730")
        .join("local")
        .join("cfg")
}

/// Contas de `config/loginusers.vdf`, na ordem do arquivo.
pub fn steam_users(base: &Path) -> Result<Vec<SteamUser>, LocateError> {
    let file = base.join("config").join("loginusers.vdf");
    let bytes = fs::read(&file).map_err(|source| LocateError::Io {
        path: file.clone(),
        source,
    })?;
    let doc = vdf::parse_bytes(&bytes).map_err(|source| LocateError::Vdf {
        path: file.clone(),
        source,
    })?;
    let users =
        doc.get("users")
            .and_then(vdf::Value::as_block)
            .ok_or(LocateError::MissingField {
                path: file,
                field: "users",
            })?;

    Ok(users
        .iter()
        .filter_map(|entry| {
            let steam_id64: u64 = entry.key.parse().ok()?;
            let account_id = account_id(steam_id64)?;
            let fields = entry.value.as_block()?;
            let field = |name: &str| vdf::find(fields, name).and_then(|e| e.value.as_str());
            Some(SteamUser {
                steam_id64,
                account_id,
                persona_name: field("PersonaName").map(str::to_string),
                most_recent: field("MostRecent") == Some("1"),
                has_cs2_userdata: userdata_dir(base, account_id)
                    .join(CS2_APP_ID.to_string())
                    .is_dir(),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Dados inventados: AccountIDs 1111 e 2222, nada de contas reais.
    const ID_A: u64 = STEAM_ID64_BASE + 1111;
    const ID_B: u64 = STEAM_ID64_BASE + 2222;

    fn write(path: &Path, content: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// Steam falsa: base + uma biblioteca extra com o CS2 instalado nela.
    struct FakeSteam {
        _tmp: tempfile::TempDir,
        base: PathBuf,
        extra: PathBuf,
    }

    fn fake_steam() -> FakeSteam {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("Steam");
        let extra = tmp.path().join("Jogos").join("SteamLibrary");
        fs::create_dir_all(&extra).unwrap();
        let missing = tmp.path().join("sumiu");
        let esc = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
        write(
            &base.join("steamapps/libraryfolders.vdf"),
            &format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t\t\"apps\"\t{{ \"730\" \"1\" }}\n\t}}\n\t\"2\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"contentstatsid\"\t\"-5\"\n}}\n",
                esc(&base),
                esc(&extra),
                esc(&missing)
            ),
        );
        write(
            &extra.join("steamapps/appmanifest_730.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\"730\"\n\t\"installdir\"\t\"Counter-Strike Global Offensive\"\n}\n",
        );
        fs::create_dir_all(extra.join("steamapps/common/Counter-Strike Global Offensive")).unwrap();
        FakeSteam {
            _tmp: tmp,
            base,
            extra,
        }
    }

    #[test]
    fn libraries_include_base_and_existing_extra_folders_only() {
        let steam = fake_steam();
        assert_eq!(
            library_folders(&steam.base),
            vec![steam.base.clone(), steam.extra.clone()]
        );
    }

    #[test]
    fn missing_or_broken_libraryfolders_falls_back_to_base() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(library_folders(tmp.path()), vec![tmp.path().to_path_buf()]);
        write(
            &tmp.path().join("steamapps/libraryfolders.vdf"),
            "\"libraryfolders\" {",
        );
        assert_eq!(library_folders(tmp.path()), vec![tmp.path().to_path_buf()]);
    }

    #[test]
    fn finds_cs2_in_the_second_library() {
        let steam = fake_steam();
        let install = cs2_install_dir(&steam.base).unwrap();
        assert_eq!(
            install,
            steam
                .extra
                .join("steamapps/common/Counter-Strike Global Offensive")
        );
        assert_eq!(
            cs2_cfg_dir(&install),
            install.join("game").join("csgo").join("cfg")
        );
    }

    #[test]
    fn cs2_not_found_cases() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            cs2_install_dir(tmp.path()),
            Err(LocateError::Cs2NotFound)
        ));

        // Manifest existe, mas a pasta do jogo não.
        write(
            &tmp.path().join("steamapps/appmanifest_730.acf"),
            "\"AppState\" { \"installdir\" \"Sumiu\" }",
        );
        assert!(matches!(
            cs2_install_dir(tmp.path()),
            Err(LocateError::Cs2NotFound)
        ));

        // Manifest corrompido e installdir malicioso não passam.
        write(
            &tmp.path().join("steamapps/appmanifest_730.acf"),
            "\"AppState\" {",
        );
        assert!(cs2_install_dir(tmp.path()).is_err());
        write(
            &tmp.path().join("steamapps/appmanifest_730.acf"),
            "\"AppState\" { \"installdir\" \"..\\\\..\" }",
        );
        assert!(cs2_install_dir(tmp.path()).is_err());
    }

    #[test]
    fn lists_users_in_file_order_with_derived_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        write(
            &base.join("config/loginusers.vdf"),
            &format!(
                "\"users\"\n{{\n\t\"{ID_A}\"\n\t{{\n\t\t\"AccountName\"\t\"conta_a\"\n\t\t\"PersonaName\"\t\"Jogador A\"\n\t\t\"MostRecent\"\t\"0\"\n\t}}\n\t\"{ID_B}\"\n\t{{\n\t\t\"PersonaName\"\t\"Jogador B\"\n\t\t\"MostRecent\"\t\"1\"\n\t}}\n\t\"123\"\n\t{{\n\t}}\n}}\n"
            ),
        );
        fs::create_dir_all(base.join("userdata/2222/730")).unwrap();

        let users = steam_users(base).unwrap();
        assert_eq!(
            users,
            vec![
                SteamUser {
                    steam_id64: ID_A,
                    account_id: 1111,
                    persona_name: Some("Jogador A".into()),
                    most_recent: false,
                    has_cs2_userdata: false,
                },
                SteamUser {
                    steam_id64: ID_B,
                    account_id: 2222,
                    persona_name: Some("Jogador B".into()),
                    most_recent: true,
                    has_cs2_userdata: true,
                },
            ]
        );
    }

    #[test]
    fn users_errors_are_typed() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(matches!(
            steam_users(tmp.path()),
            Err(LocateError::Io { .. })
        ));
        write(&tmp.path().join("config/loginusers.vdf"), "\"users\" {");
        assert!(matches!(
            steam_users(tmp.path()),
            Err(LocateError::Vdf { .. })
        ));
        write(&tmp.path().join("config/loginusers.vdf"), "\"outro\" { }");
        assert!(matches!(
            steam_users(tmp.path()),
            Err(LocateError::MissingField { .. })
        ));
    }

    #[test]
    fn account_id_conversion_does_not_underflow_or_overflow() {
        assert_eq!(account_id(ID_A), Some(1111));
        assert_eq!(account_id(5), None);
        assert_eq!(account_id(u64::MAX), None);
    }

    #[test]
    fn user_paths_follow_the_steam_layout() {
        let base = Path::new("base");
        assert_eq!(
            localconfig_path(base, 7),
            Path::new("base/userdata/7/config/localconfig.vdf")
        );
        assert_eq!(
            user_cs2_local_cfg_dir(base, 7),
            Path::new("base/userdata/7/730/local/cfg")
        );
    }

    #[test]
    fn integer_like_keys_follow_parse_int() {
        for ok in ["0", "12", " 3", "-4", "+5", "12abc"] {
            assert!(starts_like_integer(ok), "{ok}");
        }
        for bad in ["", "contentstatsid", "-", "abc1"] {
            assert!(!starts_like_integer(bad), "{bad}");
        }
    }

    /// Chave de teste própria em HKCU (`Software\csclient-rs-tests\...`), apagada
    /// no fim. Nunca toca em `Software\Valve`.
    struct TestKey {
        path: String,
    }

    impl TestKey {
        fn new(tag: &str) -> Self {
            let path = format!(
                r"Software\csclient-rs-tests\{tag}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            );
            CURRENT_USER.create(&path).unwrap();
            Self { path }
        }

        fn root(&self) -> Key {
            CURRENT_USER.open(&self.path).unwrap()
        }
    }

    impl Drop for TestKey {
        fn drop(&mut self) {
            let _ = CURRENT_USER.remove_tree(&self.path);
        }
    }

    #[test]
    fn reads_steam_path_from_an_injected_registry_root() {
        let test = TestKey::new("steampath");
        let root = test.root();
        assert!(matches!(
            steam_base_dir_in(&root, r"Valve\Steam"),
            Err(LocateError::Registry { .. })
        ));

        let steam = root.create(r"Valve\Steam").unwrap();
        steam.set_string("SteamPath", "c:/fake/steam").unwrap();
        assert_eq!(
            steam_base_dir_in(&root, r"Valve\Steam").unwrap(),
            PathBuf::from("c:/fake/steam")
        );

        steam.set_string("SteamPath", "").unwrap();
        assert!(steam_base_dir_in(&root, r"Valve\Steam").is_err());
    }

    #[test]
    fn reads_the_active_process_from_an_injected_registry_root() {
        let test = TestKey::new("active");
        let root = test.root();
        assert!(active_process_in(&root, r"Valve\Steam").is_err());

        let active = root.create(r"Valve\Steam\ActiveProcess").unwrap();
        active.set_u32("pid", 4242).unwrap();
        active.set_u32("ActiveUser", 1111).unwrap();
        assert_eq!(
            active_process_in(&root, r"Valve\Steam").unwrap(),
            ActiveProcess {
                pid: 4242,
                active_user: 1111
            }
        );
    }
}
