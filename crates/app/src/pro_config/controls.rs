use super::{
    domain::{Profile, edit},
    view,
};
use crate::ui::{Control, ControlKind};
use csclient_steam::settings::Video;

#[derive(Clone, Copy)]
struct Scale {
    kind: ControlKind,
    min: f32,
    max: f32,
    step: f32,
    decimals: i32,
    default: Option<f32>,
    accepted_max: f32,
    options: &'static [&'static str],
    mapping: &'static [f32],
}

const fn s(min: f32, max: f32, step: f32, decimals: i32, default: f32) -> Scale {
    Scale {
        kind: ControlKind::Slider,
        min,
        max,
        step,
        decimals,
        default: Some(default),
        accepted_max: max,
        options: &[],
        mapping: &[],
    }
}

const fn c(options: &'static [&'static str], mapping: &'static [f32]) -> Scale {
    Scale {
        kind: ControlKind::Choice,
        default: None,
        options,
        mapping,
        ..s(0., (options.len() - 1) as f32, 1., 0, 0.)
    }
}

const fn t(default: f32) -> Scale {
    Scale {
        kind: ControlKind::Toggle,
        ..s(0., 1., 1., 0, default)
    }
}

const fn telemetry(default: f32) -> Scale {
    Scale {
        default: Some(default),
        ..c(&["Nunca", "Se ruim", "Sempre"], &[])
    }
}

const fn sensitivity() -> Scale {
    Scale {
        accepted_max: 1000.,
        ..s(0.1, 10., 0.01, 2, 1.)
    }
}

impl Scale {
    const fn with_default(self, default: Option<f32>) -> Self {
        Self { default, ..self }
    }

    fn display(self, value: f32) -> Option<f32> {
        if self.mapping.is_empty() {
            Some(value.clamp(self.min, self.accepted_max))
        } else {
            self.mapping
                .iter()
                .position(|&n| n == value)
                .map(|i| i as f32)
        }
    }

    fn input(self, value: f32) -> f32 {
        let factor = 10_f32.powi(self.decimals);
        let value =
            ((value.clamp(self.min, self.accepted_max) / self.step).round() * self.step * factor)
                .round()
                / factor;
        self.mapping.get(value as usize).copied().unwrap_or(value)
    }
}

trait Numeric {
    fn number(self) -> f32;
    fn from_number(value: f32) -> Self;
}

impl Numeric for bool {
    fn number(self) -> f32 {
        u8::from(self).into()
    }
    fn from_number(value: f32) -> Self {
        value != 0.
    }
}

macro_rules! numeric {
    ($($ty:ty),+) => {$(
        impl Numeric for $ty {
            fn number(self) -> f32 { self as f32 }
            fn from_number(value: f32) -> Self { value as Self }
        }
    )+};
}
numeric!(f32, u8, i8);

#[derive(Clone, Copy)]
enum Conversion {
    Raw,
    Percent,
    Inverse,
    Gamma,
}

impl Conversion {
    fn display(self, value: f32) -> f32 {
        match self {
            Self::Raw => value,
            Self::Percent => (value * 100.).round(),
            Self::Inverse => 1. - value,
            Self::Gamma => ((4.99 - value) / 0.03).round(),
        }
    }

    fn game(self, value: f32) -> f32 {
        match self {
            Self::Raw => value,
            Self::Percent => value / 100.,
            Self::Inverse => 1. - value,
            Self::Gamma => (499. - 3. * value) / 100.,
        }
    }
}

struct Field {
    id: &'static str,
    label: &'static str,
    group: &'static str,
    scale: Scale,
    conversion: Conversion,
    read: fn(&Profile) -> Option<f32>,
    write: fn(&mut Profile, Option<f32>),
}

