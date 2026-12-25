//! Handing the checks a person or an agent types in a shell to the service, by themselves.
//!
//! A client calls this program before it runs a shell line (`claude`, for Claude Code). When
//! the line holds a check that is better run remotely, the client runs the line with that
//! check replaced by `machinestream-mcp check '<command>'`. Four rules keep that safe:
//!
//! - **`check` runs nothing on this machine.** It runs its command remotely or not at all, so
//!   the client can let it through without asking, whatever command it is given.
//! - **The line does what it did.** Only a check is replaced, with the pipes, the
//!   redirections and the other commands around it as they were ([`line`]). Whatever is not
//!   understood, or counts on something only this machine has, stays as typed.
//! - **A check that did not run is never taken for one that ran.** In a session that runs
//!   everything without asking, the line also holds the command as it was typed, and the shell
//!   runs it when the service did not. In any other session a check goes only when the line is
//!   sure to say so ([`Session`]).
//! - **The person's own rules hold.** A line that a deny or ask rule may mean stays as typed
//!   ([`rules`]).
//!
//! A check goes there the first time. After that it runs where it was quicker: how long it
//! took on both sides is remembered by the engine, for the ContextStream MCP as well.

pub mod ahead;
pub mod claude;
pub mod cli;
pub mod codex;
pub mod line;
pub mod memory;
mod packages;
pub mod purpose;
pub mod rules;
pub mod settings;
mod started;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use mcp_client::check_routing::{self, Evidence, Outcome, Store};
use mcp_client::command_hints::{self, Cache};

use crate::config::Settings;
use crate::engine::CHECK_TOOL;
use line::{Check, Here, Takes, Told};
use memory::{Memory, Side};
use rules::Rules;

/// `off` keeps every check on this machine, `on` sends every one the service takes. In the
/// environment, or in front of a single command.
pub const ENV_SWITCH: &str = "MACHINESTREAM";

/// The name of this program, in the lines it changes.
pub const PROGRAM: &str = "machinestream-mcp";

/// A check that took no longer than this is quicker to run where it is than to send.
const SMALL: Duration = Duration::from_secs(3);

/// How long nobody asks again for a list of commands that could not be had.
const ASK_AGAIN: Duration = Duration::from_secs(5 * 60);

/// What the person said with [`ENV_SWITCH`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    Off,
    On,
}

impl Switch {
    fn of(value: &str) -> Option<Self> {
        match value
            .trim_matches(['\'', '"'])
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "off" | "0" | "false" | "no" | "never" | "local" => Some(Self::Off),
            "on" | "1" | "true" | "yes" | "always" | "remote" => Some(Self::On),
            _ => None,
        }
    }

    /// What this process's environment says. The engine's own switches count too.
    pub fn in_env() -> Option<Self> {
        let own = std::env::var(ENV_SWITCH)
            .ok()
            .and_then(|value| Self::of(&value));
        if own.is_some() {
            own
        } else if command_hints::off_in_env() {
            Some(Self::Off)
        } else {
            check_routing::forced_in_env().then_some(Self::On)
        }
    }

    /// What a line says for the commands on it.
    pub fn on_line(line: &str) -> Option<Self> {
        let own = switches_in(line)
            .last()
            .and_then(|word| Self::of(&line[word.clone()][ENV_SWITCH.len() + 1..]));
        if own.is_some() {
            own
        } else if command_hints::off_in_command(line) {
            Some(Self::Off)
        } else {
            check_routing::forced_in_command(line).then_some(Self::On)
        }
    }
}

/// Where `MACHINESTREAM=<value>` is set in `text`, for a command or from there on.
fn switches_in(text: &str) -> Vec<Range<usize>> {
    let is_one = |word: &Range<usize>| {
        let value = text[word.clone()].strip_prefix(ENV_SWITCH);
        value.is_some_and(|value| value.starts_with('='))
    };
    line::variables(text).into_iter().filter(is_one).collect()
}

/// `command` as the service is to see it: without the switch in front of it.
fn without_switch(command: &str) -> String {
    let mut out = String::with_capacity(command.len());
    let mut at = 0;
    for word in switches_in(command) {
        out.push_str(&command[at..word.start]);
        let rest = &command[word.end..];
        at = word.end + rest.len() - rest.trim_start().len();
    }
    out.push_str(&command[at..]);
    out
}

