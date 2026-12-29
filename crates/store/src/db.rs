//! Abertura de banco SQLite com `user_version` estrito.

use std::{fs, path::Path};

use rusqlite::{Connection, OpenFlags};

use crate::error::{Result, StoreError};

/// Abre (ou cria) o banco em `path`.
///
/// Só aceita `user_version == supported`, ou um banco vazio (versão 0, sem
/// tabelas), que recebe `schema`. Qualquer outra versão é recusada antes de o
/// arquivo ser aberto para escrita, para não alterar um banco que esta build
/// não entende (nem o cabeçalho do WAL).
pub(crate) fn open_versioned(
    path: &Path,
    supported: i64,
    schema: &str,
    wal: bool,
) -> Result<Connection> {
    let needs_schema = if path.exists() {
        probe(path, supported)?
    } else {
        true
    };

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|source| StoreError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let conn = Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if wal {
        conn.pragma_update_and_check(None, "journal_mode", "wal", |r| r.get::<_, String>(0))?;
    }
    if needs_schema {
        conn.execute_batch(&format!(
            "BEGIN IMMEDIATE;\n{schema}\nPRAGMA user_version = {supported};\nCOMMIT;"
        ))?;
    }
    Ok(conn)
}

/// Lê a versão com o arquivo aberto só para leitura. Devolve `true` se o
/// banco está vazio e precisa do schema.
fn probe(path: &Path, supported: i64) -> Result<bool> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found == supported {
        return Ok(false);
    }
    let tables: i64 = conn.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        [],
        |r| r.get(0),
    )?;
    if found == 0 && tables == 0 {
        return Ok(true);
    }
    Err(StoreError::UnsupportedVersion {
        path: path.to_path_buf(),
        found,
        supported,
    })
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    use crate::{ClipStore, Store, StoreError};

    fn make_db(path: &std::path::Path, version: i64, with_table: bool) {
        let conn = Connection::open(path).unwrap();
        if with_table {
            conn.execute_batch("CREATE TABLE x (a)").unwrap();
        }
        conn.pragma_update(None, "user_version", version).unwrap();
    }

    fn assert_refused_untouched(path: &std::path::Path, found: i64) {
        let before = std::fs::read(path).unwrap();
        let err = Store::open(path).unwrap_err();
        assert!(
            matches!(&err, StoreError::UnsupportedVersion { found: f, supported: 2, .. } if *f == found),
            "{err}"
        );
        assert!(err.to_string().contains("não foi alterado"));
        assert_eq!(std::fs::read(path).unwrap(), before);
        let wal = path.with_extension("sqlite-wal");
        assert!(!wal.exists());
    }

    #[test]
    fn refuses_newer_version_without_touching_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sqlite");
        make_db(&path, 3, true);
        assert_refused_untouched(&path, 3);
    }

    #[test]
    fn refuses_older_unknown_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sqlite");
        make_db(&path, 1, true);
        assert_refused_untouched(&path, 1);
    }

    #[test]
    fn refuses_unversioned_database_with_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sqlite");
        make_db(&path, 0, true);
        assert_refused_untouched(&path, 0);
    }

    #[test]
    fn refuses_clips_db_with_newer_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.sqlite");
        make_db(&path, 2, true);
        let err = ClipStore::open(&path).unwrap_err();
        assert!(matches!(
            err,
            StoreError::UnsupportedVersion {
                found: 2,
                supported: 1,
                ..
            }
        ));
    }

    #[test]
    fn accepts_existing_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sqlite");
        std::fs::write(&path, b"").unwrap();
        Store::open(&path).unwrap();
    }

    #[test]
    fn non_sqlite_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.sqlite");
        std::fs::write(
            &path,
            b"isto nao e sqlite, so texto suficiente para passar do cabecalho",
        )
        .unwrap();
        assert!(matches!(Store::open(&path), Err(StoreError::Sqlite(_))));
    }
}
