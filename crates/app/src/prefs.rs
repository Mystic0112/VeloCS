use std::{env, io, path::Path, rc::Rc};

use anyhow::{Context, Result, ensure};
use csclient_core::{build_info::BuildInfo, paths::AppPaths};
use csclient_store::{STORE_FILE, Store};
use slint::ComponentHandle;
use windows_registry::{CURRENT_USER, Key};

use crate::ui::{GameMode, MainWindow, Settings, WindowsStartup};

const PREFS: &str = "prefs";
const MODE: &str = "mode";
const SATURATION: &str = "saturation";
const MINIMIZE: &str = "minimize-with-game";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "VeloCS";
const MINIMIZED: &str = " --start-minimized";

pub fn connect(ui: &MainWindow, build: &BuildInfo, paths: &AppPaths) {
    let settings = ui.global::<Settings>();
    settings.set_version(build.version.as_str().into());
    let version = format!("VeloCS {} ({})", build.version, build.release_channel);
    let weak = ui.as_weak();
    settings.on_copy_version(move || {
        if let Some(ui) = weak.upgrade() {
            let result =
                clipboard_win::set_clipboard(clipboard_win::formats::Unicode, version.as_str())
                    .map_err(|error| anyhow::anyhow!("falha ao copiar a versão: {error:?}"));
            report(&ui.global::<Settings>(), result);
        }
    });

    match read_startup(CURRENT_USER, RUN) {
        Ok(mode) => settings.set_windows_startup(mode),
        Err(error) => report(&settings, Err(error.into())),
    }
    let weak = ui.as_weak();
    settings.on_change_windows_startup(move |mode| {
        if let Some(ui) = weak.upgrade() {
            let settings = ui.global::<Settings>();
            let result = (|| {
                let current = read_startup(CURRENT_USER, RUN)?;
                if current != mode {
                    write_startup(CURRENT_USER, RUN, &env::current_exe()?, mode)?;
                }
                Ok(())
            })();
            let read = read_startup(CURRENT_USER, RUN);
            if let Ok(current) = read.as_ref() {
                settings.set_windows_startup(*current);
            }
            report(&settings, result.and(read.map(drop).map_err(Into::into)));
        }
    });

    let store = match Store::open(&paths.user_data.join(STORE_FILE)).context("preferências locais")
    {
        Ok(store) => Rc::new(store),
        Err(error) => {
            report(&settings, Err(error));
            return;
        }
    };
    load(&settings, &store);

    let weak = ui.as_weak();
    let db = Rc::clone(&store);
    settings.on_change_mode(move |mode| {
        if let Some(ui) = weak.upgrade() {
            let settings = ui.global::<Settings>();
            let result = db.kv_put(PREFS, MODE, &mode_name(mode)).map(|()| {
                settings.set_mode(mode);
            });
            report(&settings, result.map_err(Into::into));
        }
    });
    let weak = ui.as_weak();
    let db = Rc::clone(&store);
    settings.on_change_saturation(move |value| {
        if let Some(ui) = weak.upgrade() {
            let settings = ui.global::<Settings>();
            let result = (|| {
                ensure!(valid_saturation(value), "use 0 ou um valor entre 50 e 100");
                db.kv_put(PREFS, SATURATION, &value)?;
                settings.set_saturation(value);
                Ok(())
            })();
            report(&settings, result);
        }
    });
    let weak = ui.as_weak();
    settings.on_change_minimize_with_game(move |value| {
        if let Some(ui) = weak.upgrade() {
            let settings = ui.global::<Settings>();
            let result = store.kv_put(PREFS, MINIMIZE, &value).map(|()| {
                settings.set_minimize_with_game(value);
            });
            report(&settings, result.map_err(Into::into));
        }
    });
}