/// Why a check runs where it does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Why {
    /// `MACHINESTREAM=on`.
    AskedFor,
    FirstTime,
    NotInstalledHere,
    /// A build goes there, and the checks after it with it.
    Build,
    BuiltThere,
    QuickerThere {
        here: f64,
        there: f64,
    },
    NotSmall,
    /// It is small there, and nothing is built for it here yet.
    ColdHere,
    /// It was run here with `MACHINESTREAM=off`, or the service could not take it just now.
    KeptHere,
    SentBack,
    /// Something about it is on this machine alone ([`purpose`], or what the line says).
    KeepsRunning,
    ChangesFiles,
    WritesAFile,
    OnlyHere,
    Secret,
    /// The rest of its line would take a check that did not run for one that failed.
    Unheard,
    /// It would run before its line does, and what stands before it may matter to it.
    NotAhead,
    /// It is in another repository than the session, and a check runs outside the sandbox.
    AnotherRepository,
    Formatter,
    BuiltHere,
    /// Something else on its line may want the files it makes.
    FilesWantedHere,
    QuickerHere {
        here: f64,
        there: f64,
    },
    Small,
}

/// Where a check runs, and why.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Route {
    pub side: Side,
    pub why: Why,
}

impl Route {
    fn there(why: Why) -> Self {
        Self {
            side: Side::There,
            why,
        }
    }

    fn here(why: Why) -> Self {
        Self {
            side: Side::Here,
            why,
        }
    }

    fn goes(&self) -> bool {
        self.side == Side::There
    }

    /// The reason in words, after "because".
    pub fn because(&self) -> String {
        let took = |seconds: f64| format!("{seconds:.1} s");
        match self.why {
            Why::AskedFor => format!("{ENV_SWITCH}=on sends every check"),
            Why::FirstTime => "it has not run on MachineStream from this checkout lately".into(),
            Why::NotInstalledHere => "its program is not installed here".into(),
            Why::Build => {
                "a build runs there, so that the checks after it find its files there".into()
            }
            Why::BuiltThere => {
                "this project was last built there, and the build files here are older".into()
            }
            Why::QuickerThere { here, there } => {
                format!("it took {} there and {} here", took(there), took(here))
            }
            Why::NotSmall => "it takes more than a moment".into(),
            Why::ColdHere => "it is quick there, and nothing is built for it here yet".into(),
            Why::KeptHere => {
                format!("it was run here on purpose ({ENV_SWITCH}=off), or MachineStream could not take it just now")
            }
            Why::SentBack => "MachineStream sent it back in the last 24 hours".into(),
            Why::KeepsRunning => "it runs until somebody here stops it".into(),
            Why::ChangesFiles => "it changes files, and those are here".into(),
            Why::WritesAFile => "it writes a file that is wanted here".into(),
            Why::OnlyHere => "it counts on something only this machine has".into(),
            Why::Secret => "something on it looks like a secret, and that is not sent".into(),
            Why::Unheard => {
                "the rest of the line goes by its result, and could not tell a check that failed from one that did not run".into()
            }
            Why::NotAhead => {
                "in Codex a check runs before its line does, and what stands before this one may matter to it, or keep the line from coming to it".into()
            }
            Why::AnotherRepository => {
                "it is in another repository than Codex, and only checks of its own are sent".into()
            }
            Why::Formatter => "a formatter takes a moment and is about the files here".into(),
            Why::BuiltHere => {
                "this project was last built here, and the build files there are older".into()
            }
            Why::FilesWantedHere => "something else on the line may want the files built".into(),
            Why::QuickerHere { here, there } => {
                format!("it took {} here and {} there", took(here), took(there))
            }
            Why::Small => "it takes less time than the trip".into(),
        }
    }
}

/// What else is known of a check, beside the times.
#[derive(Debug, Default, Clone, Copy)]
struct Known {
    /// Why it belongs on this machine, whatever else is known.
    purpose: Option<Why>,
    kept_here: bool,
    builds: bool,
    newest_build: Option<Side>,
}

