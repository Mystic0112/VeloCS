//! Abertura de banco SQLite com `user_version` estrito.

use std::{
    fs,
    path::Path,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior};

use crate::error::{Result, StoreError};

static OPEN: Mutex<()> = Mutex::new(());
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_INTERVAL: Duration = Duration::from_millis(25);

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
    let _opening = OPEN.lock().unwrap_or_else(|poison| poison.into_inner());

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|source| StoreError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }

    let deadline = Instant::now() + BUSY_TIMEOUT;
    loop {
        let result = open_once(path, supported, schema, wal);
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero()
            || !matches!(&result, Err(StoreError::Sqlite(error))
                if matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)))
        {
            return result;
        }
        thread::sleep(remaining.min(RETRY_INTERVAL));
    }
}

fn open_once(path: &Path, supported: i64, schema: &str, wal: bool) -> Result<Connection> {
    let needs_schema = if path.exists() {
        let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::ZERO)?;
        let snapshot = conn.transaction()?;
        check_version(&snapshot, path, supported)?
    } else {
        true
    };

    let mut conn = Connection::open(path)?;
    conn.busy_timeout(Duration::ZERO)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if needs_schema {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Outro processo pode ter criado o schema desde a leitura inicial.
        if check_version(&tx, path, supported)? {
            tx.execute_batch(schema)?;
            tx.pragma_update(None, "user_version", supported)?;
        }
        tx.commit()?;
    }
    if wal {
        conn.pragma_update_and_check(None, "journal_mode", "wal", |r| r.get::<_, String>(0))?;
    }
    conn.busy_timeout(BUSY_TIMEOUT)?;
    Ok(conn)
}

/// Devolve `true` se o banco está vazio e precisa do schema.
fn check_version(conn: &Connection, path: &Path, supported: i64) -> Result<bool> {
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
    use std::{sync::Barrier, thread, time::Duration};

    use rusqlite::Connection;

    use crate::{ClipStore, Store, StoreError};

    #[test]
    fn opens_a_new_store_from_sixteen_threads_twenty_times() {
        let dir = tempfile::tempdir().unwrap();
        for round in 0..20 {
            let path = dir.path().join(round.to_string()).join("store.sqlite");
            let start = Barrier::new(16);
            let opened = Barrier::new(16);
            thread::scope(|scope| {
                for _ in 0..16 {
                    scope.spawn(|| {
                        start.wait();
                        let store = Store::open(&path);
                        opened.wait();
                        assert_eq!(
                            store.unwrap().kv_get::<String>("test", "key").unwrap(),
                            None
                        );
                    });
                }
            });
        }
    }

    #[test]
    fn retries_wal_while_an_independent_reader_holds_a_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let mut reader = Connection::open(&path).unwrap();
        reader
            .execute_batch("CREATE TABLE data (value); PRAGMA user_version = 1;")
            .unwrap();
        let tx = reader.transaction().unwrap();
        tx.query_row("SELECT count(*) FROM data", [], |row| row.get::<_, i64>(0))
            .unwrap();

        thread::scope(|scope| {
            let opener = scope.spawn(|| {
                let conn = super::open_versioned(&path, 1, "", true).unwrap();
                conn.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
                    .unwrap()
            });
            thread::sleep(Duration::from_millis(100));
            tx.commit().unwrap();
            assert_eq!(opener.join().unwrap(), "wal");
        });
    }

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
