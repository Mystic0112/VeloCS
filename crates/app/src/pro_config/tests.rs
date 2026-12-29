use super::*;
use crate::ui::{Nav, Screen};
use csclient_core::build_info::BuildInfo;
use slint::{
    Model, PhysicalSize, Rgb8Pixel,
    platform::{
        Platform, WindowAdapter,
        software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
    },
};

struct Headless(Rc<MinimalSoftwareWindow>);
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

#[test]
fn editor_saves_before_switch_and_on_exit() {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone()))).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(tmp.path(), &BuildInfo::dev()).unwrap();
    paths.create_dirs().unwrap();
    let ui = MainWindow::new().unwrap();
    let session = connect(&ui, &paths);
    let pro = ui.global::<Pro>();
    let s = session.clone();
    pro.on_refresh(move || s.refresh(sources::examples));
    ui.global::<Nav>().on_info(crate::screens::info);
    ui.global::<Nav>().set_current(Screen::ProConfig);
    ui.show().unwrap();
    let (w, h) = (1400, 864);
    window.set_size(PhysicalSize::new(w, h));
    let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
    window.draw_if_needed(|r| {
        r.render(&mut pixels, w as usize);
    });
    assert_eq!(pro.get_players().row_count(), 2);
    assert_eq!(pro.get_profiles().row_count(), 1);
    assert!(pixels.iter().any(|p| p.r != 0));
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(600., 345.);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    slint::platform::update_timers_and_animations();
    std::thread::sleep(Duration::from_millis(350));
    slint::platform::update_timers_and_animations();
    for i in 0..3 {
        pro.invoke_select_category(i);
        slint::platform::update_timers_and_animations();
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        window.draw_if_needed(|r| {
            r.render(&mut pixels, w as usize);
        });
        if i == 0 {
            assert!(
                pixels.iter().any(|p| p.g > 245 && p.b < 15 && p.r < 15),
                "mira invisível em {w}x{h}"
            );
        }
        if i == 2 {
            assert_eq!(pro.get_rows().row_count(), 9);
        }
    }
    assert!(pro.get_can_create());
    pro.invoke_select_category(2);
    pro.invoke_copy_category(2);
    let video = pro.get_controls();
    let shadows = video
        .iter()
        .position(|row| row.id == "setting.videocfg_shadow_quality")
        .unwrap();
    assert!(!video.row_data(shadows).unwrap().enabled);
    pro.invoke_set_control("r_fullscreen_gamma".into(), 100.);
    assert!(video.row_data(shadows).unwrap().enabled);

    pro.invoke_select_category(3);
    pro.invoke_copy_category(3);
    let hud = pro.get_controls();
    let color = hud.iter().position(|row| row.id == "cl_hud_color").unwrap();
    assert_eq!(hud.row_data(color).unwrap().value, 3.);
    pro.invoke_set_control("cl_hud_color".into(), 50.);
    assert_eq!(hud.row_data(color).unwrap().value, 11.);
    pro.invoke_unset("cl_hud_color".into());
    assert!(!hud.row_data(color).unwrap().set);
    assert!(hud.row_data(color).unwrap().enabled);
    assert_eq!(hud.row_data(color).unwrap().value, 0.);
    assert_eq!(pro.invoke_key_name(" ".into()), "space");
    assert_eq!(
        pro.invoke_key_name(char::from(slint::platform::Key::Escape).to_string().into()),
        ""
    );
    pro.invoke_bind("+jump".into(), "f1".into());
    assert_eq!(
        pro.get_binds()
            .iter()
            .find(|row| row.action == "+jump")
            .unwrap()
            .key,
        "f1"
    );
    assert!(pro.invoke_import_crosshair("cl_crosshairgap 2; cl_crosshairdot 1".into()));
    assert_eq!(pro.get_crosshair_code(), "");
    assert!(!pro.invoke_import_crosshair("bind f1 kill".into()));
    pro.invoke_select_category(0);
    pro.invoke_copy_category(0);
    let code = "CSvbPubOq37zTGqtsPTP5QTrp5CB4xFXiKRLfzJsm49ZRe";
    assert!(pro.invoke_import_crosshair(format!(" {code} ").into()));
    pro.invoke_edit(5, 123.);
    assert!(session.timer.running());
    pro.invoke_create();
    assert!(!session.timer.running());
    pro.invoke_position(-1., 1.5);
    session.flush().unwrap();
    let saved = Store::open(&paths.user_data).unwrap();
    let profiles = &saved.data().perfis;
    let mut expected = csclient_steam::sharecode::decode(code).unwrap();
    expected.cl_crosshaircolor_r = Some(123);
    assert_eq!(profiles[0].aim(), expected);
    assert_eq!(profiles[0].origins()[0], Some("Personalizado"));
    assert_eq!(
        profiles[1]
            .viewmodel
            .as_ref()
            .unwrap()
            .valores
            .viewmodel_offset_z,
        Some(1.5)
    );
    ui.hide().unwrap();
}

