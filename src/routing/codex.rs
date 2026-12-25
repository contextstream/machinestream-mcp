//! Codex: the entry in its `hooks.json`, and its hook calls.
//!
//! Codex runs commands in a sandbox without a network, and its hooks outside it. So the hook
//! runs a check before its line does ([`super::ahead`]), while Codex waits and says so. Then
//! Codex runs the line, in its sandbox and with its own approvals, with what came of the check
//! on it. What the service does not run stays on the line as typed.
//!
//! Whatever this hook does, it does outside the sandbox, for an agent inside it. Codex does not
//! say whether there is one (`permission_mode` is about approvals alone), so this always holds:
//!
//! - A check goes only from the checkout that the session is in. Codex keeps its `.git` from
//!   being written. An agent could make another repository inside it, with settings that have
//!   git start a program, and git is what reads a checkout. Where the settings of the
//!   session's own do that, or take in another file, nothing goes either.
//! - A tool that is asked for its version is one that the person's own shell finds, outside the
//!   checkout and the folders for temporary files, and nothing that the line sets can make it
//!   load a file.
//! - Rules of the person that forbid a command, or ask first, keep it on the line.
//!
//! A person approves a hook in Codex once, by its very text, so the text stays as it is.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::ahead::{self, Ran, Shell, Step, Variables};
use super::line;
use super::settings::{Entries, Entry, SettingsFile, State};
use super::{Machine, Memory, Stays, Switch};
use crate::config::Settings;
use crate::own_programs::{self, checkout_of};
use crate::{ready, routing::purpose};

/// Where Codex keeps its files, when that is not `~/.codex`.
const ENV_HOME: &str = "CODEX_HOME";

/// What stands in its `hooks.json`. Checks take as long as they take, up to an hour.
pub static ENTRIES: Entries = Entries {
    client: "Codex",
    words: "hook codex",
    hooks: &[Entry {
        event: "PreToolUse",
        matcher: "^Bash$",
        in_background: false,
        limit: 3600,
        message: Some("MachineStream"),
    }],
    permission: false,
    places_count: true,
};

/// `~/.codex`, or the folder Codex was told to use instead.
pub fn home() -> Option<PathBuf> {
    std::env::var_os(ENV_HOME)
        .filter(|folder| !folder.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(dirs::home_dir()?.join(".codex")))
}

/// The person's file of hooks. `None`: there is no Codex here.
pub fn file() -> Option<SettingsFile> {
    let home = home().filter(|home| home.is_dir())?;
    Some(SettingsFile {
        path: home.join("hooks.json"),
        entries: &ENTRIES,
    })
}

/// Whether Codex has its checks run by this program. `None` when that is nothing to speak of:
/// there is no Codex on this machine, or its file cannot be read.
pub fn sends_checks() -> Option<bool> {
    match file()?.state() {
        State::On(program) => Some(program.is_file()),
        State::Off => super::cli::possible().is_ok().then_some(false),
        State::Unreadable(_) => None,
    }
}

/// Whether the person has yet to approve the hook, as far as Codex's settings tell.
pub fn waits_for_approval() -> bool {
    let Some(file) = file() else { return false };
    let place = file.place_of("PreToolUse");
    let settings = home().map(|home| home.join("config.toml"));
    let text = settings.and_then(|path| std::fs::read_to_string(path).ok());
    let trusted = place.zip(text).is_some_and(|((group, hook), text)| {
        // `[hooks.state."<file>:pre_tool_use:<group>:<hook>"]`, and under it a digest.
        let key = format!("{}:pre_tool_use:{group}:{hook}\"", file.path.display());
        let mut lines = text.lines().skip_while(|line| !line.contains(&key));
        lines.next();
        lines
            .take_while(|line| !line.trim_start().starts_with('['))
            .any(|line| line.trim_start().starts_with("trusted_hash"))
    });
    !trusted
}

