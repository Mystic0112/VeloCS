use std::{fs, time::Instant};

use csclient_clips::{
    hotkey,
    library::{self, Filters},
};
use csclient_store::ClipStore;

#[test]
fn filters_registered_clips_renames_and_tracks_missing_files() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = ClipStore::open(&temp.path().join("clips.sqlite")).unwrap();
    let path = temp.path().join("original.mp4");
    fs::write(&path, b"clip").unwrap();

    let mut trigger = csclient_clips::trigger::Trigger::default();
    let now = Instant::now();
    trigger.observe(
        now,
        csclient_clips::gsi::Sample {
            map: csclient_clips::gsi::Map {
                name: "de_nuke".into(),
                mode: "competitive".into(),
                round: 1,
                phase: String::new(),
            },
            phase: "live".into(),
            kills: 3,
            headshots: 2,
            health: 100,
        },
        std::time::Duration::from_secs(30),
    );
    let day = 86_400_000;
    library::record(
        &mut store,
        path.clone(),
        "auto",
        trigger.manual(now, std::time::Duration::from_secs(30)),
        day,
        now,
    )
    .unwrap();
    library::record(
        &mut store,
        temp.path().join("missing.mp4"),
        "hotkey",
        None,
        0,
        now,
    )
    .unwrap();
    let listing = library::list(&store, &Filters::default(), day).unwrap();
    assert_eq!(listing.maps, ["de_nuke"]);
    assert!(!listing.empty);
    assert_eq!(listing.items.len(), 2);
    let clip = &listing.items[0];
    assert_eq!(
        (clip.duration_ms, clip.size_bytes, clip.headshots),
        (0, 4, 2)
    );
    assert_eq!(store.events(&clip.id).unwrap().len(), 1);
    assert!(listing.items[1].missing);
    assert!(library::registered(&store, path.to_str().unwrap()).is_err());
    assert_eq!(
        library::registered_path(&library::registered(&store, &clip.id).unwrap()).unwrap(),
        path
    );
    store.set_title(&clip.id, "Jogada Única").unwrap();
    store.set_favorite(&clip.id, true).unwrap();
    let filters = Filters {
        min_kills: 3,
        map: "de_nuke".into(),
        origin: "auto".into(),
        period: "24h".into(),
        query: "ÚNICA".into(),
    };
    let matched = library::list(&store, &filters, day).unwrap();
    assert_eq!(matched.items.len(), 1);
    assert!(matched.items[0].favorite);
    assert_eq!(library::title(&matched.items[0]), "Jogada Única");
    assert!(
        library::list(&store, &filters, 3 * day)
            .unwrap()
            .items
            .is_empty()
    );
    for filter in [
        Filters {
            min_kills: 4,
            ..Filters::default()
        },
        Filters {
            map: "de_dust2".into(),
            ..Filters::default()
        },
        Filters {
            origin: "other".into(),
            ..Filters::default()
        },
        Filters {
            query: "não existe".into(),
            ..Filters::default()
        },
    ] {
        assert!(
            library::list(&store, &filter, day)
                .unwrap()
                .items
                .is_empty()
        );
    }
    fs::remove_file(&path).unwrap();
    let matched = library::list(&store, &filters, day).unwrap();
    assert!(matched.items[0].missing);
    assert!(library::registered_path(&matched.items[0]).is_err());
    assert!(store.get(&clip.id).unwrap().unwrap().missing);
    store.mark_deleted(&clip.id, day).unwrap();
    assert!(library::registered(&store, &clip.id).is_err());
}

#[test]
fn validates_hotkey_modifiers_and_keys() {
    let key = hotkey::parse("shift + alt + win + ctrl + f24").unwrap();
    assert_eq!(
        (key.label.as_str(), key.modifiers, key.key),
        ("Ctrl+Alt+Shift+Win+F24", 15, 0x87)
    );
    assert!(hotkey::parse("Ctrl+a").is_some());
    assert!(hotkey::parse("Win+9").is_some());
    assert!(hotkey::parse("Alt+F1").is_some());
    for invalid in [
        "F8",
        "Alt+F0",
        "Alt+F25",
        "Alt+!",
        "Alt+Alt+F8",
        "Meta+F8",
        "Alt++A",
        "+A",
        "Alt+AB",
    ] {
        assert!(hotkey::parse(invalid).is_none(), "{invalid}");
    }
}
