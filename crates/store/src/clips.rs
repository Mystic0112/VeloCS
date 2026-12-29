//! Metadados de clips (`clips/clips.sqlite`).

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use serde_json::Value;

use crate::{db::open_versioned, error::Result};

pub const CLIPS_FILE: &str = "clips.sqlite";
pub const CLIPS_USER_VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS clip (id TEXT PRIMARY KEY, path TEXT NOT NULL, thumbnail TEXT, created_at INTEGER NOT NULL, duration_ms INTEGER NOT NULL, size_bytes INTEGER NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL, codec TEXT NOT NULL, source TEXT, origin TEXT NOT NULL, map TEXT, mode TEXT, round INTEGER, team TEXT, start_unix_ms INTEGER NOT NULL, kills INTEGER NOT NULL, headshots INTEGER NOT NULL, project_id TEXT, favorite INTEGER NOT NULL DEFAULT 0, missing INTEGER NOT NULL DEFAULT 0, deleted_at INTEGER, data_json TEXT NOT NULL CHECK(json_valid(data_json)));
CREATE TABLE IF NOT EXISTS clip_event (clip_id TEXT NOT NULL REFERENCES clip(id), ordinal INTEGER NOT NULL, t_ms INTEGER NOT NULL, kind TEXT NOT NULL, data_json TEXT NOT NULL CHECK(json_valid(data_json)), PRIMARY KEY (clip_id, ordinal));
CREATE INDEX IF NOT EXISTS clip_created_at ON clip(created_at DESC, id);
CREATE INDEX IF NOT EXISTS clip_map ON clip(map);
CREATE INDEX IF NOT EXISTS clip_kills ON clip(kills);
";

const COLUMNS: &str = "id, path, thumbnail, created_at, duration_ms, size_bytes, width, height, \
    codec, source, origin, map, mode, round, team, start_unix_ms, kills, headshots, project_id, \
    favorite, missing, deleted_at, data_json";

/// Uma linha de `clip`. `data` é o JSON completo do clip (`data_json`).
#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub id: String,
    pub path: String,
    pub thumbnail: Option<String>,
    pub created_at: i64,
    pub duration_ms: i64,
    pub size_bytes: i64,
    pub width: i64,
    pub height: i64,
    pub codec: String,
    pub source: Option<String>,
    pub origin: String,
    pub map: Option<String>,
    pub mode: Option<String>,
    pub round: Option<i64>,
    pub team: Option<String>,
    pub start_unix_ms: i64,
    pub kills: i64,
    pub headshots: i64,
    pub project_id: Option<String>,
    pub favorite: bool,
    pub missing: bool,
    pub deleted_at: Option<i64>,
    pub data: Value,
}

/// Marcador do clip. A ordem na lista vira `ordinal`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipEvent {
    pub t_ms: i64,
    pub kind: String,
    pub data: Value,
}

/// Filtros de `list`, os mesmos do original. Tudo `None` lista tudo.
#[derive(Debug, Clone, Default)]
pub struct ClipFilter {
    pub map: Option<String>,
    pub min_kills: Option<i64>,
    pub origin: Option<String>,
    pub source: Option<String>,
    pub favorite: Option<bool>,
    pub limit: Option<u32>,
    pub offset: Option<u32>,
}

pub struct ClipStore {
    conn: Connection,
}

impl std::fmt::Debug for ClipStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipStore").finish_non_exhaustive()
    }
}

