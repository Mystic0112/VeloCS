//! Resultado do benchmark público da Oficina lido do `console.log` do CS2.
//!
//! O modo manual acompanha o log. O automático usa um cfg próprio.

use std::{
    fs::{File, Metadata},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::locate;

pub const MAP_ID: &str = "3240880604";
pub const MAP_NAME: &str = "de_dust2";
pub const AUTO_ARGS: &[&str] = &[
    "-novid",
    "-condebug",
    "+fps_max",
    "0",
    "+exec",
    "velocs_benchmark",
];
const AUTO_CFG: &str = "velocs_benchmark.cfg";
const AUTO_SCRIPT: &str = "r_drawworld true\nmap_workshop 3240880604 de_dust2\n";

pub struct BenchmarkCfg {
    path: PathBuf,
    id: FileId,
}

impl BenchmarkCfg {
    pub fn create(install: &Path) -> io::Result<Self> {
        use std::io::Write;

        let path = locate::cs2_cfg_dir(install).join(AUTO_CFG);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let result = file.metadata().and_then(|meta| {
            file.write_all(AUTO_SCRIPT.as_bytes())?;
            file.sync_all()?;
            Ok(FileId::of(&meta))
        });
        drop(file);
        match result {
            Ok(id) => Ok(Self { path, id }),
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                Err(error)
            }
        }
    }

    pub fn remove(self) -> io::Result<()> {
        let current = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let meta = current.metadata()?;
        let mut bytes = Vec::new();
        current
            .take(AUTO_SCRIPT.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        if FileId::of(&meta) != self.id || bytes != AUTO_SCRIPT.as_bytes() {
            return Err(io::Error::other(
                "O cfg foi modificado fora do VeloCS e foi preservado.",
            ));
        }
        std::fs::remove_file(&self.path)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoPhase {
    Opening,
    LoadingMap,
    WaitingForStart,
    Measuring,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AutoError {
    #[error("O CS2 fechou durante o benchmark.")]
    GameClosed,
    #[error("O mapa de benchmark está indisponível. Confira a inscrição na Oficina.")]
    MapMissing,
    #[error("O CS2 carregou um mapa diferente do mapa de benchmark.")]
    WrongMap,
    #[error("O CS2 não gerou um relatório válido de pelo menos 90 segundos.")]
    NoReport,
    #[error("O tempo do benchmark se esgotou.")]
    Timeout,
    #[error("Benchmark cancelado.")]
    Cancelled,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AutoLog {
    phase: Option<Phase>,
    wrong_map: bool,
    left_map: bool,
    report: Option<Result<Report, AutoError>>,
}

#[derive(Debug, Clone, Copy)]
pub struct AutoInput {
    pub elapsed: Duration,
    pub cs2_open: bool,
    pub map_installed: bool,
    pub cancelled: bool,
    pub log: AutoLog,
}

#[derive(Debug)]
pub struct AutoRun {
    phase: AutoPhase,
    seen_game: bool,
    map_started: bool,
    measuring_since: Option<Duration>,
    left_since: Option<Duration>,
    pub result: Option<Result<Report, AutoError>>,
}

impl Default for AutoRun {
    fn default() -> Self {
        Self {
            phase: AutoPhase::Opening,
            seen_game: false,
            map_started: false,
            measuring_since: None,
            left_since: None,
            result: None,
        }
    }
}

impl AutoRun {
    pub fn phase(&self) -> AutoPhase {
        self.phase
    }

    pub fn progress(&self, now: Duration) -> f32 {
        match self.phase {
            AutoPhase::Opening => 0.0,
            AutoPhase::LoadingMap => 0.05,
            AutoPhase::WaitingForStart => 0.15,
            AutoPhase::Measuring => {
                let measured = now.saturating_sub(self.measuring_since.unwrap_or(now));
                0.2 + 0.75 * (measured.as_secs_f32() / MIN_MEASURE_SECS as f32).min(1.0)
            }
            AutoPhase::Completed => f32::from(matches!(self.result, Some(Ok(_)))),
        }
    }

    pub fn step(&mut self, input: AutoInput) {
        if self.result.is_some() {
            return;
        }
        if input.log.phase == Some(Phase::Measuring) {
            self.measuring_since.get_or_insert(input.elapsed);
        }
        if input.log.left_map {
            self.left_since.get_or_insert(input.elapsed);
        }
        let map_arrived = input.log.phase.is_some() || input.log.report.is_some();
        let map_deadline = Duration::from_secs(60);
        let map_late = !self.map_started
            && (input.elapsed > map_deadline || input.elapsed == map_deadline && !map_arrived);
        let finished = if input.cancelled {
            Some(Err(AutoError::Cancelled))
        } else if !input.map_installed {
            Some(Err(AutoError::MapMissing))
        } else if self.seen_game && !input.cs2_open {
            Some(Err(AutoError::GameClosed))
        } else if input.log.wrong_map {
            Some(Err(AutoError::WrongMap))
        } else if input.elapsed >= Duration::from_secs(300)
            || self.measuring_since.is_some_and(|start| {
                input.elapsed.saturating_sub(start) >= Duration::from_secs(240)
            })
            || map_late
        {
            Some(Err(AutoError::Timeout))
        } else if let Some(report) = input.log.report {
            Some(report)
        } else if self
            .left_since
            .is_some_and(|start| input.elapsed.saturating_sub(start) >= Duration::from_secs(5))
        {
            Some(Err(AutoError::NoReport))
        } else {
            None
        };

        self.seen_game |= input.cs2_open;
        self.map_started |= map_arrived;
        self.phase = if finished.is_some() {
            AutoPhase::Completed
        } else if self.measuring_since.is_some() {
            AutoPhase::Measuring
        } else if input.log.phase == Some(Phase::InMap) || self.phase == AutoPhase::WaitingForStart
        {
            AutoPhase::WaitingForStart
        } else if self.seen_game || input.log.phase.is_some() {
            AutoPhase::LoadingMap
        } else {
            AutoPhase::Opening
        };
        self.result = finished;
    }
}

/// Medição mínima para o resultado valer.
const MIN_MEASURE_SECS: i64 = 90;
/// Teto de uma linha; acima disso ela é descartada inteira.
const MAX_LINE_BYTES: usize = 16 * 1024;
const READ_CHUNK: usize = 256 * 1024;
/// Bytes iniciais guardados para notar que o arquivo foi trocado.
const HEAD_LEN: usize = 64;
/// O `MM/DD` do log não traz o ano: 2000 é bissexto, então 29/02 cabe.
const WRAP_SECS: i64 = 366 * 86_400;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    WaitingForMap,
    LoadingMap,
    InMap,
    Measuring,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Report {
    pub avg_fps: f64,
    pub p1_fps: f64,
    /// `false` quando o log não mostra qual mapa gerou o resultado.
    pub map_confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Status {
    NoLog,
    Pending(Phase),
    Done(Report),
    /// Resultado com menos de 90 s de medição.
    Incomplete,
}

/// `<instalação>/game/csgo/console.log`.
pub fn console_log_path(cs2_install: &Path) -> PathBuf {
    cs2_install.join("game").join("csgo").join("console.log")
}

/// O mapa está baixado em alguma biblioteca da Steam?
pub fn is_map_installed(steam_base: &Path) -> bool {
    locate::library_folders(steam_base).iter().any(|library| {
        library
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join(locate::CS2_APP_ID.to_string())
            .join(MAP_ID)
            .is_dir()
    })
}

// ---------------------------------------------------------------------------
// Linhas
// ---------------------------------------------------------------------------

/// Divide bytes em linhas. Guarda os bytes crus até o `\n` para que uma linha
/// (ou um caractere UTF-8) partida entre dois polls seja decodificada inteira.
#[derive(Debug, Default)]
struct LineSplitter {
    buf: Vec<u8>,
    discarding: bool,
}

impl LineSplitter {
    fn feed(&mut self, data: &[u8], mut on_line: impl FnMut(&str)) {
        let mut parts = data.split(|b| *b == b'\n').peekable();
        while let Some(part) = parts.next() {
            if !self.discarding {
                if self.buf.len().saturating_add(part.len()) > MAX_LINE_BYTES {
                    self.buf.clear();
                    self.discarding = true;
                } else {
                    self.buf.extend_from_slice(part);
                }
            }
            if parts.peek().is_none() {
                return; // sem `\n` ainda: o resto fica para o próximo poll
            }
            if !self.discarding {
                let line = self.buf.strip_suffix(b"\r").unwrap_or(&self.buf);
                on_line(&String::from_utf8_lossy(line));
            }
            self.buf.clear();
            self.discarding = false;
        }
    }
}

// ---------------------------------------------------------------------------
// Padrões do log do CS2 (o texto é o contrato; casamento sem regex)
// ---------------------------------------------------------------------------

const BENCH_CFG: &str = "execing maps/fpsheavenbenchmark.cfg";
const BENCH_ENTITY: &str = "Created physics for benchmark_mainmap";
const UI_INGAME: &str = "CSGO_GAME_UI_STATE_INGAME";
const UI_MAIN_MENU: &str = "CSGO_GAME_UI_STATE_MAINMENU";
const VPROF_STARTED: &str = "[VProf] VProfLite started.";

/// Separa o prefixo de dígitos ASCII (ao menos um) do resto.
fn digits_prefix(s: &str) -> Option<(&str, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    s.split_at_checked(end)
}

/// Números enormes saturam: só importa se passam de 90.
fn parse_count(digits: &str) -> u64 {
    digits.parse().unwrap_or(u64::MAX)
}

/// Texto logo depois de cada ocorrência de `needle`.
fn after_each<'a>(line: &'a str, needle: &'a str) -> impl Iterator<Item = &'a str> {
    line.match_indices(needle)
        .filter_map(move |(i, _)| line.get(i + needle.len()..))
}

#[derive(Debug, PartialEq)]
struct LoadingMap {
    name: String,
    addon: Option<String>,
}

/// `Loading map "<nome>"` com `(addon '<id>')` opcional.
fn parse_loading_map(line: &str) -> Option<LoadingMap> {
    after_each(line, "Loading map \"").find_map(|rest| {
        let (name, after) = rest.split_once('"')?;
        if name.is_empty() {
            return None;
        }
        Some(LoadingMap {
            name: name.to_string(),
            addon: parse_addon_suffix(after),
        })
    })
}

fn parse_addon_suffix(after: &str) -> Option<String> {
    let trimmed = after.trim_start();
    if trimmed.len() == after.len() {
        return None; // exige ao menos um espaço antes do parêntese
    }
    let (id, rest) = digits_prefix(trimmed.strip_prefix("(addon '")?)?;
    rest.strip_prefix("')")?;
    Some(id.to_string())
}

/// `Mounting addon '<id>'`.
fn parse_mounting_addon(line: &str) -> Option<&str> {
    after_each(line, "Mounting addon '").find_map(|rest| {
        let (id, rest) = digits_prefix(rest)?;
        rest.starts_with('\'').then_some(id)
    })
}

/// `execing maps/<nome>.cfg` (sem diferenciar maiúsculas).
fn parse_exec_map_cfg(line: &str) -> Option<&str> {
    // ASCII em minúsculas mantém os mesmos deslocamentos de bytes.
    let lower = line.to_ascii_lowercase();
    let needle = "execing maps/";
    lower.match_indices(needle).find_map(|(i, _)| {
        let rest = line.get(i + needle.len()..)?;
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let (name, tail) = rest.split_at_checked(end)?;
        let is_cfg = tail
            .get(..4)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".cfg"));
        (!name.is_empty() && is_cfg).then_some(name)
    })
}

/// `ChangeGameUIState: <a> -> <state>`.
fn enters_ui_state(line: &str, state: &str) -> bool {
    after_each(line, "ChangeGameUIState: ").any(|rest| {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        end > 0
            && rest
                .get(end..)
                .and_then(|tail| tail.strip_prefix(" -> "))
                .is_some_and(|new| new.starts_with(state))
    })
}

/// Intervalos de 1 s de `[VProf] Summary of <n> frames and <m> 1-second intervals`.
fn parse_summary_intervals(line: &str) -> Option<u64> {
    after_each(line, "[VProf] Summary of ").find_map(|rest| {
        let (_, rest) = digits_prefix(rest)?;
        let (intervals, rest) = digits_prefix(rest.strip_prefix(" frames and ")?)?;
        rest.starts_with(" 1-second intervals")
            .then(|| parse_count(intervals))
    })
}

/// Como o `parseFloat` do original: lê até o segundo ponto. Número não finito
/// ou zero é rejeitado (a conta do tempo de quadro dividiria por ele).
fn parse_fps_number(run: &str) -> Option<f64> {
    let mut dots = 0;
    let end = run
        .find(|c: char| {
            dots += usize::from(c == '.');
            dots > 1
        })
        .unwrap_or(run.len());
    let value: f64 = run.get(..end)?.parse().ok()?;
    (value.is_finite() && value != 0.0).then_some(value)
}

fn number_run(s: &str) -> Option<(&str, &str)> {
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    s.split_at_checked(end)
}

/// `[VProf] FPS: Avg=<n>, P1=<n>`.
fn parse_fps_report(line: &str) -> Option<(f64, f64)> {
    after_each(line, "[VProf] FPS: Avg=").find_map(|rest| {
        let (avg, rest) = number_run(rest)?;
        let (p1, _) = number_run(rest.strip_prefix(", P1=")?)?;
        Some((parse_fps_number(avg)?, parse_fps_number(p1)?))
    })
}

/// Prefixo `MM/DD HH:MM:SS` em segundos desde 01/01 de um ano bissexto.
fn parse_timestamp(line: &str) -> Option<i64> {
    const MONTH_LEN: [i64; 12] = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let head = line.as_bytes().get(..14)?;
    let sep = |i: usize, c: u8| head.get(i) == Some(&c);
    if !(sep(2, b'/') && sep(5, b' ') && sep(8, b':') && sep(11, b':')) {
        return None;
    }
    let two = |i: usize| -> Option<i64> {
        let (hi, lo) = (*head.get(i)?, *head.get(i + 1)?);
        (hi.is_ascii_digit() && lo.is_ascii_digit())
            .then(|| i64::from((hi - b'0') * 10 + (lo - b'0')))
    };
    let (month, day, hour, min, sec) = (two(0)?, two(3)?, two(6)?, two(9)?, two(12)?);
    let month_idx = usize::try_from(month).ok()?.checked_sub(1)?;
    if day < 1 || day > *MONTH_LEN.get(month_idx)? || hour > 23 || min > 59 || sec > 59 {
        return None;
    }
    let days_before: i64 = MONTH_LEN.iter().take(month_idx).sum();
    Some((((days_before + day - 1) * 24 + hour) * 60 + min) * 60 + sec)
}

/// Segundos entre dois timestamps; vira o ano quando o fim é "antes" do início.
fn elapsed_secs(start: Option<i64>, end: Option<i64>) -> Option<i64> {
    let diff = end? - start?;
    Some(if diff >= 0 { diff } else { diff + WRAP_SECS })
}

// ---------------------------------------------------------------------------
// Sessão (estado do mapa/medição atual)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Identity {
    /// O log não disse qual mapa é.
    Unknown,
    Wrong,
    Match,
}

#[derive(Debug, Clone, Copy)]
struct Finished {
    avg_fps: f64,
    p1_fps: f64,
    map_confirmed: bool,
    intervals: u64,
    elapsed_secs: Option<i64>,
}

#[derive(Debug, Default)]
struct Session {
    auto: bool,
    left_map: bool,
    /// Relendo o que já estava no arquivo na abertura: resultado não vale.
    replay: bool,
    explicit_map: Option<LoadingMap>,
    fallback_map: Option<String>,
    fallback_addon: Option<String>,
    cfg_execed: bool,
    entity_spawned: bool,
    vprof_started: bool,
    vprof_started_at: Option<i64>,
    in_game: bool,
    pending_intervals: Option<u64>,
    finished: Option<Finished>,
}

impl Session {
    fn consume(&mut self, line: &str) {
        if let Some(map) = parse_loading_map(line) {
            // Carregar mapa recomeça tudo, inclusive um resultado anterior.
            let fallback_addon = if self.auto && self.explicit_map.is_none() && !self.in_game {
                self.fallback_addon.take()
            } else {
                None
            };
            *self = Self {
                replay: self.replay,
                auto: self.auto,
                explicit_map: Some(map),
                fallback_addon,
                ..Self::default()
            };
        } else if let Some(id) = parse_mounting_addon(line) {
            self.fallback_addon = Some(id.to_string());
        } else if let Some(name) =
            parse_exec_map_cfg(line).filter(|name| !name.eq_ignore_ascii_case("fpsheavenbenchmark"))
        {
            self.fallback_map = Some(name.to_string());
        } else if line.contains(BENCH_CFG) {
            self.cfg_execed = true;
        } else if line.contains(BENCH_ENTITY) {
            self.entity_spawned = true;
        } else if enters_ui_state(line, UI_INGAME) {
            self.in_game = true;
        } else if enters_ui_state(line, UI_MAIN_MENU) {
            if self.auto {
                self.left_map |= self.in_game || self.vprof_started;
                return;
            }
            // O CS2 nem sempre registra a saída do mapa; o menu é o sinal dela.
            *self = Self {
                replay: self.replay,
                finished: self.finished.take(),
                ..Self::default()
            };
        } else if line.contains(VPROF_STARTED) {
            self.vprof_started = true;
            self.vprof_started_at = parse_timestamp(line);
        } else if let Some(intervals) = parse_summary_intervals(line) {
            self.pending_intervals = Some(intervals);
        } else if let Some((avg_fps, p1_fps)) = parse_fps_report(line) {
            self.on_fps_report(line, avg_fps, p1_fps);
        }
    }

    fn on_fps_report(&mut self, line: &str, avg_fps: f64, p1_fps: f64) {
        let intervals = self.pending_intervals.take().unwrap_or(0);
        if self.finished.is_some() {
            return;
        }
        if self.auto
            && (!self.vprof_started
                || !(self.cfg_execed || self.entity_spawned)
                || self.identity() != Identity::Match)
        {
            return;
        }
        let map_confirmed = match self.identity() {
            Identity::Wrong => return,
            Identity::Match => true,
            Identity::Unknown => false,
        };
        if self.replay {
            // Resultado de antes da abertura: esquece a medição, mantém o mapa.
            self.vprof_started = false;
            self.vprof_started_at = None;
            self.in_game = true;
            return;
        }
        self.finished = Some(Finished {
            avg_fps,
            p1_fps,
            map_confirmed,
            intervals,
            elapsed_secs: elapsed_secs(self.vprof_started_at, parse_timestamp(line)),
        });
    }

    fn identity(&self) -> Identity {
        if let Some(map) = &self.explicit_map {
            if self.auto && map.name == MAP_NAME && map.addon.is_none() {
                return match self.fallback_addon.as_deref() {
                    Some(MAP_ID) => Identity::Match,
                    Some(_) => Identity::Wrong,
                    None => Identity::Unknown,
                };
            }
            let right = map.name == MAP_NAME && map.addon.as_deref() == Some(MAP_ID);
            return if right {
                Identity::Match
            } else {
                Identity::Wrong
            };
        }
        let name = self.fallback_map.as_deref();
        let addon = self.fallback_addon.as_deref();
        if name.is_none() && addon.is_none() {
            return Identity::Unknown;
        }
        let wrong = name.is_some_and(|n| n != MAP_NAME) || addon.is_some_and(|a| a != MAP_ID);
        if wrong {
            Identity::Wrong
        } else if self.auto && (name.is_none() || addon.is_none()) {
            Identity::Unknown
        } else {
            Identity::Match
        }
    }

    fn status(&self) -> Status {
        if let Some(done) = &self.finished {
            let long_enough = match done.elapsed_secs {
                Some(secs) => secs >= MIN_MEASURE_SECS,
                None => done.intervals >= MIN_MEASURE_SECS.unsigned_abs(),
            };
            return if long_enough {
                Status::Done(Report {
                    avg_fps: done.avg_fps,
                    p1_fps: done.p1_fps,
                    map_confirmed: done.map_confirmed,
                })
            } else {
                Status::Incomplete
            };
        }
        // Outro mapa não é falha: só se espera o certo.
        if self.identity() != Identity::Match {
            return Status::Pending(Phase::WaitingForMap);
        }
        Status::Pending(if !self.cfg_execed && !self.entity_spawned {
            Phase::LoadingMap
        } else if self.vprof_started {
            Phase::Measuring
        } else if self.in_game {
            Phase::InMap
        } else {
            Phase::LoadingMap
        })
    }
}

// ---------------------------------------------------------------------------
// Acompanhamento do arquivo
// ---------------------------------------------------------------------------

/// Identidade do arquivo. No Windows a data de criação sobrevive a truncar e,
/// por "tunneling", até a recriar; por isso há também `LogWatcher::head`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileId {
    created: Option<SystemTime>,
}

impl FileId {
    fn of(meta: &Metadata) -> Self {
        Self {
            created: meta.created().ok(),
        }
    }
}

#[derive(Debug)]
pub struct LogWatcher {
    path: PathBuf,
    /// Bytes já consumidos do arquivo.
    position: u64,
    /// `None` quando o arquivo não existe.
    identity: Option<FileId>,
    /// Primeiros bytes do arquivo: detecta troca por outro maior.
    head: Vec<u8>,
    lines: LineSplitter,
    session: Session,
}

impl LogWatcher {
    pub fn open_auto(path: PathBuf) -> io::Result<Self> {
        let mut watcher = Self {
            path,
            position: 0,
            identity: None,
            head: Vec::new(),
            lines: LineSplitter::default(),
            session: Session {
                auto: true,
                ..Session::default()
            },
        };
        match File::open(&watcher.path) {
            Ok(mut file) => {
                let meta = file.metadata()?;
                watcher.position = meta.len();
                watcher.identity = Some(FileId::of(&meta));
                (&mut file)
                    .take(watcher.position.min(HEAD_LEN as u64))
                    .read_to_end(&mut watcher.head)?;
                if watcher.position > 0 {
                    file.seek(SeekFrom::Start(watcher.position - 1))?;
                    let mut last = [0];
                    file.read_exact(&mut last)?;
                    watcher.lines.discarding = last != *b"\n";
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        Ok(watcher)
    }

    pub fn poll_auto(&mut self) -> io::Result<AutoLog> {
        self.refresh()?;
        let session = &self.session;
        let (phase, report) = match session.status() {
            Status::Done(report) => (None, Some(Ok(report))),
            Status::Incomplete => (None, Some(Err(AutoError::NoReport))),
            Status::Pending(Phase::WaitingForMap) => (None, None),
            Status::Pending(phase) => (Some(phase), None),
            Status::NoLog => (None, None),
        };
        Ok(AutoLog {
            phase,
            wrong_map: session.identity() == Identity::Wrong,
            left_map: session.left_map,
            report,
        })
    }

    /// Lê o arquivo que já existe só para saber o contexto (mapa carregado,
    /// medição em curso); resultado anterior à abertura é descartado.
    /// Arquivo ausente não é erro.
    pub fn open(path: PathBuf) -> io::Result<Self> {
        let mut watcher = Self {
            path,
            position: 0,
            identity: None,
            head: Vec::new(),
            lines: LineSplitter::default(),
            session: Session {
                replay: true,
                ..Session::default()
            },
        };
        watcher.refresh()?;
        watcher.session.replay = false;
        Ok(watcher)
    }

    /// Lê só o que foi acrescentado desde o último poll.
    pub fn poll(&mut self) -> io::Result<Status> {
        self.refresh()?;
        Ok(if self.identity.is_some() {
            self.session.status()
        } else {
            Status::NoLog
        })
    }

    fn forget(&mut self) {
        self.position = 0;
        self.identity = None;
        self.head.clear();
        self.lines = LineSplitter::default();
        self.session = Session {
            auto: self.session.auto,
            ..Session::default()
        };
    }

    fn refresh(&mut self) -> io::Result<()> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                self.forget();
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let meta = file.metadata()?;
        let len = meta.len();
        let id = FileId::of(&meta);
        let replaced = len < self.position
            || self.identity.as_ref().is_some_and(|old| *old != id)
            || !self.head_matches(&mut file)?;
        if replaced {
            self.forget();
        }
        self.identity = Some(id);
        let remaining = len.saturating_sub(self.position);
        if remaining == 0 {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.position))?;
        let mut reader = file.take(remaining);
        let cap = usize::try_from(remaining).map_or(READ_CHUNK, |r| r.min(READ_CHUNK));
        let mut buf = vec![0u8; cap];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return Ok(()),
                Ok(n) => {
                    if let Some(chunk) = buf.get(..n) {
                        self.consume(chunk);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn consume(&mut self, chunk: &[u8]) {
        let missing = HEAD_LEN.saturating_sub(self.head.len());
        self.head.extend(chunk.iter().take(missing));
        self.position = self.position.saturating_add(chunk.len() as u64);
        let Self { lines, session, .. } = self;
        lines.feed(chunk, |line| session.consume(line));
    }

    fn head_matches(&self, file: &mut File) -> io::Result<bool> {
        if self.head.is_empty() {
            return Ok(true);
        }
        let mut now = vec![0u8; self.head.len()];
        file.seek(SeekFrom::Start(0))?;
        match file.read_exact(&mut now) {
            Ok(()) => Ok(now == self.head),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, io::Write};

    use super::*;

    const GOOD_MAP: &str = "Loading map \"de_dust2\" (addon '3240880604')";

    #[test]
    fn automatic_follows_all_phases_and_stops_on_first_result() {
        let mut run = AutoRun::default();
        let mut input = AutoInput {
            elapsed: Duration::ZERO,
            cs2_open: false,
            map_installed: true,
            cancelled: false,
            log: AutoLog::default(),
        };
        run.step(input);
        assert_eq!(run.phase(), AutoPhase::Opening);
        input.cs2_open = true;
        input.elapsed = Duration::from_secs(3);
        run.step(input);
        assert_eq!(run.phase(), AutoPhase::LoadingMap);
        input.log.phase = Some(Phase::InMap);
        run.step(input);
        assert_eq!(run.phase(), AutoPhase::WaitingForStart);
        input.log.phase = Some(Phase::Measuring);
        run.step(input);
        assert_eq!(run.phase(), AutoPhase::Measuring);
        assert!(run.progress(Duration::from_secs(50)) > run.progress(input.elapsed));
        let report = Report {
            avg_fps: 300.0,
            p1_fps: 150.0,
            map_confirmed: true,
        };
        input.log.report = Some(Ok(report));
        input.elapsed = Duration::from_secs(93);
        run.step(input);
        assert_eq!(run.phase(), AutoPhase::Completed);
        assert_eq!(run.result, Some(Ok(report)));
        assert_eq!(run.progress(input.elapsed), 1.0);
        input.cancelled = true;
        run.step(input);
        assert_eq!(run.result, Some(Ok(report)));
    }

    #[test]
    fn automatic_has_distinct_terminal_errors_and_deadlines() {
        let default = AutoInput {
            elapsed: Duration::ZERO,
            cs2_open: true,
            map_installed: true,
            cancelled: false,
            log: AutoLog::default(),
        };
        for (initial, end, error) in [
            (
                default,
                AutoInput {
                    cs2_open: false,
                    ..default
                },
                AutoError::GameClosed,
            ),
            (
                default,
                AutoInput {
                    map_installed: false,
                    ..default
                },
                AutoError::MapMissing,
            ),
            (
                default,
                AutoInput {
                    cancelled: true,
                    ..default
                },
                AutoError::Cancelled,
            ),
            (
                default,
                AutoInput {
                    log: AutoLog {
                        wrong_map: true,
                        ..AutoLog::default()
                    },
                    ..default
                },
                AutoError::WrongMap,
            ),
            (
                default,
                AutoInput {
                    log: AutoLog {
                        report: Some(Err(AutoError::NoReport)),
                        ..AutoLog::default()
                    },
                    ..default
                },
                AutoError::NoReport,
            ),
            (
                default,
                AutoInput {
                    elapsed: Duration::from_secs(60),
                    ..default
                },
                AutoError::Timeout,
            ),
            (
                AutoInput {
                    log: AutoLog {
                        phase: Some(Phase::InMap),
                        ..AutoLog::default()
                    },
                    ..default
                },
                AutoInput {
                    elapsed: Duration::from_secs(301),
                    log: AutoLog {
                        phase: Some(Phase::InMap),
                        ..AutoLog::default()
                    },
                    ..default
                },
                AutoError::Timeout,
            ),
            (
                AutoInput {
                    log: AutoLog {
                        phase: Some(Phase::Measuring),
                        ..AutoLog::default()
                    },
                    ..default
                },
                AutoInput {
                    elapsed: Duration::from_secs(241),
                    ..default
                },
                AutoError::Timeout,
            ),
            (
                AutoInput {
                    log: AutoLog {
                        phase: Some(Phase::Measuring),
                        left_map: true,
                        ..AutoLog::default()
                    },
                    ..default
                },
                AutoInput {
                    elapsed: Duration::from_secs(5),
                    ..default
                },
                AutoError::NoReport,
            ),
        ] {
            let mut run = AutoRun::default();
            run.step(initial);
            run.step(end);
            assert_eq!(run.result, Some(Err(error)));
            assert_eq!(run.phase(), AutoPhase::Completed);
        }
    }

    #[test]
    fn automatic_ignores_old_log_and_checks_map_and_minimum_duration() {
        let (_dir, path) = tmp_log();
        let session = format!("{GOOD_MAP}\n{BENCH_CFG}\n{VPROF_STARTED}\n");
        let summary = |secs| {
            format!(
                "[VProf] Summary of 10000 frames and {secs} 1-second intervals\n[VProf] FPS: Avg=201.3, P1=120.6\n"
            )
        };
        let old = format!("{session}{}truncated old line", summary(90));
        fs::write(&path, old.as_bytes()).unwrap();
        let mut log = LogWatcher::open_auto(path.clone()).unwrap();
        append(&path, b"\n");
        append(&path, session.replace(MAP_ID, "1234").as_bytes());
        append(&path, summary(90).as_bytes());
        let wrong = log.poll_auto().unwrap();
        assert!(wrong.wrong_map);
        assert_eq!(wrong.report, None);
        append(&path, session.as_bytes());
        append(&path, summary(89).as_bytes());
        assert_eq!(
            log.poll_auto().unwrap().report,
            Some(Err(AutoError::NoReport))
        );
        append(&path, session.as_bytes());
        append(&path, summary(90).as_bytes());
        assert!(
            log.poll_auto()
                .unwrap()
                .report
                .unwrap()
                .unwrap()
                .map_confirmed
        );
        assert!(fs::read(path).unwrap().starts_with(old.as_bytes()));
    }

    #[test]
    fn automatic_cfg_owns_only_the_file_it_created() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_dir = locate::cs2_cfg_dir(dir.path());
        fs::create_dir_all(&cfg_dir).unwrap();
        let path = cfg_dir.join(AUTO_CFG);
        fs::write(&path, "do usuário").unwrap();
        assert!(BenchmarkCfg::create(dir.path()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "do usuário");
        fs::remove_file(&path).unwrap();
        let cfg = BenchmarkCfg::create(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), AUTO_SCRIPT);
        cfg.remove().unwrap();
        assert!(!path.exists());
        let cfg = BenchmarkCfg::create(dir.path()).unwrap();
        fs::write(&path, "modificado").unwrap();
        assert!(cfg.remove().is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "modificado");
    }

    fn tmp_log() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("console.log");
        (dir, path)
    }

    fn append(path: &Path, bytes: &[u8]) {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    fn append_lines(path: &Path, lines: &[&str]) {
        let mut text = lines.join("\n");
        text.push('\n');
        append(path, text.as_bytes());
    }

    fn report_line(ts: &str, avg: &str, p1: &str) -> String {
        format!("{ts} [VProf] FPS: Avg={avg}, P1={p1}")
    }

    /// Log inventado de uma execução completa no mapa certo.
    fn full_run(avg: &str, p1: &str) -> Vec<String> {
        vec![
            "12/28 10:00:00 Log file started".into(),
            format!("12/28 10:00:05 {GOOD_MAP}"),
            "12/28 10:00:06 Mounting addon '3240880604'".into(),
            "12/28 10:00:09 execing maps/fpsheavenbenchmark.cfg".into(),
            "12/28 10:00:10 Created physics for benchmark_mainmap".into(),
            "12/28 10:00:11 ChangeGameUIState: CSGO_GAME_UI_STATE_LOADINGSCREEN -> CSGO_GAME_UI_STATE_INGAME".into(),
            "12/28 10:00:20 [VProf] VProfLite started.".into(),
            "12/28 10:02:00 [VProf] Summary of 9000 frames and 100 1-second intervals".into(),
            report_line("12/28 10:02:00", avg, p1),
        ]
    }

    fn as_strs(lines: &[String]) -> Vec<&str> {
        lines.iter().map(String::as_str).collect()
    }

    fn done(avg: f64, p1: f64, confirmed: bool) -> Status {
        Status::Done(Report {
            avg_fps: avg,
            p1_fps: p1,
            map_confirmed: confirmed,
        })
    }

    #[test]
    fn watcher_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<LogWatcher>();
    }

    #[test]
    fn console_log_path_follows_the_layout() {
        assert_eq!(
            console_log_path(Path::new("cs2")),
            Path::new("cs2/game/csgo/console.log")
        );
    }

    // --- linhas ---

    fn collect(splitter: &mut LineSplitter, data: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        splitter.feed(data, |l| out.push(l.to_string()));
        out
    }

    #[test]
    fn splitter_handles_crlf_partial_lines_and_split_characters() {
        let mut s = LineSplitter::default();
        assert_eq!(collect(&mut s, b"um\r\ndois\r\ntr"), ["um", "dois"]);
        assert_eq!(collect(&mut s, b"es\n\n"), ["tres", ""]);

        // "ç" = C3 A7, partido ao meio entre duas leituras.
        let bytes = "ação\n".as_bytes();
        let cut = bytes.iter().position(|b| *b == 0xA7).unwrap();
        assert!(collect(&mut s, &bytes[..cut]).is_empty());
        assert_eq!(collect(&mut s, &bytes[cut..]), ["ação"]);
    }

    #[test]
    fn splitter_replaces_invalid_utf8_without_losing_the_line() {
        let mut s = LineSplitter::default();
        assert_eq!(collect(&mut s, b"a\xFFb\n"), ["a\u{FFFD}b"]);
    }

    #[test]
    fn splitter_caps_lines_at_16_kib() {
        let mut s = LineSplitter::default();
        let mut exact = vec![b'x'; MAX_LINE_BYTES];
        exact.push(b'\n');
        assert_eq!(collect(&mut s, &exact).len(), 1);

        // Um byte a mais: descarta a linha toda, mesmo chegando em pedaços.
        let big = vec![b'y'; MAX_LINE_BYTES + 1];
        assert!(collect(&mut s, &big[..10_000]).is_empty());
        assert!(collect(&mut s, &big[10_000..]).is_empty());
        assert!(collect(&mut s, b"mais lixo").is_empty());
        assert_eq!(collect(&mut s, b"\nboa\n"), ["boa"]);
    }

    // --- padrões ---

    #[test]
    fn loading_map_patterns() {
        let m = |l: &str| parse_loading_map(l);
        assert_eq!(
            m(GOOD_MAP),
            Some(LoadingMap {
                name: "de_dust2".into(),
                addon: Some("3240880604".into())
            })
        );
        assert_eq!(
            m("x Loading map \"de_mirage\"").map(|l| l.addon),
            Some(None)
        );
        // Addon malformado: o mapa vale, o addon não.
        assert_eq!(
            m("Loading map \"a\" (addon 'x')").map(|l| l.addon),
            Some(None)
        );
        assert_eq!(
            m("Loading map \"a\"(addon '1')").map(|l| l.addon),
            Some(None)
        );
        assert_eq!(m("Loading map \"\""), None);
        assert_eq!(m("Loading map de_dust2"), None);
        // Primeira ocorrência inválida, segunda válida.
        assert_eq!(
            m("Loading map \"\" Loading map \"b\"").map(|l| l.name),
            Some("b".into())
        );
    }

    #[test]
    fn other_patterns() {
        assert_eq!(parse_mounting_addon("Mounting addon '123'"), Some("123"));
        assert_eq!(parse_mounting_addon("Mounting addon 'x'"), None);
        assert_eq!(parse_mounting_addon("Mounting addon '12"), None);

        assert_eq!(
            parse_exec_map_cfg("execing maps/de_dust2.cfg"),
            Some("de_dust2")
        );
        assert_eq!(
            parse_exec_map_cfg("EXECING MAPS/De_Nuke.CFG"),
            Some("De_Nuke")
        );
        assert_eq!(parse_exec_map_cfg("execing maps/.cfg"), None);
        assert_eq!(parse_exec_map_cfg("execing maps/a-b.cfg"), None);

        assert!(enters_ui_state(
            "ChangeGameUIState: A -> CSGO_GAME_UI_STATE_INGAME",
            UI_INGAME
        ));
        assert!(!enters_ui_state(
            "ChangeGameUIState:  -> CSGO_GAME_UI_STATE_INGAME",
            UI_INGAME
        ));
        assert!(!enters_ui_state(
            "ChangeGameUIState: A -> CSGO_GAME_UI_STATE_MAINMENU",
            UI_INGAME
        ));

        assert_eq!(
            parse_summary_intervals("[VProf] Summary of 10 frames and 95 1-second intervals"),
            Some(95)
        );
        assert_eq!(
            parse_summary_intervals(
                "[VProf] Summary of 10 frames and 99999999999999999999999 1-second intervals"
            ),
            Some(u64::MAX)
        );
        assert_eq!(
            parse_summary_intervals("[VProf] Summary of x frames and 9 1-second intervals"),
            None
        );
    }

    #[test]
    fn fps_numbers_follow_parse_float_and_reject_bad_values() {
        assert_eq!(
            parse_fps_report("[VProf] FPS: Avg=240.5, P1=120"),
            Some((240.5, 120.0))
        );
        // Segundo ponto corta, como o parseFloat.
        assert_eq!(
            parse_fps_report("[VProf] FPS: Avg=1.2.3, P1=.5"),
            Some((1.2, 0.5))
        );
        assert_eq!(
            parse_fps_report("[VProf] FPS: Avg=5., P1=1"),
            Some((5.0, 1.0))
        );
        assert_eq!(parse_fps_report("[VProf] FPS: Avg=0, P1=1"), None);
        assert_eq!(parse_fps_report("[VProf] FPS: Avg=1, P1=0.0"), None);
        assert_eq!(parse_fps_report("[VProf] FPS: Avg=., P1=1"), None);
        assert_eq!(parse_fps_report("[VProf] FPS: Avg=1 P1=1"), None);
        let huge = "9".repeat(400);
        assert_eq!(
            parse_fps_report(&format!("[VProf] FPS: Avg={huge}, P1=1")),
            None
        );
    }

    #[test]
    fn timestamps() {
        assert_eq!(parse_timestamp("01/01 00:00:00 x"), Some(0));
        assert_eq!(parse_timestamp("01/02 00:00:01"), Some(86_401));
        assert_eq!(parse_timestamp("12/31 23:59:59"), Some(WRAP_SECS - 1));
        assert!(parse_timestamp("02/29 00:00:00").is_some());
        for bad in [
            "",
            "x 12/28 10:00:00",
            "13/01 00:00:00",
            "00/10 00:00:00",
            "02/30 00:00:00",
            "01/01 24:00:00",
            "01/01 00:60:00",
            "1/01 00:00:000",
            "01-01 00:00:00",
        ] {
            assert_eq!(parse_timestamp(bad), None, "{bad}");
        }
        assert_eq!(elapsed_secs(Some(10), Some(100)), Some(90));
        assert_eq!(elapsed_secs(Some(WRAP_SECS - 40), Some(60)), Some(100));
        assert_eq!(elapsed_secs(None, Some(1)), None);
    }

    // --- observador ---

    #[test]
    fn full_run_goes_through_every_phase() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        assert_eq!(w.poll().unwrap(), Status::NoLog);

        let run = full_run("240.5", "120.25");
        let run = as_strs(&run);
        append_lines(&path, &run[..1]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
        append_lines(&path, &run[1..3]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
        append_lines(&path, &run[3..4]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
        append_lines(&path, &run[4..6]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::InMap));
        append_lines(&path, &run[6..7]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::Measuring));
        append_lines(&path, &run[7..]);
        assert_eq!(w.poll().unwrap(), done(240.5, 120.25, true));
        // Permanece.
        assert_eq!(w.poll().unwrap(), done(240.5, 120.25, true));
    }

    #[test]
    fn open_in_the_middle_of_a_measurement() {
        let (_dir, path) = tmp_log();
        let run = full_run("200", "100");
        let run = as_strs(&run);
        append_lines(&path, &run[..7]);
        let mut w = LogWatcher::open(path.clone()).unwrap();
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::Measuring));
        append_lines(&path, &run[7..]);
        assert_eq!(w.poll().unwrap(), done(200.0, 100.0, true));
    }

    #[test]
    fn open_discards_a_result_that_was_already_in_the_file() {
        let (_dir, path) = tmp_log();
        append_lines(&path, &as_strs(&full_run("999", "888")));
        let mut w = LogWatcher::open(path.clone()).unwrap();
        // Mapa certo ainda carregado, medição já encerrada: nunca Done.
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::InMap));

        // Nova rodada no mesmo mapa, depois da abertura.
        append_lines(&path, &["12/28 11:00:00 [VProf] VProfLite started."]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::Measuring));
        append_lines(
            &path,
            &[
                "12/28 11:02:00 [VProf] Summary of 1 frames and 120 1-second intervals",
                "12/28 11:02:00 [VProf] FPS: Avg=300, P1=150",
            ],
        );
        assert_eq!(w.poll().unwrap(), done(300.0, 150.0, true));
    }

    #[test]
    fn open_with_old_result_and_a_nonbenchmark_map_waits_for_the_map() {
        let (_dir, path) = tmp_log();
        let mut lines = full_run("999", "888");
        lines.push("12/28 12:00:00 Loading map \"de_mirage\"".into());
        append_lines(&path, &as_strs(&lines));
        let mut w = LogWatcher::open(path).unwrap();
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
    }

    #[test]
    fn open_with_an_old_result_without_map_identification_waits() {
        let (_dir, path) = tmp_log();
        append_lines(&path, &[&report_line("12/28 10:00:00", "100", "50")]);
        let mut w = LogWatcher::open(path).unwrap();
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
    }

    #[test]
    fn other_map_is_not_a_failure_and_its_report_is_ignored() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                "12/28 10:00:05 Loading map \"de_mirage\"",
                "12/28 10:00:20 [VProf] VProfLite started.",
                "12/28 10:02:00 [VProf] Summary of 1 frames and 100 1-second intervals",
                "12/28 10:02:00 [VProf] FPS: Avg=100, P1=50",
            ],
        );
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
        // O dust2 da Oficina sem o addon certo também é "outro mapa".
        append_lines(&path, &["12/28 10:03:00 Loading map \"de_dust2\""]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
        append_lines(
            &path,
            &["12/28 10:04:00 Loading map \"de_dust2\" (addon '999')"],
        );
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
    }

    #[test]
    fn wrong_map_then_the_right_one_starts_a_clean_session() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                "12/28 09:00:00 Loading map \"de_mirage\"",
                "12/28 09:00:20 [VProf] VProfLite started.",
                "12/28 09:02:00 [VProf] FPS: Avg=1, P1=1",
            ],
        );
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
        let run = full_run("321", "123");
        append_lines(&path, &as_strs(&run[1..4]));
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
        append_lines(&path, &as_strs(&run[4..]));
        assert_eq!(w.poll().unwrap(), done(321.0, 123.0, true));
    }

    #[test]
    fn a_new_map_load_clears_done_and_incomplete() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(&path, &as_strs(&full_run("100", "50")));
        assert_eq!(w.poll().unwrap(), done(100.0, 50.0, true));
        append_lines(&path, &["12/28 11:00:00 Loading map \"de_mirage\""]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));

        append_lines(
            &path,
            &[
                &format!("12/28 11:01:00 {GOOD_MAP}"),
                "12/28 11:01:05 Created physics for benchmark_mainmap",
                "12/28 11:01:10 [VProf] VProfLite started.",
                "12/28 11:01:40 [VProf] Summary of 1 frames and 30 1-second intervals",
                "12/28 11:01:40 [VProf] FPS: Avg=100, P1=50",
            ],
        );
        assert_eq!(w.poll().unwrap(), Status::Incomplete);
        assert_eq!(w.poll().unwrap(), Status::Incomplete);
        append_lines(&path, &[&format!("12/28 11:05:00 {GOOD_MAP}")]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
    }

    #[test]
    fn duration_uses_timestamps_or_interval_count() {
        // 89 s pelo relógio, mesmo com muitos intervalos: incompleto.
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                GOOD_MAP,
                "12/28 10:00:00 [VProf] VProfLite started.",
                "[VProf] Summary of 1 frames and 500 1-second intervals",
                "12/28 10:01:29 [VProf] FPS: Avg=100, P1=50",
            ],
        );
        assert_eq!(w.poll().unwrap(), Status::Incomplete);

        // 90 s exatos valem.
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                GOOD_MAP,
                "12/28 10:00:00 [VProf] VProfLite started.",
                "12/28 10:01:30 [VProf] FPS: Avg=100, P1=50",
            ],
        );
        assert_eq!(w.poll().unwrap(), done(100.0, 50.0, true));

        // Sem nenhum timestamp, contam os intervalos.
        for (intervals, expected) in [(89, Status::Incomplete), (90, done(100.0, 50.0, true))] {
            let (_dir, path) = tmp_log();
            let mut w = LogWatcher::open(path.clone()).unwrap();
            append_lines(
                &path,
                &[
                    GOOD_MAP,
                    "[VProf] VProfLite started.",
                    &format!("[VProf] Summary of 1 frames and {intervals} 1-second intervals"),
                    "[VProf] FPS: Avg=100, P1=50",
                ],
            );
            assert_eq!(w.poll().unwrap(), expected, "{intervals}");
        }

        // Sem timestamp e sem resumo: 0 intervalos.
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(&path, &[GOOD_MAP, "[VProf] FPS: Avg=100, P1=50"]);
        assert_eq!(w.poll().unwrap(), Status::Incomplete);
    }

    #[test]
    fn year_rollover_counts_the_real_elapsed_time() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                GOOD_MAP,
                "12/31 23:58:40 [VProf] VProfLite started.",
                "01/01 00:00:20 [VProf] FPS: Avg=100, P1=50",
            ],
        );
        assert_eq!(w.poll().unwrap(), done(100.0, 50.0, true));
    }

    #[test]
    fn report_without_any_map_identification_is_unconfirmed() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                "12/28 10:00:00 [VProf] VProfLite started.",
                "12/28 10:02:00 [VProf] FPS: Avg=150, P1=75",
            ],
        );
        assert_eq!(w.poll().unwrap(), done(150.0, 75.0, false));
    }

    #[test]
    fn fallback_identification_from_cfg_and_mounted_addon() {
        let tail = [
            "12/28 10:00:09 execing maps/fpsheavenbenchmark.cfg",
            "12/28 10:00:11 ChangeGameUIState: A -> CSGO_GAME_UI_STATE_INGAME",
            "12/28 10:00:20 [VProf] VProfLite started.",
            "12/28 10:02:00 [VProf] FPS: Avg=150, P1=75",
        ];
        for head in [
            vec!["execing maps/de_dust2.cfg", "Mounting addon '3240880604'"],
            vec!["Mounting addon '3240880604'"],
            vec!["execing maps/de_dust2.cfg"],
        ] {
            let (_dir, path) = tmp_log();
            let mut w = LogWatcher::open(path.clone()).unwrap();
            append_lines(&path, &head);
            assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
            append_lines(&path, &tail);
            assert_eq!(w.poll().unwrap(), done(150.0, 75.0, true), "{head:?}");
        }
        for head in [
            vec!["execing maps/de_mirage.cfg"],
            vec!["Mounting addon '111'"],
            vec!["execing maps/de_dust2.cfg", "Mounting addon '111'"],
        ] {
            let (_dir, path) = tmp_log();
            let mut w = LogWatcher::open(path.clone()).unwrap();
            append_lines(&path, &head);
            append_lines(&path, &tail);
            assert_eq!(
                w.poll().unwrap(),
                Status::Pending(Phase::WaitingForMap),
                "{head:?}"
            );
        }
    }

    #[test]
    fn truncation_resets_the_session() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(&path, &as_strs(&full_run("100", "50")));
        assert_eq!(w.poll().unwrap(), done(100.0, 50.0, true));

        fs::write(&path, b"").unwrap();
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));

        // Conteúdo novo, menor que o antigo, é lido do começo.
        append_lines(&path, &["12/29 08:00:00 Log file started", GOOD_MAP]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
    }

    #[test]
    fn replaced_file_that_is_larger_is_detected() {
        let (_dir, path) = tmp_log();
        append_lines(&path, &["12/28 10:00:00 Log file started", "ruído"]);
        let mut w = LogWatcher::open(path.clone()).unwrap();
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));

        // Outro arquivo, maior, com início diferente e um resultado completo.
        fs::remove_file(&path).unwrap();
        let mut run = full_run("77", "33");
        run[0] = "12/29 07:30:00 Log file started again".into();
        append_lines(&path, &as_strs(&run));
        assert_eq!(w.poll().unwrap(), done(77.0, 33.0, true));
    }

    #[test]
    fn missing_file_is_not_an_error_and_reappearing_starts_fresh() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        assert_eq!(w.poll().unwrap(), Status::NoLog);
        append_lines(&path, &as_strs(&full_run("111", "55")));
        assert_eq!(w.poll().unwrap(), done(111.0, 55.0, true));

        fs::remove_file(&path).unwrap();
        assert_eq!(w.poll().unwrap(), Status::NoLog);
        append_lines(&path, &["12/29 00:00:00 Log file started"]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
    }

    #[test]
    fn file_that_appears_after_open_counts_as_new_content() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        assert_eq!(w.poll().unwrap(), Status::NoLog);
        append_lines(&path, &as_strs(&full_run("90", "45")));
        assert_eq!(w.poll().unwrap(), done(90.0, 45.0, true));
    }

    #[test]
    fn line_split_between_polls_including_inside_a_character() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(&path, &[GOOD_MAP, "Created physics for benchmark_mainmap"]);
        w.poll().unwrap();
        append_lines(&path, &["[VProf] VProfLite started."]);

        // O relatório chega em três pedaços; o do meio corta o "ç" de "ação".
        let line = "12/28 10:02:00 ação [VProf] FPS: Avg=222, P1=111\n".as_bytes();
        let cc = line.iter().position(|b| *b == 0xA7).unwrap();
        let tail = line.len() - 12;
        append(&path, &line[..cc]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::Measuring));
        append(&path, &line[cc..tail]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::Measuring));
        append(&path, &line[tail..]);
        assert_eq!(w.poll().unwrap(), Status::Incomplete);
    }

    #[test]
    fn crlf_and_invalid_utf8_do_not_break_matching() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        let mut bytes = Vec::new();
        for line in full_run("180", "90") {
            bytes.extend_from_slice(b"\xFF\xFE lixo\r\n");
            bytes.extend_from_slice(line.as_bytes());
            bytes.extend_from_slice(b"\r\n");
        }
        append(&path, &bytes);
        assert_eq!(w.poll().unwrap(), done(180.0, 90.0, true));
    }

    #[test]
    fn giant_line_is_dropped_and_the_next_one_still_counts() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        // Uma linha "Loading map" do mapa certo, mas gigante, não vale.
        let giant = format!("{GOOD_MAP}{}\n", " ".repeat(MAX_LINE_BYTES * 2));
        append(&path, giant.as_bytes());
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::WaitingForMap));
        // Gigante chegando em dois polls, e a linha seguinte normal.
        append(&path, giant.as_bytes().get(..20_000).unwrap());
        w.poll().unwrap();
        append(&path, giant.as_bytes().get(20_000..).unwrap());
        append_lines(&path, &[GOOD_MAP]);
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
    }

    #[test]
    fn report_with_invalid_numbers_is_not_a_result() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(
            &path,
            &[
                GOOD_MAP,
                "12/28 10:00:00 [VProf] VProfLite started.",
                "12/28 10:02:00 [VProf] FPS: Avg=0, P1=0",
                &report_line("12/28 10:02:00", &"9".repeat(400), "1"),
            ],
        );
        assert_eq!(w.poll().unwrap(), Status::Pending(Phase::LoadingMap));
        append_lines(&path, &["12/28 10:02:01 [VProf] FPS: Avg=10, P1=5"]);
        assert_eq!(w.poll().unwrap(), done(10.0, 5.0, true));
    }

    #[test]
    fn only_the_first_report_counts_until_the_next_map() {
        let (_dir, path) = tmp_log();
        let mut w = LogWatcher::open(path.clone()).unwrap();
        append_lines(&path, &as_strs(&full_run("100", "50")));
        append_lines(&path, &["12/28 10:05:00 [VProf] FPS: Avg=999, P1=999"]);
        assert_eq!(w.poll().unwrap(), done(100.0, 50.0, true));
    }

    #[test]
    fn open_on_a_directory_is_an_error_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        assert!(LogWatcher::open(dir.path().to_path_buf()).is_err());
    }

    // --- biblioteca ---

    fn write_libraryfolders(base: &Path, libraries: &[&Path]) {
        let esc = |p: &Path| p.to_string_lossy().replace('\\', "\\\\");
        let mut text = String::from("\"libraryfolders\"\n{\n");
        for (i, lib) in libraries.iter().enumerate() {
            text.push_str(&format!(
                "\t\"{i}\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n",
                esc(lib)
            ));
        }
        text.push_str("}\n");
        let file = base.join("steamapps/libraryfolders.vdf");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    #[test]
    fn map_installed_in_the_second_library() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().join("Steam");
        let extra = tmp.path().join("Jogos").join("SteamLibrary");
        fs::create_dir_all(&extra).unwrap();
        write_libraryfolders(&base, &[&base, &extra]);
        assert!(!is_map_installed(&base));

        // Outro item da Oficina não conta.
        fs::create_dir_all(extra.join("steamapps/workshop/content/730/111")).unwrap();
        assert!(!is_map_installed(&base));

        fs::create_dir_all(extra.join("steamapps/workshop/content/730").join(MAP_ID)).unwrap();
        assert!(is_map_installed(&base));
    }

    #[test]
    fn map_installed_in_the_base_library() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(
            tmp.path()
                .join("steamapps/workshop/content/730")
                .join(MAP_ID),
        )
        .unwrap();
        assert!(is_map_installed(tmp.path()));
    }

    /// Linhas de uma execução real do CS2: sem `Loading map`, só com os sinais alternativos.
    const REAL_RUN: &[&str] = &[
        "12/28 21:58:44 [EngineServiceManager] Mounting addon '3240880604'",
        "12/28 21:58:44 [InputService] execing maps/de_dust2.cfg",
        "12/28 21:58:45 [InputService] execing maps/fpsheavenbenchmark.cfg",
        "12/28 21:58:49 ChangeGameUIState: CSGO_GAME_UI_STATE_LOADINGSCREEN -> CSGO_GAME_UI_STATE_INGAME",
        "12/28 21:58:49 [Server] Created physics for benchmark_mainmap",
        "12/28 21:58:58 [VProf] VProfLite started.",
        "12/28 22:01:01 [VProf] Summary of 19403 frames and 122 1-second intervals.  (128 frames excluded from analysis.)",
        "12/28 22:01:01 [VProf] FPS: Avg=158.6, P1=81.6",
        "12/28 22:01:01 [VProf] VProfLite stopped.",
        "12/28 22:01:01 ChangeGameUIState: CSGO_GAME_UI_STATE_INGAME -> CSGO_GAME_UI_STATE_MAINMENU",
    ];

    #[test]
    fn real_run_is_read_and_the_menu_closes_the_map() {
        let mut session = Session::default();
        for line in REAL_RUN {
            session.consume(line);
        }
        let expected = Status::Done(Report {
            avg_fps: 158.6,
            p1_fps: 81.6,
            map_confirmed: true,
        });
        assert_eq!(session.status(), expected);

        // Medir de novo: a execução antiga só dá contexto, e o jogo está no menu.
        let mut again = Session {
            replay: true,
            ..Session::default()
        };
        for line in REAL_RUN {
            again.consume(line);
        }
        again.replay = false;
        assert_eq!(again.status(), Status::Pending(Phase::WaitingForMap));
        for line in REAL_RUN {
            again.consume(line);
        }
        assert_eq!(again.status(), expected);
    }
}
