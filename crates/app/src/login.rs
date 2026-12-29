use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use csclient_backend::auth::{
    Account, Auth, AuthError, Dpapi, LOGIN_TIMEOUT, Provider, STORE_FILE,
};
use csclient_core::paths::AppPaths;
use slint::{ComponentHandle, Weak};
use tokio::{
    runtime::Handle,
    sync::{Mutex as AsyncMutex, oneshot},
};
use windows::{
    Win32::{
        Foundation::HWND,
        UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
    },
    core::{HSTRING, PCWSTR, w},
};

use crate::ui::{Login, LoginView, MainWindow};

const PROVIDER_ENABLED: bool = false;

type BrowserOpener = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
struct Controller {
    ui: Weak<MainWindow>,
    runtime: Handle,
    auth: Arc<AsyncMutex<Result<Auth, AuthError>>>,
    enabled: bool,
    open_browser: BrowserOpener,
    pending_url: Arc<Mutex<Option<String>>>,
}

pub fn connect(ui: &MainWindow, runtime: Handle, paths: &AppPaths) {
    connect_with_provider(ui, runtime, paths, PROVIDER_ENABLED, open_browser);
}

fn connect_with_provider(
    ui: &MainWindow,
    runtime: Handle,
    paths: &AppPaths,
    enabled: bool,
    open_browser: impl Fn(&str) + Send + Sync + 'static,
) {
    let login = ui.global::<Login>();
    login.set_provider_enabled(enabled);
    // O login usa um diretório próprio, inclusive no canal stable.
    let database = paths.user_data.with_file_name("VeloCS").join(STORE_FILE);
    let auth = Provider::csclient().and_then(|provider| Auth::new(provider, database, Dpapi));
    let controller = Controller {
        ui: ui.as_weak(),
        runtime,
        auth: Arc::new(AsyncMutex::new(auth)),
        enabled,
        open_browser: Arc::new(open_browser),
        pending_url: Arc::default(),
    };
    let cancellation = Rc::new(RefCell::new(None::<oneshot::Sender<()>>));

    let handle = controller.clone();
    login.on_show_for_account(move || {
        if let Some(ui) = handle.ui.upgrade() {
            let login = ui.global::<Login>();
            if !login.get_presented() {
                login.set_presented(true);
                handle.check_session(&login);
            }
        }
    });

    let handle = controller.clone();
    login.on_check_session(move || {
        if let Some(ui) = handle.ui.upgrade() {
            handle.check_session(&ui.global::<Login>());
        }
    });

    let handle = controller.clone();
    let cancel = cancellation.clone();
    login.on_start(move || {
        let Some(ui) = handle.ui.upgrade() else {
            return;
        };
        let login = ui.global::<Login>();
        if !handle.enabled || !login.get_presented() || login.get_busy() {
            return;
        }
        let (sender, receiver) = oneshot::channel();
        cancel.replace(Some(sender));
        login.set_view(LoginView::Waiting);
        login.set_busy(true);
        let task = handle.clone();
        handle.runtime.spawn(async move {
            let result = task.sign_in(receiver).await;
            task.complete(result.map(Some));
        });
    });

    let weak = ui.as_weak();
    login.on_cancel(move || {
        if let Some(ui) = weak.upgrade() {
            let login = ui.global::<Login>();
            if login.get_view() == LoginView::Waiting
                && cancellation
                    .take()
                    .is_some_and(|sender| sender.send(()).is_ok())
            {
                login.set_view(LoginView::Cancelled);
            }
        }
    });

    let handle = controller.clone();
    login.on_reopen(move || {
        if let Some(ui) = handle.ui.upgrade()
            && ui.global::<Login>().get_view() == LoginView::Waiting
        {
            handle.open_pending();
        }
    });

    let handle = controller;
    login.on_logout(move || {
        let Some(ui) = handle.ui.upgrade() else {
            return;
        };
        let login = ui.global::<Login>();
        if login.get_busy() || login.get_view() != LoginView::Connected {
            return;
        }
        login.set_busy(true);
        let task = handle.clone();
        handle.runtime.spawn(async move {
            let mut auth = task.auth.lock().await;
            let result = match auth.as_mut() {
                Ok(auth) => auth.logout().await.map(|()| None),
                Err(_) => Err(AuthError::Provider),
            };
            task.complete(result);
        });
    });

    let weak = ui.as_weak();
    login.on_continue_offline(move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<Login>().set_presented(false);
        }
    });
}

