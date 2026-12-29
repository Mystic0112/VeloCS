use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Local};
use csclient_store::{Clip, ClipFilter, ClipStore};
use serde_json::json;
use uuid::Uuid;

use crate::trigger::Highlight;

#[derive(Default)]
pub struct Filters {
    pub min_kills: i64,
    pub map: String,
    pub origin: String,
    pub period: String,
    pub query: String,
}

pub struct Listing {
    pub items: Vec<Clip>,
    pub maps: Vec<String>,
    pub empty: bool,
}

pub fn title(clip: &Clip) -> &str {
    clip.data["title"]
        .as_str()
        .filter(|title| !title.is_empty())
        .or_else(|| {
            Path::new(&clip.path)
                .file_stem()
                .and_then(|name| name.to_str())
        })
        .unwrap_or("Clip")
}

pub fn origin(clip: &Clip) -> &str {
    if clip.origin == "manual" {
        "hotkey"
    } else {
        &clip.origin
    }
}

pub fn list(store: &ClipStore, filters: &Filters, now_ms: i64) -> Result<Listing> {
    let all = store.list(&ClipFilter::default())?;
    let maps: BTreeSet<_> = all.iter().filter_map(|clip| clip.map.clone()).collect();
    let empty = all.is_empty();
    let query = filters.query.trim().to_lowercase();
    let since = match filters.period.as_str() {
        "24h" => now_ms.saturating_sub(86_400_000),
        "7d" => now_ms.saturating_sub(7 * 86_400_000),
        "30d" => now_ms.saturating_sub(30 * 86_400_000),
        _ => i64::MIN,
    };
    let mut items = Vec::new();
    for mut clip in all {
        if clip.kills < filters.min_kills
            || clip.created_at < since
            || (!filters.map.is_empty() && clip.map.as_deref() != Some(&filters.map))
            || (!filters.origin.is_empty() && origin(&clip) != filters.origin)
            || (!query.is_empty()
                && ![
                    title(&clip),
                    clip.map.as_deref().unwrap_or_default(),
                    clip.mode.as_deref().unwrap_or_default(),
                    &clip.path,
                ]
                .iter()
                .any(|field| field.to_lowercase().contains(&query)))
        {
            continue;
        }
        let missing = match fs::metadata(&clip.path) {
            Ok(metadata) => !metadata.is_file(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            Err(_) => clip.missing,
        };
        if clip.missing != missing {
            store.set_missing(&clip.id, missing)?;
            clip.missing = missing;
        }
        items.push(clip);
    }
    Ok(Listing {
        items,
        maps: maps.into_iter().collect(),
        empty,
    })
}

pub fn registered(store: &ClipStore, id: &str) -> Result<Clip> {
    store.get(id)?.context("Clip não registrado.")
}

pub fn registered_path(clip: &Clip) -> Result<&Path> {
    let path = Path::new(&clip.path);
    ensure!(
        path.is_absolute() && path.is_file(),
        "O arquivo do clip está indisponível."
    );
    Ok(path)
}

pub fn record(
    store: &mut ClipStore,
    path: PathBuf,
    origin: &str,
    highlight: Option<Highlight>,
    now_ms: i64,
    now: Instant,
) -> Result<()> {
    ensure!(
        path.is_absolute(),
        "O OBS retornou um caminho inválido para o clip."
    );
    let text = path
        .to_str()
        .context("O caminho do clip não pôde ser lido.")?;
    let (size_bytes, missing) = match fs::metadata(&path) {
        Ok(metadata) if metadata.is_file() => {
            (i64::try_from(metadata.len()).unwrap_or(i64::MAX), false)
        }
        Ok(_) => anyhow::bail!("O caminho informado pelo OBS não é um arquivo."),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (0, true),
        Err(error) => return Err(error.into()),
    };
    let (map, mode, round, start, kills, headshots, events) = highlight.map_or_else(
        || (None, None, None, now_ms, 0, 0, Vec::new()),
        |clip| {
            (
                Some(clip.map.name),
                Some(clip.map.mode),
                Some(clip.map.round),
                now_ms
                    .saturating_sub(now.saturating_duration_since(clip.started).as_millis() as i64),
                i64::from(clip.kills),
                i64::from(clip.headshots),
                clip.events,
            )
        },
    );
    let clip = Clip {
        id: Uuid::new_v4().to_string(),
        path: text.into(),
        thumbnail: None,
        created_at: now_ms,
        duration_ms: 0,
        size_bytes,
        width: 0,
        height: 0,
        codec: String::new(),
        source: Some("obs".into()),
        origin: origin.into(),
        map,
        mode,
        round,
        team: None,
        start_unix_ms: start,
        kills,
        headshots,
        project_id: None,
        favorite: false,
        missing,
        deleted_at: None,
        data: json!({}),
    };
    Ok(store.insert(&clip, &events)?)
}

pub fn date_label(value: i64) -> String {
    DateTime::from_timestamp_millis(value)
        .map(|date| {
            date.with_timezone(&Local)
                .format("%d/%m/%Y %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}

pub fn size_label(value: i64) -> String {
    if value >= 1024 * 1024 {
        format!("{:.1} MiB", value as f64 / (1024.0 * 1024.0))
    } else if value >= 1024 {
        format!("{:.1} KiB", value as f64 / 1024.0)
    } else {
        format!("{value} B")
    }
}
