use csclient_steam::gamecfg;
use csclient_steam::settings::{Binds, Crosshair, Hud, Mouse, Radar, Settings, Video, Viewmodel};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Category<T> {
    pub origem: String,
    pub valores: T,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub id: u64,
    pub nome: String,
    pub cor: [u8; 3],
    pub ativo: bool,
    pub mira: Option<Category<Crosshair>>,
    pub viewmodel: Option<Category<Viewmodel>>,
    pub video: Option<Category<Video>>,
    pub hud: Option<Category<Hud>>,
    pub radar: Option<Category<Radar>>,
    pub atalhos: Option<Category<Binds>>,
    pub geral: Option<Category<Mouse>>,
    #[serde(
        default,
        rename = "unboundKeys",
        alias = "teclas_livres",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub teclas_livres: Vec<String>,
    #[serde(default)]
    pub geral_usa_local: bool,
}

fn imported<T: Default + PartialEq + Clone>(name: &str, values: &T) -> Option<Category<T>> {
    (values != &T::default()).then(|| Category {
        origem: name.into(),
        valores: values.clone(),
    })
}

pub(super) fn edit<T: Default>(category: &mut Option<Category<T>>) -> &mut T {
    let item = category.get_or_insert_with(|| Category {
        origem: String::new(),
        valores: T::default(),
    });
    item.origem = "Personalizado".into();
    &mut item.valores
}

const VIEWMODEL_PRESETS: [(u8, [f32; 4]); 2] = [(1, [60., 1., 1., -1.]), (3, [68., 2.5, 0., -1.5])];

pub fn viewmodel_values(vm: &Viewmodel) -> [f32; 4] {
    let (_, [fov, x, y, z]) = VIEWMODEL_PRESETS[0];
    [
        vm.viewmodel_fov.unwrap_or(fov),
        vm.viewmodel_offset_x.unwrap_or(x),
        vm.viewmodel_offset_y.unwrap_or(y),
        vm.viewmodel_offset_z.unwrap_or(z),
    ]
}

pub fn viewmodel_preset(values: [f32; 4]) -> (u8, u8) {
    match values {
        v if v == VIEWMODEL_PRESETS[0].1 => (1, VIEWMODEL_PRESETS[0].0),
        v if v == VIEWMODEL_PRESETS[1].1 => (2, VIEWMODEL_PRESETS[1].0),
        _ => (0, 0),
    }
}

impl Profile {
    fn new(id: u64) -> Self {
        let cor = match id % 6 {
            1 => [106, 98, 211],
            2 => [14, 128, 110],
            3 => [184, 77, 99],
            4 => [50, 110, 191],
            5 => [160, 95, 26],
            _ => [142, 75, 177],
        };
        Self {
            id,
            nome: format!("Perfil {id}"),
            cor,
            ativo: true,
            ..Self::default()
        }
    }

    pub fn from_player(name: &str, s: &Settings) -> Self {
        Self {
            mira: imported(name, &s.crosshair),
            viewmodel: imported(name, &s.viewmodel),
            video: imported(name, &s.video),
            hud: imported(name, &s.hud),
            radar: imported(name, &s.radar),
            atalhos: imported(name, &gamecfg::editable_binds(&s.binds)),
            geral: imported(name, &s.mouse),
            ..Self::default()
        }
    }

    pub fn origins(&self) -> [Option<&str>; 7] {
        [
            self.mira.as_ref().map(|c| c.origem.as_str()),
            self.viewmodel.as_ref().map(|c| c.origem.as_str()),
            self.video.as_ref().map(|c| c.origem.as_str()),
            self.hud.as_ref().map(|c| c.origem.as_str()),
            self.radar.as_ref().map(|c| c.origem.as_str()),
            self.atalhos.as_ref().map(|c| c.origem.as_str()),
            self.geral.as_ref().map(|c| c.origem.as_str()),
        ]
    }