/// Answer one hook call: what to print, when there is anything to say.
pub fn answer(call: &str) -> Option<String> {
    let call: Value = serde_json::from_str(call).ok()?;
    if call["tool_name"] != "Bash" || call["hook_event_name"] != "PreToolUse" {
        return None;
    }
    let line = call["tool_input"]["command"].as_str()?;
    let cwd = PathBuf::from(call["cwd"].as_str()?);
    if Switch::in_env() == Some(Switch::Off) {
        return None;
    }
    // Codex starts a hook in the session's folder, wherever the command runs.
    let session = std::env::current_dir().ok()?;
    let may_go =
        |folder: &Path| is_in_the_same_checkout(folder, &session) && git_starts_nothing(&session);
    let machine = Machine::read(&Settings::resolve())?;
    let forbidden = || a_rule_means(line, &session);
    let mut steps = match machine.ahead(line, &cwd) {
        Ok(steps) if !forbidden() => steps,
        Ok(_) => return None,
        Err(stays) => {
            super::runs_here(&machine, line, &cwd);
            // A check may come soon, and this line does not wake the machine for it.
            let may_wake = !matches!(stays, Stays::SwitchedOff | Stays::HandedOver);
            let may_go = || may_go(&cwd);
            if may_wake && ready::take_turn(&machine.times, &machine.memory, &cwd, may_go) {
                super::in_the_background("ready", Some(&cwd));
            }
            return None;
        }
    };
    let last = steps
        .iter()
        .position(|step| !may_go(&step.folder) || loads_a_file(step));
    steps.truncate(last.unwrap_or(steps.len()));
    for step in &mut steps {
        // Before what the line sets, which comes after it.
        let all = FOR_EVERY_COMMAND.map(|(name, value)| (name.to_string(), value.to_string()));
        step.set.splice(0..0, all);
    }
    if Switch::on_line(line) == Some(Switch::On) {
        let checkout = mcp_client::check_routing::checkout_key(&cwd);
        Memory::change(|memory| {
            for step in &steps {
                memory.send_again(&checkout, &super::key_of(&step.check.command));
            }
        });
    }
    let program = super::shell_word(&std::env::current_exe().ok()?);
    let shell = match call["session_id"].as_str().and_then(variables_of) {
        Some(variables) => Shell::Known(without_own(variables, &session)),
        None => login_shell(&session).map_or(Shell::Own, Shell::Login),
    };
    said(&ahead::run(line, steps, &program, &shell))
}

/// What Codex sets for every command it runs, of what a check wants to know.
const FOR_EVERY_COMMAND: [(&str, &str); 4] = [
    ("NO_COLOR", "1"),
    ("LANG", "C.UTF-8"),
    ("LC_ALL", "C.UTF-8"),
    ("LC_CTYPE", "C.UTF-8"),
];

/// The person's shell, which Codex starts for each command when it has no state of it. It reads
/// files in the home folder, so that one must not be a part of the checkout.
fn login_shell(session: &Path) -> Option<PathBuf> {
    let home = dirs::home_dir()?;
    let top = checkout_of(session).unwrap_or(session);
    let shell = std::env::var_os("SHELL").map(PathBuf::from)?;
    (shell.is_absolute() && shell.is_file() && !home.starts_with(top)).then_some(shell)
}

/// What Codex is told: the changed line, and a word to the person when a check was sent back.
fn said(ran: &Ran) -> Option<String> {
    let mut answer = json!({});
    if let Some(line) = &ran.line {
        answer["hookSpecificOutput"] = json!({
            "hookEventName": "PreToolUse",
            // It lets the change through, and leaves Codex's approvals where they are.
            "permissionDecision": "allow",
            "updatedInput": {"command": line},
        });
    }
    if let Some((command, why)) = &ran.sent_back {
        answer["systemMessage"] = json!(format!(
            "MachineStream did not run `{}`: {}. It runs here.",
            crate::status::one_line(command, 80),
            why.trim_end_matches('.')
        ));
    }
    (answer != json!({})).then(|| answer.to_string())
}

/// Whether `folder` is in the checkout that `session` is in, and not in one inside it.
fn is_in_the_same_checkout(folder: &Path, session: &Path) -> bool {
    let top = |folder: &Path| {
        let folder = folder.canonicalize().ok()?;
        checkout_of(&folder).map(Path::to_path_buf)
    };
    top(session).is_some_and(|own| top(folder) == Some(own))
}

