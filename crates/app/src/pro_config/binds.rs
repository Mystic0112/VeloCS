use super::domain::{Profile, edit};
use crate::ui::BindItem;
use csclient_steam::{gamecfg, settings::Binds};

const WHEEL: [&str; 2] = ["mwheelup", "mwheeldown"];

pub fn key_name(text: &str) -> String {
    use slint::platform::Key;
    for (special, name) in [
        (Key::Space, "space"),
        (Key::Return, "enter"),
        (Key::Tab, "tab"),
        (Key::Backspace, "backspace"),
        (Key::LeftArrow, "leftarrow"),
        (Key::RightArrow, "rightarrow"),
        (Key::UpArrow, "uparrow"),
        (Key::DownArrow, "downarrow"),
        (Key::Insert, "ins"),
        (Key::Delete, "del"),
        (Key::Home, "home"),
        (Key::End, "end"),
        (Key::PageUp, "pgup"),
        (Key::PageDown, "pgdn"),
        (Key::Shift, "shift"),
        (Key::Control, "ctrl"),
        (Key::Alt, "alt"),
        (Key::CapsLock, "capslock"),
        (Key::F1, "f1"),
        (Key::F2, "f2"),
        (Key::F3, "f3"),
        (Key::F4, "f4"),
        (Key::F5, "f5"),
        (Key::F6, "f6"),
        (Key::F7, "f7"),
        (Key::F8, "f8"),
        (Key::F9, "f9"),
        (Key::F10, "f10"),
        (Key::F11, "f11"),
        (Key::F12, "f12"),
    ] {
        if text.starts_with(char::from(special)) && text.len() == char::from(special).len_utf8() {
            return name.into();
        }
    }
    if text.eq_ignore_ascii_case("scroll") {
        return "scroll".into();
    }
    gamecfg::key(text).unwrap_or_default()
}

pub fn key_label(key: &str) -> String {
    match key {
        "scroll" => "Scroll".into(),
        "mwheelup" => "Scroll ↑".into(),
        "mwheeldown" => "Scroll ↓".into(),
        "kp_enter" => "Num Enter".into(),
        "kp_del" => "Num .".into(),
        "kp_divide" => "Num /".into(),
        "kp_multiply" => "Num *".into(),
        "kp_minus" => "Num -".into(),
        "kp_plus" => "Num +".into(),
        "space" => "Espaço".into(),
        "leftarrow" => "←".into(),
        "rightarrow" => "→".into(),
        "uparrow" => "↑".into(),
        "downarrow" => "↓".into(),
        "backquote" => "`".into(),
        "semicolon" => ";".into(),
        "minus" => "-".into(),
        "equal" => "=".into(),
        _ if key.starts_with("kp_") => format!("Num {}", &key[3..]),
        _ if key.starts_with("mouse") => format!("M{}", &key[5..]),
        _ => key.to_ascii_uppercase(),
    }
}

pub fn rows(p: &Profile) -> impl Iterator<Item = BindItem> + use<> {
    let binds = normalized(p);
    gamecfg::ACTIONS.into_iter().map(move |(action, label, _)| {
        let mut keys = binds
            .iter()
            .filter(|(_, command)| *command == action)
            .map(|(key, _)| key.as_str());
        let key = match (keys.next(), keys.next()) {
            (Some(_), Some(_)) => "scroll",
            (Some(key), _) => key,
            _ => "",
        };
        BindItem {
            action: action.into(),
            label: label.into(),
            key: key.into(),
            key_label: key_label(key).into(),
        }
    })
}

fn normalized(p: &Profile) -> Binds {
    p.atalhos
        .as_ref()
        .map(|c| gamecfg::editable_binds(&c.valores))
        .unwrap_or_default()
}

pub fn change(p: &mut Profile, action: &str, key: Option<&str>) {
    let Some(action) = gamecfg::action(action) else {
        return;
    };
    let requested: Vec<String> = match key {
        Some("scroll") => WHEEL.map(str::to_owned).into(),
        Some(key) => match gamecfg::key(key) {
            Some(key) => vec![key],
            None => return,
        },
        None => Vec::new(),
    };
    let before = normalized(p);
    let old_keys: Vec<_> = before
        .iter()
        .filter(|(key, command)| *command == action && !requested.contains(key))
        .map(|(key, _)| key.clone())
        .collect();
    let mut after = before.clone();
    after.retain(|_, command| command != action);

    let mut displaced = Vec::new();
    for key in &requested {
        if let Some(command) = after.insert(key.clone(), action.to_owned())
            && !displaced.contains(&command)
        {
            displaced.push(command);
        }
    }
    if let [other] = displaced.as_slice()
        && !old_keys.is_empty()
    {
        after.retain(|_, command| command != other);
        for key in &old_keys {
            after.insert(key.clone(), other.clone());
        }
    } else {
        for (key, other) in old_keys.into_iter().zip(displaced) {
            after.retain(|_, command| *command != other);
            after.insert(key, other);
        }
    }
    if before == after {
        return;
    }
    let mut freed: std::collections::BTreeSet<_> = p
        .teclas_livres
        .iter()
        .filter_map(|key| gamecfg::key(key))
        .collect();
    freed.extend(before.into_keys().filter(|key| !after.contains_key(key)));
    freed.retain(|key| !after.contains_key(key));
    p.teclas_livres = freed.into_iter().take(256).collect();
    *edit(&mut p.atalhos) = after;
}
