use std::{fs, io, path::Path, time::Duration};

use windows_registry::Key;

use crate::{
    locate::{CS2_APP_ID, library_folders},
    registry::is_missing,
    vdf,
};

pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
const TIMEOUT: Duration = Duration::from_secs(180);
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);
const STEAM_CLOSED: Duration = Duration::from_secs(5);
const MAX_ATTEMPTS: u8 = 3;
pub const FPS_BUSY: &str = "O FPS+ está ocupado.";

#[derive(Debug, Clone, Copy, Default)]
pub struct Reading {
    pub steam_open: bool,
    pub signed_in: bool,
    pub installed: bool,
    pub update_required: bool,
    pub updating: bool,
    pub running: Option<bool>,
}

pub fn read_apps(reading: &mut Reading, root: &Key, steam_key: &str, base: Option<&Path>) {
    let apps = format!(r"{steam_key}\Apps\{CS2_APP_ID}");
    let key = root.open(&apps).map_err(io::Error::from);
    let flag = |name| {
        let value = match &key {
            Ok(key) => key.get_u32(name).map_err(io::Error::from),
            Err(error) if is_missing(error) => return Some(false),
            Err(_) => return None,
        };
        match value {
            Ok(value) => Some(value != 0),
            Err(error) if is_missing(&error) => Some(false),
            Err(error) => {
                tracing::warn!(%error, name, "falha ao ler estado do CS2");
                None
            }
        }
    };
    let flags = base.and_then(manifest_flags).unwrap_or_default();
    reading.installed = flag("Installed") == Some(true) || flags & 4 != 0;
    reading.updating = flag("Updating") == Some(true);
    reading.update_required = flags & 2 != 0;
    reading.running = flag("Running");
}

fn manifest_flags(base: &Path) -> Option<u32> {
    for library in library_folders(base) {
        let manifest = library
            .join("steamapps")
            .join(format!("appmanifest_{CS2_APP_ID}.acf"));
        let bytes = match fs::read(&manifest) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => {
                tracing::warn!(%error, path = %manifest.display(), "falha ao ler manifest do CS2");
                continue;
            }
        };
        if let Ok(doc) = vdf::parse_bytes(&bytes)
            && let Some(flags) = doc
                .get_str(&["AppState", "StateFlags"])
                .and_then(|s| s.parse().ok())
        {
            return Some(flags);
        }
        tracing::warn!(path = %manifest.display(), "manifest do CS2 sem StateFlags válido");
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Updating,
    SignIn,
    Install,
    Update,
    Running,
    WaitingSteam,
    GamersClub,
    Preparing,
    Launching,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    OpenSteam { silent: bool },
    Install,
    Downloads,
    Prepare,
    Launch,
    LaunchUrl,
    Detected,
    Stopped,
    Reset,
}

#[derive(Debug, Clone, Copy)]
pub enum Input {
    Poll(Reading),
    Start { gamersclub: bool },
    Cancel,
    Finished { action: Action, outcome: Outcome },
    Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Succeeded,
    Failed,
    FpsBusy,
}

