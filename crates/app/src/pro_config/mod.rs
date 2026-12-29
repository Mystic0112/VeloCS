mod domain;
mod geometry;
mod sources;
mod storage;
#[cfg(test)]
mod tests;
mod view;

use crate::ui::{MainWindow, Pro};
use csclient_core::paths::AppPaths;
use domain::{Profile, Profiles};
use slint::{ComponentHandle, Timer, TimerMode, Weak};
use std::{cell::RefCell, rc::Rc, time::Duration};
use storage::{Error, Store};

pub struct Session {
    ui: Weak<MainWindow>,
    store: RefCell<Option<Store>>,
    timer: Timer,
    players: RefCell<Vec<sources::Player>>,
    selected: RefCell<Profile>,
}

impl Session {
    pub fn flush(&self) -> Result<(), Error> {
        if let Some(store) = self.store.borrow_mut().as_mut() {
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

    fn update(self: &Rc<Self>, delayed: bool, change: impl FnOnce(&mut Profiles)) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let pro = ui.global::<Pro>();
        {
            let mut state = self.store.borrow_mut();
            let Some(store) = state.as_mut() else {
                return;
            };
            store.update(change);
        }
        self.present(&pro, !delayed);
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

    fn present(&self, pro: &Pro, full: bool) {
        let state = self.store.borrow();
        let Some(store) = state.as_ref() else {
            return;
        };
        let profiles = &store.data().perfis;
        let Some(p) = profiles.iter().find(|p| p.ativo) else {
            return;
        };
        pro.set_values(view::controls(p));
        pro.set_parts(view::parts(p, 1080.));
        pro.set_origins(view::model(
            p.origins()
                .map(|name| name.unwrap_or("Padrão do jogo").into()),
        ));
        if full {
            pro.set_rows(view::rows(p, pro.get_category()));
            pro.set_name(p.nome.as_str().into());
            pro.set_profiles(view::model(profiles.iter().map(view::item)));
        }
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
        if self.store.borrow().is_none() {
            return;
        }
        let players = load();
        let index = pro
            .get_player()
            .clamp(0, players.len().saturating_sub(1) as i32);
        pro.set_players(view::model(players.iter().map(|p| p.name.as_str().into())));
        self.players.replace(players);
        self.select(&pro, index);
        self.present(&pro, true);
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
        store: RefCell::new(store),
        timer: Timer::default(),
        players: RefCell::default(),
        selected: RefCell::default(),
    });
    let s = session.clone();
    pro.on_refresh(move || s.refresh(sources::players));
    let s = session.clone();
    pro.on_create(move || s.update(false, Profiles::create));
    let s = session.clone();
    pro.on_remove(move || s.update(false, Profiles::remove));
    let s = session.clone();
    pro.on_rename(move |name| s.update(false, |data| data.rename(&name)));
    let s = session.clone();
    pro.on_activate(move |i| s.update(false, |data| data.activate(i as usize)));
    let s = session.clone();
    pro.on_select_player(move |i| {
        if let Some(ui) = s.ui.upgrade() {
            s.select(&ui.global::<Pro>(), i);
        }
    });
    let s = session.clone();
    pro.on_copy_category(move |i| {
        s.update(false, |data| {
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
            s.present(&pro, true);
        }
    });
    let s = session.clone();
    pro.on_edit(move |field, value| {
        if field == 17 && value == 0. {
            return;
        }
        s.update(true, |data| {
            if let Some(p) = data.current() {
                p.change(field, value);
            }
        })
    });
    let s = session.clone();
    pro.on_position(move |x, z| {
        s.update(true, |data| {
            if let Some(p) = data.current() {
                p.change(20, x);
                p.change(21, z);
            }
        })
    });
    session
}
