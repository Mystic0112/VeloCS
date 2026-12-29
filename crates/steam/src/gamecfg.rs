use std::{collections::BTreeMap, fmt::Write};

use crate::{
    launch,
    settings::{Binds, Settings, Video},
};

pub const ACTIONS: [(&str, &str, &[&str]); 10] = [
    ("slot7", "Flashbang", &["weapon_flashbang"]),
    ("slot8", "Fumaça", &["weapon_smokegrenade"]),
    ("slot6", "HE", &["weapon_hegrenade"]),
    (
        "slot10",
        "Incendiária",
        &["weapon_molotov", "weapon_incgrenade"],
    ),
    ("slot9", "Isca", &["weapon_decoy"]),
    ("+jump", "Pulo", &[]),
    ("+lookatweapon", "Inspecionar", &[]),
    ("+voicerecord", "Chat de voz", &[]),
    ("sellbackall", "Vender tudo", &[]),
    ("+bombdrop", "Soltar C4", &[]),
];

const EXTRA_KEYS: &[&str] = &[
    "space",
    "tab",
    "enter",
    "backspace",
    "capslock",
    "numlock",
    "shift",
    "ctrl",
    "alt",
    "uparrow",
    "downarrow",
    "leftarrow",
    "rightarrow",
    "ins",
    "del",
    "home",
    "end",
    "pgup",
    "pgdn",
    "minus",
    "equal",
    "backquote",
    "backslash",
    "[",
    "]",
    "semicolon",
    "'",
    ",",
    ".",
    "/",
    "kp_0",
    "kp_1",
    "kp_2",
    "kp_3",
    "kp_4",
    "kp_5",
    "kp_6",
    "kp_7",
    "kp_8",
    "kp_9",
    "kp_del",
    "kp_divide",
    "kp_multiply",
    "kp_minus",
    "kp_plus",
    "kp_enter",
    "mouse2",
    "mouse3",
    "mouse4",
    "mouse5",
    "mwheelup",
    "mwheeldown",
];

pub fn key(raw: &str) -> Option<String> {
    let key = raw.to_ascii_lowercase();
    let key = match key.as_str() {
        "kp_ins" => "kp_0",
        "kp_end" => "kp_1",
        "kp_downarrow" => "kp_2",
        "kp_pgdn" => "kp_3",
        "kp_leftarrow" => "kp_4",
        "kp_rightarrow" => "kp_6",
        "kp_home" => "kp_7",
        "kp_uparrow" => "kp_8",
        "kp_pgup" => "kp_9",
        "kp_decimal" => "kp_del",
        "kp_slash" => "kp_divide",
        "kp_asterisk" => "kp_multiply",
        "-" => "minus",
        "=" => "equal",
        "`" => "backquote",
        ";" => "semicolon",
        "\\" => "backslash",
        _ => &key,
    };
    let letter_or_digit = key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric();
    let function = key
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=12).contains(&n) && key == format!("f{n}"));
    (letter_or_digit || function || EXTRA_KEYS.contains(&key)).then(|| key.to_owned())
}

pub fn action(command: &str) -> Option<&'static str> {
    ACTIONS.iter().find_map(|&(action, _, aliases)| {
        (action.eq_ignore_ascii_case(command)
            || aliases.iter().any(|s| s.eq_ignore_ascii_case(command)))
        .then_some(action)
    })
}

pub fn editable_binds(binds: &Binds) -> Binds {
    let mut result = Binds::new();
    for (raw, command) in binds {
        if let (Some(key), Some(action)) = (key(raw), action(command.trim()))
            && !result.contains_key(&key)
            && result
                .iter()
                .all(|(other, existing)| existing != action || wheel_pair(other, &key))
        {
            result.insert(key, action.into());
        }
    }
    result
}

fn wheel_pair(a: &str, b: &str) -> bool {
    matches!(
        (a, b),
        ("mwheelup", "mwheeldown") | ("mwheeldown", "mwheelup")
    )
}

pub(crate) fn safe_value(value: &str) -> bool {
    !value.contains(['"', ';', '\\', '\u{2028}', '\u{2029}'])
        && !value.chars().any(char::is_control)
}

trait CfgValue {
    fn cfg_value(self) -> Option<String>;
}

impl CfgValue for bool {
    fn cfg_value(self) -> Option<String> {
        Some(u8::from(self).to_string())
    }
}

