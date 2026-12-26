//! The commands behind handing checks over: `check`, which a changed line runs, and
//! `routing`, which turns it on and off and says what would become of a command.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::claude::{self, Done, SettingsFile, State};
use super::memory::{self, now, Memory, Side};
use super::{purpose, Keep, Machine, Session, Stays, ENV_SWITCH, PROGRAM};
use crate::check::{CheckResult, CheckSpec, RunOptions, NOT_STOOD_BY};
use crate::cli::{again_and_again, run_there, say, Ended, Voice, EXIT_NOT_RUN};
use crate::config::{self, Settings};
use crate::engine::Engine;
use crate::format;
use crate::green::{self, GreenStore, Reader};
use crate::install::called;

/// Options of `check`.
#[derive(Debug, Default)]
pub struct CheckArgs {
    pub command: String,
    pub fresh: bool,
    /// Run it so many times, to see whether it always comes out the same.
    pub times: Option<u64>,
    /// Say nothing beside the output of a command that ran.
    pub quiet: bool,
    /// The line goes on with the command itself when this ends with anything but 0. So end
    /// with 0 when the service ran it, whatever came of it, and keep its own status under this
    /// key, for [`status`].
    pub taken: Option<String>,
    /// Keep the output there as well, instead of printing it.
    pub hold: bool,
}

/// How a command that was handed to `check` came out.
enum Came {
    /// It ran, or it was stopped while it did: the status to end with.
    To(i32),
    /// The service did not run it.
    NotRun,
}

/// `check <command>`: run it remotely, in the folder this process was started in, with its
/// output as it prints, and end with its own exit status.
///
/// **Nothing is run on this machine**, whatever the command is and however it goes. A client
/// lets this through without asking, so there must be no way around that, and no option that
/// makes it about another folder. When the service does not run the command it ends with 75.
pub async fn check(args: CheckArgs) -> i32 {
    let slip = match args.taken.as_deref().map(Slip::new) {
        None => None,
        Some(Ok(slip)) => Some(slip),
        // The status could not be told, so nothing is started.
        Some(Err(_)) => return EXIT_NOT_RUN,
    };
    let held = match slip.as_ref().filter(|_| args.hold) {
        None => None,
        Some(slip) => match std::fs::File::create(slip.output()) {
            Ok(file) => Some(file),
            Err(_) => return EXIT_NOT_RUN,
        },
    };
    match (run_check(&args, held).await, slip) {
        (Came::To(status), None) => status,
        (Came::To(status), Some(slip)) => match slip.write(status) {
            Ok(()) => 0,
            Err(_) => EXIT_NOT_RUN,
        },
        (Came::NotRun, slip) => {
            // Nobody asks for this one.
            if let Some(slip) = slip {
                slip.forget();
            }
            EXIT_NOT_RUN
        }
    }
}

/// `check --status <key>`: the status of the command that was taken under this key, after its
/// output when that was held.
pub fn status(key: &str) -> i32 {
    let status = Slip::at(key).and_then(|slip| {
        slip.show();
        slip.take()
    });
    status.unwrap_or_else(|_| {
        say("the status of this check is not known any more");
        1
    })
}

/// A key for [`CheckArgs::taken`] that no other line has.
pub fn new_key() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// Where the status of a command waits for the next command of its line.
struct Slip(PathBuf);

impl Slip {
    fn at(key: &str) -> std::io::Result<Self> {
        let plain = (4..=64).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric());
        if !plain {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        Ok(Self(crate::config::cache_dir().join("taken").join(key)))
    }

