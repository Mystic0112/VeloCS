mod apply;
mod binds;
mod controls;
mod domain;
mod geometry;
mod sources;
mod storage;
#[cfg(test)]
mod tests;
mod view;

use crate::ui::{Control, ControlKind, MainWindow, Pro};
pub use apply::config;
pub use binds::key_label;
use csclient_core::paths::AppPaths;
use domain::{Profile, Profiles};
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode, VecModel, Weak};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, Mutex},
    time::Duration,
};
pub use storage::Store as ApplyStore;
use storage::{Error, Store};

enum Present<'a> {
    Full,
    Aim,
    Binds,
    Control(&'a str),
}

pub struct Session {
    ui: Weak<MainWindow>,
    store: Arc<Mutex<Option<Store>>>,
    timer: Timer,
    players: RefCell<Vec<sources::Player>>,
    selected: RefCell<Profile>,
    local: RefCell<Profile>,
    controls: RefCell<Rc<VecModel<Control>>>,
    origins: Rc<VecModel<slint::SharedString>>,
    values: Rc<VecModel<f32>>,
    modes: RefCell<Vec<(u32, u32)>>,
    loading_modes: Cell<bool>,
    ratio: Cell<u8>,
}

impl Session {
    pub fn apply_store(&self) -> Arc<Mutex<Option<Store>>> {
        self.store.clone()
    }

    pub fn present_capture(&self, ui: &MainWindow) {
        self.present(&ui.global::<Pro>(), Present::Full);
    }

    pub fn flush(&self) -> Result<(), Error> {
        if let Some(store) = self.store.lock().unwrap().as_mut() {
            store.flush()?;
        }
        Ok(())
    }

    fn save(&self) {
        if let Some(ui) = self.ui.upgrade() {
            let pro = ui.global::<Pro>();
            if let Err(e) = self.flush() {
                pro.set_error(e.to_string().into());
            } else {
                pro.set_error(Default::default());
            }
        }
    }