impl CfgValue for f32 {
    fn cfg_value(self) -> Option<String> {
        self.is_finite().then(|| self.to_string())
    }
}

macro_rules! integers {
    ($($ty:ty),+) => {
        $(impl CfgValue for $ty {
            fn cfg_value(self) -> Option<String> { Some(self.to_string()) }
        })+
    };
}
integers!(u8, i8, u32);

macro_rules! values {
    ($map:ident, $source:expr, $prefix:literal, $($field:ident),+ $(,)?) => {
        $(if let Some(value) = $source.$field.and_then(CfgValue::cfg_value).filter(|v| safe_value(v)) {
            $map.insert(concat!($prefix, stringify!($field)), value);
        })+
    };
}

pub fn generate(settings: &Settings, unbound: &[String], reload: Option<&str>) -> String {
    let mut map = BTreeMap::new();
    values!(
        map,
        settings.crosshair,
        "",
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
        cl_crosshair_dynamic_splitdist,
        cl_crosshair_dynamic_splitalpha_innermod,
        cl_crosshair_dynamic_splitalpha_outermod,
        cl_ironsight_dot_scale,
        cl_ironsight_usecrosshaircolor,
        cl_crosshair_sniper_width
    );
    values!(
        map,
        settings.viewmodel,
        "",
        viewmodel_fov,
        viewmodel_offset_x,
        viewmodel_offset_y,
        viewmodel_offset_z,
        viewmodel_presetpos,
        cl_prefer_lefthanded
    );
    values!(
        map,
        settings.video,
        "",
        fps_max,
        r_fullscreen_gamma,
        r_player_visibility_mode,
        r_show_build_info
    );
    values!(
        map,
        settings.hud,
        "",
        cl_hud_color,
        hud_scaling,
        safezonex,
        safezoney,
        cl_hud_telemetry_frametime_show,
        cl_hud_telemetry_ping_show,
        cl_hud_telemetry_net_misdelivery_show,
        cl_hud_telemetry_net_quality_graph_show,
        cl_hud_telemetry_serverrecvmargin_graph_show
    );
    values!(
        map,
        settings.radar,
        "",
        cl_radar_always_centered,
        cl_radar_rotate,
        cl_radar_square_with_scoreboard,
        cl_hud_radar_scale,
        cl_radar_scale,
        cl_hud_radar_background_alpha,
        cl_hud_radar_blur_background,
        cl_hud_radar_map_additive
    );
    values!(
        map,
        settings.mouse,
        "",
        sensitivity,
        zoom_sensitivity_ratio,
        m_yaw,
        cl_predict_body_shot_fx,
        cl_predict_head_shot_fx,
        cl_predict_kill_ragdolls,
        volume,
        snd_voipvolume,
        snd_musicvolume,
        snd_menumusic_volume,
        snd_roundstart_volume,
        snd_roundend_volume,
        snd_mvp_volume,
        snd_tensecondwarning_volume,
        snd_headphone_eq,
        voice_modenable,
        voice_vox,
        snd_mute_losefocus,
        snd_mute_mvp_music_live_players,
        snd_steamaudio_enable_perspective_correction,
        voice_always_sample_mic,
        snd_spatialize_lerp,
        cl_silencer_mode
    );

    let mut cfg = String::new();
    for (name, value) in map {
        let _ = writeln!(cfg, "{name} \"{value}\"");
    }
    let mut binds = editable_binds(&settings.binds);
    let reload = reload.and_then(key);
    for key in unbound
        .iter()
        .take(256)
        .filter_map(|name| key(name))
        .collect::<std::collections::BTreeSet<_>>()
    {
        if !binds.contains_key(&key) && reload.as_ref() != Some(&key) {
            let _ = writeln!(cfg, "unbind \"{key}\"");
        }
    }
    if let Some(key) = &reload {
        binds.remove(key);
    }
    for (key, command) in binds {
        let _ = writeln!(cfg, "bind \"{key}\" \"{command}\"");
    }
    cfg.push_str("alias velocs_reload \"exec velocs\"\n");
    if let Some(key) = reload {
        let _ = writeln!(cfg, "bind \"{key}\" \"velocs_reload\"");
    }
    cfg
}

