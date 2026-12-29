use std::collections::{BTreeMap, BTreeSet};

use csclient_steam::{
    gamecfg,
    session::{Capture, Config, equivalent},
    settings::{Binds, Settings},
};
use serde_json::Value;

use super::domain::{Profile, Profiles, edit};

pub fn config(profiles: &Profiles, reload: Option<String>) -> Option<Config> {
    let profile = profiles.perfis.iter().find(|profile| profile.ativo)?;
    profile
        .origins()
        .iter()
        .any(Option::is_some)
        .then(|| Config {
            profile: profile.id,
            settings: Settings::from(profile),
            unbound: profile.teclas_livres.clone(),
            reload,
        })
}

pub(super) fn fields(profile: &Profile) -> BTreeMap<String, Value> {
    let settings = serde_json::to_value(Settings::from(profile)).expect("perfil serializável");
    let mut fields = BTreeMap::new();
    for (category, values) in settings.as_object().into_iter().flatten() {
        if category == "binds" {
            continue;
        }
        for (key, value) in values.as_object().into_iter().flatten() {
            if !value.is_null() {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    let settings = Settings::from(profile);
    for (action, _, _) in gamecfg::ACTIONS {
        let keys = keys_for(&settings.binds, action);
        fields.insert(
            action.into(),
            serde_json::to_value(keys).expect("teclas serializáveis"),
        );
    }
    fields
}

fn keys_for(binds: &Binds, action: &str) -> BTreeSet<String> {
    binds
        .iter()
        .filter_map(|(key, command)| {
            (gamecfg::action(command) == Some(action))
                .then(|| gamecfg::key(key))
                .flatten()
        })
        .collect()
}

pub(super) fn capture(profile: &mut Profile, capture: &Capture) {
    let settings = Settings::from(&*profile);
    let edited = |key: &str| {
        capture
            .edited
            .get(&profile.id)
            .is_some_and(|keys| keys.contains(key))
    };
    let is_current = profile.id == capture.current.profile;
    let is_initial = profile.id == capture.initial.profile;
    if !is_current && !is_initial {
        return;
    }
    let game = capture.current.commands();
    let previous = capture.initial.commands();
    let video = capture.initial.video();
    let mut model = serde_json::to_value(&settings).expect("perfil serializável");
    for (category, values) in model.as_object_mut().into_iter().flatten() {
        for (key, value) in values.as_object_mut().into_iter().flatten() {
            if value.is_null() || edited(key) || category == "binds" {
                continue;
            }
            let (expected, actual) =
                if category == "video" && video.contains_key(format!("setting.{key}").as_str()) {
                    let key = format!("setting.{key}");
                    if !is_initial {
                        continue;
                    }
                    (video.get(key.as_str()), capture.video.get(&key))
                } else {
                    if !is_current {
                        continue;
                    }
                    let actual = capture.convars.get(key);
                    if !is_initial
                        && actual
                            .zip(previous.convars.get(key))
                            .is_some_and(|(a, b)| equivalent(a, b))
                    {
                        continue;
                    }
                    (game.convars.get(key), actual)
                };
            let Some((expected, actual)) = expected.zip(actual) else {
                continue;
            };
            if equivalent(expected, actual) || !matches_expected(value, expected) {
                continue;
            }
            if let Some(next) = typed(value, actual) {
                *value = next;
            }
        }
    }
    let Ok(next) = serde_json::from_value::<Settings>(model) else {
        return;
    };
    macro_rules! set {
        ($($section:ident => $field:ident),+ $(,)?) => {
            $(if settings.$field != next.$field {
                *edit(&mut profile.$section) = next.$field;
            })+
        }
    }
    set!(mira => crosshair, viewmodel => viewmodel, video => video, hud => hud,
        radar => radar, geral => mouse);

    if !is_current {
        return;
    }
    let Some(game_binds) = &capture.binds else {
        return;
    };
    let mut binds = gamecfg::editable_binds(&settings.binds);
    let expected = gamecfg::editable_binds(&game.binds);
    let mut freed: BTreeSet<_> = profile.teclas_livres.iter().cloned().collect();
    for (action, _, _) in gamecfg::ACTIONS {
        let old = keys_for(&expected, action);
        let actual = keys_for(game_binds, action);
        if old.is_empty()
            || old == actual
            || edited(action)
            || old != keys_for(&binds, action)
            || !old.iter().any(|key| !actual.contains(key))
            || actual.iter().any(|key| {
                capture.current.reload.as_ref() == Some(key)
                    || binds.get(key).is_some_and(|command| command != action)
            })
            || actual.difference(&old).any(|key| {
                capture
                    .original_binds
                    .get(key)
                    .and_then(|command| gamecfg::action(command))
                    == Some(action)
            })
        {
            continue;
        }
        freed.extend(old.difference(&actual).cloned());
        binds.retain(|_, command| command != action);
        for key in actual {
            freed.remove(&key);
            binds.insert(key, action.into());
        }
    }
    if binds != gamecfg::editable_binds(&settings.binds) {
        *edit(&mut profile.atalhos) = std::mem::take(&mut binds);
        profile.teclas_livres = freed.into_iter().take(256).collect();
    }
}

fn matches_expected(value: &Value, expected: &str) -> bool {
    typed(value, expected).is_some_and(|expected| {
        expected == *value || equivalent(&expected.to_string(), &value.to_string())
    })
}

fn typed(example: &Value, raw: &str) -> Option<Value> {
    let raw = raw.trim();
    match example {
        Value::Bool(_) => match raw {
            "true" | "1" => Some(Value::Bool(true)),
            "false" | "0" => Some(Value::Bool(false)),
            _ => None,
        },
        Value::Number(number) if number.is_f64() => Some(Value::Number(
            serde_json::Number::from_f64(f64::from(raw.parse::<f32>().ok()?))?,
        )),
        Value::Number(_) => Some(Value::Number(raw.parse::<i64>().ok()?.into())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use csclient_steam::session::Session;
    use tempfile::tempdir;

    use super::*;
    use crate::pro_config::ApplyStore;

    #[test]
    fn captures_values_and_moved_key_while_respecting_app_edits() {
        let dir = tempdir().unwrap();
        let user = dir.path().join("userdata/123/730/local/cfg");
        let game = dir.path().join("CS2/game/csgo/cfg");
        fs::create_dir_all(&user).unwrap();
        fs::create_dir_all(&game).unwrap();
        let vars = user.join("cs2_user_convars_0_slot0.vcfg");
        let binds = user.join("cs2_user_keys_0_slot0.vcfg");
        let video = user.join("cs2_video.txt");
        fs::write(
            &vars,
            "config { convars { sensitivity 1 volume 0.5 cl_crosshairdot 0 } }",
        )
        .unwrap();
        fs::write(&binds, "config { bindings { SPACE +duck } }").unwrap();
        fs::write(&video, "video.cfg { setting.defaultres 1920 }").unwrap();

        let mut store = ApplyStore::open(dir.path()).unwrap();
        store.update(|profiles| {
            let profile = profiles.current().unwrap();
            edit(&mut profile.geral).sensitivity = Some(2.);
            edit(&mut profile.geral).volume = Some(0.75);
            edit(&mut profile.mira).cl_crosshairdot = Some(false);
            edit(&mut profile.atalhos).insert("space".into(), "+jump".into());
            edit(&mut profile.video).defaultres = Some(1280);
        });
        let revision = store.revision();
        let initial = config(store.data(), Some("f8".into())).unwrap();
        let mut session = Session::prepare(dir.path(), user, game, initial, false).unwrap();

        fs::write(
            &vars,
            "config { convars { sensitivity 3 volume 0.25 cl_crosshairdot true } }",
        )
        .unwrap();
        fs::write(
            &binds,
            "config { bindings { SPACE <unbound> F +jump F8 velocs_reload } }",
        )
        .unwrap();
        fs::write(&video, "video.cfg { setting.defaultres 1600 }").unwrap();

        store.update(|profiles| edit(&mut profiles.current().unwrap().geral).volume = Some(1.));
        store.update(|profiles| edit(&mut profiles.current().unwrap().geral).volume = Some(0.75));
        session
            .observe(dir.path(), true, &store.edits_since(revision))
            .unwrap();
        drop(session);
        let session = Session::load(dir.path()).unwrap().unwrap();
        assert!(store.capture(&session.capture()).unwrap());
        let profile = &store.data().perfis[0];
        let captured = Settings::from(profile);
        assert_eq!(captured.mouse.sensitivity, Some(3.));
        assert_eq!(captured.mouse.volume, Some(0.75));
        assert_eq!(captured.crosshair.cl_crosshairdot, Some(true));
        assert_eq!(captured.video.defaultres, Some(1600));
        assert_eq!(captured.binds["f"], "+jump");
        assert_eq!(profile.teclas_livres, ["space"]);
        assert_eq!(ApplyStore::open(dir.path()).unwrap().data(), store.data());
    }
}