fn load(settings: &Settings<'_>, store: &Store) {
    match store.kv_get::<String>(PREFS, MODE) {
        Ok(Some(value)) => {
            let mode = match value.as_str() {
                "gamersclub" => GameMode::Gamersclub,
                "faceit" => GameMode::Faceit,
                _ => GameMode::Steam,
            };
            settings.set_mode(mode);
        }
        Ok(None) => {}
        Err(error) => report(settings, Err(error.into())),
    }
    match store.kv_get::<i32>(PREFS, SATURATION) {
        Ok(Some(value)) if valid_saturation(value) => settings.set_saturation(value),
        Ok(_) => {}
        Err(error) => report(settings, Err(error.into())),
    }
    match store.kv_get::<bool>(PREFS, MINIMIZE) {
        Ok(Some(value)) => settings.set_minimize_with_game(value),
        Ok(None) => {}
        Err(error) => report(settings, Err(error.into())),
    }
}

fn mode_name(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Steam => "steam",
        GameMode::Gamersclub => "gamersclub",
        GameMode::Faceit => "faceit",
    }
}

fn valid_saturation(value: i32) -> bool {
    value == 0 || (50..=100).contains(&value)
}

fn report(settings: &Settings<'_>, result: Result<()>) {
    match result {
        Ok(()) => settings.set_error("".into()),
        Err(error) => {
            tracing::warn!(%error, "falha nas configurações");
            settings.set_error(error.to_string().into());
        }
    }
}

fn read_startup(root: &Key, path: &str) -> io::Result<WindowsStartup> {
    match root.open(path).and_then(|key| key.get_string(VALUE)) {
        Ok(command) if command.trim_end().ends_with(MINIMIZED) => Ok(WindowsStartup::Minimized),
        Ok(_) => Ok(WindowsStartup::Open),
        Err(error) => {
            let error = io::Error::from(error);
            if error.kind() == io::ErrorKind::NotFound {
                Ok(WindowsStartup::Off)
            } else {
                Err(error)
            }
        }
    }
}

fn write_startup(root: &Key, path: &str, exe: &Path, mode: WindowsStartup) -> io::Result<()> {
    let key = root.create(path)?;
    match startup_command(exe, mode) {
        Some(command) => key.set_string(VALUE, &command)?,
        None => match key.remove_value(VALUE).map_err(io::Error::from) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        },
    }
    Ok(())
}

fn startup_command(exe: &Path, mode: WindowsStartup) -> Option<String> {
    let suffix = match mode {
        WindowsStartup::Off => return None,
        WindowsStartup::Open => "",
        WindowsStartup::Minimized => MINIMIZED,
    };
    Some(format!("\"{}\"{suffix}", exe.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_command_quotes_the_path() {
        let exe = Path::new(r"C:\Program Files\VeloCS\app.exe");
        assert_eq!(startup_command(exe, WindowsStartup::Off), None);
        assert_eq!(
            startup_command(exe, WindowsStartup::Open).as_deref(),
            Some(r#""C:\Program Files\VeloCS\app.exe""#)
        );
        assert_eq!(
            startup_command(exe, WindowsStartup::Minimized).as_deref(),
            Some(r#""C:\Program Files\VeloCS\app.exe" --start-minimized"#)
        );
    }

    #[test]
    fn preferences_use_a_temporary_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STORE_FILE);
        let db = Store::open(&path).unwrap();
        assert_eq!(db.kv_get::<String>(PREFS, MODE).unwrap(), None);
        db.kv_put(PREFS, MODE, &mode_name(GameMode::Faceit))
            .unwrap();
        db.kv_put(PREFS, SATURATION, &70).unwrap();
        db.kv_put(PREFS, MINIMIZE, &true).unwrap();
        drop(db);
        let db = Store::open(&path).unwrap();
        assert_eq!(
            db.kv_get::<String>(PREFS, MODE).unwrap().as_deref(),
            Some("faceit")
        );
        assert_eq!(db.kv_get::<i32>(PREFS, SATURATION).unwrap(), Some(70));
        assert_eq!(db.kv_get::<bool>(PREFS, MINIMIZE).unwrap(), Some(true));
        assert!([0, 50, 100].into_iter().all(valid_saturation));
        assert!([-1, 1, 49, 101].into_iter().all(|v| !valid_saturation(v)));
    }
}