    pub fn copy(&mut self, source: &Self, index: i32) {
        if index == -1 {
            for i in 0..7 {
                self.copy(source, i);
            }
            return;
        }
        match index {
            0 if source.mira.is_some() => self.mira.clone_from(&source.mira),
            1 if source.viewmodel.is_some() => self.viewmodel.clone_from(&source.viewmodel),
            2 if source.video.is_some() => self.video.clone_from(&source.video),
            3 if source.hud.is_some() => self.hud.clone_from(&source.hud),
            4 if source.radar.is_some() => self.radar.clone_from(&source.radar),
            5 if source.atalhos.is_some() => {
                self.atalhos.clone_from(&source.atalhos);
                self.teclas_livres.clone_from(&source.teclas_livres);
            }
            6 if source.geral.is_some() => {
                self.geral.clone_from(&source.geral);
                self.geral_usa_local = false;
            }
            _ => {}
        }
    }

    pub fn clear(&mut self, section: i32) {
        match section {
            0 => self.mira = None,
            1 => self.viewmodel = None,
            2 => self.video = None,
            3 => self.hud = None,
            4 => self.radar = None,
            5 => {
                self.atalhos = None;
                self.teclas_livres.clear();
            }
            6 => {
                self.geral = None;
                self.geral_usa_local = false;
            }
            _ => {}
        }
    }

    pub fn aim(&self) -> Crosshair {
        self.mira
            .as_ref()
            .map(|c| c.valores.clone())
            .unwrap_or_default()
    }

    pub fn change(&mut self, field: i32, value: f32) {
        if !value.is_finite() {
            return;
        }
        if (17..=22).contains(&field) {
            if field == 17 && !matches!(value, 1. | 2.) {
                return;
            }
            let vm = edit(&mut self.viewmodel);
            match field {
                17 => {
                    let (preset, [fov, x, y, z]) = VIEWMODEL_PRESETS[value as usize - 1];
                    vm.viewmodel_presetpos = Some(preset);
                    vm.viewmodel_fov = Some(fov);
                    vm.viewmodel_offset_x = Some(x);
                    vm.viewmodel_offset_y = Some(y);
                    vm.viewmodel_offset_z = Some(z);
                }
                18 => vm.viewmodel_fov = Some(value.clamp(60., 68.)),
                19 => vm.viewmodel_offset_y = Some(value.clamp(-2., 2.)),
                20 => vm.viewmodel_offset_x = Some(value.clamp(-2., 2.5)),
                21 => vm.viewmodel_offset_z = Some(value.clamp(-2., 2.)),
                _ => vm.cl_prefer_lefthanded = Some(value != 0.),
            }
            if (18..=21).contains(&field) {
                vm.viewmodel_presetpos = Some(viewmodel_preset(viewmodel_values(vm)).1);
            }
        } else if matches!(field, 0..=16 | 23 | 24) {
            let c = edit(&mut self.mira);
            let integer = value.round();
            let byte = integer as u8;
            match field {
                0 => c.cl_crosshairstyle = Some(byte.min(9)),
                1 => c.cl_crosshair_length = Some(integer.clamp(0., 100.)),
                2 => c.cl_crosshair_gap = Some(integer.clamp(-10., 100.)),
                3 => c.cl_crosshair_thickness = Some(integer.clamp(1., 20.)),
                4 => c.cl_crosshaircolor_a = Some(byte),
                5 => c.cl_crosshaircolor_r = Some(byte),
                6 => c.cl_crosshaircolor_g = Some(byte),
                7 => c.cl_crosshaircolor_b = Some(byte),
                8 => c.cl_crosshair_drawoutline = Some(byte.min(2)),
                9 => c.cl_crosshairoutline_a = Some(byte),
                10 => c.cl_crosshairoutline_r = Some(byte),
                11 => c.cl_crosshairoutline_g = Some(byte),
                12 => c.cl_crosshairoutline_b = Some(byte),
                13 => c.cl_crosshair_dynamic_spread_limit = Some(integer.clamp(0., 255.)),
                14 => c.cl_crosshairdot = Some(value != 0.),
                15 => c.cl_crosshair_t = Some(value != 0.),
                23 => {
                    c.cl_crosshair_dynamic_maxdist_splitratio =
                        Some((value.clamp(0., 1.) * 100.).round() / 100.);
                }
                24 => c.cl_crosshair_sniper_width = Some(integer.clamp(1., 20.)),
                _ => c.cl_crosshair_recoil = Some(value != 0.),
            }
        }
    }
}