macro_rules! field {
    ($section:ident, $field:ident, $id:literal, $label:literal, $group:literal, $scale:expr, $conversion:ident) => {
        Field {
            id: $id,
            label: $label,
            group: $group,
            scale: $scale,
            conversion: Conversion::$conversion,
            read: |p| Some(p.$section.as_ref()?.valores.$field?.number()),
            write: |p, value| edit(&mut p.$section).$field = value.map(Numeric::from_number),
        }
    };
}

static VIDEO: &[Field] = &[
    field!(
        video,
        r_fullscreen_gamma,
        "r_fullscreen_gamma",
        "Brilho",
        "",
        s(33., 133., 1., 0, 93.),
        Gamma
    ),
    field!(
        video,
        fps_max,
        "fps_max",
        "FPS Máximo",
        "",
        s(0., 999., 1., 0, 0.),
        Raw
    ),
    field!(
        video,
        videocfg_shadow_quality,
        "setting.videocfg_shadow_quality",
        "Qualidade das sombras",
        "Qualidade",
        c(&["Baixo", "Médio", "Alto", "Ultra"], &[]),
        Raw
    ),
    field!(
        video,
        videocfg_dynamic_shadows,
        "setting.videocfg_dynamic_shadows",
        "Sombras Dinâmicas",
        "Qualidade",
        c(&["Todos", "Apenas Sol"], &[1., 0.]),
        Raw
    ),
    field!(
        video,
        videocfg_texture_detail,
        "setting.videocfg_texture_detail",
        "Detalhe da textura",
        "Qualidade",
        c(&["Baixo", "Médio", "Alto"], &[]),
        Raw
    ),
    field!(
        video,
        r_texturefilteringquality,
        "setting.r_texturefilteringquality",
        "Filtragem de textura",
        "Qualidade",
        c(
            &[
                "Bilinear",
                "Trilinear",
                "Anisotrópico 2x",
                "Anisotrópico 4x",
                "Anisotrópico 8x",
                "Anisotrópico 16x"
            ],
            &[]
        ),
        Raw
    ),
    field!(
        video,
        shaderquality,
        "setting.shaderquality",
        "Detalhe dos shaders",
        "Qualidade",
        c(&["Baixo", "Alto"], &[]),
        Raw
    ),
    field!(
        video,
        videocfg_particle_detail,
        "setting.videocfg_particle_detail",
        "Detalhe de Partículas",
        "Qualidade",
        c(&["Baixo", "Médio", "Alto", "Ultra"], &[]),
        Raw
    ),
    field!(
        video,
        videocfg_ao_detail,
        "setting.videocfg_ao_detail",
        "Oclusão Ambiental",
        "Qualidade",
        c(&["Desativado", "Médio", "Alto"], &[0., 2., 3.]),
        Raw
    ),
    field!(
        video,
        videocfg_hdr_detail,
        "setting.videocfg_hdr_detail",
        "HDR",
        "Qualidade",
        c(&["Performance", "Qualidade"], &[3., -1.]),
        Raw
    ),
    field!(
        video,
        videocfg_fsr_detail,
        "setting.videocfg_fsr_detail",
        "FSR",
        "Qualidade",
        c(
            &[
                "Desligado",
                "Ultra Qualidade",
                "Qualidade",
                "Equilibrado",
                "Performance"
            ],
            &[]
        ),
        Raw
    ),
    field!(
        video,
        r_player_visibility_mode,
        "r_player_visibility_mode",
        "Contraste do jogador+",
        "Vídeo",
        t(0.),
        Raw
    ),
    field!(
        video,
        mat_vsync,
        "setting.mat_vsync",
        "V-Sync",
        "Vídeo",
        t(0.),
        Raw
    ),
    field!(
        video,
        r_low_latency,
        "setting.r_low_latency",
        "NVIDIA Reflex",
        "Vídeo",
        t(0.).with_default(None),
        Raw
    ),
    field!(
        video,
        r_show_build_info,
        "r_show_build_info",
        "Info. de build",
        "Vídeo",
        t(0.),
        Raw
    ),
];