/// Where a check runs, given what is known about it.
fn decide(evidence: &Evidence, known: Known) -> Route {
    if let Some(why) = known.purpose {
        return Route::here(why);
    }
    if evidence.forced {
        return Route::there(Why::AskedFor);
    }
    if known.kept_here {
        return Route::here(Why::KeptHere);
    }
    if evidence.refused_lately {
        return Route::here(Why::SentBack);
    }
    if !evidence.installed {
        return Route::there(Why::NotInstalledHere);
    }
    if evidence.formatter {
        return Route::here(Why::Formatter);
    }
    // A build and the checks that read its files belong on one side. One that takes a moment
    // here is not worth taking them all along.
    if known.builds {
        let quick = evidence.here.is_some_and(|here| here <= SMALL);
        return if quick && known.newest_build != Some(Side::There) {
            Route::here(Why::Small)
        } else {
            Route::there(Why::Build)
        };
    }
    match known.newest_build {
        Some(Side::There) => return Route::there(Why::BuiltThere),
        Some(Side::Here) => return Route::here(Why::BuiltHere),
        None => {}
    }
    let warm = evidence.warm_cache == Some(true);
    let by_time = |here: Option<Duration>, there: Option<Duration>| match (here, there) {
        (Some(here), Some(there)) => {
            let (h, t) = (here.as_secs_f64(), there.as_secs_f64());
            Some(if here <= there {
                Route::here(Why::QuickerHere { here: h, there: t })
            } else {
                Route::there(Why::QuickerThere { here: h, there: t })
            })
        }
        (Some(here), None) if here <= SMALL => Some(Route::here(Why::Small)),
        (None, Some(there)) if there <= SMALL => Some(if warm {
            Route::here(Why::Small)
        } else {
            Route::there(Why::ColdHere)
        }),
        (None, None) => None,
        _ => Some(Route::there(Why::NotSmall)),
    };
    if let Some(route) = by_time(evidence.here, evidence.there) {
        return route;
    }
    // Then others of its kind in this checkout: an agent seldom types the same test twice.
    let longest = evidence.family_here.max(evidence.family_there);
    match longest {
        Some(longest) if longest <= SMALL && (warm || evidence.family_here.is_some()) => {
            Route::here(Why::Small)
        }
        Some(_) => Route::there(Why::NotSmall),
        None => Route::there(Why::FirstTime),
    }
}

/// What a session does with a line before it runs, which decides how a check is carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    /// It may ask the person first. `check` alone needs no question, so nothing else is put on
    /// the line, and a check that the service does not run has to be typed again.
    Asks,
    /// It runs every line at once. The command as it was typed stands behind the check, for
    /// the shell to run when the service does not: the line does what it did either way.
    RunsAll,
}

/// Why a line stays as it was typed.
#[derive(Debug, Clone, PartialEq)]
pub enum Stays {
    SwitchedOff,
    /// It hands its command to this program, or to the ContextStream MCP, already.
    HandedOver,
    /// Nothing on it is a check that can be handed over.
    NoCheck,
    NotInACheckout,
    /// A deny or ask rule may mean it.
    Rule,
    /// A settings file that may hold rules cannot be read.
    Unreadable(PathBuf),
    /// Another hook changes commands too, and one of the two changes would be lost.
    AnotherHook(String),
    /// Commands run in a sandbox without a network.
    Sandboxed,

    /// The repository's own git settings have git start a program, or read another file.
    GitSettings,
    Paused(String),
    /// Every check on it is better run here.
    BetterHere(Vec<(String, Route)>),
}

/// A line with its checks handed over.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub line: String,
    /// Every check on the line, with where it runs.
    pub checks: Vec<(String, Route)>,
}

/// What this machine knows when a line comes.
pub struct Machine {
    pub hints: Cache,
    pub memory: Memory,
    pub times: Store,
    pub path: Option<std::ffi::OsString>,
    pub home: Option<PathBuf>,
}

impl Machine {
    /// `None` when nobody is signed in, or it is not known which commands the service takes.
    /// Not knowing it is put right in the background.
    pub fn read(settings: &Settings) -> Option<Self> {
        let key = settings.api_key.as_deref()?;
        let identity = command_hints::local_identity(key);
        let (hints, fresh) = known_hints(&identity, &settings.api_url);
        if !fresh {
            ask_in_the_background();
        }
        Some(Self {
            hints: hints?,
            memory: Memory::read(),
            times: check_routing::store_path()
                .map(|path| Store::read(&path))
                .unwrap_or_default(),
            path: std::env::var_os("PATH"),
            home: dirs::home_dir(),
        })
    }