#[derive(Debug, Clone, Copy, Default)]
enum Phase {
    #[default]
    Idle,
    Opening,
    Waiting {
        deadline: Duration,
        seen_steam: bool,
        absent_since: Option<Duration>,
        gamersclub: bool,
    },
    Preparing {
        gamersclub: bool,
    },
    Armed {
        deadline: Duration,
    },
    Launching {
        deadline: Duration,
        attempt: u8,
        retry_at: Option<Duration>,
    },
    Detecting {
        deadline: Duration,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Machine {
    phase: Phase,
    reading: Option<Reading>,
    game_open: bool,
    closed_reads: u8,
    error: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    pub state: State,
    pub label: &'static str,
    pub enabled: bool,
    pub remaining: u32,
    pub error: &'static str,
}

impl Machine {
    pub fn view(self, now: Duration) -> View {
        use State::*;

        let waiting = matches!(self.phase, Phase::Waiting { .. });
        let state = match self.reading {
            None => Preparing,
            Some(reading) if reading.updating => Updating,
            Some(reading) if !reading.signed_in && !waiting => SignIn,
            Some(reading) if reading.signed_in && !reading.installed => Install,
            Some(reading) if reading.signed_in && reading.update_required => Update,
            Some(_) if self.game_open => Running,
            Some(_) => match self.phase {
                Phase::Waiting { .. } => WaitingSteam,
                Phase::Armed { .. } => GamersClub,
                Phase::Preparing { .. } => Preparing,
                Phase::Launching { .. } | Phase::Detecting { .. } => Launching,
                Phase::Idle | Phase::Opening => Ready,
            },
        };
        let label = match state {
            Updating => "Atualizando CS2",
            SignIn => "Entrar na Steam",
            Install => "Instalar CS2",
            Update => "Atualizar CS2",
            Running => "Jogo aberto",
            WaitingSteam => "Aguardando Steam",
            GamersClub => "Inicie pela GC",
            Preparing => "Preparando",
            Launching => "Iniciando",
            Ready => "Iniciar CS2",
        };
        let enabled = (matches!(self.phase, Phase::Idle)
            && matches!(state, SignIn | Install | Update | Ready))
            || state == GamersClub;
        let remaining = match (state, self.phase) {
            (GamersClub, Phase::Armed { deadline })
            | (WaitingSteam, Phase::Waiting { deadline, .. }) => {
                deadline.saturating_sub(now).as_millis().div_ceil(1000) as u32
            }
            _ => 0,
        };
        View {
            state,
            label,
            enabled,
            remaining,
            error: self.error,
        }
    }

    fn fail(&mut self, error: &'static str) {
        self.phase = Phase::Idle;
        self.error = error;
    }

    fn prepare(&mut self, gamersclub: bool) -> Option<Action> {
        self.phase = Phase::Preparing { gamersclub };
        Some(Action::Prepare)
    }

    fn start(&mut self, gamersclub: bool, now: Duration) -> Option<Action> {
        let view = self.view(now);
        if !view.enabled {
            return None;
        }
        self.error = "";
        match view.state {
            State::SignIn => {
                let steam_open = self.reading.is_some_and(|reading| reading.steam_open);
                self.phase = Phase::Waiting {
                    deadline: now + if steam_open { TIMEOUT } else { BOOT_TIMEOUT },
                    seen_steam: steam_open,
                    absent_since: None,
                    gamersclub,
                };
                Some(Action::OpenSteam {
                    silent: !steam_open,
                })
            }
            State::Install | State::Update => {
                self.phase = Phase::Opening;
                Some(if view.state == State::Install {
                    Action::Install
                } else {
                    Action::Downloads
                })
            }
            State::GamersClub => self.cancel(),
            State::Ready => self.prepare(gamersclub),
            _ => None,
        }
    }

    fn cancel(&mut self) -> Option<Action> {
        if matches!(self.phase, Phase::Armed { .. }) {
            self.phase = Phase::Idle;
            return Some(Action::Reset);
        }
        None
    }

    fn observe(&mut self, reading: Reading) -> Option<Action> {
        self.reading = Some(reading);
        match reading.running {
            Some(true) => {
                self.closed_reads = 0;
                if !self.game_open {
                    self.game_open = true;
                    self.phase = Phase::Idle;
                    self.error = "";
                    return Some(Action::Detected);
                }
            }
            Some(false) if self.game_open => {
                self.closed_reads += 1;
                if self.closed_reads == 3 {
                    self.game_open = false;
                    self.closed_reads = 0;
                    return Some(Action::Stopped);
                }
            }
            _ => self.closed_reads = 0,
        }
        None
    }

    fn advance(&mut self, now: Duration) -> Option<Action> {
        let reading = self.reading?;
        match self.phase {
            Phase::Waiting {
                deadline,
                mut seen_steam,
                mut absent_since,
                gamersclub,
            } => {
                if reading.signed_in
                    && !reading.updating
                    && reading.installed
                    && !reading.update_required
                    && !self.game_open
                {
                    return self.prepare(gamersclub);
                }
                if reading.signed_in {
                    self.phase = Phase::Idle;
                } else if now >= deadline {
                    self.fail("Tempo esgotado ao aguardar a conta da Steam.");
                } else {
                    if reading.steam_open {
                        seen_steam = true;
                        absent_since = None;
                    } else if seen_steam {
                        let since = *absent_since.get_or_insert(now);
                        if now.saturating_sub(since) >= STEAM_CLOSED {
                            self.fail("A Steam foi fechada.");
                            return None;
                        }
                    }
                    self.phase = Phase::Waiting {
                        deadline,
                        seen_steam,
                        absent_since,
                        gamersclub,
                    };
                }
            }
            Phase::Armed { deadline } if now >= deadline => {
                self.fail("O CS2 não foi detectado pela GamersClub.");
                return Some(Action::Reset);
            }
            Phase::Launching { deadline, .. } | Phase::Detecting { deadline }
                if now >= deadline =>
            {
                let error = if self.error == FPS_BUSY {
                    FPS_BUSY
                } else {
                    "O CS2 não abriu dentro do prazo."
                };
                self.fail(error);
                return Some(Action::Reset);
            }
            Phase::Launching {
                deadline,
                attempt,
                retry_at: Some(retry_at),
            } if now >= retry_at => {
                if !reading.signed_in
                    || !reading.installed
                    || reading.updating
                    || reading.update_required
                {
                    self.fail("O estado da Steam ou do CS2 mudou durante o início.");
                    return Some(Action::Reset);
                }
                self.phase = Phase::Launching {
                    deadline,
                    attempt: attempt + 1,
                    retry_at: None,
                };
                return Some(if attempt < MAX_ATTEMPTS {
                    Action::Launch
                } else {
                    Action::LaunchUrl
                });
            }
            _ => {}
        }
        None
    }

    fn finished(&mut self, action: Action, outcome: Outcome, now: Duration) -> Option<Action> {
        let success = outcome == Outcome::Succeeded;
        match (self.phase, action) {
            (Phase::Opening, Action::Install | Action::Downloads) => {
                self.phase = Phase::Idle;
                if !success {
                    self.error = "Não foi possível abrir a página na Steam.";
                }
            }
            (Phase::Waiting { .. }, Action::OpenSteam { .. }) if !success => {
                self.fail("Não foi possível abrir a Steam.");
            }
            (Phase::Preparing { gamersclub }, Action::Prepare) => {
                let ready = self.reading.is_some_and(|reading| {
                    reading.signed_in
                        && reading.installed
                        && !reading.updating
                        && !reading.update_required
                });
                if !ready {
                    self.fail("O estado da Steam ou do CS2 mudou durante a preparação.");
                    return Some(Action::Reset);
                }
                let deadline = now + TIMEOUT;
                if gamersclub {
                    self.phase = Phase::Armed { deadline };
                } else {
                    self.phase = Phase::Launching {
                        deadline,
                        attempt: 1,
                        retry_at: None,
                    };
                    return Some(Action::Launch);
                }
            }
            (
                Phase::Launching {
                    deadline,
                    attempt,
                    retry_at: None,
                },
                Action::Launch | Action::LaunchUrl,
            ) => {
                if outcome == Outcome::FpsBusy {
                    self.error = FPS_BUSY;
                    self.phase = Phase::Launching {
                        deadline,
                        attempt: attempt - 1,
                        retry_at: Some(now + POLL_INTERVAL),
                    };
                    return None;
                }
                self.error = "";
                self.phase = if success {
                    Phase::Detecting { deadline }
                } else if action == Action::LaunchUrl {
                    self.fail("Não foi possível enviar o pedido de início à Steam.");
                    return Some(Action::Reset);
                } else {
                    Phase::Launching {
                        deadline,
                        attempt,
                        retry_at: Some(now + POLL_INTERVAL),
                    }
                };
            }
            _ => {}
        }
        None
    }
}

pub fn step(mut state: Machine, input: Input, now: Duration) -> (Machine, Option<Action>) {
    let action = match input {
        Input::Poll(reading) => state.observe(reading).or_else(|| state.advance(now)),
        Input::Tick => state.advance(now),
        Input::Start { gamersclub } => state.start(gamersclub, now),
        Input::Cancel => state.cancel(),
        Input::Finished { action, outcome } => state.finished(action, outcome, now),
    };
    (state, action)
}

#[cfg(test)]
mod tests {
    use super::{Action::*, Input::*, State::*, *};

    const READY: Reading = Reading {
        steam_open: true,
        signed_in: true,
        installed: true,
        update_required: false,
        updating: false,
        running: Some(false),
    };

    #[derive(Default)]
    struct FakeExecutor {
        machine: Machine,
        actions: Vec<Action>,
    }

    impl FakeExecutor {
        fn send(&mut self, at: u64, input: Input) -> Option<Action> {
            let (next, action) = step(self.machine, input, Duration::from_secs(at));
            self.machine = next;
            self.actions.extend(action);
            action
        }

        fn start(&mut self, at: u64, gamersclub: bool) -> Option<Action> {
            self.send(at, Start { gamersclub })
        }

        fn finish(&mut self, at: u64, action: Action, success: bool) -> Option<Action> {
            self.send(
                at,
                Finished {
                    action,
                    outcome: if success {
                        Outcome::Succeeded
                    } else {
                        Outcome::Failed
                    },
                },
            )
        }

        fn view(&self, at: u64) -> View {
            self.machine.view(Duration::from_secs(at))
        }
    }

    #[test]
    fn button_priorities_and_steam_urls() {
        let mut f = FakeExecutor::default();
        assert_eq!(f.view(0).state, Preparing);
        f.send(
            0,
            Poll(Reading {
                steam_open: true,
                signed_in: false,
                installed: false,
                updating: true,
                update_required: true,
                running: Some(true),
            }),
        );
        assert_eq!(f.view(0).state, Updating);
        assert_eq!(f.start(0, false), None);

        f.send(
            2,
            Poll(Reading {
                signed_in: false,
                installed: false,
                update_required: true,
                ..READY
            }),
        );
        assert_eq!(f.view(2).state, SignIn);
        f.send(
            4,
            Poll(Reading {
                installed: false,
                update_required: true,
                ..READY
            }),
        );
        assert_eq!(f.view(4).state, State::Install);
        assert_eq!(f.start(4, false), Some(Action::Install));
        assert_eq!(f.start(4, false), None);
        f.finish(4, Action::Install, true);
        f.send(
            6,
            Poll(Reading {
                update_required: true,
                ..READY
            }),
        );
        assert_eq!(f.view(6).state, Update);
        assert_eq!(f.start(6, false), Some(Downloads));
        f.finish(6, Downloads, true);
        f.send(8, Poll(READY));
        assert_eq!(f.view(8).state, Ready);
    }

    #[test]
    fn cold_start_waits_for_login_and_then_prepares() {
        let mut f = FakeExecutor::default();
        f.send(
            0,
            Poll(Reading {
                steam_open: false,
                signed_in: false,
                ..READY
            }),
        );
        assert_eq!(f.start(1, false), Some(OpenSteam { silent: true }));
        assert_eq!(f.view(1).state, WaitingSteam);
        assert_eq!(f.view(1).remaining, 60);
        assert!(!f.view(1).enabled);
        assert_eq!(f.start(2, false), None);
        f.send(
            30,
            Poll(Reading {
                signed_in: false,
                ..READY
            }),
        );
        assert_eq!(f.send(60, Poll(READY)), Some(Prepare));
        assert_eq!(f.view(60).state, Preparing);
        assert_eq!(f.start(60, false), None);
        assert_eq!(f.finish(61, Prepare, true), Some(Launch));
        assert_eq!(f.view(61).state, Launching);
    }

    #[test]
    fn cold_start_times_out_and_logged_out_steam_gets_three_minutes() {
        for (steam_open, seconds) in [(false, 60), (true, 180)] {
            let mut f = FakeExecutor::default();
            f.send(
                0,
                Poll(Reading {
                    steam_open,
                    signed_in: false,
                    ..READY
                }),
            );
            assert_eq!(
                f.start(0, false),
                Some(OpenSteam {
                    silent: !steam_open
                })
            );
            f.send(seconds - 1, Tick);
            assert_eq!(f.view(seconds - 1).remaining, 1);
            f.send(seconds, Tick);
            assert_eq!(f.view(seconds).state, SignIn);
            assert!(!f.view(seconds).error.is_empty());
        }
    }

    #[test]
    fn aborts_only_after_steam_stays_closed_for_five_seconds() {
        let mut f = FakeExecutor::default();
        let logged_out = Reading {
            signed_in: false,
            ..READY
        };
        let closed = Reading {
            steam_open: false,
            ..logged_out
        };
        f.send(0, Poll(logged_out));
        f.start(0, false);
        f.send(2, Poll(closed));
        f.send(6, Poll(logged_out));
        f.send(8, Poll(closed));
        f.send(12, Tick);
        assert_eq!(f.view(12).state, WaitingSteam);
        f.send(13, Tick);
        assert_eq!(f.view(13).state, SignIn);
        assert_eq!(f.view(13).error, "A Steam foi fechada.");
    }

    #[test]
    fn retries_at_two_second_intervals_and_falls_back_to_the_protocol() {
        let mut f = FakeExecutor::default();
        f.send(0, Poll(READY));
        f.start(0, false);
        assert_eq!(f.finish(0, Prepare, true), Some(Launch));
        for (failed, next) in [(0, Launch), (2, Launch), (4, LaunchUrl)] {
            assert_eq!(f.finish(failed, Launch, false), None);
            assert_eq!(f.send(failed + 1, Tick), None);
            assert_eq!(f.send(failed + 2, Tick), Some(next));
        }
        assert_eq!(f.actions, [Prepare, Launch, Launch, Launch, LaunchUrl]);
        assert_eq!(f.finish(6, LaunchUrl, true), None);
        assert_eq!(f.send(179, Tick), None);
        assert_eq!(f.send(180, Tick), Some(Reset));
        assert_eq!(f.view(180).state, Ready);
        assert!(!f.view(180).error.is_empty());
    }

    #[test]
    fn runs_hooks_once_and_requires_three_consecutive_closed_reads() {
        let mut f = FakeExecutor::default();
        let opened = Reading {
            running: Some(true),
            ..READY
        };
        let unknown = Reading {
            running: None,
            ..READY
        };
        f.send(0, Poll(READY));
        f.start(0, false);
        f.finish(1, Prepare, true);
        f.finish(1, Launch, true);
        assert_eq!(f.send(2, Poll(opened)), Some(Detected));
        assert_eq!(f.start(3, false), None);
        assert_eq!(f.send(4, Poll(READY)), None);
        assert_eq!(f.send(6, Poll(READY)), None);
        assert_eq!(f.send(8, Poll(unknown)), None);
        assert_eq!(f.view(8).state, Running);
        assert_eq!(f.send(10, Poll(opened)), None);
        assert_eq!(f.send(12, Poll(READY)), None);
        assert_eq!(f.send(14, Poll(READY)), None);
        assert_eq!(f.send(16, Poll(READY)), Some(Stopped));
        assert_eq!(f.send(18, Poll(READY)), None);
        assert_eq!(f.view(18).state, Ready);
        assert_eq!(f.actions, [Prepare, Launch, Detected, Stopped]);
    }

    #[test]
    fn gamersclub_arms_cancels_expires_and_detects_without_launching() {
        let mut f = FakeExecutor::default();
        f.send(0, Poll(READY));
        f.start(0, true);
        f.finish(1, Prepare, true);
        assert_eq!(f.view(1).state, GamersClub);
        assert_eq!(f.view(1).remaining, 180);
        assert_eq!(f.start(2, true), Some(Reset));
        assert_eq!(f.view(2).state, Ready);

        f.start(3, true);
        f.finish(3, Prepare, true);
        assert_eq!(f.send(4, Cancel), Some(Reset));
        f.start(5, true);
        f.finish(5, Prepare, true);
        assert_eq!(f.send(185, Tick), Some(Reset));

        f.start(186, true);
        f.finish(186, Prepare, true);
        assert_eq!(
            f.send(
                188,
                Poll(Reading {
                    running: Some(true),
                    ..READY
                })
            ),
            Some(Detected)
        );
        assert_eq!(f.view(188).state, Running);
        assert!(!f.actions.contains(&Launch));
    }

    #[test]
    fn reads_flags_from_a_temporary_manifest() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(manifest_flags(dir.path()), None);
        let steamapps = dir.path().join("steamapps");
        fs::create_dir(&steamapps).unwrap();
        fs::write(
            steamapps.join("appmanifest_730.acf"),
            r#""AppState" { "StateFlags" "6" }"#,
        )
        .unwrap();
        assert_eq!(manifest_flags(dir.path()), Some(6));
    }

    #[test]
    fn missing_app_key_and_flags_mean_the_game_is_not_running() {
        let key = crate::registry::TestKey::new("play");
        let root = key.root();
        let mut reading = Reading::default();
        for create in [false, true] {
            if create {
                root.create(r"Steam\Apps\730").unwrap();
            }
            read_apps(&mut reading, &root, "Steam", None);
            assert_eq!(reading.running, Some(false));
            assert!(!reading.installed);
            assert!(!reading.updating);
        }
    }
}