    /// One that can be written, which is tried now.
    fn new(key: &str) -> std::io::Result<Self> {
        let slip = Self::at(key)?;
        let folder = slip.0.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        std::fs::create_dir_all(folder)?;
        // Those whose line was ended before it asked.
        let old = |path: &Path| {
            let written = std::fs::metadata(path).and_then(|metadata| metadata.modified());
            written.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > memory::A_DAY))
        };
        for entry in std::fs::read_dir(folder)?.flatten() {
            if old(&entry.path()) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        slip.write(EXIT_NOT_RUN)?;
        Ok(slip)
    }

    fn write(&self, status: i32) -> std::io::Result<()> {
        std::fs::write(&self.0, status.to_string())
    }

    /// Where held output is.
    fn output(&self) -> PathBuf {
        self.0.with_extension("out")
    }

    fn forget(&self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.output());
    }

    /// Print the held output, as far as somebody reads it, and forget it.
    fn show(&self) {
        let path = self.output();
        if let Ok(mut held) = std::fs::File::open(&path) {
            // A filter that has seen enough (`head`) goes away, which is no failure.
            let _ = std::io::copy(&mut held, &mut std::io::stdout().lock());
            let _ = std::fs::remove_file(&path);
        }
    }

    fn take(&self) -> std::io::Result<i32> {
        let text = std::fs::read_to_string(&self.0)?;
        let _ = std::fs::remove_file(&self.0);
        text.parse()
            .map_err(|_| std::io::ErrorKind::InvalidData.into())
    }
}

async fn run_check(args: &CheckArgs, held: Option<std::fs::File>) -> Came {
    let command = args.command.as_str();
    let started = Instant::now();
    // Somebody who filters the output, or puts it into a file, wants little to read: a line on
    // how it went is enough.
    let little = args.quiet || args.hold || error_stream() == ErrorStream::Read || goes_elsewhere();
    let voice = if little { Voice::Pipe } else { Voice::Agent };
    let folder = match std::env::current_dir() {
        Ok(folder) => folder,
        Err(error) => {
            let why = format!("nothing ran: this folder could not be read ({error})");
            return not_run(args, &why, None);
        }
    };
    let Some(engine) = Engine::connect(&Settings::resolve(), &folder).await else {
        let why = "this machine is not signed in to MachineStream";
        super::sent_back(&folder, command, Keep::All(memory::PAUSE), why);
        let next = format!("Sign in with: {} login", called());
        return not_run(args, &format!("nothing ran: {why}"), Some(&next));
    };
    let spec = CheckSpec {
        command: command.to_string(),
        cwd: None,
    };
    let options = RunOptions {
        timeout_seconds: None,
        fresh: args.fresh,
        local_fallback: false,
        tool: "check",
        green: GreenStore::enabled(),
        at: None,
        held: None,
        short_lived: true,
        sessions: true,
    };
    if let Some(times) = args.times {
        return match again_and_again(&engine, &spec, options, times).await {
            Ok(status) => Came::To(status),
            Err(why) => not_run(args, &format!("nothing ran: {why}"), None),
        };
    }
    let (result, printed) = match run_there(&engine, spec, &options, voice, held).await {
        Ended::Done { result, printed } => (result, printed),
        Ended::Stopped(status) => return Came::To(status),
    };
    if !result.ran {
        let why = result.reason.as_deref().unwrap_or("no reason was given");
        super::sent_back(&folder, command, how_long(&result), why);
        let why = match why.strip_prefix(NOT_STOOD_BY) {
            Some(more) if printed => format!("that run does not count{more}"),
            _ if printed => format!("that run does not count: {why}"),
            _ => format!("nothing ran: {why}"),
        };
        // What a person at a shell can do as well, not only an agent with the tools.
        let next = match result.reason_code {
            Some("not_signed_in") => Some(format!("Sign in with: {} login", called())),
            Some("checks_off") => Some(format!("Turn them on with: {} setup", called())),
            _ => result.next_step.clone(),
        };
        return not_run(args, &why, next.as_deref());
    }
    super::ran_there(
        &folder,
        command,
        started.elapsed(),
        result.cached,
        result.built && result.passed() == Some(true),
    );
    let build = built_there(&folder, command);
    let lines = closing_lines(&result, command, build.as_deref());
    let most = match voice {
        _ if args.quiet => 0,
        // And where the files of a build are.
        Voice::Pipe => 1 + usize::from(result.built && result.passed() == Some(true)),
        _ => lines.len(),
    };
    if let Some(report) = result
        .diagnostic_report
        .as_ref()
        .filter(|_| voice != Voice::Pipe)
    {
        eprintln!("{report}");
    }
    lines.iter().take(most).for_each(|line| say(line));
    Came::To(result.exit_code.unwrap_or(1))
}