#[test]
fn shortcut_swaps_scroll_and_records_only_released_keys() {
    use csclient_steam::{gamecfg, settings::Settings};

    let mut p = Profile::default();
    binds::change(&mut p, "slot7", Some("f"));
    binds::change(&mut p, "+jump", Some("space"));
    binds::change(&mut p, "slot7", Some("space"));
    assert_eq!(Settings::from(&p).binds["f"], "+jump");
    assert_eq!(Settings::from(&p).binds["space"], "slot7");
    assert!(p.teclas_livres.is_empty());

    binds::change(&mut p, "+jump", Some("scroll"));
    assert_eq!(p.teclas_livres, ["f"]);
    assert_eq!(
        binds::rows(&p)
            .find(|row| row.action == "+jump")
            .unwrap()
            .key,
        "scroll"
    );
    binds::change(&mut p, "+jump", Some("mwheelup"));
    assert_eq!(p.teclas_livres, ["f", "mwheeldown"]);
    binds::change(&mut p, "slot8", Some("f"));
    binds::change(&mut p, "slot8", Some("mouse1"));
    binds::change(&mut p, "slot8", Some("F13"));
    assert_eq!(Settings::from(&p).binds["f"], "slot8");
    assert_eq!(p.teclas_livres, ["mwheeldown"]);
    binds::change(&mut p, "slot8", None);
    let cfg = gamecfg::generate(&Settings::from(&p), &p.teclas_livres, None);
    assert!(cfg.contains("unbind \"f\"") && cfg.contains("unbind \"mwheeldown\""));
    assert!(cfg.contains("bind \"mwheelup\" \"+jump\""));
}

#[test]
fn video_edits_compound_fields_and_derives_ratio_from_resolution() {
    use csclient_steam::{gamecfg, settings::Settings};

    let mut settings = Settings::default();
    settings.video.defaultres = Some(1920);
    settings.video.defaultresheight = Some(1080);
    settings.video.fullscreen = Some(true);
    settings.video.r_fullscreen_gamma = Some(2.2);
    settings.video.msaa_samples = Some(4);
    let mut p = Profile::from_player("Teste", &settings);
    let local = Profile::default();
    let editor = controls::Editor {
        section: 2,
        local: &local,
        modes: &[],
        ratio: 0,
    };
    assert_eq!(editor.row(&p, "r_fullscreen_gamma").unwrap().value, 93.);
    assert_eq!(editor.row(&p, controls::RESOLUTION).unwrap().value, -1.);
    editor.change(&mut p, controls::DISPLAY, Some(2.));
    let res = editor.row(&p, controls::RESOLUTION).unwrap();
    assert_eq!(res.options.row_data(0).unwrap(), "2560x2048");
    editor.change(&mut p, controls::RESOLUTION, Some(0.));
    editor.change(&mut p, "setting.msaa_samples", Some(1.));
    editor.change(&mut p, "r_fullscreen_gamma", Some(200.));
    let s = Settings::from(&p);
    assert_eq!(s.video.r_fullscreen_gamma, Some(1.));
    let video = gamecfg::video_keys(&s.video);
    assert_eq!(video["setting.fullscreen"], "0");
    assert_eq!(video["setting.nowindowborder"], "1");
    assert_eq!(video["setting.aspectratiomode"], "3");
    assert_eq!(video["setting.msaa_samples"], "0");
    assert_eq!(video["setting.r_csgo_cmaa_enable"], "1");
    assert!(editor.row(&p, "setting.mat_vsync").unwrap().enabled);
}