impl Controller {
    fn check_session(&self, login: &Login<'_>) {
        if !self.enabled || !login.get_presented() || login.get_busy() {
            return;
        }
        login.set_busy(true);
        let task = self.clone();
        self.runtime.spawn(async move {
            let mut auth = task.auth.lock().await;
            let result = match auth.as_mut() {
                Ok(auth) => auth.session().await,
                Err(_) => Err(AuthError::Provider),
            };
            task.complete(result);
        });
    }

    async fn sign_in(&self, mut cancel: oneshot::Receiver<()>) -> Result<Account, AuthError> {
        let mut auth = self.auth.lock().await;
        let auth = auth.as_mut().map_err(|_| AuthError::Provider)?;
        let attempt = tokio::select! {
            biased;
            _ = &mut cancel => return Err(AuthError::Cancelled),
            result = auth.begin(LOGIN_TIMEOUT) => result?,
        };
        if let Ok(mut url) = self.pending_url.lock() {
            *url = Some(attempt.authorize_url().to_owned());
        }
        let task = self.clone();
        self.ui
            .upgrade_in_event_loop(move |ui| {
                if ui.global::<Login>().get_view() == LoginView::Waiting {
                    task.open_pending();
                }
            })
            .map_err(|_| AuthError::Cancelled)?;
        let result = auth.finish(attempt, cancel).await;
        if let Ok(mut url) = self.pending_url.lock() {
            *url = None;
        }
        result
    }

    fn open_pending(&self) {
        let url = self.pending_url.lock().ok().and_then(|url| url.clone());
        if let Some(url) = url {
            (self.open_browser)(&url);
        }
    }

    fn complete(&self, result: Result<Option<Account>, AuthError>) {
        let _ = self.ui.upgrade_in_event_loop(move |ui| {
            let login = ui.global::<Login>();
            if let Ok(Some(account)) = &result {
                let delay = account
                    .expires_at
                    .duration_since(SystemTime::now())
                    .unwrap_or_default();
                let delay = delay.clamp(Duration::from_secs(1), Duration::from_secs(24 * 60 * 60));
                login.set_refresh_in(delay.as_millis() as i64);
                login.set_account_name(account.name.as_str().into());
            } else {
                login.set_account_name("".into());
            }
            login.set_view(view(&result));
            login.set_busy(false);
        });
    }
}

fn view(result: &Result<Option<Account>, AuthError>) -> LoginView {
    match result {
        Ok(Some(_)) => LoginView::Connected,
        Ok(None) => LoginView::Disconnected,
        Err(AuthError::Cancelled | AuthError::Denied | AuthError::StateMismatch) => {
            LoginView::Cancelled
        }
        Err(AuthError::TimedOut) => LoginView::TimedOut,
        Err(AuthError::Offline) => LoginView::Offline,
        Err(AuthError::Expired) => LoginView::Expired,
        Err(_) => LoginView::Failed,
    }
}

