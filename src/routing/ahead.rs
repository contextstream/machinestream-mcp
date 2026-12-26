//! Checks that run before their line does.
//!
//! Some clients run commands in a sandbox without a network, so a check cannot go from there.
//! Their hooks run outside it. So the hook runs the check itself, while the client waits for
//! its answer, and puts a command on the line in its place that shows what came of it: the
//! output, and the exit status. When the service does not run the check, the line stays as it
//! was typed.
//!
//! This is only right for a check that would have found the same files, and that the line
//! comes to: [`Lead`](super::line::Lead) says so of what stands before it, and [`steps_of`]
//! of the checks that do.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mcp_client::command_hints;

use super::cli::{new_key_of_a_hook, Slip};
use super::line::{self, Check, Lead};
use super::{purpose, Machine, Route, Stays, Why};

/// Variables for a check, by name.
pub type Variables = Vec<(String, String)>;

/// Where a check gets the variables from that the client's commands have, so that it finds the
/// same programs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shell {
    /// They are known.
    Known(Variables),
    /// The client starts this shell for each command, as somebody's who signs in.
    Login(PathBuf),
    /// The hook has them itself.
    Own,
}

/// A check of a line that is a candidate for running before it, in its order.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub check: Check,
    pub folder: PathBuf,
    pub set: Variables,
    /// The line comes to it only when the one before it passed.
    pub after_a_pass: bool,
    pub route: Route,
}

/// What came of a line.
#[derive(Debug, Default, PartialEq)]
pub struct Ran {
    /// The line with what ran put in its place. `None`: nothing did.
    pub line: Option<String>,
    /// Why a check was sent and not run there.
    pub sent_back: Option<(String, String)>,
}

impl Machine {
    /// The checks of `line` that can run before it does. Those that are better run here are
    /// among them, for what follows them.
    pub fn ahead(&self, line: &str, cwd: &Path) -> Result<Vec<Step>, Stays> {
        let routed = self.routed(line, cwd, &|_| false)?;
        let steps = steps_of(routed.clone());
        if steps.iter().any(|step| step.route.goes()) {
            return Ok(steps);
        }
        // Those that would go but for their place on the line.
        let route = |route: Route| match route.goes() {
            true => Route::here(Why::NotAhead),
            false => route,
        };
        let named = routed
            .into_iter()
            .map(|(check, its)| (check.command, route(its)));
        Err(Stays::BetterHere(named.collect()))
    }
}

/// The checks of a line, from the first one on, that can run before it does.
pub(super) fn steps_of(routed: Vec<(Check, Route)>) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    for (check, route) in routed {
        let Lead::Clear {
            set,
            after_a_pass,
            behind,
        } = check.lead.clone()
        else {
            break;
        };
        // One before it that is not among them runs in its place, whatever it does.
        if behind != steps.last().map(|step| step.check.span.start) {
            break;
        }
        // The folder has to be there, or the line does not go to it.
        let Some(folder) = check.folder.clone().filter(|folder| folder.is_dir()) else {
            break;
        };
        // One that stays runs in its place as well. What it makes of the files (`eslint --fix`,
        // `tsc`), the next one is to find.
        let changes_files = !route.goes() && {
            let (command, folder) = (&check.command, Some(folder.as_path()));
            purpose::of(command, folder).is_some()
                || purpose::makes_files(command, folder)
                || purpose::builds(command)
        };
        steps.push(Step {
            check,
            folder,
            set,
            after_a_pass,
            route,
        });
        if changes_files {
            break;
        }
    }
    steps
}

/// Run what goes of `steps`, one after another as the line would, and make the line that shows
/// it, through `program` (a word of the shell).
pub fn run(line: &str, steps: Vec<Step>, program: &str, shell: &Shell) -> Ran {
    run_with(line, steps, program, &mut |step, key| {
        run_one(step, key, shell)
    })
}