impl ClipStore {
    /// Abre ou cria o banco em `path` (journal padrão, `user_version` 1).
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_versioned(path, CLIPS_USER_VERSION, SCHEMA, false)?;
        Ok(Self { conn })
    }

    /// Insere o clip e seus eventos numa transação; falha de um desfaz tudo.
    pub fn insert(&mut self, clip: &Clip, events: &[ClipEvent]) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO clip (id, path, thumbnail, created_at, duration_ms, size_bytes, width, \
             height, codec, source, origin, map, mode, round, team, start_unix_ms, kills, \
             headshots, project_id, favorite, missing, deleted_at, data_json) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
             ?18, ?19, ?20, ?21, ?22, ?23)",
            params![
                clip.id,
                clip.path,
                clip.thumbnail,
                clip.created_at,
                clip.duration_ms,
                clip.size_bytes,
                clip.width,
                clip.height,
                clip.codec,
                clip.source,
                clip.origin,
                clip.map,
                clip.mode,
                clip.round,
                clip.team,
                clip.start_unix_ms,
                clip.kills,
                clip.headshots,
                clip.project_id,
                clip.favorite,
                clip.missing,
                clip.deleted_at,
                clip.data.to_string(),
            ],
        )?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO clip_event (clip_id, ordinal, t_ms, kind, data_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (ordinal, ev) in (0_i64..).zip(events) {
                stmt.execute(params![
                    clip.id,
                    ordinal,
                    ev.t_ms,
                    ev.kind,
                    ev.data.to_string()
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Clip por id. Clip deletado conta como inexistente, como no original.
    pub fn get(&self, id: &str) -> Result<Option<Clip>> {
        let clip = self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM clip WHERE id = ?1 AND deleted_at IS NULL"),
                [id],
                row_to_clip,
            )
            .optional()?;
        Ok(clip)
    }

    /// Eventos do clip, na ordem em que foram inseridos.
    pub fn events(&self, id: &str) -> Result<Vec<ClipEvent>> {
        let mut stmt = self.conn.prepare(
            "SELECT t_ms, kind, data_json FROM clip_event WHERE clip_id = ?1 ORDER BY ordinal",
        )?;
        let events = stmt
            .query_map([id], |r| {
                Ok(ClipEvent {
                    t_ms: r.get(0)?,
                    kind: r.get(1)?,
                    data: json_column(r, 2)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(events)
    }

    /// Mais recentes primeiro (`created_at` desc, `id` asc), sem deletados.
    pub fn list(&self, filter: &ClipFilter) -> Result<Vec<Clip>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM clip WHERE deleted_at IS NULL \
             AND (?1 IS NULL OR map = ?1) \
             AND (?2 IS NULL OR kills >= ?2) \
             AND (?3 IS NULL OR origin = ?3) \
             AND (?4 IS NULL OR source = ?4) \
             AND (?5 IS NULL OR favorite = ?5) \
             ORDER BY created_at DESC, id ASC LIMIT ?6 OFFSET ?7"
        ))?;
        let clips = stmt
            .query_map(
                params![
                    filter.map,
                    filter.min_kills,
                    filter.origin,
                    filter.source,
                    filter.favorite,
                    // LIMIT negativo = sem limite no SQLite.
                    filter.limit.map_or(-1, i64::from),
                    filter.offset.map_or(0, i64::from),
                ],
                row_to_clip,
            )?
            .collect::<rusqlite::Result<_>>()?;
        Ok(clips)
    }

    /// `true` se o clip existe (e não está deletado).
    pub fn set_favorite(&self, id: &str, favorite: bool) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE clip SET favorite = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, favorite],
        )?;
        Ok(n > 0)
    }

    pub fn set_title(&self, id: &str, title: &str) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE clip SET data_json = json_set(
                 CASE WHEN json_type(data_json) = 'object' THEN data_json
                      ELSE json_object('legacy', json(data_json)) END,
                 '$.title', ?2
             ) WHERE id = ?1 AND deleted_at IS NULL",
            params![id, title],
        )?;
        Ok(n > 0)
    }

    pub fn set_missing(&self, id: &str, missing: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE clip SET missing = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, missing],
        )?;
        Ok(())
    }

    /// Marca como deletado em `now_ms` (unix ms); não apaga a linha nem o
    /// arquivo. `true` se havia um clip ativo com esse id.
    pub fn mark_deleted(&self, id: &str, now_ms: i64) -> Result<bool> {
        let n = self.conn.execute(
            "UPDATE clip SET deleted_at = ?2 WHERE id = ?1 AND deleted_at IS NULL",
            params![id, now_ms],
        )?;
        Ok(n > 0)
    }
}