/// The last build of the checkout of `folder`, when it ran there and `command` is not one. Its
/// files stay where it ran, and the service may have run `command` elsewhere.
fn built_there(folder: &Path, command: &str) -> Option<String> {
    let checkout = mcp_client::check_routing::checkout_key(folder);
    let memory = Memory::read();
    let build = memory.build_there(&checkout)?;
    (!purpose::builds(command)).then(|| build.to_string())
}

/// What is said after the output, the most important first: how it ended, and what an agent
/// could not know otherwise. `build` is a build there that `command` may want the files of.
fn closing_lines(result: &CheckResult, command: &str, build: Option<&str>) -> Vec<String> {
    let mut lines = vec![format!(
        "{} (run {})",
        format::status_line(result),
        result.run_id
    )];
    if let Some(last) = &result.last_passed {
        let text = green::last_passed_text(last, Reader::Person, chrono::Utc::now());
        lines.extend(text.lines().map(str::to_string));
    } else if result.passed() == Some(false) {
        lines.push(format!(
            "If it needs something only this machine has (a service, a database, a build made here), run it here: {ENV_SWITCH}=off {command}"
        ));
    }
    lines.extend(format::before_the_changes(result));
    if result.fails_as_committed() {
        lines.push(format::how_to_find_the_commit(command, None, None));
    }
    // By its path, for the permission that Claude Code has for it.
    let program = config::own_program().map(|program| super::shell_word(&program));
    let program = program.unwrap_or_else(|_| PROGRAM.to_string());
    lines.extend(format::how_to_run_it_again(result, &program, command));
    if let Some(build) = build.filter(|_| result.passed() == Some(false)) {
        lines.push(format!(
            "If files of the last build are missing, run both on one line: {build} && {command}"
        ));
    }
    if result.built && result.passed() == Some(true) {
        lines.push(format!(
            "The files it built are there, not here. To build them here: {ENV_SWITCH}=off {command}"
        ));
    } else if purpose::leaves_a_report(command) {
        lines.push(format!(
            "The report it wrote is there, not here. To have one here: {ENV_SWITCH}=off {command}"
        ));
    }
    lines
}

/// Say that a command has no result, why, and what to do: the same command typed again is run
/// here, by the shell it is typed in. A line that holds the command itself runs it now.
fn not_run(args: &CheckArgs, why: &str, next: Option<&str>) -> Came {
    if args.taken.is_some() && !args.hold {
        let why = why.strip_prefix("nothing ran: ").unwrap_or(why);
        if !args.quiet {
            say(&format!("running it here ({})", why.trim_end_matches('.')));
        }
        return Came::NotRun;
    }
    let next = next.map(|next| format!(" {}.", next.trim_end_matches('.')));
    let said = format!(
        "{}.{} To run it on this machine, enter it again: {}",
        why.trim_end_matches('.'),
        next.unwrap_or_default(),
        args.command
    );
    if error_stream() == ErrorStream::Dropped {
        // Without a word the end of this command could be taken for the check's.
        println!("machinestream: {said}");
    } else {
        say(&said);
    }
    Came::NotRun
}

/// How long a command that was not run there stays here, and what stays with it.
fn how_long(result: &CheckResult) -> Keep {
    match result.reason_code {
        _ if result.lasting => Keep::Command,
        Some("no_snapshot") => Keep::Checkout,
        Some("not_allowed") => Keep::Program,
        Some("busy") => Keep::All(memory::MOMENT),
        Some("declined" | "stream_ended" | "secret") => Keep::CommandForNow,
        _ => Keep::All(memory::PAUSE),
    }
}

/// Where what this process says on its error stream goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ErrorStream {
    /// To somebody, or into a file.
    Shown,
    /// Into a pipe, where something reads it (`2>&1 | tail`).
    Read,
    /// Nowhere (`2>/dev/null`).
    Dropped,
}

#[cfg(unix)]
fn error_stream() -> ErrorStream {
    use std::os::fd::AsFd;
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let metadata = std::io::stderr()
        .as_fd()
        .try_clone_to_owned()
        .map(std::fs::File::from)
        .and_then(|file| file.metadata());
    let nowhere = std::fs::metadata("/dev/null").map(|null| null.rdev());
    match (metadata, nowhere) {
        (Ok(metadata), _) if metadata.file_type().is_fifo() => ErrorStream::Read,
        (Ok(metadata), Ok(null))
            if metadata.file_type().is_char_device() && metadata.rdev() == null =>
        {
            ErrorStream::Dropped
        }
        _ => ErrorStream::Shown,
    }
}

