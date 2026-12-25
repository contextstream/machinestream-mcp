//! The commands behind handing checks over: `check`, which a changed line runs, and
//! `routing`, which turns it on and off and says what would become of a command.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::claude::{self, Done, SettingsFile, State};
use super::memory::{now, Memory, Side};
use super::{line, purpose, Keep, Machine, Stays, ENV_SWITCH, PROGRAM};
use crate::check::{CheckResult, CheckSpec, RunOptions, NOT_STOOD_BY};
use crate::cli::{run_there, say, Ended, Voice, EXIT_NOT_RUN};
use crate::config::{Settings, ENV_LAUNCHER};
use crate::engine::Engine;
use crate::format;
use crate::green::{self, GreenStore, Reader};
use crate::install;

/// `check <command>`: run it remotely, in the folder this process was started in, with its
/// output as it prints, and end with its own exit status.
///
/// **Nothing is run on this machine**, whatever the command is and however it goes. A client
/// lets this through without asking, so there must be no way around that, and no option that
/// makes it about another folder. When the service does not run the command it ends with 75.
pub async fn check(command: &str, fresh: bool) -> i32 {
    let started = Instant::now();
    let voice = if stderr_is_read() {
        Voice::Pipe
    } else {
        Voice::Agent
    };
    let folder = match std::env::current_dir() {
        Ok(folder) => folder,
        Err(error) => {
            say(&format!(
                "nothing ran: this folder could not be read ({error})"
            ));
            return EXIT_NOT_RUN;
        }
    };
    let Some(engine) = Engine::connect(&Settings::resolve(), &folder).await else {
        let why = "this machine is not signed in to MachineStream";
        super::sent_back(&folder, command, Keep::All, why);
        return not_run(
            command,
            &format!("nothing ran: {why}"),
            Some("Sign in with: machinestream-mcp login"),
        );
    };
    let spec = CheckSpec {
        command: command.to_string(),
        cwd: None,
    };
    let options = RunOptions {
        timeout_seconds: None,
        fresh,
        local_fallback: false,
        tool: "check",
        green: GreenStore::enabled(),
        short_lived: true,
        sessions: true,
    };
    let (result, printed) = match run_there(&engine, spec, &options, voice).await {
        Ended::Done { result, printed } => (result, printed),
        Ended::Stopped(status) => return status,
    };
    if !result.ran {
        let why = result.reason.as_deref().unwrap_or("no reason was given");
        super::sent_back(&folder, command, how_long(&result), why);
        let why = match why.strip_prefix(NOT_STOOD_BY) {
            Some(more) if printed => format!("that run does not count{more}"),
            _ if printed => format!("that run does not count: {why}"),
            _ => format!("nothing ran: {why}"),
        };
        return not_run(command, &why, result.next_step.as_deref());
    }
    super::ran_there(
        &folder,
        command,
        started.elapsed(),
        result.cached,
        result.built,
    );
    let build = built_there(&folder, command);
    let lines = closing_lines(&result, command, build.as_deref());
    let most = if voice == Voice::Pipe { 1 } else { lines.len() };
    if let Some(report) = result
        .diagnostic_report
        .as_ref()
        .filter(|_| voice != Voice::Pipe)
    {
        eprintln!("{report}");
    }
    lines.iter().take(most).for_each(|line| say(line));
    result.exit_code.unwrap_or(1)
}

/// The last build of the checkout of `folder`, when it ran there and `command` is not one. Its
/// files stay where it ran, and the service may have run `command` elsewhere.
fn built_there(folder: &Path, command: &str) -> Option<String> {
    let checkout = mcp_client::check_routing::checkout_key(folder);
    let memory = Memory::read();
    let build = memory.build_there(&checkout)?;
    (!line::builds(command)).then(|| build.to_string())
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
    if let Some(build) = build.filter(|_| result.passed() == Some(false)) {
        lines.push(format!(
            "If files of the last build are missing, run both on one line: {build} && {command}"
        ));
    }
    if result.built && result.passed() == Some(true) {
        lines.push(format!(
            "The files it built are there, not here. To build them here: {ENV_SWITCH}=off {command}"
        ));
    } else if purpose::leaves_files(command) {
        lines.push(format!(
            "The report it wrote is there, not here. To have one here: {ENV_SWITCH}=off {command}"
        ));
    }
    lines
}

