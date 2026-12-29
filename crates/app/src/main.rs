#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod benchmark;
mod community;
mod fps;
mod instance;
mod login;
mod play;
mod prefs;
mod pro_config;
mod screens;
mod search;
mod window;

use std::env;

use anyhow::{Context, Result};
use csclient_core::{build_info::BuildInfo, launch::Launch, logging, paths::AppPaths};
use slint::ComponentHandle;
use tracing::{error, info, warn};

use instance::Instance;

#[allow(clippy::undocumented_unsafe_blocks)]
mod ui {
    slint::include_modules!();
}
use ui::{Backend, MainWindow, Nav};

fn main() -> Result<()> {
    let exe = env::current_exe().context("caminho do executável")?;
    let app_dir = exe.parent().context("pasta do executável")?;
    let build = BuildInfo::load(&app_dir.join("resources"))?;
    let paths = AppPaths::from_env(&build)?;
    paths.create_dirs()?;
    let _log_guard = logging::init(&paths.logs)?;

    let result = run(&build, &paths);
    if let Err(e) = &result {
        error!("encerrado com erro: {e:#}");
    }
    result
}

fn run(build: &BuildInfo, paths: &AppPaths) -> Result<()> {
    let args: Vec<String> = env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let launch = Launch::from_args(&args);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let pipe = instance::pipe_name(&build.data_dir_name());
    let server = match runtime.block_on(instance::acquire(&pipe, &launch))? {
        Instance::First(server) => server,
        Instance::Forwarded => {
            info!("já havia uma instância aberta; pedido repassado");
            return Ok(());
        }
    };
    info!(version = %build.version, channel = %build.release_channel, "iniciando");

    let ui = MainWindow::new()?;
    let backend = ui.global::<Backend>();
    backend.set_version(build.version.as_str().into());
    backend.set_channel(build.release_channel.as_str().into());
    backend.set_data_dir(paths.user_data.to_string_lossy().as_ref().into());
    ui.global::<Nav>().on_info(screens::info);

    benchmark::connect(&ui);
    let profiles = pro_config::connect(&ui, paths);
    fps::connect(&ui, runtime.handle().clone());
    prefs::connect(&ui, build, paths);
    play::connect(&ui, runtime.handle());
    search::connect(&ui);
    login::connect(&ui, runtime.handle().clone(), paths);

    navigate(&ui, &launch);
    community::connect(&ui, paths, runtime.handle());
    ui.show()?;
    if launch.background {
        ui.window().set_minimized(true);
    } else {
        ui.invoke_community_screen_opened(ui.global::<Nav>().get_current());
    }

    let weak = ui.as_weak();
    runtime.spawn(instance::serve(server, pipe, move |launch| {
        let queued = weak.upgrade_in_event_loop(move |ui| {
            navigate(&ui, &launch);
            if !launch.background {
                window::bring_to_front(ui.window());
                ui.invoke_community_screen_opened(ui.global::<Nav>().get_current());
            }
        });
        if let Err(e) = queued {
            warn!("pedido de outra instância descartado: {e}");
        }
    }));

    let result = slint::run_event_loop();
    profiles.flush()?;
    result?;
    info!("encerrado");
    Ok(())
}

fn navigate(ui: &MainWindow, launch: &Launch) {
    let Some(route) = launch.route() else { return };
    match screens::from_path(&route) {
        Some(screen) => ui.global::<Nav>().set_current(screen),
        None => warn!(route, "deep link para tela desconhecida"),
    }
}