/// Whether the output goes somewhere else than what is said beside it: into a pipe or a file.
#[cfg(unix)]
fn goes_elsewhere() -> bool {
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    let place = |stream: std::os::fd::BorrowedFd| {
        let metadata = stream
            .try_clone_to_owned()
            .map(std::fs::File::from)
            .and_then(|file| file.metadata());
        metadata.ok().map(|file| (file.dev(), file.ino()))
    };
    place(std::io::stdout().as_fd()) != place(std::io::stderr().as_fd())
}

#[cfg(not(unix))]
fn error_stream() -> ErrorStream {
    ErrorStream::Shown
}

#[cfg(not(unix))]
fn goes_elsewhere() -> bool {
    false
}

/// What `routing` is to do.
pub enum Action {
    Show,
    On,
    Off,
    Why(String),
}

pub async fn routing(root: &Path, action: Action) -> i32 {
    let Some(file) = SettingsFile::of_user() else {
        eprintln!("There is no home folder to look for Claude Code's settings in.");
        return 1;
    };
    match action {
        Action::Show => {
            for line in overview(&file, root) {
                println!("{line}");
            }
            0
        }
        Action::On => match turn_on(&file) {
            Ok(lines) => {
                for line in lines {
                    println!("{line}");
                }
                refresh_hints().await;
                0
            }
            Err(reason) => {
                eprintln!("{reason}");
                1
            }
        },
        Action::Off => match file.turn_off().inspect(|_| {
            Memory::change(Memory::begin_anew);
        }) {
            Ok(Done::Written) => {
                println!("Off. Claude Code runs its checks as they are typed.");
                0
            }
            Ok(Done::Already) => {
                println!("It was off already.");
                0
            }
            Err(reason) => {
                eprintln!("{} was left as it is: {reason}.", file.path.display());
                1
            }
        },
        Action::Why(line) => {
            for line in explained(&file, root, &line) {
                println!("{line}");
            }
            0
        }
    }
}

/// Whether handing checks over can be turned on here, and why not.
pub fn possible() -> Result<PathBuf, String> {
    if cfg!(windows) {
        return Err("Claude Code on Windows cannot hand checks over by itself yet. Your agent can call the check tool.".into());
    }
    if config::plugin_copy() {
        return Err(config::PLUGIN_INSTALL.into());
    }
    if config::started_by(config::NPX) {
        return Err("This program was started by npx, from a place that changes with every version. Install it first: curl -fsSL https://machinestream.io/install.sh | sh".into());
    }
    config::own_program()
        .map_err(|error| format!("This program's own path could not be read ({error})."))
}

/// What a person types to turn it on: with this program's path when its name is not enough.
pub fn turn_on_command() -> String {
    format!("{} routing on", called())
}

/// Offer it in a setup, once remote checks are on. `agree` asks the person; it is not called
/// when there is nothing to decide. What to tell them, and whether it is on now.
pub fn offer(asked_for: bool, agree: impl FnOnce() -> bool) -> (bool, String) {
    let Some(file) = SettingsFile::of_user() else {
        return (
            false,
            "Claude Code: no home folder to look for its settings in".into(),
        );
    };
    let was_on = matches!(file.state(), State::On(_));
    if !was_on && !asked_for && file.contextstream_does_it() {
        return (
            true,
            "Claude Code: the ContextStream MCP's hook sends its checks to MachineStream already"
                .into(),
        );
    }
    if let Err(reason) = possible() {
        return (was_on, reason);
    }
    if !was_on && !asked_for && !agree() {
        return (false, format!("Claude Code: runs its checks here. Have them sent by themselves any time with: {} routing on", called()));
    }
    match turn_on(&file) {
        Ok(_) => (true, format!("Claude Code: sends the checks it types to MachineStream by itself (stop it with: {} routing off)", called())),
        Err(reason) => (false, format!("Claude Code: {reason}")),
    }
}