    fn editor<'a>(
        &self,
        section: i32,
        local: &'a Profile,
        modes: &'a [(u32, u32)],
    ) -> controls::Editor<'a> {
        controls::Editor {
            section,
            local,
            modes,
            ratio: self.ratio.get(),
        }
    }

    fn update(
        self: &Rc<Self>,
        delayed: bool,
        present: Present<'_>,
        change: impl FnOnce(&mut Profiles),
    ) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let pro = ui.global::<Pro>();
        {
            let mut state = self.store.lock().unwrap();
            let Some(store) = state.as_mut() else {
                return;
            };
            store.update(change);
        }
        self.present(&pro, present);
        self.timer.stop();
        if delayed {
            let weak = Rc::downgrade(self);
            self.timer.start(
                TimerMode::SingleShot,
                Duration::from_millis(300),
                move || {
                    if let Some(session) = weak.upgrade() {
                        session.save();
                    }
                },
            );
        } else {
            self.save();
        }
    }

    fn present(&self, pro: &Pro, present: Present<'_>) {
        let state = self.store.lock().unwrap();
        let Some(store) = state.as_ref() else {
            return;
        };
        let profiles = &store.data().perfis;
        let Some(p) = profiles.iter().find(|p| p.ativo) else {
            return;
        };
        let mut section_origin_changed = false;
        for (i, origin) in p.origins().into_iter().enumerate() {
            let name = origin.unwrap_or("Padrão do jogo");
            if self.origins.row_data(i).is_some_and(|old| old != name) {
                self.origins.set_row_data(i, name.into());
                section_origin_changed |= i as i32 == pro.get_category();
            }
        }
        match present {
            Present::Full => {
                self.ratio.set(controls::selected_filter(p));
                self.present_section(pro, p);
                self.present_aim(pro, p);
                pro.set_binds(view::model(binds::rows(p)));
                pro.set_name(p.nome.as_str().into());
                pro.set_profiles(view::model(profiles.iter().map(view::item)));
                pro.set_can_create(store.data().can_create());
            }
            Present::Aim => {
                self.present_aim(pro, p);
            }
            Present::Binds => pro.set_binds(view::model(binds::rows(p))),
            Present::Control(id) => {
                let local = self.local.borrow();
                let modes = self.modes.borrow();
                let editor = self.editor(pro.get_category(), &local, &modes);
                for (index, row_id) in editor.ids().enumerate() {
                    if (section_origin_changed
                        || row_id == id
                        || (row_id == controls::RESOLUTION
                            && matches!(id, controls::DISPLAY | controls::ASPECT)))
                        && let Some(row) = editor.row(p, row_id)
                    {
                        self.controls.borrow().set_row_data(index, row);
                    }
                }
            }
        }
    }

    fn present_aim(&self, pro: &Pro, p: &Profile) {
        for (i, value) in view::values(p).into_iter().enumerate() {
            if self.values.row_data(i) != Some(value) {
                self.values.set_row_data(i, value);
            }
        }
        pro.set_parts(view::parts(p, 1080.));
    }

    fn present_section(&self, pro: &Pro, p: &Profile) {
        let local = self.local.borrow();
        let modes = self.modes.borrow();
        let editor = self.editor(pro.get_category(), &local, &modes);
        let model = Rc::new(VecModel::from(
            editor
                .ids()
                .filter_map(|id| editor.row(p, id))
                .collect::<Vec<_>>(),
        ));
        self.controls.replace(model.clone());
        pro.set_controls(ModelRc::from(model));
        pro.set_rows(view::rows(p, pro.get_category()));
    }

    fn control(&self, id: &str) -> Option<(usize, Control)> {
        self.controls
            .borrow()
            .iter()
            .enumerate()
            .find(|(_, row)| row.id == id)
    }

    fn change_control(self: &Rc<Self>, id: &str, value: Option<f32>) {
        let Some(ui) = self.ui.upgrade() else { return };
        let pro = ui.global::<Pro>();
        let Some((_, row)) = self.control(id) else {
            return;
        };
        if let Some(value) = value {
            if !row.enabled || !value.is_finite() || row.kind == ControlKind::Text {
                return;
            }
            if id == controls::ASPECT {
                self.ratio.set(value.round().clamp(0., row.maximum) as u8);
                self.present(&pro, Present::Control(id));
                return;
            }
        } else if !row.set {
            return;
        }
        let value = value.map(|n| {
            if row.kind == ControlKind::Choice {
                n.round().clamp(row.minimum, row.maximum)
            } else {
                n
            }
        });
        let local = self.local.borrow();
        let modes = self.modes.borrow();
        let editor = self.editor(pro.get_category(), &local, &modes);
        self.update(value.is_some(), Present::Control(id), |data| {
            if let Some(p) = data.current() {
                editor.change(p, id, value);
            }
        });
    }

    fn select(&self, pro: &Pro, index: i32) {
        let players = self.players.borrow();
        let Some(player) = players.get(index as usize) else {
            return;
        };
        let profile = match player.read() {
            Ok(settings) => {
                pro.set_error(Default::default());
                Profile::from_player(&player.name, &settings)
            }
            Err(e) => {
                pro.set_error(e.to_string().into());
                Profile::default()
            }
        };
        pro.set_player(index);
        pro.set_available(view::model(profile.origins().map(|o| o.is_some())));
        self.selected.replace(profile);
    }

    fn refresh(&self, load: fn() -> Vec<sources::Player>) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let pro = ui.global::<Pro>();
        if self.store.lock().unwrap().is_none() {
            return;
        }
        let players = load();
        self.local.replace(
            players
                .iter()
                .filter(|player| player.is_local)
                .find_map(|player| {
                    player
                        .read()
                        .ok()
                        .map(|settings| Profile::from_player(&player.name, &settings))
                })
                .unwrap_or_default(),
        );
        let index = pro
            .get_player()
            .clamp(0, players.len().saturating_sub(1) as i32);
        pro.set_players(view::model(players.iter().map(|p| p.name.as_str().into())));
        self.players.replace(players);
        self.select(&pro, index);
        self.present(&pro, Present::Full);
    }

    fn load_modes(self: &Rc<Self>) {
        if self.loading_modes.replace(true) {
            return;
        }
        let (send, recv) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let modes = tokio::runtime::Builder::new_current_thread()
                .enable_io()
                .enable_time()
                .build()
                .ok()
                .and_then(|runtime| {
                    runtime.block_on(async {
                        let helper = csclient_native::helper::HelperClient::connect()
                            .await
                            .ok()?;
                        helper.resolution_list().await.ok()
                    })
                })
                .unwrap_or_default();
            let _ = send.send(modes);
        });
        let weak = Rc::downgrade(self);
        let _ = slint::spawn_local(async move {
            let modes = recv.await.unwrap_or_default();
            if let Some(s) = weak.upgrade() {
                s.loading_modes.set(false);
                s.modes
                    .replace(modes.into_iter().map(|m| (m.width, m.height)).collect());
                if let Some(ui) = s.ui.upgrade() {
                    s.present(&ui.global::<Pro>(), Present::Control(controls::ASPECT));
                }
            }
        });
    }
}