static HUD: &[Field] = &[
    field!(
        hud,
        hud_scaling,
        "hud_scaling",
        "Tamanho do HUD",
        "HUD",
        s(0.90, 1.10, 0.01, 2, 1.),
        Raw
    ),
    field!(
        hud,
        safezonex,
        "safezonex",
        "Zona segura horizontal",
        "HUD",
        s(0.50, 1., 0.01, 2, 1.),
        Raw
    ),
    field!(
        hud,
        safezoney,
        "safezoney",
        "Zona segura vertical",
        "HUD",
        s(0.85, 1., 0.01, 2, 1.),
        Raw
    ),
    field!(
        hud,
        cl_hud_color,
        "cl_hud_color",
        "Cor",
        "HUD",
        c(
            &[
                "Time",
                "Cinza",
                "Branco",
                "Azul claro",
                "Azul",
                "Roxo",
                "Vermelho",
                "Laranja",
                "Amarelo",
                "Verde",
                "Ciano",
                "Rosa"
            ],
            &[]
        )
        .with_default(Some(0.)),
        Raw
    ),
    field!(
        hud,
        cl_hud_telemetry_frametime_show,
        "cl_hud_telemetry_frametime_show",
        "Tempo e taxa de quadros (FPS)",
        "Telemetria",
        telemetry(1.),
        Raw
    ),
    field!(
        hud,
        cl_hud_telemetry_ping_show,
        "cl_hud_telemetry_ping_show",
        "Ping",
        "Telemetria",
        telemetry(1.),
        Raw
    ),
    field!(
        hud,
        cl_hud_telemetry_net_misdelivery_show,
        "cl_hud_telemetry_net_misdelivery_show",
        "Problemas de rede",
        "Telemetria",
        telemetry(1.),
        Raw
    ),
    field!(
        hud,
        cl_hud_telemetry_net_quality_graph_show,
        "cl_hud_telemetry_net_quality_graph_show",
        "Gráfico de instabilidade",
        "Telemetria",
        telemetry(0.),
        Raw
    ),
    field!(
        hud,
        cl_hud_telemetry_serverrecvmargin_graph_show,
        "cl_hud_telemetry_serverrecvmargin_graph_show",
        "Gráfico de margem",
        "Telemetria",
        telemetry(1.),
        Raw
    ),
];

static RADAR: &[Field] = &[
    field!(
        radar,
        cl_hud_radar_scale,
        "cl_hud_radar_scale",
        "Tamanho do radar",
        "Radar",
        s(0.80, 1.30, 0.01, 2, 1.),
        Raw
    ),
    field!(
        radar,
        cl_radar_scale,
        "cl_radar_scale",
        "Zoom do mapa",
        "Radar",
        s(0.25, 1., 0.01, 2, 1.),
        Raw
    ),
    field!(
        radar,
        cl_hud_radar_background_alpha,
        "cl_hud_radar_background_alpha",
        "Opacidade do fundo",
        "Radar",
        s(0., 1., 0.05, 2, 0.50),
        Raw
    ),
    field!(
        radar,
        cl_radar_always_centered,
        "cl_radar_always_centered",
        "Centralizar mapa",
        "Radar",
        t(0.),
        Raw
    ),
    field!(
        radar,
        cl_radar_rotate,
        "cl_radar_rotate",
        "Rotacionar mapa",
        "Radar",
        t(0.),
        Raw
    ),
    field!(
        radar,
        cl_hud_radar_blur_background,
        "cl_hud_radar_blur_background",
        "Desfoque do fundo",
        "Radar",
        t(1.),
        Raw
    ),
    field!(
        radar,
        cl_hud_radar_map_additive,
        "cl_hud_radar_map_additive",
        "Efeitos do mapa",
        "Radar",
        t(1.),
        Raw
    ),
    field!(
        radar,
        cl_radar_square_with_scoreboard,
        "cl_radar_square_with_scoreboard",
        "Quadrado no placar",
        "Radar",
        t(0.),
        Raw
    ),
];