/// Turn it on in Claude Code's settings. What to tell the person.
pub fn turn_on(file: &SettingsFile) -> Result<Vec<String>, String> {
    let program = possible()?;
    let done = file
        .turn_on(&program)
        .map_err(|reason| format!("{} was left as it is: {reason}.", file.path.display()))?;
    Memory::change(|memory| memory.go_on(None));
    if done == Done::Already {
        return Ok(vec!["It was on already.".to_string()]);
    }
    let mut lines = vec![
        "On. Claude Code sends the checks it types to MachineStream by itself.".to_string(),
        format!("Added to {}:", file.path.display()),
        "  a hook that hands a typed check over, and two that note how long one took here".into(),
        format!("  a permission for `{PROGRAM} check`, which runs nothing on this machine"),
        format!("Stop it with `{} routing off`. Keep one command here with {ENV_SWITCH}=off in front of it.", called()),
    ];
    if file.contextstream_does_it() {
        lines.push("The ContextStream MCP's hook hands checks over here as well. Either of them may take a check.".into());
    }
    let others = file.other_hooks();
    if !others.is_empty() {
        lines.push("Other hooks in that file are called before shell commands too:".to_string());
        lines.extend(others.iter().map(|hook| format!("  {hook}")));
        lines.push("If one of them changes commands, and does not only refuse them, Claude Code takes the change of whichever hook ends last.".into());
    }
    Ok(lines)
}

/// What stands in the way of a check, when it is on.
fn overview(file: &SettingsFile, root: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    match file.state() {
        State::On(program) => {
            lines.push(
                "On: Claude Code sends the checks it types to MachineStream by itself.".to_string(),
            );
            lines.push(format!("  Settings: {}", file.path.display()));
            if !program.is_file() {
                lines.push(format!(
                    "  Its program is gone ({}), so nothing is sent. Set it again with: {} routing on",
                    program.display(),
                    called()
                ));
            }
        }
        State::Off => {
            lines.push("Off: Claude Code runs its checks as they are typed.".to_string());
            match possible() {
                Ok(_) => lines.push(format!("  Turn it on with: {} routing on", called())),
                Err(reason) => lines.push(format!("  {reason}")),
            }
            if file.contextstream_does_it() {
                lines.push(
                    "  The ContextStream MCP's hook sends them to MachineStream here.".into(),
                );
            }
            return lines;
        }
        State::Unreadable(reason) => {
            lines.push(format!(
                "Unknown: {} cannot be read ({reason}).",
                file.path.display()
            ));
            return lines;
        }
    }
    if let Some(problem) = in_the_way(root) {
        lines.push(format!("  Every check stays here now: {problem}"));
    }
    let checkout = mcp_client::check_routing::checkout_key(root);
    let memory = Memory::read();
    let kept = memory.all_kept_here(&checkout);
    if !kept.is_empty() {
        lines.push("  Kept here in this checkout:".to_string());
        for (command, stay) in kept {
            lines.push(format!(
                "    {command} (for {}: {})",
                span(stay.until),
                stay.why
            ));
        }
    }
    lines
}

/// Why no check of `root` goes anywhere now, though it is on.
pub fn in_the_way(root: &Path) -> Option<String> {
    let settings = Settings::resolve();
    if !settings.signed_in() {
        return Some(format!(
            "nobody is signed in. Sign in with: {} login",
            called()
        ));
    }
    if super::Switch::in_env() == Some(super::Switch::Off) {
        return Some(format!("{ENV_SWITCH}=off is set."));
    }
    let Some(machine) = Machine::read(&settings) else {
        return Some(
            "the commands the service takes are not known yet. They are being read now.".into(),
        );
    };
    if machine
        .hints
        .tool_named(crate::engine::CHECK_TOOL)
        .is_none()
    {
        return Some(format!(
            "remote checks are off for this account. Turn them on with: {} setup",
            called()
        ));
    }
    let checkout = mcp_client::check_routing::checkout_key(root);
    if let Some(pause) = machine.memory.paused(&checkout) {
        return Some(format!(
            "{} It is tried again in {}.",
            sentence(&pause.why),
            span(pause.until)
        ));
    }
    let rules = claude::rules_for(root);
    if let Some(file) = &rules.unreadable {
        return Some(format!(
            "{} cannot be read, and it may hold rules of yours.",
            file.display()
        ));
    }
    if rules.keeps_inside(PROGRAM) {
        return Some(sandbox_advice());
    }
    None
}