fn open_browser(url: &str) {
    let url = HSTRING::from(url);
    // SAFETY: The verb and URL are NUL-terminated UTF-16 and live through the call.
    // The null owner, arguments, and working directory are supported by the shell.
    let opened = unsafe {
        ShellExecuteW(
            Some(HWND::default()),
            w!("open"),
            PCWSTR(url.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if opened.0 as isize <= 32 {
        tracing::warn!("Could not open the default browser for OAuth");
    }
}

#[cfg(test)]
mod tests {
    use csclient_core::build_info::BuildInfo;
    use slint::{
        EventLoopError, PhysicalSize,
        platform::{
            EventLoopProxy, Platform, WindowAdapter,
            software_renderer::{MinimalSoftwareWindow, RepaintBufferType},
        },
    };
    use tokio::{runtime::Runtime, sync::mpsc};

    use crate::ui::{Benchmark, Fps, FpsView, Nav, Screen};

    use super::*;

    #[derive(Default)]
    struct Headless {
        events: Option<TestEventProxy>,
    }

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer))
        }

        fn new_event_loop_proxy(&self) -> Option<Box<dyn EventLoopProxy>> {
            self.events
                .clone()
                .map(|events| Box::new(events) as Box<dyn EventLoopProxy>)
        }
    }

    type UiEvent = Box<dyn FnOnce() + Send>;

    #[derive(Clone)]
    struct TestEventProxy(mpsc::UnboundedSender<UiEvent>);

    impl EventLoopProxy for TestEventProxy {
        fn quit_event_loop(&self) -> Result<(), EventLoopError> {
            Err(EventLoopError::NoEventLoopProvider)
        }

        fn invoke_from_event_loop(&self, event: UiEvent) -> Result<(), EventLoopError> {
            self.0
                .send(event)
                .map_err(|_| EventLoopError::EventLoopTerminated)
        }
    }

    fn test_runtime() -> Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn dispatch_next(runtime: &Runtime, events: &mut mpsc::UnboundedReceiver<UiEvent>) {
        let event = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .expect("login did not post a UI event")
                .expect("test UI event queue closed")
        });
        event();
    }

    #[test]
    fn local_features_work_without_presenting_login() {
        slint::platform::set_platform(Box::new(Headless::default())).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path(), &BuildInfo::dev()).unwrap();
        paths.create_dirs().unwrap();
        let runtime = test_runtime();
        let ui = MainWindow::new().unwrap();
        let nav = ui.global::<Nav>();
        nav.on_info(crate::screens::info);
        crate::benchmark::connect(&ui);
        // Simulate a local FPS+ refresh without reaching the system service pipe.
        let weak = ui.as_weak();
        let fps = ui.global::<Fps>();
        fps.on_refresh(move || {
            weak.unwrap()
                .global::<Fps>()
                .set_view(FpsView::ServiceMissing);
        });
        connect(&ui, runtime.handle().clone(), &paths);
        ui.show().unwrap();

        let login = ui.global::<Login>();
        assert!(!login.get_presented());
        assert!(!login.get_provider_enabled());
        nav.set_current(crate::screens::from_path("/fps").unwrap());
        assert_eq!(nav.get_current(), Screen::Fps);
        fps.invoke_refresh();
        assert_eq!(fps.get_view(), FpsView::ServiceMissing);
        assert!(!fps.get_busy());
        let benchmark = ui.global::<Benchmark>();
        assert!(benchmark.get_command().starts_with("map_workshop "));
        benchmark.invoke_cancel();
        assert!(benchmark.get_status().contains("cancelada"));
        nav.set_current(crate::screens::from_path("/pro-config").unwrap());
        assert_eq!(nav.get_current(), Screen::ProConfig);
        assert!(!login.get_presented());

        login.invoke_show_for_account();
        assert!(login.get_presented());
        login.invoke_start();
        assert_eq!(login.get_view(), LoginView::Disconnected);
        assert!(!login.get_busy());
        login.invoke_continue_offline();
        assert!(!login.get_presented());
        assert_eq!(nav.get_current(), Screen::ProConfig);
        assert!(!dir.path().join("VeloCS").exists());
        ui.hide().unwrap();
    }

    #[test]
    fn session_results_map_to_their_screen_states() {
        let account = Account {
            name: "Conta de exemplo".into(),
            expires_at: SystemTime::now(),
        };
        assert_eq!(view(&Ok(Some(account))), LoginView::Connected);
        assert_eq!(view(&Ok(None)), LoginView::Disconnected);
        assert_eq!(view(&Err(AuthError::Denied)), LoginView::Cancelled);
        assert_eq!(view(&Err(AuthError::Cancelled)), LoginView::Cancelled);
        assert_eq!(view(&Err(AuthError::StateMismatch)), LoginView::Cancelled);
        assert_eq!(view(&Err(AuthError::TimedOut)), LoginView::TimedOut);
        assert_eq!(view(&Err(AuthError::Offline)), LoginView::Offline);
        assert_eq!(view(&Err(AuthError::Expired)), LoginView::Expired);
        assert_eq!(view(&Err(AuthError::CodeRejected)), LoginView::Failed);
        assert_eq!(view(&Err(AuthError::Response)), LoginView::Failed);
        assert_eq!(view(&Err(AuthError::Provider)), LoginView::Failed);
    }

    #[test]
    fn enabled_login_reopens_cancels_retries_and_runs_session_actions() {
        let (sender, mut events) = mpsc::unbounded_channel();
        slint::platform::set_platform(Box::new(Headless {
            events: Some(TestEventProxy(sender)),
        }))
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(dir.path(), &BuildInfo::dev()).unwrap();
        let runtime = test_runtime();
        let ui = MainWindow::new().unwrap();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&opened);
        connect_with_provider(&ui, runtime.handle().clone(), &paths, true, move |url| {
            recorded.lock().unwrap().push(url.to_owned());
        });
        let login = ui.global::<Login>();
        assert!(login.get_provider_enabled());
        assert!(!login.get_presented());

        login.invoke_show_for_account();
        assert!(login.get_presented());
        assert!(login.get_busy());
        dispatch_next(&runtime, &mut events);
        assert_eq!(login.get_view(), LoginView::Disconnected);
        assert!(!login.get_busy());
        assert!(dir.path().join("VeloCS").join(STORE_FILE).is_file());

        login.invoke_start();
        assert_eq!(login.get_view(), LoginView::Waiting);
        assert!(login.get_busy());
        dispatch_next(&runtime, &mut events);
        let first_url = opened.lock().unwrap().first().unwrap().clone();
        assert!(first_url.starts_with("https://csclient-placeholder.invalid/authorize?"));
        login.invoke_reopen();
        assert_eq!(*opened.lock().unwrap(), [first_url.clone(), first_url]);

        login.invoke_cancel();
        assert_eq!(login.get_view(), LoginView::Cancelled);
        dispatch_next(&runtime, &mut events);
        assert_eq!(login.get_view(), LoginView::Cancelled);
        assert!(!login.get_busy());
        login.invoke_reopen();
        assert_eq!(opened.lock().unwrap().len(), 2);

        login.invoke_start();
        assert_eq!(login.get_view(), LoginView::Waiting);
        assert!(login.get_busy());
        dispatch_next(&runtime, &mut events);
        assert_eq!(opened.lock().unwrap().len(), 3);
        login.invoke_cancel();
        dispatch_next(&runtime, &mut events);
        assert_eq!(login.get_view(), LoginView::Cancelled);
        assert!(!login.get_busy());

        login.invoke_check_session();
        assert!(login.get_busy());
        dispatch_next(&runtime, &mut events);
        assert_eq!(login.get_view(), LoginView::Disconnected);
        assert!(!login.get_busy());

        // Exercise the Connected-only action with an empty store, so logout has nothing to revoke.
        login.set_view(LoginView::Connected);
        login.set_account_name("Conta de exemplo".into());
        login.invoke_logout();
        assert!(login.get_busy());
        dispatch_next(&runtime, &mut events);
        assert_eq!(login.get_view(), LoginView::Disconnected);
        assert!(login.get_account_name().is_empty());
        assert!(!login.get_busy());

        login.invoke_continue_offline();
        assert!(!login.get_presented());
        login.invoke_check_session();
        assert!(!login.get_busy());
    }

    #[test]
    #[ignore = "writes raw RGBA screenshots to VELOCS_SHOTS when set"]
    fn render_login_screens() {
        let Some(output) = std::env::var_os("VELOCS_SHOTS") else {
            return;
        };
        let output = std::path::PathBuf::from(output);
        std::fs::create_dir_all(&output).unwrap();
        slint::platform::set_platform(Box::new(Headless::default())).unwrap();

        let ui = MainWindow::new().unwrap();
        ui.global::<Nav>().on_info(crate::screens::info);
        let login = ui.global::<Login>();
        login.set_presented(true);
        login.set_account_name("Conta de exemplo".into());
        let size = PhysicalSize::new(1100, 700);
        ui.window().set_size(size);

        let states = [
            (LoginView::Disconnected, "disconnected"),
            (LoginView::Waiting, "waiting"),
            (LoginView::Connected, "connected"),
            (LoginView::Cancelled, "cancelled"),
            (LoginView::TimedOut, "timed-out"),
            (LoginView::Offline, "offline"),
            (LoginView::Expired, "expired"),
            (LoginView::Failed, "failed"),
        ];
        for (enabled, suffix) in [(true, "on"), (false, "off")] {
            login.set_provider_enabled(enabled);
            for (view, state) in states {
                login.set_view(view);
                let rgba = ui.window().take_snapshot().unwrap();
                assert_eq!((rgba.width(), rgba.height()), (size.width, size.height));
                let path = output.join(format!(
                    "{state}-{suffix}-{}x{}.rgba",
                    size.width, size.height
                ));
                std::fs::write(path, rgba.as_bytes()).unwrap();
            }
        }
    }
}
