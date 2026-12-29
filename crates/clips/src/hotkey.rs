#[derive(Clone, PartialEq, Eq)]
pub struct Hotkey {
    pub label: String,
    pub modifiers: u32,
    pub key: u32,
}

pub fn parse(input: &str) -> Option<Hotkey> {
    let (mods, key) = input.rsplit_once('+')?;
    let mut modifiers = 0;
    for modifier in mods.split('+') {
        let bit = match modifier.trim().to_ascii_lowercase().as_str() {
            "alt" => 1,
            "ctrl" => 2,
            "shift" => 4,
            "win" => 8,
            _ => return None,
        };
        if modifiers & bit != 0 {
            return None;
        }
        modifiers |= bit;
    }
    let key = key.trim().to_ascii_uppercase();
    let code = match key.as_bytes() {
        [byte] if byte.is_ascii_alphanumeric() => u32::from(*byte),
        _ => {
            let number: u32 = key.strip_prefix('F')?.parse().ok()?;
            if !(1..=24).contains(&number) || key != format!("F{number}") {
                return None;
            }
            0x6F + number
        }
    };
    let mut label = String::new();
    for (bit, name) in [(2, "Ctrl+"), (1, "Alt+"), (4, "Shift+"), (8, "Win+")] {
        if modifiers & bit != 0 {
            label.push_str(name);
        }
    }
    label.push_str(&key);
    Some(Hotkey {
        label,
        modifiers,
        key: code,
    })
}