/// Say that a command has no result, why, and what to do: the same command typed again is run
/// here, by the shell it is typed in.
fn not_run(command: &str, why: &str, next: Option<&str>) -> i32 {
    let next = next.map(|next| format!(" {}.", next.trim_end_matches('.')));
    say(&format!(
        "{}.{} To run it on this machine, enter it again: {command}",
        why.trim_end_matches('.'),
        next.unwrap_or_default()
    ));
    EXIT_NOT_RUN
}

/// How long a command that was not run there stays here.
fn how_long(result: &CheckResult) -> Keep {
    match result.reason_code {
        _ if result.lasting => Keep::Command,
        Some("no_snapshot") => Keep::Checkout,
        Some("declined" | "stream_ended") => Keep::CommandForNow,
        _ => Keep::All,
    }
}

/// Whether something reads what this process says on its error stream (`2>&1 | tail`).
fn stderr_is_read() -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        use std::os::unix::fs::FileTypeExt;
        std::io::stderr()
            .as_fd()
            .try_clone_to_owned()
            .map(std::fs::File::from)
            .and_then(|file| file.metadata())
            .is_ok_and(|metadata| metadata.file_type().is_fifo())
    }
    #[cfg(not(unix))]
    {
        false
    }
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
        Action::Off => match file.turn_off() {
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
    if std::env::var_os(ENV_LAUNCHER).is_some() {
        return Err("This program was started by npx, from a place that changes with every version. Install it first: curl -fsSL https://machinestream.io/install.sh | sh".into());
    }
    std::env::current_exe()
        .map_err(|error| format!("This program's own path could not be read ({error})."))
}

/// What a person types to turn it on: with this program's path when its name is not enough.
pub fn turn_on_command() -> String {
    let program = std::env::current_exe()
        .ok()
        .filter(|_| !install::on_path(PROGRAM))
        .map_or_else(|| PROGRAM.to_string(), |path| super::shell_word(&path));
    format!("{program} routing on")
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
        return (false, format!("Claude Code: runs its checks here. Have them sent by themselves any time with: {PROGRAM} routing on"));
    }
    match turn_on(&file) {
        Ok(_) => (true, format!("Claude Code: sends the checks it types to MachineStream by itself (stop it with: {PROGRAM} routing off)")),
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
        format!("Stop it with `{PROGRAM} routing off`. Keep one command here with {ENV_SWITCH}=off in front of it."),
    ];
    if file.contextstream_does_it() {
        lines.push("The ContextStream MCP's hook hands checks over here as well. Either of them may take a check.".into());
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
                    "  Its program is gone ({}), so nothing is sent. Set it again with: {PROGRAM} routing on",
                    program.display()
                ));
            }
        }
        State::Off => {
            lines.push("Off: Claude Code runs its checks as they are typed.".to_string());
            match possible() {
                Ok(_) => lines.push(format!("  Turn it on with: {PROGRAM} routing on")),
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
            "nobody is signed in. Sign in with: {PROGRAM} login"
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
            "remote checks are off for this account. Turn them on with: {PROGRAM} setup"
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
    let program = std::env::current_exe()
        .map_or_else(|_| PROGRAM.to_string(), |path| super::shell_word(&path));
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
        }
    };
    match machine.hand_over(line, root, PROGRAM, &rules) {
        Ok(changed) => {
            each(&changed.checks, &mut lines);
            if file.state() == State::Off {
                lines.push(format!(
                    "But it is off in Claude Code. Turn it on with: {PROGRAM} routing on"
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
