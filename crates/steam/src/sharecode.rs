//! Importação de convars de mira do console.

use std::collections::BTreeMap;

use crate::{
    gamecfg::safe_value,
    settings::{Crosshair, read_crosshair},
};

pub fn import(text: &str) -> Option<Crosshair> {
    let mut values = BTreeMap::new();
    for command in text.split([';', '\n', '\r']).map(str::trim) {
        let Some((name, value)) = command.split_once(char::is_whitespace) else {
            continue;
        };
        let name = match name.to_ascii_lowercase().as_str() {
            "cl_crosshairsize" => "cl_crosshair_length".to_owned(),
            "cl_crosshairgap" => "cl_crosshair_gap".to_owned(),
            "cl_crosshairthickness" => "cl_crosshair_thickness".to_owned(),
            "cl_crosshairalpha" => "cl_crosshaircolor_a".to_owned(),
            _ => name.to_ascii_lowercase(),
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        if safe_value(value) {
            values.insert(name, value);
        }
    }
    let crosshair = read_crosshair(|name| values.get(name).copied());
    (crosshair != Crosshair::default()).then_some(crosshair)
}

pub fn merge(current: &mut Crosshair, patch: Crosshair) {
    macro_rules! merge_fields {
        ($($field:ident),+ $(,)?) => {
            $(current.$field = patch.$field.or(current.$field);)+
        };
    }
    merge_fields!(
        cl_crosshairstyle,
        cl_crosshair_length,
        cl_crosshair_gap,
        cl_crosshair_thickness,
        cl_crosshair_screen_height,
        cl_crosshair_drawoutline,
        cl_crosshaircolor_r,
        cl_crosshaircolor_g,
        cl_crosshaircolor_b,
        cl_crosshaircolor_a,
        cl_crosshairoutline_r,
        cl_crosshairoutline_g,
        cl_crosshairoutline_b,
        cl_crosshairoutline_a,
        cl_crosshairdot,
        cl_crosshair_t,
        cl_crosshair_recoil,
        cl_crosshair_dynamic_spread_limit,
        cl_crosshair_dynamic_maxdist_splitratio,
        cl_crosshair_sniper_width,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_cfg_round_trips_all_supported_crosshair_values() {
        let aim = Crosshair {
            cl_crosshairstyle: Some(9),
            cl_crosshair_length: Some(4.5),
            cl_crosshair_gap: Some(-1.5),
            cl_crosshair_thickness: Some(2.),
            cl_crosshair_screen_height: Some(1080.),
            cl_crosshair_drawoutline: Some(2),
            cl_crosshaircolor_r: Some(10),
            cl_crosshaircolor_g: Some(100),
            cl_crosshaircolor_b: Some(200),
            cl_crosshaircolor_a: Some(250),
            cl_crosshairoutline_r: Some(20),
            cl_crosshairoutline_g: Some(120),
            cl_crosshairoutline_b: Some(220),
            cl_crosshairoutline_a: Some(240),
            cl_crosshairdot: Some(true),
            cl_crosshair_t: Some(false),
            cl_crosshair_recoil: Some(true),
            cl_crosshair_dynamic_spread_limit: Some(8.),
            cl_crosshair_dynamic_maxdist_splitratio: Some(0.35),
            cl_crosshair_sniper_width: Some(4.),
        };
        let settings = crate::settings::Settings {
            crosshair: aim.clone(),
            ..Default::default()
        };
        let cfg = crate::gamecfg::generate(&settings, &[], None);
        assert_eq!(import(&cfg), Some(aim.clone()));

        let mut current = aim;
        merge(&mut current, import("cl_crosshairdot 0").unwrap());
        assert_eq!(current.cl_crosshairdot, Some(false));
        assert_eq!(current.cl_crosshaircolor_g, Some(100));
    }

    #[test]
    fn reads_only_known_crosshair_commands_and_converts_legacy_names() {
        let aim = import("bind x kill; cl_crosshairsize \"3.5\"\ncl_crosshairgap -2; cl_crosshairdot 1; cl_crosshairalpha 210; cl_crosshaircolor_r \"255;quit\"").unwrap();
        assert_eq!(aim.cl_crosshair_length, Some(3.5));
        assert_eq!(aim.cl_crosshair_gap, Some(-2.));
        assert_eq!(aim.cl_crosshairdot, Some(true));
        assert_eq!(aim.cl_crosshaircolor_a, Some(210));
        assert_eq!(aim.cl_crosshaircolor_r, None);
        assert_eq!(
            import("cl_crosshair_length NaN; cl_crosshair_unknown 1"),
            None
        );
    }
}
