//! The commands behind handing checks over: `check`, which a changed line runs, and
//! `routing`, which turns it on and off and says what would become of a command.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::memory::{self, now, Memory, Side};
use super::settings::{Done, SettingsFile, State};
use super::{claude, codex};
use super::{purpose, Keep, Machine, Session, Stays, ENV_SWITCH, PROGRAM};
use crate::check::{CheckResult, CheckSpec, RunOptions, NOT_STOOD_BY};
use crate::cli::{again_and_again, run_there, say, Ended, Voice, EXIT_NOT_RUN, PROGRAM_SAYS};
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
    /// It runs before its line does ([`super::ahead`]). What is said of it is kept there too,
    /// and it is stopped when its input ends: whoever started it is gone then.
    pub ahead: bool,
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
    if args.ahead {
        end_with_the_input();
    }
    let slip = match args.taken.as_deref().map(Slip::new) {
        None => None,
        Some(Ok(slip)) => Some(slip),
        // The status could not be told, so nothing is started.
        Some(Err(_)) => return EXIT_NOT_RUN,
    };
    let held = match slip.as_ref().filter(|_| args.hold || args.ahead) {
        None => None,
        Some(slip) => match std::fs::File::create(slip.output()) {
            Ok(file) => Some(file),
            Err(_) => return EXIT_NOT_RUN,
        },
    };
    let mut words = Vec::new();
    let came = run_check(&args, held, &mut words).await;
    if let Some(slip) = slip.as_ref().filter(|_| args.ahead) {
        slip.keep_words(&words);
    } else {
        words.iter().for_each(|word| eprintln!("{word}"));
    }
    match (came, slip) {
        (Came::To(status), None) => status,
        (Came::To(status), Some(slip)) => match slip.write(status) {
            Ok(()) => 0,
            Err(_) => EXIT_NOT_RUN,
        },
        (Came::NotRun, slip) => {
            // Nobody asks for this one, but whoever ran it ahead wants to know why.
            if let Some(slip) = slip.filter(|_| !args.ahead) {
                slip.forget();
            }
            EXIT_NOT_RUN
        }
    }
}

/// Stop this process, as a signal would, once its input ends.
fn end_with_the_input() {
    std::thread::spawn(|| {
        let mut input = std::io::stdin().lock();
        while input.read(&mut [0; 64]).is_ok_and(|read| read > 0) {}
        #[cfg(unix)]
        // SAFETY: it sends a signal to this very process.
        unsafe {
            libc::kill(libc::getpid(), libc::SIGTERM);
        }
        #[cfg(not(unix))]
        std::process::exit(143);
    });
}

/// A line as [`say`] prints it.
fn said(line: &str) -> String {
    format!("{PROGRAM_SAYS} {line}")
}

/// `check --status <key> [<command>]`: the status of the command that was taken under this key,
/// after its output when that was held. A line that is typed again as it was shown asks for a
/// second time, and is told what to type.
pub fn status(key: &str, command: &str) -> i32 {
    let status = Slip::at(key).and_then(|slip| {
        slip.show();
        slip.take()
    });
    status.unwrap_or_else(|_| {
        say(&match command {
            "" => "the status of this check is not known any more".to_string(),
            _ => format!(
                "this result was shown before and is gone. To run the check again, type it: {command}"
            ),
        });
        EXIT_NOT_RUN
    })
}

/// A key for [`CheckArgs::taken`] that no other line has.
pub fn new_key() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// What a key starts with when a hook writes under it and a shell asks for it. The two need not
/// have the same variables, so it is kept where no variable has a say. No other key has it.
const FROM_A_HOOK: char = 'h';

/// A key for a check that a hook runs ahead of its line.
pub(super) fn new_key_of_a_hook() -> String {
    format!("{FROM_A_HOOK}{}", new_key())
}

/// Where the status of a command waits for the next command of its line, and what came of it.
pub(super) struct Slip(PathBuf);

