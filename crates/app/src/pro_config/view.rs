use super::{
    domain::{Category, Profile, viewmodel_preset, viewmodel_values},
    geometry,
};
use crate::ui::{AimPart, ProfileItem, ValueRow};
use slint::{Color, ModelRc, VecModel};

pub fn model<T: Clone + 'static>(items: impl IntoIterator<Item = T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items.into_iter().collect::<Vec<_>>()))
}

pub fn item(p: &Profile) -> ProfileItem {
    let [r, g, b] = p.cor;
    let initials = p
        .nome
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect::<String>()
        .to_uppercase();
    ProfileItem {
        name: p.nome.as_str().into(),
        initials: initials.into(),
        tint: Color::from_rgb_u8(r, g, b),
        active: p.ativo,
    }
}

pub fn parts(p: &Profile, height: f32) -> ModelRc<AimPart> {
    model(geometry::parts(&p.aim(), height).into_iter().map(|part| {
        let [r, g, b, a] = part.rgba;
        AimPart {
            left: part.left,
            top: part.top,
            w: part.w,
            h: part.h,
            round: part.round,
            stroke: part.stroke,
            tint: Color::from_argb_u8(a, r, g, b),
            commands: part.commands.into(),
        }
    }))
}

fn category_values<T: Clone + Default>(category: &Option<Category<T>>) -> T {
    category
        .as_ref()
        .map(|c| c.valores.clone())
        .unwrap_or_default()
}

#[cfg(test)]
pub fn controls(p: &Profile) -> ModelRc<f32> {
    model(values(p))
}

pub fn values(p: &Profile) -> Vec<f32> {
    let v = category_values(&p.viewmodel);
    let aim = p.aim();
    let offsets = viewmodel_values(&v);
    let [fov, x, y, z] = offsets;
    geometry::controls(&aim)
        .into_iter()
        .chain([
            viewmodel_preset(offsets).0.into(),
            fov,
            y,
            x,
            z,
            u8::from(v.cl_prefer_lefthanded.unwrap_or(false)).into(),
            geometry::quad(&aim),
            aim.cl_crosshair_sniper_width
                .filter(|n| n.is_finite())
                .unwrap_or(1.)
                .round()
                .clamp(1., 20.),
        ])
        .collect()
}

fn row(label: &str, value: Option<impl ToString>) -> ValueRow {
    let text = value.map_or_else(|| "Padrão do jogo".to_string(), |v| v.to_string());
    ValueRow {
        label: label.into(),
        value: text.into(),
    }
}

fn flag(label: &str, value: Option<bool>) -> ValueRow {
    row(
        label,
        value.map(|on| if on { "Ligado" } else { "Desligado" }),
    )
}

pub fn rows(p: &Profile, index: i32) -> ModelRc<ValueRow> {
    model(match index {
        2 => {
            let v = category_values(&p.video);
            vec![
                row("Largura (px)", v.defaultres),
                row("Altura (px)", v.defaultresheight),
                row(
                    "Taxa de atualização (Hz)",
                    v.refresh.map(|n| (n * 100.).round() / 100.),
                ),
                flag("Tela cheia", v.fullscreen),
                flag("Janela sem bordas", v.nowindowborder),
                flag("Sincronização vertical", v.mat_vsync),
                row("Amostras MSAA", v.msaa_samples),
                row(
                    "Baixa latência",
                    v.r_low_latency.map(|n| match n {
                        0 => "Desligado",
                        1 => "Ligado",
                        _ => "Ligado + Boost",
                    }),
                ),
                row("Limite de FPS", v.fps_max),
            ]
        }
        3 => {
            let v = category_values(&p.hud);
            vec![
                row("Cor do HUD", v.cl_hud_color),
                row("Escala do HUD", v.hud_scaling),
                row("Margem horizontal", v.safezonex),
                row("Margem vertical", v.safezoney),
                row(
                    "Telemetria de tempo de quadro",
                    v.cl_hud_telemetry_frametime_show,
                ),
                row("Telemetria de ping", v.cl_hud_telemetry_ping_show),
            ]
        }
        4 => {
            let v = category_values(&p.radar);
            vec![
                flag("Sempre centralizado", v.cl_radar_always_centered),
                flag("Girar radar", v.cl_radar_rotate),
                flag("Quadrado com o placar", v.cl_radar_square_with_scoreboard),
                row("Tamanho no HUD", v.cl_hud_radar_scale),
                row("Escala do mapa", v.cl_radar_scale),
                row("Opacidade do fundo", v.cl_hud_radar_background_alpha),
            ]
        }
        5 => match &p.atalhos {
            Some(c) if !c.valores.is_empty() => {
                c.valores.iter().map(|(k, v)| row(k, Some(v))).collect()
            }
            _ => vec![row("Atalhos", None::<&str>)],
        },
        6 => {
            let v = category_values(&p.geral);
            vec![
                row("Sensibilidade", v.sensitivity),
                row("Sensibilidade no zoom", v.zoom_sensitivity_ratio),
                row("Rotação horizontal (m_yaw)", v.m_yaw),
            ]
        }
        _ => Vec::new(),
    })
}
