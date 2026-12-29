//! Leitura da configuração local do CS2. O jogo omite valores padrão.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{fsio, vdf};

const USER: &str = "cs2_user_convars_0_slot0.vcfg";
const MACHINE: &str = "cs2_machine_convars.vcfg";
const KEYS: &str = "cs2_user_keys_0_slot0.vcfg";
const VIDEO: &str = "cs2_video.txt";

pub const CROSSHAIR_STYLES: [&str; 10] = [
    "Cruz dinâmica",
    "Círculo dinâmico",
    "Cruz dinâmica (legada)",
    "Círculo estático",
    "Cruz estática",
    "Cruz estática (resposta ao tiro)",
    "Só o ponto",
    "Quad dinâmico",
    "Quadrado estático",
    "Quad estático",
];

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("nenhum arquivo de configuração do CS2 em {path}")]
    Missing { path: PathBuf },
    #[error("falha de E/S em {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("{path}: {source}")]
    Vdf {
        path: PathBuf,
        source: vdf::VdfError,
    },
    #[error("{path}: bloco ausente ou inválido ({block})")]
    InvalidBlock { path: PathBuf, block: &'static str },
}

pub type Binds = BTreeMap<String, String>;

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Settings {
    pub crosshair: Crosshair,
    pub viewmodel: Viewmodel,
    pub video: Video,
    pub hud: Hud,
    pub radar: Radar,
    pub mouse: Mouse,
    pub binds: Binds,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Crosshair {
    pub cl_crosshairstyle: Option<u8>,
    pub cl_crosshair_length: Option<f32>,
    pub cl_crosshair_gap: Option<f32>,
    pub cl_crosshair_thickness: Option<f32>,
    pub cl_crosshair_screen_height: Option<f32>,
    pub cl_crosshair_drawoutline: Option<u8>,
    pub cl_crosshaircolor_r: Option<u8>,
    pub cl_crosshaircolor_g: Option<u8>,
    pub cl_crosshaircolor_b: Option<u8>,
    pub cl_crosshaircolor_a: Option<u8>,
    pub cl_crosshairoutline_r: Option<u8>,
    pub cl_crosshairoutline_g: Option<u8>,
    pub cl_crosshairoutline_b: Option<u8>,
    pub cl_crosshairoutline_a: Option<u8>,
    pub cl_crosshairdot: Option<bool>,
    pub cl_crosshair_t: Option<bool>,
    pub cl_crosshair_recoil: Option<bool>,
    pub cl_crosshair_dynamic_spread_limit: Option<f32>,
    pub cl_crosshair_dynamic_splitdist: Option<f32>,
    pub cl_crosshair_dynamic_splitalpha_innermod: Option<f32>,
    pub cl_crosshair_dynamic_splitalpha_outermod: Option<f32>,
    pub cl_ironsight_dot_scale: Option<f32>,
    pub cl_ironsight_usecrosshaircolor: Option<bool>,
    #[serde(default)]
    pub cl_crosshair_dynamic_maxdist_splitratio: Option<f32>,
    #[serde(default)]
    pub cl_crosshair_sniper_width: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Viewmodel {
    pub viewmodel_fov: Option<f32>,
    pub viewmodel_offset_x: Option<f32>,
    pub viewmodel_offset_y: Option<f32>,
    pub viewmodel_offset_z: Option<f32>,
    pub viewmodel_presetpos: Option<u8>,
    pub cl_prefer_lefthanded: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Video {
    pub defaultres: Option<u32>,
    pub defaultresheight: Option<u32>,
    pub refresh: Option<f32>,
    pub fullscreen: Option<bool>,
    pub nowindowborder: Option<bool>,
    pub mat_vsync: Option<bool>,
    pub msaa_samples: Option<u8>,
    pub r_low_latency: Option<u8>,
    pub fps_max: Option<f32>,
    pub aspectratiomode: Option<u8>,
    pub r_csgo_cmaa_enable: Option<bool>,
    pub videocfg_shadow_quality: Option<u8>,
    pub videocfg_dynamic_shadows: Option<bool>,
    pub videocfg_texture_detail: Option<u8>,
    pub r_texturefilteringquality: Option<u8>,
    pub shaderquality: Option<u8>,
    pub videocfg_particle_detail: Option<u8>,
    pub videocfg_ao_detail: Option<u8>,
    pub videocfg_hdr_detail: Option<i8>,
    pub videocfg_fsr_detail: Option<u8>,
    pub coop_fullscreen: Option<bool>,
    pub fullscreen_min_on_focus_loss: Option<bool>,
    pub refreshrate_numerator: Option<u32>,
    pub refreshrate_denominator: Option<u32>,
    pub monitor_index: Option<u32>,
    pub r_fullscreen_gamma: Option<f32>,
    pub r_player_visibility_mode: Option<bool>,
    pub r_show_build_info: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hud {
    pub cl_hud_color: Option<u8>,
    pub hud_scaling: Option<f32>,
    pub safezonex: Option<f32>,
    pub safezoney: Option<f32>,
    pub cl_hud_telemetry_frametime_show: Option<u8>,
    pub cl_hud_telemetry_ping_show: Option<u8>,
    pub cl_hud_telemetry_net_misdelivery_show: Option<u8>,
    pub cl_hud_telemetry_net_quality_graph_show: Option<u8>,
    pub cl_hud_telemetry_serverrecvmargin_graph_show: Option<u8>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Radar {
    pub cl_radar_always_centered: Option<bool>,
    pub cl_radar_rotate: Option<bool>,
    pub cl_radar_square_with_scoreboard: Option<bool>,
    pub cl_hud_radar_scale: Option<f32>,
    pub cl_radar_scale: Option<f32>,
    pub cl_hud_radar_background_alpha: Option<f32>,
    pub cl_hud_radar_blur_background: Option<bool>,
    pub cl_hud_radar_map_additive: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Mouse {
    pub sensitivity: Option<f32>,
    pub zoom_sensitivity_ratio: Option<f32>,
    pub m_yaw: Option<f32>,
    pub cl_predict_body_shot_fx: Option<bool>,
    pub cl_predict_head_shot_fx: Option<bool>,
    pub cl_predict_kill_ragdolls: Option<bool>,
    pub volume: Option<f32>,
    pub snd_voipvolume: Option<f32>,
    pub snd_musicvolume: Option<f32>,
    pub snd_menumusic_volume: Option<f32>,
    pub snd_roundstart_volume: Option<f32>,
    pub snd_roundend_volume: Option<f32>,
    pub snd_mvp_volume: Option<f32>,
    pub snd_tensecondwarning_volume: Option<f32>,
    pub snd_headphone_eq: Option<u8>,
    pub voice_modenable: Option<bool>,
    pub voice_vox: Option<bool>,
    pub snd_mute_losefocus: Option<bool>,
    pub snd_mute_mvp_music_live_players: Option<bool>,
    pub snd_steamaudio_enable_perspective_correction: Option<bool>,
    pub voice_always_sample_mic: Option<bool>,
    pub snd_spatialize_lerp: Option<f32>,
    pub cl_silencer_mode: Option<u8>,
    pub launch_options: Option<String>,
}

fn read_block(
    path: PathBuf,
    keys: &[&'static str],
) -> Result<Option<Vec<vdf::Entry>>, SettingsError> {
    let Some(bytes) = fsio::read_optional(&path).map_err(|source| SettingsError::Io {
        path: path.clone(),
        source,
    })?
    else {
        return Ok(None);
    };
    let doc = vdf::parse_bytes(&bytes).map_err(|source| SettingsError::Vdf {
        path: path.clone(),
        source,
    })?;
    let entries =
        doc.get_path(keys)
            .and_then(vdf::Value::as_block)
            .ok_or(SettingsError::InvalidBlock {
                path,
                block: keys.last().copied().unwrap_or_default(),
            })?;
    Ok(Some(entries.to_vec()))
}

fn versioned_convar<'a>(entries: &'a [vdf::Entry], key: &str) -> Option<(Option<u64>, &'a str)> {
    entries
        .iter()
        .filter_map(|entry| {
            let version = match entry.key.rsplit_once('$') {
                Some((name, n))
                    if name.eq_ignore_ascii_case(key) && n.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    Some(n.parse::<u64>().ok()?)
                }
                None if entry.key.eq_ignore_ascii_case(key) => None,
                _ => return None,
            };
            Some((version, entry.value.as_str()?))
        })
        .max_by_key(|(version, _)| *version)
}

fn integer<T: std::str::FromStr>(raw: Option<&str>) -> Option<T> {
    raw?.trim().parse().ok()
}

fn number(raw: Option<&str>) -> Option<f32> {
    raw?.trim().parse().ok().filter(|v: &f32| v.is_finite())
}

fn flag(raw: Option<&str>) -> Option<bool> {
    match raw?.trim() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn outline(raw: Option<&str>) -> Option<u8> {
    match raw?.trim() {
        "2" => Some(2),
        _ => flag(raw).map(u8::from),
    }
}

fn bindings(entries: Vec<vdf::Entry>) -> Binds {
    let mut result = Binds::new();
    for entry in entries {
        if let vdf::Value::Str(command) = entry.value {
            if command == "<unbound>" || command.trim().is_empty() {
                result.remove(&entry.key);
            } else {
                result.insert(entry.key, command);
            }
        }
    }
    result
}

pub(crate) fn read_crosshair<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Crosshair {
    Crosshair {
        cl_crosshairstyle: integer(get("cl_crosshairstyle")).filter(|style| *style <= 9),
        cl_crosshair_length: number(get("cl_crosshair_length")),
        cl_crosshair_gap: number(get("cl_crosshair_gap")),
        cl_crosshair_thickness: number(get("cl_crosshair_thickness")),
        cl_crosshair_screen_height: number(get("cl_crosshair_screen_height")),
        cl_crosshair_drawoutline: outline(get("cl_crosshair_drawoutline")),
        cl_crosshaircolor_r: integer(get("cl_crosshaircolor_r")),
        cl_crosshaircolor_g: integer(get("cl_crosshaircolor_g")),
        cl_crosshaircolor_b: integer(get("cl_crosshaircolor_b")),
        cl_crosshaircolor_a: integer(get("cl_crosshaircolor_a")),
        cl_crosshairoutline_r: integer(get("cl_crosshairoutline_r")),
        cl_crosshairoutline_g: integer(get("cl_crosshairoutline_g")),
        cl_crosshairoutline_b: integer(get("cl_crosshairoutline_b")),
        cl_crosshairoutline_a: integer(get("cl_crosshairoutline_a")),
        cl_crosshairdot: flag(get("cl_crosshairdot")),
        cl_crosshair_t: flag(get("cl_crosshair_t")),
        cl_crosshair_recoil: flag(get("cl_crosshair_recoil")),
        cl_crosshair_dynamic_spread_limit: number(get("cl_crosshair_dynamic_spread_limit")),
        cl_crosshair_dynamic_splitdist: number(get("cl_crosshair_dynamic_splitdist")),
        cl_crosshair_dynamic_splitalpha_innermod: number(get(
            "cl_crosshair_dynamic_splitalpha_innermod",
        )),
        cl_crosshair_dynamic_splitalpha_outermod: number(get(
            "cl_crosshair_dynamic_splitalpha_outermod",
        )),
        cl_ironsight_dot_scale: number(get("cl_ironsight_dot_scale")),
        cl_ironsight_usecrosshaircolor: flag(get("cl_ironsight_usecrosshaircolor")),
        cl_crosshair_dynamic_maxdist_splitratio: number(get(
            "cl_crosshair_dynamic_maxdist_splitratio",
        )),
        cl_crosshair_sniper_width: number(get("cl_crosshair_sniper_width")),
    }
}

pub fn read(cfg_dir: &Path) -> Result<Settings, SettingsError> {
    let user = read_block(cfg_dir.join(USER), &["config", "convars"])?;
    let machine = read_block(cfg_dir.join(MACHINE), &["config", "convars"])?;
    let keys = read_block(cfg_dir.join(KEYS), &["config", "bindings"])?;
    let video = read_block(cfg_dir.join(VIDEO), &["video.cfg"])?;
    if user.is_none() && machine.is_none() && keys.is_none() && video.is_none() {
        return Err(SettingsError::Missing {
            path: cfg_dir.to_owned(),
        });
    }
    let user = user.as_deref().unwrap_or_default();
    let machine = machine.as_deref().unwrap_or_default();
    let get = |key: &str| {
        versioned_convar(user, key)
            .or_else(|| versioned_convar(machine, key))
            .map(|(_, value)| value)
    };
    let audio = |key: &str| {
        [machine, user]
            .into_iter()
            .filter_map(|entries| versioned_convar(entries, key))
            .max_by_key(|(version, _)| *version)
            .map(|(_, value)| value)
    };
    let setting = |key: &str| {
        vdf::find(video.as_deref().unwrap_or_default(), key).and_then(|entry| entry.value.as_str())
    };
    let numerator = number(
        setting("setting.refreshrate_numerator").or_else(|| setting("refreshrate_numerator")),
    );
    let denominator = number(
        setting("setting.refreshrate_denominator").or_else(|| setting("refreshrate_denominator")),
    );
    let refresh = numerator
        .zip(denominator)
        .filter(|(_, d)| *d > 0.0)
        .map(|(n, d)| n / d)
        .filter(|hz| hz.is_finite());

    Ok(Settings {
        crosshair: read_crosshair(get),
        viewmodel: Viewmodel {
            viewmodel_fov: number(get("viewmodel_fov")),
            viewmodel_offset_x: number(get("viewmodel_offset_x")),
            viewmodel_offset_y: number(get("viewmodel_offset_y")),
            viewmodel_offset_z: number(get("viewmodel_offset_z")),
            viewmodel_presetpos: integer(get("viewmodel_presetpos")),
            cl_prefer_lefthanded: flag(get("cl_prefer_lefthanded")),
        },
        video: Video {
            defaultres: integer(setting("setting.defaultres")),
            defaultresheight: integer(setting("setting.defaultresheight")),
            refresh,
            fullscreen: flag(setting("setting.fullscreen")),
            nowindowborder: flag(setting("setting.nowindowborder")),
            mat_vsync: flag(setting("setting.mat_vsync")),
            msaa_samples: integer(setting("setting.msaa_samples")),
            r_low_latency: integer(setting("setting.r_low_latency")).filter(|mode| *mode <= 2),
            fps_max: number(get("fps_max")),
            aspectratiomode: integer(
                setting("setting.aspectratiomode").or_else(|| setting("aspectratiomode")),
            ),
            r_csgo_cmaa_enable: flag(
                setting("setting.r_csgo_cmaa_enable").or_else(|| setting("r_csgo_cmaa_enable")),
            ),
            videocfg_shadow_quality: integer(
                setting("setting.videocfg_shadow_quality")
                    .or_else(|| setting("videocfg_shadow_quality")),
            ),
            videocfg_dynamic_shadows: flag(
                setting("setting.videocfg_dynamic_shadows")
                    .or_else(|| setting("videocfg_dynamic_shadows")),
            ),
            videocfg_texture_detail: integer(
                setting("setting.videocfg_texture_detail")
                    .or_else(|| setting("videocfg_texture_detail")),
            ),
            r_texturefilteringquality: integer(
                setting("setting.r_texturefilteringquality")
                    .or_else(|| setting("r_texturefilteringquality")),
            ),
            shaderquality: integer(
                setting("setting.shaderquality").or_else(|| setting("shaderquality")),
            ),
            videocfg_particle_detail: integer(
                setting("setting.videocfg_particle_detail")
                    .or_else(|| setting("videocfg_particle_detail")),
            ),
            videocfg_ao_detail: integer(
                setting("setting.videocfg_ao_detail").or_else(|| setting("videocfg_ao_detail")),
            ),
            videocfg_hdr_detail: integer(
                setting("setting.videocfg_hdr_detail").or_else(|| setting("videocfg_hdr_detail")),
            ),
            videocfg_fsr_detail: integer(
                setting("setting.videocfg_fsr_detail").or_else(|| setting("videocfg_fsr_detail")),
            ),
            coop_fullscreen: flag(
                setting("setting.coop_fullscreen").or_else(|| setting("coop_fullscreen")),
            ),
            fullscreen_min_on_focus_loss: flag(
                setting("setting.fullscreen_min_on_focus_loss")
                    .or_else(|| setting("fullscreen_min_on_focus_loss")),
            ),
            refreshrate_numerator: integer(
                setting("setting.refreshrate_numerator")
                    .or_else(|| setting("refreshrate_numerator")),
            ),
            refreshrate_denominator: integer(
                setting("setting.refreshrate_denominator")
                    .or_else(|| setting("refreshrate_denominator")),
            ),
            monitor_index: integer(
                setting("setting.monitor_index").or_else(|| setting("monitor_index")),
            ),
            r_fullscreen_gamma: number(get("r_fullscreen_gamma")),
            r_player_visibility_mode: flag(
                get("r_player_visibility_mode")
                    .or_else(|| setting("setting.r_player_visibility_mode")),
            ),
            r_show_build_info: flag(get("r_show_build_info")),
        },
        hud: Hud {
            cl_hud_color: integer(get("cl_hud_color")),
            hud_scaling: number(get("hud_scaling")),
            safezonex: number(get("safezonex")),
            safezoney: number(get("safezoney")),
            cl_hud_telemetry_frametime_show: integer(get("cl_hud_telemetry_frametime_show")),
            cl_hud_telemetry_ping_show: integer(get("cl_hud_telemetry_ping_show")),
            cl_hud_telemetry_net_misdelivery_show: integer(get(
                "cl_hud_telemetry_net_misdelivery_show",
            )),
            cl_hud_telemetry_net_quality_graph_show: integer(get(
                "cl_hud_telemetry_net_quality_graph_show",
            )),
            cl_hud_telemetry_serverrecvmargin_graph_show: integer(get(
                "cl_hud_telemetry_serverrecvmargin_graph_show",
            )),
        },
        radar: Radar {
            cl_radar_always_centered: flag(get("cl_radar_always_centered")),
            cl_radar_rotate: flag(get("cl_radar_rotate")),
            cl_radar_square_with_scoreboard: flag(get("cl_radar_square_with_scoreboard")),
            cl_hud_radar_scale: number(get("cl_hud_radar_scale")),
            cl_radar_scale: number(get("cl_radar_scale")),
            cl_hud_radar_background_alpha: number(get("cl_hud_radar_background_alpha")),
            cl_hud_radar_blur_background: flag(get("cl_hud_radar_blur_background")),
            cl_hud_radar_map_additive: flag(get("cl_hud_radar_map_additive")),
        },
        mouse: Mouse {
            sensitivity: number(get("sensitivity")),
            zoom_sensitivity_ratio: number(get("zoom_sensitivity_ratio")),
            m_yaw: number(get("m_yaw")),
            cl_predict_body_shot_fx: flag(get("cl_predict_body_shot_fx")),
            cl_predict_head_shot_fx: flag(get("cl_predict_head_shot_fx")),
            cl_predict_kill_ragdolls: flag(get("cl_predict_kill_ragdolls")),
            volume: number(audio("volume")),
            snd_voipvolume: number(audio("snd_voipvolume")),
            snd_musicvolume: number(audio("snd_musicvolume")),
            snd_menumusic_volume: number(audio("snd_menumusic_volume")),
            snd_roundstart_volume: number(audio("snd_roundstart_volume")),
            snd_roundend_volume: number(audio("snd_roundend_volume")),
            snd_mvp_volume: number(audio("snd_mvp_volume")),
            snd_tensecondwarning_volume: number(audio("snd_tensecondwarning_volume")),
            snd_headphone_eq: integer(audio("snd_headphone_eq")),
            voice_modenable: flag(audio("voice_modenable")),
            voice_vox: flag(audio("voice_vox")),
            snd_mute_losefocus: flag(audio("snd_mute_losefocus")),
            snd_mute_mvp_music_live_players: flag(audio("snd_mute_mvp_music_live_players")),
            snd_steamaudio_enable_perspective_correction: flag(audio(
                "snd_steamaudio_enable_perspective_correction",
            )),
            voice_always_sample_mic: flag(audio("voice_always_sample_mic")),
            snd_spatialize_lerp: number(audio("snd_spatialize_lerp")),
            cl_silencer_mode: integer(get("cl_silencer_mode")),
            launch_options: None,
        },
        binds: bindings(keys.unwrap_or_default()),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn convars(dir: &Path, name: &str, body: &str) {
        fs::write(dir.join(name), format!("config {{ convars {{ {body} }} }}")).unwrap();
    }

    #[test]
    fn reads_four_files_without_changing_them() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        convars(
            dir,
            USER,
            r#"
            cl_crosshairstyle 7 cl_crosshair_length 3.5 cl_crosshair_gap -1
            cl_crosshair_thickness 0.5 cl_crosshair_screen_height 1080
            cl_crosshair_drawoutline true cl_crosshaircolor_r 255 cl_crosshaircolor_g 25
            cl_crosshaircolor_b 13 cl_crosshaircolor_a 210 cl_crosshairoutline_r 1
            cl_crosshairoutline_g 2 cl_crosshairoutline_b 3 cl_crosshairoutline_a 4
            cl_crosshairdot false cl_crosshair_t 0 cl_crosshair_recoil 1
            cl_crosshair_dynamic_spread_limit 8 cl_crosshair_dynamic_maxdist_splitratio 0.35
            cl_crosshair_sniper_width 2.5
            viewmodel_fov 63 viewmodel_offset_x 1.5 viewmodel_offset_y -2
            viewmodel_offset_z 0 viewmodel_presetpos 3 cl_prefer_lefthanded true
            cl_hud_color 5 hud_scaling 0.9 safezonex 0.95 safezoney 0.98
            cl_hud_telemetry_frametime_show 2 cl_hud_telemetry_ping_show 1
            cl_radar_always_centered 1 cl_radar_rotate 0 cl_radar_square_with_scoreboard true
            cl_hud_radar_scale 1.1 cl_radar_scale 0.4 cl_hud_radar_background_alpha 0.6
            sensitivity 1.25 zoom_sensitivity_ratio 0.8 m_yaw 0.022
        "#,
        );
        convars(dir, MACHINE, "fps_max 240");
        fs::write(
            dir.join(KEYS),
            r#"config { bindings {
            "SPACE" "+jump" "k" "say teste" "v" "+use" "v" "<unbound>"
        } }"#,
        )
        .unwrap();
        fs::write(
            dir.join(VIDEO),
            r#""video.cfg" {
            setting.defaultres 1920 setting.defaultresheight 1080
            setting.refreshrate_numerator 144000 setting.refreshrate_denominator 1000
            setting.fullscreen 1 setting.nowindowborder false setting.mat_vsync 0
            setting.msaa_samples 4 setting.r_low_latency 2
        }"#,
        )
        .unwrap();

        let files = || [USER, MACHINE, KEYS, VIDEO].map(|name| fs::read(dir.join(name)).unwrap());
        let original = files();
        let settings = read(dir).unwrap();
        assert_eq!(files(), original);
        assert_eq!(fs::read_dir(dir).unwrap().count(), 4);
        assert_eq!(settings.crosshair.cl_crosshairstyle, Some(7));
        assert_eq!(settings.crosshair.cl_crosshair_gap, Some(-1.0));
        assert_eq!(settings.crosshair.cl_crosshair_drawoutline, Some(1));
        assert_eq!(settings.crosshair.cl_crosshaircolor_a, Some(210));
        assert_eq!(settings.crosshair.cl_crosshairoutline_a, Some(4));
        assert_eq!(settings.crosshair.cl_crosshairdot, Some(false));
        assert_eq!(settings.crosshair.cl_crosshair_t, Some(false));
        assert_eq!(settings.crosshair.cl_crosshair_recoil, Some(true));
        assert_eq!(
            settings.crosshair.cl_crosshair_dynamic_maxdist_splitratio,
            Some(0.35)
        );
        assert_eq!(settings.crosshair.cl_crosshair_sniper_width, Some(2.5));
        assert_eq!(settings.viewmodel.viewmodel_offset_y, Some(-2.0));
        assert_eq!(settings.viewmodel.cl_prefer_lefthanded, Some(true));
        assert_eq!(
            settings.video,
            Video {
                defaultres: Some(1920),
                defaultresheight: Some(1080),
                refresh: Some(144.0),
                fullscreen: Some(true),
                nowindowborder: Some(false),
                mat_vsync: Some(false),
                msaa_samples: Some(4),
                r_low_latency: Some(2),
                fps_max: Some(240.0),
                refreshrate_numerator: Some(144000),
                refreshrate_denominator: Some(1000),
                ..Video::default()
            }
        );
        assert_eq!(settings.hud.cl_hud_telemetry_frametime_show, Some(2));
        assert_eq!(settings.radar.cl_radar_rotate, Some(false));
        assert_eq!(settings.radar.cl_hud_radar_background_alpha, Some(0.6));
        assert_eq!(settings.mouse.m_yaw, Some(0.022));
        assert_eq!(
            settings.binds,
            Binds::from([
                ("SPACE".into(), "+jump".into()),
                ("k".into(), "say teste".into()),
            ])
        );
    }

    #[test]
    fn partial_config_has_no_invented_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        convars(
            tmp.path(),
            MACHINE,
            "fps_max_ui$2 99 cl_crosshair_drawoutline 2",
        );
        let mut expected = Settings::default();
        expected.crosshair.cl_crosshair_drawoutline = Some(2);
        assert_eq!(read(tmp.path()).unwrap(), expected);
    }

    #[test]
    fn user_wins_before_numeric_suffix_and_only_exact_names_match() {
        let tmp = tempfile::tempdir().unwrap();
        convars(
            tmp.path(),
            MACHINE,
            "sensitivity$99 4 fps_max 100 m_yaw$2 0.01",
        );
        convars(
            tmp.path(),
            USER,
            "sensitivity 2 fps_max$10 300 fps_max$2 120 fps_max 60 fps_max_ui$100 30 fps_max$x 1",
        );
        let s = read(tmp.path()).unwrap();
        assert_eq!(s.mouse.sensitivity, Some(2.0));
        assert_eq!(s.mouse.m_yaw, Some(0.01));
        assert_eq!(s.video.fps_max, Some(300.0));
    }

    #[test]
    fn rejects_nonfinite_values_and_invalid_modes() {
        let tmp = tempfile::tempdir().unwrap();
        convars(
            tmp.path(),
            USER,
            "sensitivity NaN cl_crosshair_gap -inf fps_max 1e99 cl_crosshairstyle 10 cl_crosshair_drawoutline 3",
        );
        fs::write(tmp.path().join(VIDEO), "video.cfg { setting.refreshrate_numerator 120 setting.refreshrate_denominator 0 setting.r_low_latency 3 }").unwrap();
        let mut expected = Settings::default();
        expected.video.refreshrate_numerator = Some(120);
        expected.video.refreshrate_denominator = Some(0);
        assert_eq!(read(tmp.path()).unwrap(), expected);
    }

    #[test]
    fn distinguishes_missing_files_from_invalid_vdf_and_wrong_block() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(matches!(read(dir), Err(SettingsError::Missing { path }) if path == dir));
        convars(dir, USER, "sensitivity 1.5");
        let file = dir.join(KEYS);
        fs::write(&file, "config {").unwrap();
        assert!(matches!(read(dir), Err(SettingsError::Vdf { path, .. }) if path == file));
        fs::write(&file, "config { bindings 0 }").unwrap();
        assert!(matches!(read(dir), Err(SettingsError::InvalidBlock { path, .. }) if path == file));
    }
}