fn sandbox_advice() -> String {
    let program =
        config::own_program().map_or_else(|_| PROGRAM.to_string(), |path| super::shell_word(&path));
    format!("Claude Code runs commands in a sandbox without a network. Let this one out with \"sandbox\": {{\"excludedCommands\": [\"{program} check *\"]}} in its settings.")
}

/// What becomes of `line` when Claude Code types it in `root`, and why.
fn explained(file: &SettingsFile, root: &Path, line: &str) -> Vec<String> {
    let settings = Settings::resolve();
    let mut lines = Vec::new();
    let Some(machine) = Machine::read(&settings) else {
        return vec![format!(
            "It stays here: {}",
            in_the_way(root).unwrap_or_else(|| "the service is not known yet.".into())
        )];
    };
    let rules = || claude::rules_for(root);
    let each = |checks: &[(String, super::Route)], lines: &mut Vec<String>| {
        for (command, route) in checks {
            let place = match route.side {
                Side::There => "goes to MachineStream",
                Side::Here => "stays here",
            };
            lines.push(format!("{command}\n  {place}: {}.", route.because()));
            if route.why == super::Why::Unheard {
                lines.push("  In a session without permission prompts it goes: there the line holds the command as well, for when MachineStream does not run it.".into());
            }
        }
    };
    // The more careful of the two: a session without permission prompts sends more.
    match machine.hand_over(line, root, PROGRAM, Session::Asks, &rules) {
        Ok(changed) => {
            each(&changed.checks, &mut lines);
            if file.state() == State::Off {
                lines.push(format!(
                    "But it is off in Claude Code. Turn it on with: {} routing on",
                    called()
                ));
            }
        }
        Err(Stays::BetterHere(checks)) => each(&checks, &mut lines),
        Err(stays) => lines.push(format!(
            "It stays here: {}",
            match stays {
                Stays::SwitchedOff => format!("{ENV_SWITCH}=off says so."),
                Stays::HandedOver => "it is handed over already.".into(),
                Stays::NoCheck => "there is no check on it that can be handed over.".into(),
                Stays::NotInACheckout => "this folder is not in a git checkout.".into(),
                Stays::Rule =>
                    "a deny or ask rule in your Claude Code settings may mean it.".into(),
                Stays::Unreadable(file) => format!(
                    "{} cannot be read, and it may hold rules of yours.",
                    file.display()
                ),
                Stays::AnotherHook(hook) => format!("another hook of yours changes commands too ({hook}), and Claude Code takes the change of only one of them. There is more than checks on this line."),
                Stays::Sandboxed => sandbox_advice(),
                Stays::Paused(why) => sentence(&why),
                Stays::BetterHere(_) => String::new(),
            }
        )),
    }
    lines
}

fn sentence(text: &str) -> String {
    format!("{}.", text.trim_end_matches('.'))
}

/// How long until `until`.
fn span(until: u64) -> String {
    let left = until.saturating_sub(now());
    match left {
        0..=90 => "a minute".to_string(),
        91..=5400 => format!("{} minutes", left.div_ceil(60)),
        5401..=172_800 => format!("{} hours", left.div_ceil(3600)),
        _ => format!("{} days", left.div_ceil(86400)),
    }
}

/// Read which commands the service takes and keep the list for the next line. Quiet: nobody
/// waits for it.
pub async fn refresh_hints() {
    let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    if let Some(engine) = Engine::connect(&Settings::resolve(), &home).await {
        let _ = engine.command_hints(Duration::from_secs(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_left_reads_naturally() {
        assert_eq!(span(now() + 40), "a minute");
        assert_eq!(span(now() + 600), "10 minutes");
        assert_eq!(span(now() + 23 * 3600), "23 hours");
        assert_eq!(span(now() + 7 * 86400), "7 days");
        assert_eq!(span(0), "a minute");
    }
}