static GERAL: &[Field] = &[
    field!(
        geral,
        sensitivity,
        "sensitivity",
        "Sensibilidade",
        "Geral",
        sensitivity(),
        Raw
    ),
    field!(
        geral,
        zoom_sensitivity_ratio,
        "zoom_sensitivity_ratio",
        "Sensibilidade do zoom",
        "Geral",
        sensitivity(),
        Raw
    ),
    field!(
        geral,
        cl_predict_body_shot_fx,
        "cl_predict_body_shot_fx",
        "Tiros no corpo",
        "Previsão de dano",
        t(0.),
        Raw
    ),
    field!(
        geral,
        cl_predict_head_shot_fx,
        "cl_predict_head_shot_fx",
        "Headshots",
        "Previsão de dano",
        t(0.),
        Raw
    ),
    field!(
        geral,
        cl_predict_kill_ragdolls,
        "cl_predict_kill_ragdolls",
        "Morte",
        "Previsão de dano",
        t(0.),
        Raw
    ),
    field!(
        geral,
        volume,
        "volume",
        "Volume (%)",
        "Áudio",
        s(0., 100., 1., 0, 100.),
        Percent
    ),
    field!(
        geral,
        snd_voipvolume,
        "snd_voipvolume",
        "Volume VOIP",
        "Áudio",
        s(0., 200., 1., 0, 100.),
        Percent
    ),
    field!(
        geral,
        snd_musicvolume,
        "snd_musicvolume",
        "Volume geral das músicas",
        "Músicas",
        s(0., 100., 1., 0, 0.),
        Percent
    ),
    field!(
        geral,
        snd_menumusic_volume,
        "snd_menumusic_volume",
        "Menu",
        "Músicas",
        s(0., 100., 1., 0, 0.),
        Percent
    ),
    field!(
        geral,
        snd_roundstart_volume,
        "snd_roundstart_volume",
        "Início do round",
        "Músicas",
        s(0., 100., 1., 0, 0.),
        Percent
    ),
    field!(
        geral,
        snd_roundend_volume,
        "snd_roundend_volume",
        "Fim do round",
        "Músicas",
        s(0., 100., 1., 0, 0.),
        Percent
    ),
    field!(
        geral,
        snd_mvp_volume,
        "snd_mvp_volume",
        "MVP",
        "Músicas",
        s(0., 100., 1., 0, 0.),
        Percent
    ),
    field!(
        geral,
        snd_tensecondwarning_volume,
        "snd_tensecondwarning_volume",
        "Aviso de 10 segundos",
        "Músicas",
        s(0., 100., 1., 0, 0.),
        Percent
    ),
    field!(
        geral,
        snd_headphone_eq,
        "snd_headphone_eq",
        "Equalizador",
        "Áudio",
        c(&["Natural", "Nítido", "Suave"], &[]).with_default(Some(0.)),
        Raw
    ),
    field!(
        geral,
        snd_mute_losefocus,
        "snd_mute_losefocus",
        "Som em segundo plano",
        "Áudio",
        t(0.),
        Inverse
    ),
    field!(
        geral,
        snd_mute_mvp_music_live_players,
        "snd_mute_mvp_music_live_players",
        "Silenciar MVP com jogadores vivos",
        "Áudio",
        t(0.),
        Raw
    ),
    field!(
        geral,
        snd_steamaudio_enable_perspective_correction,
        "snd_steamaudio_enable_perspective_correction",
        "Correção de perspectiva",
        "Áudio",
        t(0.),
        Raw
    ),
    field!(
        geral,
        voice_always_sample_mic,
        "voice_always_sample_mic",
        "Push-to-talk otimizado",
        "Áudio",
        t(0.),
        Raw
    ),
];