    /// The checks of `line` the service takes. `None` when there are none.
    pub fn checks(&self, line: &str, cwd: &Path) -> Option<Vec<Check>> {
        let hints = about(&self.hints, &line::programs(line)?)?;
        let matcher = hints.matcher();
        let takes = |command: &str, folder: Option<&Path>| {
            let command = without_switch(command);
            let taken = matcher
                .tool_for(&command)
                .is_some_and(|tool| tool.name == CHECK_TOOL);
            match taken {
                false => Takes::No,
                true if purpose::of(&command, folder).is_some() => Takes::InPieces,
                true => Takes::Yes,
            }
        };
        let mut checks = line::checks(line, cwd, &takes)?;
        for check in &mut checks {
            check.command = without_switch(&check.command);
        }
        (!checks.is_empty()).then_some(checks)
    }

    /// Whether the service takes `command` as it is, and nothing about it belongs here.
    pub fn takes(&self, command: &str, folder: &Path) -> bool {
        purpose::of(command, Some(folder)).is_none()
            && self.checks(command, folder).is_some_and(
                |checks| matches!(checks.as_slice(), [only] if only.command == command),
            )
    }

    /// Where `command` runs when it is typed in `folder`.
    pub fn route(&self, command: &str, folder: &Path, switch: Option<Switch>) -> Route {
        let checkout = check_routing::checkout_key(folder);
        let evidence = check_routing::evidence_with(
            &self.times,
            bare(command),
            &[],
            folder,
            self.path.as_deref(),
            self.home.as_deref(),
            |name| std::env::var_os(name).map(PathBuf::from),
            switch == Some(Switch::On),
            SystemTime::now(),
        );
        let newest_build = self.memory.newest_build(&checkout);
        let known = Known {
            purpose: purpose::of(command, Some(folder)),
            kept_here: self
                .memory
                .kept_here(&checkout, &key_of(command))
                .or_else(|| self.memory.kept_here(&checkout, &key_of_program(command)))
                .is_some(),
            builds: purpose::builds(command),
            // Where it was built last is nothing to a linter.
            newest_build: newest_build.filter(|_| purpose::reads_builds(command, Some(folder))),
        };
        let route = decide(&evidence, known);
        let settled = known.purpose.is_some()
            || known.kept_here
            || known.builds
            || evidence.forced
            || evidence.refused_lately
            || evidence.here.is_some()
            || evidence.there.is_some();
        // Nothing is known of several checks as one: they go when one of them would.
        let parts = line::in_a_row(bare(command)).filter(|_| !settled);
        let mut routes = parts.iter().flatten();
        routes
            .find_map(|part| Some(self.route(part, folder, switch)).filter(|one| one.goes()))
            .unwrap_or(route)
    }

    /// The checks of `line`, typed in `cwd`, each with where it runs: one of them at least
    /// goes. `unheard` says of which nobody would hear that it did not run.
    fn routed(
        &self,
        line: &str,
        cwd: &Path,
        unheard: &dyn Fn(&Check) -> bool,
    ) -> Result<Vec<(Check, Route)>, Stays> {
        let switch = Switch::on_line(line).or_else(Switch::in_env);
        if switch == Some(Switch::Off) {
            return Err(Stays::SwitchedOff);
        }
        if is_handed_over(line) {
            return Err(Stays::HandedOver);
        }
        let checks = self.checks(line, cwd).ok_or(Stays::NoCheck)?;
        let folder = |check: &Check| check.folder.clone().unwrap_or_else(|| cwd.to_path_buf());
        let mut routed: Vec<(Check, Route)> = Vec::new();
        for check in checks {
            let folder = folder(&check);
            if !in_a_checkout(&folder) {
                continue;
            }
            let route = match check.here {
                Some(Here::FilesWanted) => Route::here(Why::FilesWantedHere),
                Some(Here::CountsOnIt) => Route::here(Why::OnlyHere),
                None => self.route(&check.command, &folder, switch),
            };
            let route = if route.goes() && unheard(&check) {
                Route::here(Why::Unheard)
            } else {
                route
            };
            routed.push((check, route));
        }
        let Some((first, _)) = routed.first() else {
            return Err(Stays::NotInACheckout);
        };
        let checkout = check_routing::checkout_key(&folder(first));
        let reads_builds =
            |check: &Check| purpose::reads_builds(&check.command, Some(&folder(check)));
        keep_together(&mut routed, &reads_builds);
        if !routed.iter().any(|(_, route)| route.goes()) {
            let named = routed
                .into_iter()
                .map(|(check, route)| (check.command, route));
            return Err(Stays::BetterHere(named.collect()));
        }
        if let Some(pause) = self.memory.paused(&checkout) {
            return Err(Stays::Paused(pause.why.clone()));
        }
        Ok(routed)
    }