/// Whether the settings of the repository around `folder` name no program that git starts while
/// it reads a checkout, and no other file with settings. What people have in their own settings
/// is theirs.
fn git_starts_nothing(folder: &Path) -> bool {
    let Some(top) = checkout_of(folder) else {
        return false;
    };
    // A linked worktree has its settings in the main checkout's `.git`, and maybe some more.
    let git =
        own_programs::main_checkout(top).map_or_else(|| top.join(".git"), |main| main.join(".git"));
    let mut files = vec![git.join("config"), git.join("config.worktree")];
    let linked = std::fs::read_dir(git.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten();
    files.extend(linked.map(|one| one.path().join("config.worktree")));
    files
        .iter()
        .all(|file| match std::fs::read_to_string(file) {
            Ok(text) => settings_start_nothing(&text),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        })
}

/// [`git_starts_nothing`] for the text of one file: no `[filter "…"]` but the one of Git LFS,
/// and no `[include]`.
fn settings_start_nothing(text: &str) -> bool {
    let mut in_a_filter = false;
    text.lines().map(str::trim).all(|line| {
        if let Some(section) = line.strip_prefix('[') {
            let section = section.trim_start().to_ascii_lowercase();
            in_a_filter = section.starts_with("filter");
            // Something may stand behind the bracket, on the same line.
            let is_alone = line.ends_with(']');
            return !section.starts_with("include") && (is_alone || !in_a_filter);
        }
        let value = line.split_once('=').map_or("", |(_, value)| value.trim());
        !in_a_filter
            || line.is_empty()
            || line.starts_with(['#', ';'])
            || matches!(value, "true" | "false")
            || (value.starts_with("git-lfs ") && !value.contains([';', '&', '|', '`', '$', '\\']))
    })
}

/// Whether a variable that the line sets for a check could have a tool load a file when it is
/// asked for its version.
fn loads_a_file(step: &Step) -> bool {
    // An option that stands for itself, or with a number: `--max-old-space-size=4096`.
    let is_plain = |word: &str| {
        let (option, value) = word.split_once('=').unwrap_or((word, ""));
        option.starts_with("--") && value.chars().all(|c| c.is_ascii_digit())
    };
    let is_harmless = |(name, value): &(String, String)| {
        name != "NODE_OPTIONS" || value.split_whitespace().all(is_plain)
    };
    !step.set.iter().all(is_harmless)
}

/// The variables that Codex gives the commands of a session, as far as a check wants them: where
/// programs are found, and what the service asks for. Codex keeps the state of the person's
/// shell in a file for each session.
fn variables_of(session: &str) -> Option<Variables> {
    let is_plain = session.len() > 8 && session.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    let folder = home().filter(|_| is_plain)?.join("shell_snapshots");
    let newest = std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(session))
        .max_by_key(|entry| entry.metadata().and_then(|file| file.modified()).ok())?;
    let text = std::fs::read_to_string(newest.path()).ok()?;
    let found: Variables = text.lines().filter_map(exported).collect();
    found
        .iter()
        .any(|(name, _)| name == "PATH")
        .then_some(found)
}

/// The variable that a line of such a file exports, when a check wants it.
fn exported(text: &str) -> Option<(String, String)> {
    let set = ["declare -x ", "export ", "typeset -x "]
        .iter()
        .find_map(|start| text.strip_prefix(start))?;
    let (name, value) = set.split_once('=')?;
    let wanted = purpose::is_for_a_check(name) && name != "NODE_OPTIONS";
    Some((name.to_string(), said_by_a_shell(value).filter(|_| wanted)?))
}

/// A value without the quotes a shell prints it in. `None`: it is more than this reads.
fn said_by_a_shell(value: &str) -> Option<String> {
    if let Some(inner) = value
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
    {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            out.push(if c == '\\' { chars.next()? } else { c });
        }
        return Some(out);
    }
    if let Some(inner) = value
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
    {
        return (!inner.contains('\'')).then(|| inner.to_string());
    }
    (!value.contains(['\'', '"', '\\', '$', '`', ' '])).then(|| value.to_string())
}