#[test]
fn general_uses_local_values_and_exports_only_profile_edits() {
    use csclient_steam::{gamecfg, settings::Settings};

    let mut settings = Settings::default();
    settings.mouse.sensitivity = Some(1.2);
    settings.mouse.volume = Some(0.25);
    settings.mouse.snd_voipvolume = Some(1.5);
    settings.mouse.voice_modenable = Some(false);
    settings.mouse.snd_mute_losefocus = Some(false);
    settings.mouse.launch_options = Some("-novid".into());
    let local = Profile::from_player("Local", &settings);
    let mut p = Profile::default();
    let editor = controls::Editor {
        section: 6,
        local: &local,
        modes: &[],
        ratio: 1,
    };
    assert_eq!(editor.row(&p, "snd_voipvolume").unwrap().value, 150.);
    assert_eq!(editor.row(&p, "snd_mute_losefocus").unwrap().value, 1.);
    assert!(!editor.row(&p, "snd_voipvolume").unwrap().set);
    let zoom = editor.row(&p, "zoom_sensitivity_ratio").unwrap();
    assert!(zoom.enabled && !zoom.set);
    assert_eq!(zoom.value, 1.);
    editor.change(&mut p, "sensitivity", Some(3000.));
    editor.change(&mut p, "snd_voipvolume", Some(250.));
    editor.change(&mut p, "voice_modenable", Some(2.));
    editor.change(&mut p, "snd_mute_losefocus", Some(0.));
    editor.change_text(&mut p, "-novid -w 1280");
    let s = Settings::from(&p);
    assert_eq!(s.mouse.sensitivity, Some(1000.));
    assert_eq!(s.mouse.snd_voipvolume, Some(2.));
    assert_eq!(s.mouse.volume, None);
    assert_eq!(s.mouse.voice_modenable, Some(true));
    assert_eq!(s.mouse.voice_vox, Some(true));
    assert_eq!(s.mouse.snd_mute_losefocus, Some(true));
    assert_eq!(gamecfg::launch_args(&s), ["-novid", "-w", "1280"]);
    editor.change(&mut p, "sensitivity", None);
    assert_eq!(editor.row(&p, "sensitivity").unwrap().value, 1.2);
    assert!(!editor.row(&p, "sensitivity").unwrap().set);
}

#[test]
fn manual_controls_are_editable_and_only_store_the_edited_field() {
    use csclient_steam::settings::Settings;

    let local = Profile::default();
    let mut profile = Profile::default();
    let editor = |section| controls::Editor {
        section,
        local: &local,
        modes: &[],
        ratio: 1,
    };
    for section in [2, 3, 4, 6] {
        let editor = editor(section);
        for id in editor.ids() {
            let row = editor.row(&profile, id).unwrap();
            assert!(row.enabled && !row.set, "{id}");
        }
    }

    let video = editor(2);
    video.change(&mut profile, "setting.mat_vsync", Some(1.));
    let mut expected = Settings::default();
    expected.video.mat_vsync = Some(true);
    assert_eq!(Settings::from(&profile).video, expected.video);
    let resolution = video.row(&profile, controls::RESOLUTION).unwrap();
    assert!(resolution.enabled && !resolution.set);
    video.change(&mut profile, controls::RESOLUTION, Some(resolution.value));
    let saved = Settings::from(&profile).video;
    assert_eq!(
        saved.defaultres.zip(saved.defaultresheight),
        Some((1920, 1080))
    );

    let mut copied = Profile::from_player("Teste", &expected);
    assert!(!video.row(&copied, controls::RESOLUTION).unwrap().enabled);
    assert!(
        !video
            .row(&copied, "setting.videocfg_shadow_quality")
            .unwrap()
            .enabled
    );
    let gamma = video.row(&copied, "r_fullscreen_gamma").unwrap();
    assert!(gamma.enabled && !gamma.set);
    assert_eq!(gamma.value, 93.);
    video.change(&mut copied, "r_fullscreen_gamma", Some(100.));
    let shadows = video
        .row(&copied, "setting.videocfg_shadow_quality")
        .unwrap();
    assert!(shadows.enabled && !shadows.set);
}

#[test]
fn profile_limit_and_names_are_enforced_for_new_edits() {
    let mut profiles = Profiles::default();
    for _ in 0..7 {
        profiles.create();
    }
    assert_eq!(profiles.perfis.len(), 5);
    assert!(!profiles.can_create());
    let name = "á".repeat(32);
    profiles.rename(&name);
    profiles.rename(&"á".repeat(33));
    profiles.rename("   ");
    assert_eq!(profiles.current().unwrap().nome, name);
    profiles.remove();
    assert!(profiles.can_create());
}