pub fn connect(ui: &MainWindow, paths: &AppPaths) -> Rc<Session> {
    let pro = ui.global::<Pro>();
    let store = match Store::open(&paths.user_data) {
        Ok(store) => Some(store),
        Err(e) => {
            pro.set_error(e.to_string().into());
            None
        }
    };
    let session = Rc::new(Session {
        ui: ui.as_weak(),
        store: Arc::new(Mutex::new(store)),
        timer: Timer::default(),
        players: RefCell::default(),
        selected: RefCell::default(),
        local: RefCell::default(),
        controls: RefCell::default(),
        origins: Rc::new(VecModel::from(vec![slint::SharedString::default(); 7])),
        values: Rc::new(VecModel::from(view::values(&Profile::default()))),
        modes: RefCell::default(),
        loading_modes: Cell::default(),
        ratio: Cell::new(1),
    });
    pro.set_origins(ModelRc::from(session.origins.clone()));
    pro.set_values(ModelRc::from(session.values.clone()));
    session.present(&pro, Present::Full);
    let s = session.clone();
    pro.on_refresh(move || {
        s.refresh(sources::players);
        s.load_modes();
    });
    let s = session.clone();
    pro.on_create(move || s.update(false, Present::Full, Profiles::create));
    let s = session.clone();
    pro.on_remove(move || s.update(false, Present::Full, Profiles::remove));
    let s = session.clone();
    pro.on_rename(move |name| s.update(false, Present::Full, |data| data.rename(&name)));
    let s = session.clone();
    pro.on_activate(move |i| s.update(false, Present::Full, |data| data.activate(i as usize)));
    let s = session.clone();
    pro.on_select_player(move |i| {
        if let Some(ui) = s.ui.upgrade() {
            s.select(&ui.global::<Pro>(), i);
        }
    });
    let s = session.clone();
    pro.on_copy_category(move |i| {
        s.update(false, Present::Full, |data| {
            if let Some(p) = data.current() {
                p.copy(&s.selected.borrow(), i);
            }
        })
    });
    let s = session.clone();
    pro.on_select_category(move |i| {
        if let Some(ui) = s.ui.upgrade()
            && (0..7).contains(&i)
        {
            let pro = ui.global::<Pro>();
            pro.set_category(i);
            let state = s.store.lock().unwrap();
            if let Some(p) = state
                .as_ref()
                .and_then(|store| store.data().perfis.iter().find(|p| p.ativo))
            {
                s.present_section(&pro, p);
            }
        }
    });
    let s = session.clone();
    pro.on_edit(move |field, value| {
        if field == 17 && value == 0. {
            return;
        }
        s.update(true, Present::Aim, |data| {
            if let Some(p) = data.current() {
                p.change(field, value);
            }
        })
    });
    let s = session.clone();
    pro.on_position(move |x, z| {
        s.update(true, Present::Aim, |data| {
            if let Some(p) = data.current() {
                p.change(20, x);
                p.change(21, z);
            }
        })
    });
    let s = session.clone();
    pro.on_set_control(move |id, value| s.change_control(&id, Some(value)));
    let s = session.clone();
    pro.on_unset(move |id| s.change_control(&id, None));
    let s = session.clone();
    pro.on_set_control_text(move |id, text| {
        if id != controls::LAUNCH || !s.control(&id).is_some_and(|(_, row)| row.enabled) {
            return;
        }
        s.update(true, Present::Control(&id), |data| {
            if let Some(p) = data.current() {
                s.editor(6, &Profile::default(), &[]).change_text(p, &text);
            }
        });
    });
    let s = session.clone();
    pro.on_clear_section(move |section| {
        s.update(false, Present::Full, |data| {
            if let Some(p) = data.current() {
                p.clear(section);
            }
        });
    });
    let s = session.clone();
    pro.on_bind(move |action, key| {
        s.update(false, Present::Binds, |data| {
            if let Some(p) = data.current() {
                binds::change(p, &action, Some(&binds::key_name(&key)));
            }
        });
    });
    let s = session.clone();
    pro.on_unbind(move |action| {
        s.update(false, Present::Binds, |data| {
            if let Some(p) = data.current() {
                binds::change(p, &action, None);
            }
        });
    });
    pro.on_key_name(|text| binds::key_name(&text).into());
    let s = session.clone();
    pro.on_import_crosshair(move |text| {
        let Some(aim) = csclient_steam::sharecode::import(&text) else {
            return false;
        };
        if s.store.lock().unwrap().is_none() {
            return false;
        }
        s.update(false, Present::Aim, |data| {
            if let Some(p) = data.current() {
                csclient_steam::sharecode::merge(domain::edit(&mut p.mira), aim);
            }
        });
        true
    });
    session
}