/// `variables` with no folder on the `PATH` that an agent in the sandbox could write to.
fn without_own(variables: Variables, session: &Path) -> Variables {
    let own = checkout_of(session).unwrap_or(session).to_path_buf();
    let mut closed = vec![own, session.to_path_buf(), std::env::temp_dir()];
    closed.extend(["/tmp", "/var/tmp"].map(PathBuf::from));
    let real: Vec<PathBuf> = closed
        .iter()
        .filter_map(|one| one.canonicalize().ok())
        .collect();
    closed.extend(real);
    let is_open = |folder: &PathBuf| {
        let real = folder.canonicalize().unwrap_or_else(|_| folder.clone());
        folder.is_absolute()
            && !closed
                .iter()
                .any(|one| folder.starts_with(one) || real.starts_with(one))
    };
    variables
        .into_iter()
        .filter_map(|(name, value)| {
            if name != "PATH" {
                return Some((name, value));
            }
            let folders = std::env::split_paths(&value).filter(is_open);
            let path = std::env::join_paths(folders).ok()?;
            Some((name, path.into_string().ok()?))
        })
        .collect()
}

/// Whether a rule of the person may mean a command of `line`: one that forbids it, or that asks
/// first. They stand in `rules` folders, the person's and the project's.
fn a_rule_means(line: &str, project: &Path) -> bool {
    let top = checkout_of(project).unwrap_or(project);
    let mut folders: Vec<PathBuf> = project
        .ancestors()
        .take_while(|one| one.starts_with(top))
        .map(|one| one.join(".codex/rules"))
        .collect();
    folders.extend(home().map(|home| home.join("rules")));
    folders.push(PathBuf::from("/etc/codex/rules"));
    let files = folders
        .into_iter()
        .filter_map(|folder| std::fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|end| end == "rules"));
    let commands = line::commands(line);
    files
        .into_iter()
        .any(|file| match std::fs::read_to_string(file) {
            Ok(text) => rules_in(&text)
                .iter()
                .any(|rule| commands.iter().any(|command| rule.may_mean(command))),
            // It may hold one.
            Err(_) => true,
        })
}

/// The start of the commands that a rule means: for each word those that may stand there.
#[derive(Debug, PartialEq, Eq)]
struct Rule(Vec<Vec<String>>);

impl Rule {
    fn may_mean(&self, command: &[&str]) -> bool {
        let words: Vec<&str> = command
            .iter()
            .copied()
            .skip_while(|word| line::is_assignment(word))
            .collect();
        let is_one = |(place, known): (usize, &Vec<String>)| {
            words.get(place).is_some_and(|word| {
                let word = word.trim_matches(['\'', '"']);
                let base = word.rsplit('/').next().unwrap_or(word);
                known
                    .iter()
                    .any(|one| one == word || (place == 0 && one == base))
            })
        };
        self.0.iter().enumerate().all(is_one)
    }
}

/// The rules in a file that forbid something, or ask first: `prefix_rule(pattern = ["git",
/// ["push", "fetch"]], decision = "prompt")`.
fn rules_in(text: &str) -> Vec<Rule> {
    let text: String = text
        .lines()
        .map(|line| line.trim_start())
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let forbids = |rule: &&str| {
        rule.contains("\"prompt\"")
            || rule.contains("\"forbidden\"")
            || rule.contains("'prompt'")
            || rule.contains("'forbidden'")
    };
    text.split("prefix_rule")
        .skip(1)
        .filter(forbids)
        .map(|rule| {
            let start = rule
                .find("pattern")
                .and_then(|at| Some(at + rule[at..].find('[')?));
            Rule(start.map(|at| words_of(&rule[at..])).unwrap_or_default())
        })
        .collect()
}

/// The strings of a list, and of the lists in it, from its bracket on.
fn words_of(list: &str) -> Vec<Vec<String>> {
    let mut found: Vec<Vec<String>> = Vec::new();
    let mut depth = 0;
    let mut chars = list.chars();
    while let Some(c) = chars.next() {
        match c {
            '[' | '(' => {
                depth += 1;
                if depth == 2 {
                    found.push(Vec::new());
                }
            }
            ']' | ')' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            '"' | '\'' => {
                let word: String = chars.by_ref().take_while(|next| *next != c).collect();
                match found.last_mut().filter(|_| depth > 1) {
                    Some(any) => any.push(word),
                    None => found.push(vec![word]),
                }
            }
            _ => {}
        }
    }
    found
}

#[cfg(all(test, unix))]
#[path = "codex_tests.rs"]
mod tests;
