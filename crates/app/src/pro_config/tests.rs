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
    for (w, h) in [(900, 560), (1400, 864)] {
        window.set_size(PhysicalSize::new(w, h));
        let mut pixels = vec![Rgb8Pixel::default(); (w * h) as usize];
        window.draw_if_needed(|r| {
            r.render(&mut pixels, w as usize);
        });
        assert_eq!(pro.get_players().row_count(), 2);
        assert_eq!(pro.get_profiles().row_count(), 1);
        assert!(pixels.iter().any(|p| p.r != 0));
    }
    use slint::platform::{PointerEventButton, WindowEvent};
    let position = slint::LogicalPosition::new(320., 264.);
    let button = PointerEventButton::Left;
    window.dispatch_event(WindowEvent::PointerPressed { position, button });
    window.dispatch_event(WindowEvent::PointerReleased { position, button });
    slint::platform::update_timers_and_animations();
    std::thread::sleep(Duration::from_millis(350));
    slint::platform::update_timers_and_animations();
    for (w, h) in [(1400, 864), (900, 560)] {
        window.set_size(PhysicalSize::new(w, h));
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
    }
    pro.invoke_select_category(0);
    pro.invoke_copy_category(0);
    pro.invoke_edit(5, 123.);
    assert!(session.timer.running());
    pro.invoke_create();
    assert!(!session.timer.running());
    pro.invoke_position(-1., 1.5);
    session.flush().unwrap();
    let saved = Store::open(&paths.user_data).unwrap();
    let profiles = &saved.data().perfis;
    assert_eq!(profiles[0].aim().cl_crosshaircolor_r, Some(123));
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