fn row_to_clip(r: &Row<'_>) -> rusqlite::Result<Clip> {
    Ok(Clip {
        id: r.get(0)?,
        path: r.get(1)?,
        thumbnail: r.get(2)?,
        created_at: r.get(3)?,
        duration_ms: r.get(4)?,
        size_bytes: r.get(5)?,
        width: r.get(6)?,
        height: r.get(7)?,
        codec: r.get(8)?,
        source: r.get(9)?,
        origin: r.get(10)?,
        map: r.get(11)?,
        mode: r.get(12)?,
        round: r.get(13)?,
        team: r.get(14)?,
        start_unix_ms: r.get(15)?,
        kills: r.get(16)?,
        headshots: r.get(17)?,
        project_id: r.get(18)?,
        favorite: r.get(19)?,
        missing: r.get(20)?,
        deleted_at: r.get(21)?,
        data: json_column(r, 22)?,
    })
}

fn json_column(r: &Row<'_>, idx: usize) -> rusqlite::Result<Value> {
    let raw: String = r.get(idx)?;
    serde_json::from_str(&raw)
        .map_err(|e| rusqlite::Error::FromSqlConversionFailure(idx, Type::Text, Box::new(e)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn clip(id: &str, created_at: i64) -> Clip {
        Clip {
            id: id.into(),
            path: format!("C:/clips/{id}.mp4"),
            thumbnail: Some(format!("C:/clips/{id}.jpg")),
            created_at,
            duration_ms: 30_000,
            size_bytes: 1_000,
            width: 1920,
            height: 1080,
            codec: "h264".into(),
            source: Some("native".into()),
            origin: "auto".into(),
            map: Some("de_mirage".into()),
            mode: Some("competitive".into()),
            round: Some(5),
            team: Some("CT".into()),
            start_unix_ms: created_at - 30_000,
            kills: 3,
            headshots: 1,
            project_id: None,
            favorite: false,
            missing: false,
            deleted_at: None,
            data: json!({"id": id, "markers": []}),
        }
    }

    fn ev(t_ms: i64, kind: &str) -> ClipEvent {
        ClipEvent {
            t_ms,
            kind: kind.into(),
            data: json!({"headshot": true}),
        }
    }

    fn open() -> (tempfile::TempDir, ClipStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = ClipStore::open(&dir.path().join("clips").join(CLIPS_FILE)).unwrap();
        (dir, store)
    }

    fn ids(clips: &[Clip]) -> Vec<&str> {
        clips.iter().map(|c| c.id.as_str()).collect()
    }

    #[test]
    fn creates_schema_version_and_default_journal() {
        let (_dir, store) = open();
        let v: i64 = store
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, 1);
        let mode: String = store
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "delete");
        let idx: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name IN ('clip_created_at', 'clip_map', 'clip_kills')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 3);
    }

    #[test]
    fn insert_and_get_with_events_in_order() {
        let (_dir, mut store) = open();
        let c = clip("a", 100);
        store
            .insert(&c, &[ev(10, "kill"), ev(5, "death"), ev(10, "kill")])
            .unwrap();
        assert_eq!(store.get("a").unwrap(), Some(c));
        assert_eq!(store.get("nope").unwrap(), None);
        let events = store.events("a").unwrap();
        assert_eq!(
            events
                .iter()
                .map(|e| (e.t_ms, e.kind.as_str()))
                .collect::<Vec<_>>(),
            [(10, "kill"), (5, "death"), (10, "kill")]
        );
        assert_eq!(events[0].data, json!({"headshot": true}));
    }

    #[test]
    fn insert_is_atomic_when_an_event_fails() {
        let (_dir, mut store) = open();
        // Id duplicado falha no INSERT do clip, antes de qualquer evento.
        store.insert(&clip("a", 1), &[]).unwrap();
        assert!(store.insert(&clip("a", 2), &[ev(1, "kill")]).is_err());
        assert!(store.events("a").unwrap().is_empty());
        assert_eq!(store.get("a").unwrap().unwrap().created_at, 1);
    }

    #[test]
    fn failing_event_rolls_back_the_clip() {
        let (_dir, mut store) = open();
        let bad = ClipEvent {
            t_ms: 1,
            kind: "kill".into(),
            data: Value::Null,
        };
        // Trigger que rejeita o segundo evento: o clip já inserido tem de sumir.
        store
            .conn
            .execute_batch(
                "CREATE TRIGGER fail_second BEFORE INSERT ON clip_event WHEN NEW.ordinal = 1
                 BEGIN SELECT RAISE(ABORT, 'boom'); END;",
            )
            .unwrap();
        assert!(store.insert(&clip("x", 1), &[bad.clone(), bad]).is_err());
        assert_eq!(store.get("x").unwrap(), None);
        let n: i64 = store
            .conn
            .query_row("SELECT count(*) FROM clip", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn list_orders_newest_first_with_id_tiebreak() {
        let (_dir, mut store) = open();
        for (id, t) in [("c", 10), ("a", 20), ("b", 20), ("d", 5)] {
            store.insert(&clip(id, t), &[]).unwrap();
        }
        let all = store.list(&ClipFilter::default()).unwrap();
        assert_eq!(ids(&all), ["a", "b", "c", "d"]);
    }

    #[test]
    fn list_filters_and_paginates() {
        let (_dir, mut store) = open();
        for i in 0..5 {
            let mut c = clip(&format!("c{i}"), i);
            c.kills = i;
            c.map = Some(if i % 2 == 0 { "de_dust2" } else { "de_nuke" }.into());
            c.origin = if i == 4 { "manual" } else { "auto" }.into();
            store.insert(&c, &[]).unwrap();
        }
        store.set_favorite("c1", true).unwrap();
        let q = |f: ClipFilter| store.list(&f).unwrap();
        let by_map = q(ClipFilter {
            map: Some("de_nuke".into()),
            ..Default::default()
        });
        assert_eq!(ids(&by_map), ["c3", "c1"]);
        let by_kills = q(ClipFilter {
            min_kills: Some(3),
            ..Default::default()
        });
        assert_eq!(ids(&by_kills), ["c4", "c3"]);
        let by_origin = q(ClipFilter {
            origin: Some("manual".into()),
            ..Default::default()
        });
        assert_eq!(ids(&by_origin), ["c4"]);
        let by_src = q(ClipFilter {
            source: Some("obs".into()),
            ..Default::default()
        });
        assert!(by_src.is_empty());
        let favs = q(ClipFilter {
            favorite: Some(true),
            ..Default::default()
        });
        assert_eq!(ids(&favs), ["c1"]);
        let not_favs = q(ClipFilter {
            favorite: Some(false),
            ..Default::default()
        });
        assert_eq!(not_favs.len(), 4);
        let page = q(ClipFilter {
            limit: Some(2),
            offset: Some(1),
            ..Default::default()
        });
        assert_eq!(ids(&page), ["c3", "c2"]);
        let tail = q(ClipFilter {
            offset: Some(3),
            ..Default::default()
        });
        assert_eq!(ids(&tail), ["c1", "c0"]);
    }

    #[test]
    fn favorite_toggles_and_reports_missing_id() {
        let (_dir, mut store) = open();
        store.insert(&clip("a", 1), &[]).unwrap();
        assert!(store.set_favorite("a", true).unwrap());
        assert!(store.get("a").unwrap().unwrap().favorite);
        assert!(store.set_favorite("a", false).unwrap());
        assert!(!store.get("a").unwrap().unwrap().favorite);
        assert!(!store.set_favorite("nope", true).unwrap());
    }

    #[test]
    fn mark_deleted_hides_from_get_and_list_but_keeps_row() {
        let (_dir, mut store) = open();
        store.insert(&clip("a", 1), &[ev(1, "kill")]).unwrap();
        store.insert(&clip("b", 2), &[]).unwrap();
        assert!(store.mark_deleted("a", 999).unwrap());
        assert!(!store.mark_deleted("a", 1000).unwrap());
        assert_eq!(store.get("a").unwrap(), None);
        assert_eq!(ids(&store.list(&ClipFilter::default()).unwrap()), ["b"]);
        assert!(!store.set_favorite("a", true).unwrap());
        let deleted_at: i64 = store
            .conn
            .query_row("SELECT deleted_at FROM clip WHERE id = 'a'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(deleted_at, 999);
        assert_eq!(store.events("a").unwrap().len(), 1);
    }

    #[test]
    fn reopen_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(CLIPS_FILE);
        ClipStore::open(&path)
            .unwrap()
            .insert(&clip("a", 1), &[])
            .unwrap();
        assert!(ClipStore::open(&path).unwrap().get("a").unwrap().is_some());
    }
}