pub const DISPLAY: &str = "setting.fullscreen";
pub const ASPECT: &str = "setting.aspectratiomode";
pub const RESOLUTION: &str = "setting.defaultres";
const AA: &str = "setting.msaa_samples";
const MIC: &str = "voice_modenable";
pub const LAUNCH: &str = "launch-options";

const EXTRAS: &[(u32, u32)] = &[
    (1024, 768),
    (1152, 864),
    (1280, 960),
    (1400, 1050),
    (1600, 1200),
    (1920, 1440),
    (1280, 1024),
    (2560, 2048),
    (1280, 720),
    (1366, 768),
    (1600, 900),
    (1920, 1080),
    (2560, 1440),
    (3840, 2160),
    (1280, 800),
    (1440, 900),
    (1680, 1050),
    (1920, 1200),
    (2560, 1600),
];

fn aspect((width, height): (u32, u32)) -> u8 {
    let ratio = f64::from(width) / f64::from(height);
    [16. / 9., 4. / 3., 16. / 10., 5. / 4., 21. / 9.]
        .into_iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (ratio - a).abs().total_cmp(&(ratio - b).abs()))
        .map_or(0, |(index, _)| index as u8)
}

fn filter(ratio: u8) -> u8 {
    match ratio {
        1 | 3 => 0,
        2 => 2,
        4 => 3,
        _ => 1,
    }
}

pub fn selected_filter(p: &Profile) -> u8 {
    p.video
        .as_ref()
        .and_then(|v| dimensions(&v.valores))
        .map_or(1, |size| filter(aspect(size)))
}

fn dimensions(v: &Video) -> Option<(u32, u32)> {
    v.defaultres
        .zip(v.defaultresheight)
        .filter(|&(w, h)| w > 0 && h > 0)
}

fn resolutions(
    modes: &[(u32, u32)],
    windowed: bool,
    current: Option<(u32, u32)>,
    ratio: u8,
) -> Vec<(u32, u32)> {
    let mut sizes = if modes.is_empty() {
        vec![(1280, 960), (1920, 1080)]
    } else {
        modes.to_vec()
    };
    if windowed {
        sizes.extend_from_slice(EXTRAS);
    }
    sizes.extend(current);
    sizes.retain(|&(w, h)| w > 0 && h > 0 && filter(aspect((w, h))) == ratio);
    sizes.sort_unstable_by_key(|&(w, h)| std::cmp::Reverse((u64::from(w) * u64::from(h), w, h)));
    sizes.dedup();
    sizes
}

pub struct Editor<'a> {
    pub section: i32,
    pub local: &'a Profile,
    pub modes: &'a [(u32, u32)],
    pub ratio: u8,
}