    /// What becomes of `line`, typed in `cwd`: the same line with its checks handed to
    /// `program` (a word of the shell), or why it stays as it is. `rules` are read only when
    /// there is something to hand over.
    pub fn hand_over(
        &self,
        line: &str,
        cwd: &Path,
        program: &str,
        session: Session,
        rules: &dyn Fn() -> Rules,
    ) -> Result<Changed, Stays> {
        let unheard = |check: &Check| session == Session::Asks && check.told == Told::Never;
        let routed = self.routed(line, cwd, &unheard)?;
        let named: Vec<(String, Route)> = routed
            .iter()
            .map(|(check, route)| (check.command.clone(), *route))
            .collect();
        let going: Vec<Check> = routed
            .iter()
            .filter(|(_, route)| route.goes())
            .map(|(check, _)| check.clone())
            .collect();
        let rules = rules();
        if let Some(file) = rules.unreadable {
            return Err(Stays::Unreadable(file));
        }
        if rules.may_mean(line) {
            return Err(Stays::Rule);
        }
        if let Some(hook) = &rules.another_changes {
            if routed[0].0.has_company {
                return Err(Stays::AnotherHook(hook.clone()));
            }
            // The command itself would run as it was typed, without what that hook does to it.
            if session == Session::RunsAll {
                let rules = || rules.clone();
                return self.hand_over(line, cwd, program, Session::Asks, &rules);
            }
        }
        if rules.keeps_inside(PROGRAM) {
            return Err(Stays::Sandboxed);
        }
        let line = line::replaced(line, &going, &|check| carried(program, check, session));
        // Also when the person refused this very program.
        if rules.may_mean(&line) {
            return Err(Stays::Rule);
        }
        Ok(Changed {
            line,
            checks: named,
        })
    }
}

/// What stands on a line for `check`.
fn carried(program: &str, check: &Check, session: Session) -> String {
    let command = command_hints::shell_quote(&check.command);
    let key = cli::new_key();
    match session {
        // The first command says how it went, or that it did not run. The second has the
        // output, for the pipe behind it.
        Session::Asks if check.told == Told::Before => {
            format!(
                "{program} check --hold --taken {key} {command} && {program} check --status {key}"
            )
        }
        Session::Asks => format!("{program} check {command}"),
        Session::RunsAll => {
            let quiet = if check.quiet { "--quiet " } else { "" };
            let typed = &check.typed;
            format!("if {program} check {quiet}--taken {key} {command}; then {program} check --status {key}; else {typed}; fi")
        }
    }
}

/// A build and the checks after it belong on one side: the build's files are there. When one
/// of them has to stay here, they all do; else the checks after the build go where it goes.
fn keep_together(routed: &mut [(Check, Route)], reads_builds: &dyn Fn(&Check) -> bool) {
    let Some(build) = routed
        .iter()
        .position(|(check, _)| purpose::builds(&check.command))
    else {
        return;
    };
    let has_to_stay = |route: &Route| {
        matches!(
            route.why,
            Why::KeptHere
                | Why::SentBack
                | Why::FilesWantedHere
                | Why::KeepsRunning
                | Why::ChangesFiles
                | Why::WritesAFile
                | Why::OnlyHere
                | Why::Secret
                | Why::Unheard
        )
    };
    let mut together: Vec<&mut (Check, Route)> = routed[build..]
        .iter_mut()
        .enumerate()
        .filter(|(at, (check, _))| *at == 0 || reads_builds(check))
        .map(|(_, one)| one)
        .collect();
    let stays = together.iter().any(|(_, route)| has_to_stay(route));
    for (_, route) in &mut together {
        if stays && route.goes() {
            *route = Route::here(Why::BuiltHere);
        } else if !stays && !route.goes() && route.why != Why::Formatter {
            *route = Route::there(Why::BuiltThere);
        }
    }
}