pub fn video_keys(video: &Video) -> BTreeMap<&'static str, String> {
    let mut map = BTreeMap::new();
    values!(
        map,
        video,
        "setting.",
        defaultres,
        defaultresheight,
        fullscreen,
        nowindowborder,
        mat_vsync,
        msaa_samples,
        r_low_latency,
        aspectratiomode,
        r_csgo_cmaa_enable,
        videocfg_shadow_quality,
        videocfg_dynamic_shadows,
        videocfg_texture_detail,
        r_texturefilteringquality,
        shaderquality,
        videocfg_particle_detail,
        videocfg_ao_detail,
        videocfg_hdr_detail,
        videocfg_fsr_detail
    );
    map
}

pub fn launch_args(settings: &Settings) -> Vec<String> {
    settings
        .mouse
        .launch_options
        .as_deref()
        .map_or_else(Vec::new, launch::launch_option_args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings;
    use std::fs;

    #[test]
    fn reads_and_generates_all_editable_game_fields() {
        let convars = [
            ("r_fullscreen_gamma", "0.5"),
            ("r_player_visibility_mode", "1"),
            ("r_show_build_info", "1"),
            ("cl_hud_telemetry_net_misdelivery_show", "1"),
            ("cl_hud_telemetry_net_quality_graph_show", "1"),
            ("cl_hud_telemetry_serverrecvmargin_graph_show", "1"),
            ("cl_hud_radar_blur_background", "1"),
            ("cl_hud_radar_map_additive", "1"),
            ("cl_predict_body_shot_fx", "1"),
            ("cl_predict_head_shot_fx", "1"),
            ("cl_predict_kill_ragdolls", "1"),
            ("volume", "0.5"),
            ("snd_voipvolume", "0.5"),
            ("snd_musicvolume", "0.5"),
            ("snd_menumusic_volume", "0.5"),
            ("snd_roundstart_volume", "0.5"),
            ("snd_roundend_volume", "0.5"),
            ("snd_mvp_volume", "0.5"),
            ("snd_tensecondwarning_volume", "0.5"),
            ("snd_headphone_eq", "1"),
            ("voice_modenable", "1"),
            ("voice_vox", "1"),
            ("snd_mute_losefocus", "1"),
            ("snd_mute_mvp_music_live_players", "1"),
            ("snd_steamaudio_enable_perspective_correction", "1"),
            ("voice_always_sample_mic", "1"),
            ("snd_spatialize_lerp", "0.5"),
            ("cl_silencer_mode", "1"),
            ("fps_max", "240"),
            ("viewmodel_fov", "65"),
            ("viewmodel_offset_x", "2"),
            ("viewmodel_offset_y", "0"),
            ("viewmodel_offset_z", "-1"),
            ("viewmodel_presetpos", "3"),
            ("cl_prefer_lefthanded", "1"),
            ("sensitivity", "1.25"),
            ("zoom_sensitivity_ratio", "0.9"),
            ("cl_hud_color", "1"),
            ("hud_scaling", "1"),
            ("safezonex", "1"),
            ("safezoney", "1"),
            ("cl_hud_telemetry_frametime_show", "1"),
            ("cl_hud_telemetry_ping_show", "1"),
            ("cl_radar_always_centered", "1"),
            ("cl_radar_rotate", "1"),
            ("cl_radar_square_with_scoreboard", "1"),
            ("cl_hud_radar_scale", "1"),
            ("cl_radar_scale", "1"),
            ("cl_hud_radar_background_alpha", "1"),
        ];
        let video = [
            ("setting.aspectratiomode", "1"),
            ("setting.r_csgo_cmaa_enable", "1"),
            ("setting.videocfg_shadow_quality", "1"),
            ("setting.videocfg_dynamic_shadows", "1"),
            ("setting.videocfg_texture_detail", "1"),
            ("setting.r_texturefilteringquality", "1"),
            ("setting.shaderquality", "1"),
            ("setting.videocfg_particle_detail", "1"),
            ("setting.videocfg_ao_detail", "1"),
            ("setting.videocfg_hdr_detail", "-1"),
            ("setting.videocfg_fsr_detail", "1"),
            ("setting.defaultres", "1920"),
            ("setting.defaultresheight", "1080"),
            ("setting.fullscreen", "1"),
            ("setting.nowindowborder", "0"),
            ("setting.mat_vsync", "1"),
            ("setting.msaa_samples", "4"),
            ("setting.r_low_latency", "2"),
        ];
        let read_only = [
            ("setting.coop_fullscreen", "1"),
            ("fullscreen_min_on_focus_loss", "1"),
            ("refreshrate_numerator", "144000"),
            ("refreshrate_denominator", "1000"),
            ("monitor_index", "2"),
        ];
        let dir = tempfile::tempdir().unwrap();
        let vdf = |entries: &[(&str, &str)]| -> String {
            entries
                .iter()
                .map(|(key, value)| format!("{key} \"{value}\"\n"))
                .collect()
        };
        let mut source = vdf(&convars);
        source.push_str("volume$2 0.1 volume$10 0.5\n");
        fs::write(
            dir.path().join("cs2_machine_convars.vcfg"),
            "config { convars { volume$9 0.2 snd_voipvolume$20 0.5 } }",
        )
        .unwrap();
        fs::write(
            dir.path().join("cs2_user_convars_0_slot0.vcfg"),
            format!("config {{ convars {{ {source} }} }}"),
        )
        .unwrap();
        fs::write(
            dir.path().join("cs2_video.txt"),
            format!("video.cfg {{ {} {} }}", vdf(&video), vdf(&read_only)),
        )
        .unwrap();
        let data = settings::read(dir.path()).unwrap();
        let output = generate(&data, &[], None);
        for (name, value) in convars {
            assert!(
                output
                    .lines()
                    .any(|line| line == format!("{name} \"{value}\"")),
                "{name}: {output}"
            );
        }
        let written = video_keys(&data.video);
        for (name, value) in video {
            assert_eq!(written.get(name).map(String::as_str), Some(value), "{name}");
        }
        assert_eq!(written.len(), video.len());
        assert_eq!(data.video.coop_fullscreen, Some(true));
        assert_eq!(data.video.fullscreen_min_on_focus_loss, Some(true));
        assert_eq!(data.video.refreshrate_numerator, Some(144000));
        assert_eq!(data.video.refreshrate_denominator, Some(1000));
        assert_eq!(data.video.monitor_index, Some(2));
    }

    #[test]
    fn reads_all_shortcut_actions_and_writes_canonical_commands() {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = String::from("config { bindings {");
        for (index, (command, _, aliases)) in ACTIONS.iter().enumerate() {
            let imported = aliases.last().unwrap_or(command);
            let _ = writeln!(fixture, " \"{index}\" \"{imported}\"");
            for alias in *aliases {
                assert_eq!(action(alias), Some(*command));
            }
        }
        fixture.push_str("} }");
        fs::write(dir.path().join("cs2_user_keys_0_slot0.vcfg"), fixture).unwrap();
        let data = settings::read(dir.path()).unwrap();
        let cfg = generate(&data, &[], None);
        for (index, (command, _, _)) in ACTIONS.iter().enumerate() {
            assert!(
                cfg.lines()
                    .any(|line| line == format!("bind \"{index}\" \"{command}\""))
            );
        }
    }

    #[test]
    fn only_emits_safe_keys_and_known_commands_in_stable_order() {
        let mut s = Settings::default();
        s.crosshair.cl_crosshair_gap = Some(f32::NAN);
        s.video.fps_max = Some(240.);
        s.binds.extend([
            ("\";quit".into(), "+jump".into()),
            ("e".into(), "slot7; quit".into()),
            ("r".into(), "+jump\nquit".into()),
            ("v".into(), "weapon_smokegrenade".into()),
            ("f".into(), "slot7".into()),
            ("space".into(), "+jump".into()),
        ]);
        let unbound = ["x", "v", "f10", "a;quit", "a\r", "mouse1"].map(String::from);
        assert_eq!(
            generate(&s, &unbound, Some("F10")),
            concat!(
                "fps_max \"240\"\n",
                "unbind \"x\"\n",
                "bind \"f\" \"slot7\"\n",
                "bind \"space\" \"+jump\"\n",
                "bind \"v\" \"slot8\"\n",
                "alias velocs_reload \"exec velocs\"\n",
                "bind \"f10\" \"velocs_reload\"\n",
            )
        );
        assert!(!generate(&s, &[], Some("\";quit")).contains("quit"));
        for value in ["a;b", "a\nb", "a\rb", "a\"b", "a\u{7f}b", "a\\b"] {
            assert!(!safe_value(value));
        }
        s.mouse.launch_options = Some("-novid   -w 1280".into());
        assert_eq!(launch_args(&s), ["-novid", "-w", "1280"]);
    }
}
