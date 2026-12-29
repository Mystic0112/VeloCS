//! Store principal (`csclient-store.sqlite`).

use std::{fmt, path::Path};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    db::open_versioned,
    error::{Result, StoreError},
};

pub const STORE_FILE: &str = "csclient-store.sqlite";
pub const STORE_USER_VERSION: i64 = 2;

// As tabelas de telemetria existem só por paridade de schema; a telemetria
// será opt-in e não tem API aqui.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS kv (ns TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (ns, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS secret (ns TEXT NOT NULL, key TEXT NOT NULL, scheme TEXT NOT NULL, value BLOB NOT NULL, PRIMARY KEY (ns, key)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS telemetry_queue (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, envelope TEXT NOT NULL, bytes INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS telemetry_state (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";

/// Linha da tabela `secret`: esquema de cifra + bytes cifrados.
///
/// A cifra (DPAPI) fica para o EP-5: aqui os bytes são guardados e devolvidos
/// como vieram. O valor nunca aparece em `Debug`.
pub struct Secret {
    pub scheme: String,
    value: Vec<u8>,
}

impl Secret {
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    pub fn into_value(self) -> Vec<u8> {
        self.value
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secret")
            .field("scheme", &self.scheme)
            .field("value", &format_args!("<{} bytes>", self.value.len()))
            .finish()
    }
}

pub struct Store {
    conn: Connection,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store").finish_non_exhaustive()
    }
}

impl Store {
    /// Abre ou cria o banco em `path` (modo WAL, `user_version` 2).
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_versioned(path, STORE_USER_VERSION, SCHEMA, true)?;
        Ok(Self { conn })
    }

    /// Valor em `ns`/`key`, ou `None` se não existe.
    pub fn kv_get<T: DeserializeOwned>(&self, ns: &str, key: &str) -> Result<Option<T>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM kv WHERE ns = ?1 AND key = ?2",
                params![ns, key],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|raw| decode(ns, key, &raw)).transpose()
    }

    /// Grava como JSON. `null` é recusado, como no original.
    pub fn kv_put<T: Serialize>(&self, ns: &str, key: &str, value: &T) -> Result<()> {
        let raw = serde_json::to_string(value).map_err(|source| StoreError::Json {
            ns: ns.to_owned(),
            key: key.to_owned(),
            source,
        })?;
        if raw == "null" {
            return Err(StoreError::NullValue {
                ns: ns.to_owned(),
                key: key.to_owned(),
            });
        }
        self.conn.execute(
            "INSERT INTO kv (ns, key, value) VALUES (?1, ?2, ?3)
             ON CONFLICT (ns, key) DO UPDATE SET value = excluded.value",
            params![ns, key, raw],
        )?;
        Ok(())
    }

    /// `true` se a chave existia.
    pub fn kv_delete(&self, ns: &str, key: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM kv WHERE ns = ?1 AND key = ?2",
            params![ns, key],
        )?;
        Ok(n > 0)
    }

    /// Chaves do namespace, em ordem crescente.
    pub fn kv_keys(&self, ns: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key FROM kv WHERE ns = ?1 ORDER BY key")?;
        let keys = stmt
            .query_map([ns], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(keys)
    }

    /// Pares chave/valor do namespace, em ordem de chave.
    pub fn kv_list<T: DeserializeOwned>(&self, ns: &str) -> Result<Vec<(String, T)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM kv WHERE ns = ?1 ORDER BY key")?;
        let rows = stmt
            .query_map([ns], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(key, raw)| decode(ns, &key, &raw).map(|v| (key, v)))
            .collect()
    }

    pub fn secret_put(&self, ns: &str, key: &str, scheme: &str, value: &[u8]) -> Result<()> {
        self.conn.execute(
            "INSERT INTO secret (ns, key, scheme, value) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (ns, key) DO UPDATE SET scheme = excluded.scheme, value = excluded.value",
            params![ns, key, scheme, value],
        )?;
        Ok(())
    }

    pub fn secret_get(&self, ns: &str, key: &str) -> Result<Option<Secret>> {
        let secret = self
            .conn
            .query_row(
                "SELECT scheme, value FROM secret WHERE ns = ?1 AND key = ?2",
                params![ns, key],
                |r| {
                    Ok(Secret {
                        scheme: r.get(0)?,
                        value: r.get(1)?,
                    })
                },
            )
            .optional()?;
        Ok(secret)
    }

    /// `true` se o segredo existia.
    pub fn secret_delete(&self, ns: &str, key: &str) -> Result<bool> {
        let n = self.conn.execute(
            "DELETE FROM secret WHERE ns = ?1 AND key = ?2",
            params![ns, key],
        )?;
        Ok(n > 0)
    }
}