/// `hints` with only the patterns that name one of `programs`. Every shell command comes by
/// here, and most have no check in them: they are done before a pattern is compiled.
fn about(hints: &Cache, programs: &[&str]) -> Option<Cache> {
    let mut hints = hints.clone();
    for tool in &mut hints.tools {
        tool.hints
            .patterns
            .retain(|pattern| programs.iter().any(|program| names(pattern, program)));
    }
    hints.tools.retain(|tool| !tool.hints.patterns.is_empty());
    (!hints.tools.is_empty()).then_some(hints)
}

/// Whether `pattern` has `program` in it as a word.
fn names(pattern: &str, program: &str) -> bool {
    let part_of_a_word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    !program.is_empty()
        && pattern.match_indices(program).any(|(at, _)| {
            !pattern[..at].ends_with(part_of_a_word)
                && !pattern[at + program.len()..].starts_with(part_of_a_word)
        })
}

/// Whether a line hands a command to this program, or to the ContextStream MCP, already.
fn is_handed_over(line: &str) -> bool {
    [PROGRAM, "contextstream-mcp"].iter().any(|program| {
        line.match_indices(program).any(|(at, _)| {
            let after = line[at + program.len()..].trim_start_matches(['\'', '"']);
            after.starts_with(" check ") || after.starts_with(" run ")
        })
    })
}

/// A command without how its output is shown (`2>&1 | tail -20`): what is known of the one
/// holds for the other.
fn bare(command: &str) -> &str {
    crate::green::without_tail(command)
}

/// A command as it is remembered: bare, and its blanks made one.
pub fn key_of(command: &str) -> String {
    let command = bare(command);
    check_routing::command_key(command).unwrap_or_else(|| command.to_string())
}

/// Every command of the same program, as it is remembered.
fn key_of_program(command: &str) -> String {
    format!("{} *", purpose::program(command))
}

fn in_a_checkout(folder: &Path) -> bool {
    folder.is_dir()
        && folder
            .ancestors()
            .any(|ancestor| ancestor.join(".git").exists())
}

/// A word of a shell line that names `path`.
pub fn shell_word(path: &Path) -> String {
    let path = path.to_string_lossy();
    let plain = !path.is_empty()
        && path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+@".contains(c));
    if plain {
        path.into_owned()
    } else {
        command_hints::shell_quote(&path)
    }
}

/// The commands the service takes, as they were last read for this account, and whether that
/// was lately. An old list still tells a check from other commands, and `check` asks again.
fn known_hints(identity: &str, api_url: &str) -> (Option<Cache>, bool) {
    if let Some(cache) = command_hints::read(identity, api_url) {
        return (Some(cache), true);
    }
    // What a list of this account, read now, would say of itself.
    let now = Cache::new(identity, api_url, Vec::new());
    let old = command_hints::cache_path(identity)
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .filter(|cache| {
            cache.version == now.version
                && cache.identity == now.identity
                && cache.api_url == now.api_url
                && cache.settings_changed == now.settings_changed
        });
    (old, false)
}

/// Start another process that reads the list of commands and keeps it for the next line.
/// Nobody waits for it, and it is started once in five minutes at most.
fn ask_in_the_background() {
    let mark = crate::config::cache_dir().join("routing-asked");
    let lately = std::fs::metadata(&mark)
        .and_then(|metadata| metadata.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|age| age < ASK_AGAIN));
    if lately {
        return;
    }
    let marked = std::fs::create_dir_all(crate::config::cache_dir())
        .and_then(|()| std::fs::write(&mark, b""));
    if marked.is_ok() {
        in_the_background("refresh", None);
    }
}