impl From<&Profile> for Settings {
    fn from(profile: &Profile) -> Self {
        Self {
            crosshair: profile.aim(),
            viewmodel: profile
                .viewmodel
                .as_ref()
                .map(|c| c.valores.clone())
                .unwrap_or_default(),
            video: profile
                .video
                .as_ref()
                .map(|c| c.valores.clone())
                .unwrap_or_default(),
            hud: profile
                .hud
                .as_ref()
                .map(|c| c.valores.clone())
                .unwrap_or_default(),
            radar: profile
                .radar
                .as_ref()
                .map(|c| c.valores.clone())
                .unwrap_or_default(),
            binds: profile
                .atalhos
                .as_ref()
                .map(|c| c.valores.clone())
                .unwrap_or_default(),
            mouse: profile
                .geral
                .as_ref()
                .map(|c| c.valores.clone())
                .unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Profiles {
    version: u32,
    pub perfis: Vec<Profile>,
}

impl Default for Profiles {
    fn default() -> Self {
        Self {
            version: 1,
            perfis: vec![Profile::new(1)],
        }
    }
}

impl Profiles {
    pub fn valid(&self) -> bool {
        let mut ids = HashSet::new();
        self.version == 1
            && self.perfis.iter().filter(|p| p.ativo).count() == 1
            && self
                .perfis
                .iter()
                .all(|p| ids.insert(p.id) && !p.nome.trim().is_empty())
    }
    pub fn current(&mut self) -> Option<&mut Profile> {
        self.perfis.iter_mut().find(|p| p.ativo)
    }
    pub fn activate(&mut self, index: usize) {
        if index < self.perfis.len() {
            for (i, p) in self.perfis.iter_mut().enumerate() {
                p.ativo = i == index;
            }
        }
    }
    pub fn can_create(&self) -> bool {
        self.perfis.len() < 5 && self.perfis.iter().all(|p| p.id != u64::MAX)
    }
    pub fn create(&mut self) {
        if !self.can_create() {
            return;
        }
        if let Some(id) = self
            .perfis
            .iter()
            .map(|p| p.id)
            .max()
            .unwrap_or(0)
            .checked_add(1)
        {
            self.perfis.push(Profile::new(id));
            self.activate(self.perfis.len() - 1);
        }
    }
    pub fn remove(&mut self) {
        if self.perfis.len() > 1 {
            self.perfis.retain(|p| !p.ativo);
            self.activate(0);
        }
    }
    pub fn rename(&mut self, name: &str) {
        let name = name.trim();
        if (1..=32).contains(&name.chars().count())
            && let Some(p) = self.current()
        {
            p.nome = name.into();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pro_config::view;
    use slint::Model;

    #[test]
    fn controls_keep_indices_and_visual_defaults() {
        let p = Profile::default();
        let shown: Vec<_> = view::controls(&p).iter().collect();
        assert_eq!(
            shown,
            [
                4., 8., 4., 2., 255., 0., 255., 0., 0., 255., 0., 0., 0., 255., 0., 0., 0., 1.,
                60., 1., 1., -1., 0., 0.35, 1.,
            ]
        );
        assert!(p.mira.is_none() && p.viewmodel.is_none());
    }

    #[test]
    fn arc_commands_reach_preview_model() {
        let mut p = Profile::default();
        p.change(0, 9.);
        let model = view::parts(&p, 1080.);
        assert_eq!(model.row_count(), 4);
        let arc = model.row_data(0).unwrap();
        assert_eq!(
            [arc.left, arc.top, arc.w, arc.h, arc.stroke],
            [-5., -5., 10., 10., 2.]
        );
        assert!(arc.commands.starts_with("M "));
        assert!(arc.commands.contains(" A 5 5 "));
        p.change(23, 0.);
        assert_eq!(view::parts(&p, 1080.).row_count(), 0);
    }

    #[test]
    fn domain_clamps_and_rounds_numeric_edits() {
        let mut p = Profile::default();
        let limits = [
            (0, 0., 9.),
            (1, 0., 100.),
            (2, -10., 100.),
            (3, 1., 20.),
            (4, 0., 255.),
            (5, 0., 255.),
            (6, 0., 255.),
            (7, 0., 255.),
            (8, 0., 2.),
            (9, 0., 255.),
            (10, 0., 255.),
            (11, 0., 255.),
            (12, 0., 255.),
            (13, 0., 255.),
            (18, 60., 68.),
            (19, -2., 2.),
            (20, -2., 2.5),
            (21, -2., 2.),
            (23, 0., 1.),
            (24, 1., 20.),
        ];
        for (field, min, max) in limits {
            for (input, expected) in [(f32::MIN, min), (f32::MAX, max)] {
                p.change(field, input);
                assert_eq!(view::controls(&p).row_data(field as usize), Some(expected));
            }
        }
        for field in [1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13, 24] {
            p.change(field, 7.5);
            assert_eq!(view::controls(&p).row_data(field as usize), Some(8.));
        }
        assert_eq!(p.aim().cl_crosshair_length, Some(8.));
        assert_eq!(p.aim().cl_crosshair_thickness, Some(8.));
        assert_eq!(p.aim().cl_crosshair_dynamic_spread_limit, Some(8.));
        assert_eq!(p.aim().cl_crosshair_sniper_width, Some(8.));
        p.change(2, -2.5);
        p.change(23, 0.346);
        assert_eq!(p.aim().cl_crosshair_gap, Some(-3.));
        assert_eq!(p.aim().cl_crosshair_dynamic_maxdist_splitratio, Some(0.35));
        for field in [14, 15, 16, 22] {
            p.change(field, 1.);
            assert_eq!(view::controls(&p).row_data(field as usize), Some(1.));
        }
        let previous = p.clone();
        for field in [1, 18, 23, 24] {
            p.change(field, f32::NAN);
            p.change(field, f32::INFINITY);
        }
        assert_eq!(p, previous);
    }

    #[test]
    fn viewmodel_preset_is_selected_by_values() {
        let mut p = Profile::default();
        p.change(17, 0.);
        assert!(p.viewmodel.is_none());
        for (index, id, shown) in [
            (2., 3, [2., 68., 0., 2.5, -1.5]),
            (1., 1, [1., 60., 1., 1., -1.]),
        ] {
            p.change(17, index);
            assert_eq!(
                p.viewmodel.as_ref().unwrap().valores.viewmodel_presetpos,
                Some(id)
            );
            assert_eq!(
                view::controls(&p)
                    .iter()
                    .skip(17)
                    .take(5)
                    .collect::<Vec<_>>(),
                shown
            );
            let previous = p.clone();
            p.change(17, 0.);
            assert_eq!(p, previous);
        }

        p.change(18, 67.5);
        assert_eq!(
            p.viewmodel.as_ref().unwrap().valores.viewmodel_presetpos,
            Some(0)
        );
        assert_eq!(view::controls(&p).row_data(17), Some(0.));
        p.viewmodel.as_mut().unwrap().valores.viewmodel_presetpos = Some(1);
        assert_eq!(view::controls(&p).row_data(17), Some(0.));
        p.change(18, 60.);
        assert_eq!(
            p.viewmodel.as_ref().unwrap().valores.viewmodel_presetpos,
            Some(1)
        );

        p.change(18, 68.);
        p.change(20, 2.5);
        p.change(19, 0.);
        p.change(21, -1.5);
        assert_eq!(
            p.viewmodel.as_ref().unwrap().valores.viewmodel_presetpos,
            Some(3)
        );
        assert_eq!(view::controls(&p).row_data(17), Some(2.));
        p.change(22, 1.);
        assert_eq!(
            p.viewmodel.as_ref().unwrap().valores.viewmodel_presetpos,
            Some(3)
        );
    }

    #[test]
    fn copies_only_available_categories_and_preserves_defaults() {
        let mut p = Profile::new(1);
        p.change(18, 67.);
        let mut s = Settings::default();
        s.crosshair.cl_crosshairdot = Some(true);
        s.mouse.sensitivity = Some(2.);
        let source = Profile::from_player("Exemplo A", &s);
        p.copy(&source, 0);
        assert!(p.geral.is_none());
        assert_eq!(p.origins()[0], Some("Exemplo A"));
        p.copy(&source, -1);
        assert_eq!(p.viewmodel.unwrap().valores.viewmodel_fov, Some(67.));
        assert_eq!(p.geral.unwrap().valores.sensitivity, Some(2.));
        assert_eq!(p.mira.unwrap().valores.cl_crosshair_gap, None);
    }

    #[test]
    fn keeps_last_profile() {
        let mut data = Profiles::default();
        data.create();
        data.remove();
        data.remove();
        assert_eq!(data, Profiles::default());
    }
}