impl Slip {
    pub(super) fn at(key: &str) -> std::io::Result<Self> {
        let plain = (4..=64).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric());
        if !plain {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        let folder = match key.starts_with(FROM_A_HOOK) {
            true => crate::config::usual_cache_dir(),
            false => crate::config::cache_dir(),
        };
        Ok(Self(folder.join("taken").join(key)))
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

    /// Where what was said beside it is.
    fn said(&self) -> PathBuf {
        self.0.with_extension("said")
    }

    fn keep_words(&self, words: &[String]) {
        let _ = std::fs::write(self.said(), words.join("\n"));
    }

    /// What was said beside the output.
    pub(super) fn words(&self) -> Option<String> {
        let words = std::fs::read_to_string(self.said()).ok()?;
        (!words.is_empty()).then_some(words)
    }

    pub(super) fn forget(&self) {
        for path in [&self.0, &self.output(), &self.said()] {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Print the held output, as far as somebody reads it, and what was said beside it.
    fn show(&self) {
        let mut last = [b'\n'];
        if let Ok(mut held) = std::fs::File::open(self.output()) {
            // A filter that has seen enough (`head`) goes away, which is no failure.
            let mut stdout = std::io::stdout().lock();
            let _ = std::io::copy(&mut held, &mut stdout).and_then(|_| stdout.flush());
            if held.seek(SeekFrom::End(-1)).is_ok() {
                let _ = held.read_exact(&mut last);
            }
        }
        if let Some(words) = self.words() {
            // They start on a line of their own.
            let start = if last == [b'\n'] { "" } else { "\n" };
            eprintln!("{start}{words}");
        }
    }

    pub(super) fn status(&self) -> std::io::Result<i32> {
        std::fs::read_to_string(&self.0)?
            .parse()
            .map_err(|_| std::io::ErrorKind::InvalidData.into())
    }

    /// The status, and nothing is left of it. In a sandbox that lets nothing be removed, the
    /// next one that is made does that later.
    fn take(&self) -> std::io::Result<i32> {
        let status = self.status();
        self.forget();
        status
    }
}

/// Run it, and say in `words` what there is to say beside its output.
async fn run_check(args: &CheckArgs, held: Option<std::fs::File>, words: &mut Vec<String>) -> Came {
    let command = args.command.as_str();
    let started = Instant::now();
    // Somebody who filters the output, or puts it into a file, wants little to read: a line on
    // how it went is enough.
    let filtered = || error_stream() == ErrorStream::Read || goes_elsewhere();
    let little = args.quiet || args.hold || (!args.ahead && filtered());
    let voice = if little { Voice::Pipe } else { Voice::Agent };
    let folder = match std::env::current_dir() {
        Ok(folder) => folder,
        Err(error) => {
            let why = format!("nothing ran: this folder could not be read ({error})");
            return not_run(args, &why, None, words);
        }
    };
    let Some(engine) = Engine::connect(&Settings::resolve(), &folder).await else {
        let why = "this machine is not signed in to MachineStream";
        super::sent_back(&folder, command, Keep::All(memory::PAUSE), why);
        let next = format!("Sign in with: {} login", called());
        return not_run(args, &format!("nothing ran: {why}"), Some(&next), words);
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
            Err(why) => not_run(args, &format!("nothing ran: {why}"), None, words),
        };
    }
    let (result, printed) = match run_there(&engine, spec, &options, voice, held).await {
        // A part of the output would be taken for all of it.
        Ended::Done { lost: true, .. } => {
            let why = "that run does not count: its output could not be kept on this machine";
            return not_run(args, why, None, words);
        }
        Ended::Done {
            result, printed, ..
        } => (result, printed),
        // Whoever waits for it before its line is gone, or has to run it there.
        Ended::Stopped(_) if args.ahead => return Came::NotRun,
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
        return not_run(args, &why, next.as_deref(), words);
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
        words.push(report.clone());
    }
    words.extend(lines.iter().take(most).map(|line| said(line)));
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
fn not_run(args: &CheckArgs, why: &str, next: Option<&str>, words: &mut Vec<String>) -> Came {
    let bare = why.strip_prefix("nothing ran: ").unwrap_or(why);
    if args.ahead {
        words.push(bare.trim_end_matches('.').to_string());
        return Came::NotRun;
    }
    if args.taken.is_some() && !args.hold {
        if !args.quiet {
            let bare = bare.trim_end_matches('.');
            words.push(said(&format!("running it here ({bare})")));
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
        println!("{}", self::said(&said));
    } else {
        words.push(self::said(&said));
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

/// A client whose typed checks can be handed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Typing {
    ClaudeCode,
    Codex,
}

impl Typing {
    /// As it is typed behind `routing on`.
    fn word(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
        }
    }

    fn of(file: &SettingsFile) -> Self {
        match file.entries == &codex::ENTRIES {
            true => Self::Codex,
            false => Self::ClaudeCode,
        }
    }

    /// Whether this client is on this machine.
    pub fn is_here(self) -> bool {
        let file = file_of(self);
        file.is_some_and(|file| file.path.parent().is_some_and(Path::is_dir))
    }
}

/// `routing <what>`, with the name of the client where there is another one here.
fn routing_command(what: &str, client: Typing) -> String {
    match files_of(None).len() {
        0 | 1 => format!("routing {what}"),
        _ => format!("routing {what} {}", client.word()),
    }
}

/// What `routing` is to do. Without a client it is about each one that is here.
pub enum Action {
    Show,
    On(Option<Typing>),
    Off(Option<Typing>),
    Why(String),
}

/// The settings files of the clients that are meant: of all that are on this machine, or of the
/// one that is named. Claude Code's comes first, and also when there is no client at all.
fn files_of(client: Option<Typing>) -> Vec<SettingsFile> {
    let claude = claude::file().filter(|_| client != Some(Typing::Codex));
    let codex = codex::file().filter(|_| client != Some(Typing::ClaudeCode));
    let has_claude = claude
        .as_ref()
        .is_some_and(|file| file.path.parent().is_some_and(Path::is_dir));
    let claude = claude.filter(|_| has_claude || codex.is_none());
    claude.into_iter().chain(codex).collect()
}

pub async fn routing(root: &Path, action: Action) -> i32 {
    let client = match action {
        Action::On(client) | Action::Off(client) => client,
        _ => None,
    };
    let files = files_of(client);
    if files.is_empty() {
        eprintln!("{}", not_here(client));
        return 1;
    }
    // Which one is meant, where there are two.
    let whose = |file: &SettingsFile| match files.len() {
        1 => String::new(),
        _ => format!("{}: ", file.entries.client),
    };
    let mut code = 0;
    match action {
        Action::Show => {
            for line in overview(&files, root) {
                println!("{line}");
            }
        }
        Action::On(_) => {
            for file in &files {
                match turn_on(file) {
                    Ok(Some(lines)) => lines.iter().for_each(|line| println!("{line}")),
                    Ok(None) => println!("{}It was on already.", whose(file)),
                    Err(reason) => {
                        let reason = reason.trim_end_matches('.');
                        eprintln!("{}: {reason}.", file.entries.client);
                        code = 1;
                    }
                }
            }
            // Also when only one of them took it.
            if files
                .iter()
                .any(|file| matches!(file.state(), State::On(_)))
            {
                refresh_hints().await;
            }
        }
        Action::Off(_) => {
            for file in &files {
                let client = file.entries.client;
                match file.turn_off() {
                    Ok(Done::Written) => {
                        println!("Off. {client} runs its checks as they are typed.");
                    }
                    Ok(Done::Already) => println!("{}It was off already.", whose(file)),
                    Err(reason) => {
                        eprintln!("{} was left as it is: {reason}.", file.path.display());
                        code = 1;
                    }
                }
            }
            if code == 0 {
                Memory::change(Memory::begin_anew);
            }
        }
        Action::Why(line) => {
            for line in explained(root, &line) {
                println!("{line}");
            }
        }
    }
    code
}

/// Said where the client that is meant is not on this machine.
fn not_here(client: Option<Typing>) -> String {
    let folder = codex::home().map(|home| format!(" ({} is not there)", home.display()));
    match client {
        Some(Typing::Codex) => format!(
            "There is no Codex on this machine{}.",
            folder.unwrap_or_default()
        ),
        Some(Typing::ClaudeCode) => "There is no home folder to look for its settings in.".into(),
        None => "There is no Claude Code and no Codex on this machine.".into(),
    }
}

/// Whether handing checks over can be turned on here, and why not.
pub fn possible() -> Result<PathBuf, String> {
    if cfg!(windows) {
        return Err("On Windows no client can hand its checks over by itself yet. Your agent can call the check tool.".into());
    }
    if config::started_by(config::NPX) {
        return Err("This program was started by npx, from a place that changes with every version. Install it first: curl -fsSL https://machinestream.io/install.sh | sh".into());
    }
    config::own_program()
        .map_err(|error| format!("This program's own path could not be read ({error})."))
}

/// What a person types to turn it on for `client`: with this program's path when its name is not
/// enough.
pub fn turn_on_command(client: Typing) -> String {
    format!("{} {}", called(), routing_command("on", client))
}

/// The settings file of a client that is on this machine.
pub fn file_of(client: Typing) -> Option<SettingsFile> {
    match client {
        Typing::ClaudeCode => claude::file(),
        Typing::Codex => codex::file(),
    }
}

/// Offer it in a setup, once remote checks are on. `agree` asks the person; it is not called
/// when there is nothing to decide. What to tell them, and whether it is on now.
pub fn offer(client: Typing, asked_for: bool, agree: impl FnOnce() -> bool) -> (bool, String) {
    let Some(file) = file_of(client) else {
        let why = not_here(Some(client));
        return (false, why.trim_end_matches('.').to_string());
    };
    let name = file.entries.client;
    let was_on = matches!(file.state(), State::On(_));
    if !was_on && !asked_for && client == Typing::ClaudeCode && file.contextstream_does_it() {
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
        return (
            false,
            format!(
                "{name}: runs its checks here. Have them sent by themselves any time with: {} {}",
                called(),
                routing_command("on", client)
            ),
        );
    }
    match turn_on(&file) {
        Ok(_) => {
            let trust = match client {
                Typing::Codex if codex::waits_for_approval() => {
                    ". When it starts next it asks about the hook: choose to trust it"
                }
                _ => "",
            };
            (true, format!("{name}: sends the checks it types to MachineStream by itself (stop it with: {} {}){trust}", called(), routing_command("off", client)))
        }
        Err(reason) => (false, format!("{name}: {reason}")),
    }
}

/// Turn it on in the settings of a client. What to tell the person; nothing, when it was on.
pub fn turn_on(file: &SettingsFile) -> Result<Option<Vec<String>>, String> {
    let program = possible()?;
    let client = Typing::of(file);
    if let Some(version) = (client == Typing::Codex).then(codex::too_old).flatten() {
        return Err(format!("version {version} cannot do this yet, since it lets no hook change a command. Update it to 0.131 or newer first"));
    }
    let done = file
        .turn_on(&program)
        .map_err(|reason| format!("{} was left as it is: {reason}", file.path.display()))?;
    Memory::change(|memory| memory.go_on(None));
    if done == Done::Already {
        return Ok(None);
    }
    let mut lines = vec![
        format!(
            "On. {} sends the checks it types to MachineStream by itself.",
            file.entries.client
        ),
        format!("Added to {}:", file.path.display()),
    ];
    let stop = format!(
        "Stop it with `{} {}`. Keep one command here with {ENV_SWITCH}=off in front of it.",
        called(),
        routing_command("off", client)
    );
    match client {
        Typing::Codex => lines.extend([
            "  a hook that runs a typed check there before its line does. Codex's sandbox has no network, and hooks run outside it".into(),
            "When Codex asks you about a line, its check has run already, and is paid for.".into(),
            APPROVE.to_string(),
            stop,
        ]),
        Typing::ClaudeCode => lines.extend([
            "  a hook that hands a typed check over, and two that note how long one took here".into(),
            format!("  a permission for `{PROGRAM} check`, which runs nothing on this machine"),
            stop,
        ]),
    }
    if file.contextstream_does_it() {
        lines.push("The ContextStream MCP's hook hands checks over here as well. Either of them may take a check.".into());
    }
    let others = file.other_hooks();
    let here = std::env::current_dir().unwrap_or_default();
    let codex_has_another = || codex::another_changes(&here);
    if let Some(hook) = (client == Typing::Codex).then(codex_has_another).flatten() {
        lines.push(format!(
            "Every check stays here for now: {}",
            codex::another_hook(&hook)
        ));
    } else if !others.is_empty() {
        lines.push("Other hooks in that file are called before shell commands too:".to_string());
        lines.extend(others.iter().map(|hook| format!("  {hook}")));
        lines.push(format!("If one of them changes commands, and does not only refuse them, {} takes the change of whichever hook ends last.", file.entries.client));
    }
    Ok(Some(lines))
}

/// What Codex wants of the person before it runs a hook.
const APPROVE: &str = "Codex asks about a hook it does not know. Start it and choose to trust this one, or type /hooks in it. Until then it runs its checks as typed.";

/// Whether each client has it on, and what stands in the way of a check.
fn overview(files: &[SettingsFile], root: &Path) -> Vec<String> {
    let mut lines = Vec::new();
    let mut is_on = false;
    // What is about all of them stands under none.
    let under = if files.len() > 1 { "" } else { "  " };
    for file in files {
        let client = file.entries.client;
        let turn_on = turn_on_command(Typing::of(file));
        match file.state() {
            State::On(program) => {
                is_on = true;
                lines.push(format!(
                    "On: {client} sends the checks it types to MachineStream by itself."
                ));
                lines.push(format!("  Settings: {}", file.path.display()));
                if !program.is_file() {
                    lines.push(format!(
                        "  Its program is gone ({}), so nothing is sent. Set it again with: {turn_on}",
                        program.display()
                    ));
                }
                let in_its_way = match Typing::of(file) {
                    Typing::Codex => codex::in_its_way(root),
                    Typing::ClaudeCode => in_claude_codes_way(root),
                };
                lines.extend(
                    in_its_way.map(|problem| format!("  Its checks stay here now: {problem}")),
                );
            }
            State::Off => {
                lines.push(format!("Off: {client} runs its checks as they are typed."));
                match possible() {
                    Ok(_) => lines.push(format!("  Turn it on with: {turn_on}")),
                    Err(reason) => lines.push(format!("  {reason}")),
                }
                if file.contextstream_does_it() {
                    lines.push(
                        "  The ContextStream MCP's hook sends them to MachineStream here.".into(),
                    );
                }
            }
            State::Unreadable(reason) => lines.push(format!(
                "Unknown: {} cannot be read ({reason}).",
                file.path.display()
            )),
        }
    }
    if !is_on {
        return lines;
    }
    if let Some(problem) = in_the_way(root) {
        lines.push(format!("{under}Every check stays here now: {problem}"));
    }
    let checkout = mcp_client::check_routing::checkout_key(root);
    let memory = Memory::read();
    let kept = memory.all_kept_here(&checkout);
    if !kept.is_empty() {
        lines.push(format!("{under}Kept here in this checkout:"));
        for (command, stay) in kept {
            lines.push(format!(
                "{under}  {command} (for {}: {})",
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
    None
}

/// The same, for what the settings of Claude Code say.
pub fn in_claude_codes_way(root: &Path) -> Option<String> {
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

/// What becomes of `line` when an agent types it in `root`, and why, for each client that is here.
fn explained(root: &Path, line: &str) -> Vec<String> {
    let Some(machine) = Machine::read(&Settings::resolve()) else {
        return vec![format!(
            "It stays here: {}",
            in_the_way(root).unwrap_or_else(|| "the service is not known yet.".into())
        )];
    };
    let files = files_of(None);
    let all: Vec<(bool, Vec<String>)> = files
        .iter()
        .map(|file| said_of(Typing::of(file), &machine, line, root))
        .collect();
    let mut lines = Vec::new();
    // Where they do the same, it is said once.
    let is_one = all.windows(2).all(|two| two[0] == two[1]);
    for (file, (_, said)) in files
        .iter()
        .zip(&all)
        .take(if is_one { 1 } else { all.len() })
    {
        if !is_one {
            lines.push(format!("In {}:", file.entries.client));
        }
        lines.extend(said.clone());
    }
    let is_off = |file: &SettingsFile| file.state() == State::Off && !file.contextstream_does_it();
    for (file, (goes, _)) in files.iter().zip(&all) {
        let is_codex = Typing::of(file) == Typing::Codex;
        if *goes && is_codex && !is_off(file) && codex::waits_for_approval() {
            lines.push(format!("But not yet: {}", codex::NOT_TRUSTED));
        }
        if *goes && is_off(file) {
            lines.push(format!(
                "But it is off in {}. Turn it on with: {}",
                file.entries.client,
                turn_on_command(Typing::of(file))
            ));
        }
    }
    lines
}

/// [`explained`] for one client: whether anything goes, and what to say.
fn said_of(client: Typing, machine: &Machine, line: &str, root: &Path) -> (bool, Vec<String>) {
    let mut lines = Vec::new();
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
        checks.iter().any(|(_, route)| route.goes())
    };
    let came = match client {
        Typing::ClaudeCode => {
            let rules = || claude::rules_for(root);
            // The more careful of the two: a session without permission prompts sends more.
            let handed = machine.hand_over(line, root, PROGRAM, Session::Asks, &rules);
            handed.map(|changed| changed.checks)
        }
        Typing::Codex => codex::steps(machine, line, root, root).map(|steps| {
            let named = steps
                .into_iter()
                .map(|step| (step.check.command, step.route));
            let mut named: Vec<(String, super::Route)> = named.collect();
            // Those that are left stay as typed.
            let all = machine.checks(line, root).unwrap_or_default();
            let more = all.into_iter().skip(named.len());
            let stays = super::Route::here(super::Why::NotAhead);
            named.extend(more.map(|check| (check.command, stays)));
            named
        }),
    };
    let goes = match came {
        Ok(checks) => each(&checks, &mut lines),
        Err(Stays::BetterHere(checks)) => each(&checks, &mut lines),
        Err(stays) => {
            lines.push(format!("It stays here: {}", because(stays, client)));
            false
        }
    };
    (goes, lines)
}

/// Why a line stays as it was typed.
fn because(stays: Stays, client: Typing) -> String {
    match stays {
        Stays::SwitchedOff => format!("{ENV_SWITCH}=off says so."),
        Stays::HandedOver => "it is handed over already.".into(),
        Stays::NoCheck => "there is no check on it that can be handed over.".into(),
        Stays::NotInACheckout => "this folder is not in a git checkout.".into(),
        Stays::Rule if client == Typing::Codex => "a rule of yours in Codex may mean it.".into(),
        Stays::Rule => "a deny or ask rule in your Claude Code settings may mean it.".into(),
        Stays::Unreadable(file) => format!(
            "{} cannot be read, and it may hold rules of yours.",
            file.display()
        ),
        Stays::AnotherHook(hook) if client == Typing::Codex => codex::another_hook(&hook),
        Stays::AnotherHook(hook) => format!("another hook of yours changes commands too ({hook}), and Claude Code takes the change of only one of them. There is more than checks on this line."),
        Stays::Sandboxed => sandbox_advice(),
        Stays::GitSettings => codex::GIT_SETTINGS.into(),
        Stays::Paused(why) => sentence(&why),
        Stays::BetterHere(_) => String::new(),
    }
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