/// Start this program once more for one of the hidden `hook` calls that nobody waits for, in
/// `folder`.
fn in_the_background(call: &str, folder: Option<&Path>) {
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let mut command = std::process::Command::new(program);
    command
        .args(["hook", call])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(folder) = folder {
        command.current_dir(folder).envs(ahead::plain_git());
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let _ = command.spawn();
}

/// The service was found ready, or was set up again: a pause that said otherwise is over.
pub fn ready_again() {
    Memory::change(|memory| memory.go_on(None));
}

/// Remember that a check ran there, and how long the whole call took. `built`: it made files
/// there that the checks after it may want.
pub fn ran_there(folder: &Path, command: &str, took: Duration, cached: bool, built: bool) {
    if !cached {
        check_routing::remember(folder, bare(command), Outcome::RanHosted(took));
    }
    let checkout = check_routing::checkout_key(folder);
    Memory::change(|memory| {
        memory.go_on(Some(&checkout));
        if built {
            memory.built(&checkout, Side::There, command);
        }
    });
}

/// How long a check that was not run there stays here, and what stays with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    /// This command, for a day: it would be sent back again.
    Command,
    /// This command, for a while. When the service says the same of another one, it is about
    /// more than the command, and everything stays.
    CommandForNow,
    /// Every command of this program, for a day.
    Program,
    /// Everything in this checkout, for a while.
    Checkout,
    /// Everything, for this long.
    All(Duration),
}

/// Remember that a check was not run there, so that the next try is made here.
pub fn sent_back(folder: &Path, command: &str, keep: Keep, why: &str) {
    if purpose::secret_in(command).is_some() {
        // It is not handed over again, and it is not written down.
        return;
    }
    let checkout = check_routing::checkout_key(folder);
    let key = key_of(command);
    if keep == Keep::Command {
        check_routing::remember(folder, bare(command), Outcome::HostRefused);
        return;
    }
    Memory::change(|memory| match keep {
        Keep::Command => {}
        Keep::CommandForNow => {
            if memory.said_of_another(&checkout, &key, why) {
                memory.pause(None, why, memory::PAUSE);
            }
            memory.keep_here(&checkout, &key, memory::PAUSE, why);
        }
        Keep::Program => {
            memory.keep_here(&checkout, &key_of_program(command), memory::A_DAY, why);
        }
        Keep::Checkout => memory.pause(Some(&checkout), why, memory::PAUSE),
        Keep::All(time) => memory.pause(None, why, time),
    });
}

/// Remember what a line that is about to run here says about the checks on it, where nobody
/// says how it went.
pub fn runs_here(machine: &Machine, line: &str, cwd: &Path) {
    remember_here(machine, line, cwd, None, true);
}

/// Remember what a line that ran here says about the checks on it.
pub fn ran_here(machine: &Machine, line: &str, cwd: &Path, took: Duration, passed: bool) {
    remember_here(machine, line, cwd, Some(took), passed);
}

fn remember_here(machine: &Machine, line: &str, cwd: &Path, took: Option<Duration>, passed: bool) {
    if is_handed_over(line) {
        return;
    }
    let Some(checks) = machine.checks(line, cwd) else {
        return;
    };
    let switched = passed && Switch::on_line(line) == Some(Switch::Off);
    for check in &checks {
        // A command that holds a secret is not written down.
        if purpose::secret_in(&check.command).is_some() {
            continue;
        }
        let folder = check.folder.clone().unwrap_or_else(|| cwd.to_path_buf());
        if let Some(took) = took.filter(|_| check.alone) {
            check_routing::remember(&folder, bare(&check.command), Outcome::RanHere(took));
        }
        let checkout = check_routing::checkout_key(&folder);
        let builds = purpose::builds(&check.command);
        let built = passed && builds;
        // Somebody who builds here wants the files now, and not every later build.
        let on_purpose = switched && !builds;
        if built || on_purpose {
            Memory::change(|memory| {
                if built {
                    memory.built(&checkout, Side::Here, &check.command);
                }
                if on_purpose {
                    memory.keep_here(
                        &checkout,
                        &key_of(&check.command),
                        memory::ON_PURPOSE,
                        &format!("it was run here with {ENV_SWITCH}=off"),
                    );
                }
            });
        }
    }
}

#[cfg(test)]
#[path = "routing/tests.rs"]
mod tests;