fn decode<T: DeserializeOwned>(ns: &str, key: &str, raw: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|source| StoreError::Json {
        ns: ns.to_owned(),
        key: key.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Prefs {
        mode: String,
        level: u8,
    }

    fn open() -> (tempfile::TempDir, std::path::PathBuf, Store) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join(STORE_FILE);
        let store = Store::open(&path).unwrap();
        (dir, path, store)
    }

    #[test]
    fn creates_schema_version_and_wal() {
        let (_dir, path, store) = open();
        let version: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 2);
        let mode: String = store
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let mut names: Vec<String> = store
            .conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'sqlite_sequence' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        names.sort();
        assert_eq!(
            names,
            ["kv", "meta", "secret", "telemetry_queue", "telemetry_state"]
        );
        // Reabrir um banco já criado funciona e mantém os dados.
        store.kv_put("app", "k", &1).unwrap();
        drop(store);
        let again = Store::open(&path).unwrap();
        assert_eq!(again.kv_get::<i32>("app", "k").unwrap(), Some(1));
    }

    #[test]
    fn schema_matches_reference_ddl() {
        let (_dir, _path, store) = open();
        let sql: String = store
            .conn
            .query_row("SELECT sql FROM sqlite_master WHERE name = 'kv'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            sql,
            "CREATE TABLE kv (ns TEXT NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (ns, key)) WITHOUT ROWID"
        );
        let sql: String = store
            .conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name = 'telemetry_queue'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            sql,
            "CREATE TABLE telemetry_queue (seq INTEGER PRIMARY KEY AUTOINCREMENT, id TEXT NOT NULL UNIQUE, envelope TEXT NOT NULL, bytes INTEGER NOT NULL)"
        );
    }

    #[test]
    fn kv_roundtrip_and_overwrite() {
        let (_dir, _path, store) = open();
        assert_eq!(store.kv_get::<Prefs>("app", "p").unwrap(), None);
        let p = Prefs {
            mode: "tray".into(),
            level: 3,
        };
        store.kv_put("app", "p", &p).unwrap();
        assert_eq!(store.kv_get::<Prefs>("app", "p").unwrap(), Some(p));
        store
            .kv_put(
                "app",
                "p",
                &Prefs {
                    mode: "off".into(),
                    level: 0,
                },
            )
            .unwrap();
        assert_eq!(
            store.kv_get::<Prefs>("app", "p").unwrap().unwrap().mode,
            "off"
        );
        // Valor guardado como JSON, igual ao `JSON.stringify` do original.
        let raw: String = store
            .conn
            .query_row("SELECT value FROM kv WHERE key = 'p'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(raw, r#"{"mode":"off","level":0}"#);
    }

    #[test]
    fn kv_namespaces_are_isolated_and_listed_in_order() {
        let (_dir, _path, store) = open();
        store.kv_put("a", "z", &"1").unwrap();
        store.kv_put("a", "b", &"2").unwrap();
        store.kv_put("b", "b", &"3").unwrap();
        assert_eq!(store.kv_keys("a").unwrap(), ["b", "z"]);
        assert_eq!(
            store.kv_list::<String>("a").unwrap(),
            [
                ("b".to_owned(), "2".to_owned()),
                ("z".to_owned(), "1".to_owned())
            ]
        );
        assert_eq!(
            store.kv_get::<String>("b", "b").unwrap().as_deref(),
            Some("3")
        );
        assert!(store.kv_keys("c").unwrap().is_empty());
    }

    #[test]
    fn kv_delete_reports_presence() {
        let (_dir, _path, store) = open();
        store.kv_put("a", "k", &true).unwrap();
        assert!(store.kv_delete("a", "k").unwrap());
        assert!(!store.kv_delete("a", "k").unwrap());
        assert_eq!(store.kv_get::<bool>("a", "k").unwrap(), None);
    }

    #[test]
    fn kv_rejects_null_and_reports_wrong_type() {
        let (_dir, _path, store) = open();
        assert!(matches!(
            store.kv_put("a", "k", &Option::<i32>::None),
            Err(StoreError::NullValue { .. })
        ));
        store.kv_put("a", "k", &"texto").unwrap();
        let err = store.kv_get::<u8>("a", "k").unwrap_err();
        assert!(matches!(&err, StoreError::Json { ns, key, .. } if ns == "a" && key == "k"));
    }

    #[test]
    fn secret_roundtrip_and_redacted_debug() {
        let (_dir, _path, store) = open();
        assert!(store.secret_get("auth", "token").unwrap().is_none());
        store
            .secret_put("auth", "token", "dpapi", &[0xde, 0xad, 0xbe, 0xef])
            .unwrap();
        let s = store.secret_get("auth", "token").unwrap().unwrap();
        assert_eq!(s.scheme, "dpapi");
        assert_eq!(s.value(), [0xde, 0xad, 0xbe, 0xef]);
        let dbg = format!("{s:?}");
        assert!(dbg.contains("dpapi") && dbg.contains("4 bytes"));
        assert!(!dbg.contains("222") && !dbg.to_lowercase().contains("dead"));

        store.secret_put("auth", "token", "plain", b"x").unwrap();
        assert_eq!(
            store.secret_get("auth", "token").unwrap().unwrap().scheme,
            "plain"
        );
        assert!(store.secret_delete("auth", "token").unwrap());
        assert!(!store.secret_delete("auth", "token").unwrap());
    }
}