impl Editor<'_> {
    fn fields(&self) -> &'static [Field] {
        match self.section {
            2 => VIDEO,
            3 => HUD,
            4 => RADAR,
            6 => GERAL,
            _ => &[],
        }
    }

    fn video_sizes(&self, p: &Profile) -> Vec<(u32, u32)> {
        let v = p.video.as_ref().map(|c| &c.valores);
        resolutions(
            self.modes,
            v.and_then(|v| v.fullscreen) == Some(false),
            v.and_then(dimensions),
            self.ratio,
        )
    }

    fn local(&self, p: &Profile) -> Option<&Profile> {
        (self.section == 6 && (p.geral.is_none() || p.geral_usa_local)).then_some(self.local)
    }

    pub fn ids(&self) -> impl Iterator<Item = &'static str> {
        let extras: &[&str] = match self.section {
            2 => &[DISPLAY, ASPECT, RESOLUTION, AA],
            6 => &[LAUNCH, MIC],
            _ => &[],
        };
        extras
            .iter()
            .copied()
            .chain(self.fields().iter().map(|field| field.id))
    }

    pub fn row(&self, p: &Profile, id: &str) -> Option<Control> {
        let copied = p
            .origins()
            .get(self.section as usize)
            .copied()
            .flatten()
            .is_some_and(|origin| !matches!(origin, "" | "Personalizado"));
        let control = |id, label, group, scale, stored, shown| {
            control(id, label, group, scale, stored, shown, copied)
        };
        let v = p.video.as_ref().map(|c| &c.valores);
        let (label, group, scale, stored, shown) = match (self.section, id) {
            (2, DISPLAY) => {
                let mode = v.and_then(|v| match v.fullscreen? {
                    true => Some(0.),
                    false => v
                        .nowindowborder
                        .map(|borderless| if borderless { 2. } else { 1. }),
                });
                (
                    "Modo de Exibição",
                    "",
                    c(&["Tela cheia", "Windowed", "Borderless"], &[]),
                    v.filter(|v| v.fullscreen.is_some() || v.nowindowborder.is_some())
                        .map(|_| 0.),
                    mode,
                )
            }
            (2, ASPECT) => {
                return Some(control(
                    id,
                    "Modo de escala",
                    "",
                    c(
                        if self.ratio == 3
                            || v.and_then(dimensions).is_some_and(|size| aspect(size) == 4)
                            || self.modes.iter().any(|&size| aspect(size) == 4)
                        {
                            &["4:3", "16:9", "16:10", "21:9"]
                        } else {
                            &["4:3", "16:9", "16:10"]
                        },
                        &[],
                    ),
                    None,
                    Some(self.ratio.into()),
                ));
            }
            (2, RESOLUTION) => {
                let sizes = self.video_sizes(p);
                let current = v.and_then(dimensions);
                let index_of = |size| {
                    sizes
                        .iter()
                        .position(|&item| item == size)
                        .map(|i| i as f32)
                };
                let default = index_of((1920, 1080)).unwrap_or(0.);
                let value = current.map(|size| index_of(size).unwrap_or(-1.));
                let scale = Scale {
                    kind: ControlKind::Choice,
                    ..s(0., sizes.len().saturating_sub(1) as f32, 1., 0, default)
                }
                .with_default(None);
                let shown = value.or((!copied).then_some(default));
                let mut row = control(id, "Resolução", "", scale, value, shown);
                row.enabled &= !sizes.is_empty();
                row.set = v.is_some_and(|v| {
                    v.defaultres.is_some()
                        || v.defaultresheight.is_some()
                        || v.aspectratiomode.is_some()
                });
                row.options =
                    view::model(sizes.into_iter().map(|(w, h)| format!("{w}x{h}").into()));
                if let Some((w, h)) = current {
                    row.text = format!("{w}x{h}").into();
                }
                return Some(row);
            }
            (2, AA) => {
                let value = v.and_then(|v| match v.msaa_samples? {
                    0 | 1 => v.r_csgo_cmaa_enable.map(|on| u8::from(on).into()),
                    2 => Some(2.),
                    4 => Some(3.),
                    8 => Some(4.),
                    _ => None,
                });
                (
                    "Anti-aliasing",
                    "Qualidade",
                    c(&["Nenhum", "CMAA2", "2x MSAA", "4x MSAA", "8x MSAA"], &[]),
                    v.filter(|v| v.msaa_samples.is_some() || v.r_csgo_cmaa_enable.is_some())
                        .map(|_| 0.),
                    value,
                )
            }
            (6, MIC) => {
                let stored = mic(p);
                (
                    "Modo do microfone",
                    "Áudio",
                    c(
                        &["Desativado", "Pressionar para falar", "Microfone aberto"],
                        &[],
                    )
                    .with_default(Some(1.)),
                    p.geral
                        .as_ref()
                        .filter(|c| {
                            c.valores.voice_modenable.is_some() || c.valores.voice_vox.is_some()
                        })
                        .map(|_| 0.),
                    stored.or_else(|| mic(self.local(p)?)),
                )
            }
            (6, LAUNCH) => {
                let stored = launch(p);
                let shown = stored.or_else(|| launch(self.local(p)?));
                let scale = Scale {
                    kind: ControlKind::Text,
                    ..s(0., 0., 0., 0, 0.)
                }
                .with_default(None);
                let mut row = control(
                    id,
                    "Opções de inicialização",
                    "Geral",
                    scale,
                    stored.map(|_| 0.),
                    shown.map(|_| 0.),
                );
                if let Some(text) = shown {
                    row.text = text.into();
                }
                return Some(row);
            }
            _ => {
                let field = self.fields().iter().find(|field| field.id == id)?;
                let to_ui = |n| field.scale.display(field.conversion.display(n));
                let stored = (field.read)(p);
                let shown = stored
                    .and_then(to_ui)
                    .or_else(|| (field.read)(self.local(p)?).and_then(to_ui));
                (field.label, field.group, field.scale, stored, shown)
            }
        };
        Some(control(id, label, group, scale, stored, shown))
    }

    pub fn change(&self, p: &mut Profile, id: &str, value: Option<f32>) {
        let index = value.map(|n| n.round() as usize);
        if self.section == 6 && p.geral.is_none() {
            p.geral_usa_local = true;
        }
        match (self.section, id) {
            (2, DISPLAY) => {
                let v = edit(&mut p.video);
                v.fullscreen = index.map(|i| i == 0);
                v.nowindowborder = index.map(|i| i == 2);
            }
            (2, RESOLUTION) => {
                let size = index.and_then(|i| self.video_sizes(p).get(i).copied());
                if index.is_some() && size.is_none() {
                    return;
                }
                let v = edit(&mut p.video);
                v.defaultres = size.map(|s| s.0);
                v.defaultresheight = size.map(|s| s.1);
                v.aspectratiomode = size.map(aspect);
            }
            (2, AA) => {
                let v = edit(&mut p.video);
                v.msaa_samples = index.and_then(|i| [0, 0, 2, 4, 8].get(i).copied());
                v.r_csgo_cmaa_enable = index.map(|i| i == 1);
            }
            (6, MIC) => {
                let v = edit(&mut p.geral);
                v.voice_modenable = index.map(|i| i != 0);
                v.voice_vox = index.map(|i| i == 2);
            }
            (6, LAUNCH) if value.is_none() => edit(&mut p.geral).launch_options = None,
            _ => {
                if let Some(field) = self.fields().iter().find(|field| field.id == id) {
                    (field.write)(
                        p,
                        value.map(|n| field.conversion.game(field.scale.input(n))),
                    );
                }
            }
        }
    }

    pub fn change_text(&self, p: &mut Profile, text: &str) {
        if !text.chars().any(char::is_control) {
            if p.geral.is_none() {
                p.geral_usa_local = true;
            }
            edit(&mut p.geral).launch_options = Some(text.into());
        }
    }
}

fn mic(p: &Profile) -> Option<f32> {
    let v = &p.geral.as_ref()?.valores;
    if v.voice_modenable? {
        v.voice_vox.map(|vox| if vox { 2. } else { 1. })
    } else {
        Some(0.)
    }
}

fn launch(p: &Profile) -> Option<&str> {
    p.geral.as_ref()?.valores.launch_options.as_deref()
}

fn control(
    id: &str,
    label: &str,
    group: &str,
    scale: Scale,
    stored: Option<f32>,
    shown: Option<f32>,
    copied: bool,
) -> Control {
    let shown = shown.or(scale.default);
    let enabled = shown.is_some() || !copied;
    Control {
        id: id.into(),
        label: label.into(),
        group: group.into(),
        kind: scale.kind,
        minimum: scale.min,
        maximum: scale.max,
        step: scale.step,
        decimals: scale.decimals,
        value: shown.unwrap_or(0.),
        text: if enabled {
            "".into()
        } else {
            "Não disponível".into()
        },
        enabled,
        set: stored.is_some(),
        options: if scale.options.is_empty() {
            Default::default()
        } else {
            view::model(scale.options.iter().map(|&s| s.into()))
        },
    }
}