/// Runs a check and keeps its result under a key. How it ended, or why it did not run.
type RunOne<'a> = dyn FnMut(&Step, &str) -> Result<i32, Option<String>> + 'a;

/// [`run`], with `run_one` to run each check.
pub(super) fn run_with(
    line: &str,
    steps: Vec<Step>,
    program: &str,
    run_one: &mut RunOne<'_>,
) -> Ran {
    let mut ran: Vec<(Check, String)> = Vec::new();
    let mut sent_back = None;
    // Whether the last one passed, when that is known.
    let mut passed = None;
    for step in steps {
        if step.after_a_pass && passed != Some(true) {
            break;
        }
        if !step.route.goes() {
            // It runs in its place on the line.
            passed = None;
            continue;
        }
        let key = new_key_of_a_hook();
        match run_one(&step, &key) {
            Ok(status) => {
                passed = Some(status == 0);
                ran.push((step.check, key));
            }
            Err(why) => {
                sent_back = why.map(|why| (step.check.command, why));
                break;
            }
        }
    }
    if ran.is_empty() {
        return Ran {
            line: None,
            sent_back,
        };
    }
    let checks: Vec<Check> = ran.iter().map(|(check, _)| check.clone()).collect();
    let changed = line::replaced(line, &checks, &|check| {
        let key = ran.iter().find(|(one, _)| one.span == check.span);
        let key = key.map_or("", |(_, key)| key);
        // The command is there for whoever reads the line.
        let command = command_hints::shell_quote(&check.command);
        format!("{program} check --status {key} {command}")
    });
    Ran {
        line: Some(changed),
        sent_back,
    }
}

/// Run one check there. Its exit status, or why it did not run.
///
/// A child does it, in the folder and with the variables that the line would have given it. A
/// client that is interrupted ends its hook without a word, and the child would go on: so it
/// watches its input, which this process holds open for as long as it is there.
fn run_one(step: &Step, key: &str, shell: &Shell) -> Result<i32, Option<String>> {
    let slip = Slip::at(key).map_err(|_| None)?;
    let program = crate::config::own_program().map_err(|_| None)?;
    let mut command = match shell {
        Shell::Login(shell) => {
            let mut command = Command::new(shell);
            command.args(["-lc", "exec \"$0\" \"$@\""]).arg(program);
            command
        }
        _ => Command::new(program),
    };
    if let Shell::Known(variables) = shell {
        command.envs(variables.iter().map(|(name, value)| (name, value)));
    }
    command
        .args(["check", "--ahead", "--taken", key])
        .args(step.check.quiet.then_some("--quiet"))
        .args(step.check.filtered.then_some("--hold"))
        .arg(&step.check.command)
        .current_dir(&step.folder)
        .envs(step.set.iter().map(|(name, value)| (name, value)))
        .envs(plain_git())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = command.spawn().map_err(|_| None)?;
    // Waiting for a child closes its input first, unless somebody else has it.
    let input = child.stdin.take();
    let ended = child.wait();
    drop(input);
    if ended.is_ok_and(|status| status.success()) {
        return slip.status().map_err(|_| None);
    }
    let why = slip.words();
    slip.forget();
    Err(why)
}

/// Variables that keep git from starting what a repository's own settings name, while it reads
/// a checkout. They add to what the variables say already.
pub(super) fn plain_git() -> Variables {
    const COUNT: &str = "GIT_CONFIG_COUNT";
    let there: usize = std::env::var(COUNT)
        .ok()
        .and_then(|count| count.parse().ok())
        .unwrap_or(0);
    let mut variables = vec![(COUNT.to_string(), (there + 2).to_string())];
    for (at, (name, value)) in [("core.fsmonitor", "false"), ("core.hooksPath", "/dev/null")]
        .into_iter()
        .enumerate()
    {
        variables.push((format!("GIT_CONFIG_KEY_{}", there + at), name.to_string()));
        variables.push((
            format!("GIT_CONFIG_VALUE_{}", there + at),
            value.to_string(),
        ));
    }
    variables
}
