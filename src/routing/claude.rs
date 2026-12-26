//! Claude Code: the entries in its settings file, and its hook calls.
//!
//! Three hooks and one permission. The hook before a shell command changes the line
//! ([`super::Machine::hand_over`]) and gives no decision of its own. The two after a command
//! note how long it took here, and nobody waits for them. The permission lets
//! `machinestream-mcp check ...` through without a question, which it can do because `check`
//! runs nothing on this machine. Whatever else stands on the line is judged as before.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use super::rules::{self, Rules};
use super::settings::{parse, Entries, Entry, SettingsFile, State};
use super::{Changed, Machine, Memory, Session, Stays, Switch};
use crate::config::{self, Settings};
use crate::ready;

/// What stands in its settings: a hook that changes a line, and two that nobody waits for.
pub static ENTRIES: Entries = Entries {
    client: "Claude Code",
    words: "hook claude-code",
    hooks: &[
        entry("PreToolUse", false, 5),
        entry("PostToolUse", true, 10),
        entry("PostToolUseFailure", true, 10),
    ],
    permission: true,
    places_count: false,
};

const fn entry(event: &'static str, in_background: bool, limit: u32) -> Entry {
    Entry {
        event,
        matcher: "Bash",
        in_background,
        limit,
        message: None,
    }
}

/// `~/.claude`, or the folder Claude Code was told to use instead.
pub fn config_dir(home: &Path) -> PathBuf {
    std::env::var_os(crate::install::ENV_CLAUDE_FOLDER)
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".claude"), PathBuf::from)
}

/// Claude Code's user-wide settings file.
pub fn file() -> Option<SettingsFile> {
    let home = dirs::home_dir()?;
    Some(SettingsFile {
        path: config_dir(&home).join("settings.json"),
        entries: &ENTRIES,
    })
}

impl SettingsFile {
    /// Whether Claude Code has the MachineStream plugin, which brings this server along.
    pub fn has_our_plugin(&self) -> bool {
        let text = self.text().ok().flatten().unwrap_or_default();
        let settings: Value = serde_json::from_str(rules::without_mark(&text)).unwrap_or_default();
        let plugins = settings["enabledPlugins"].as_object();
        plugins.into_iter().flatten().any(|(name, on)| {
            name.split('@').next() == Some(crate::install::ENTRY_NAME) && on == &Value::Bool(true)
        })
    }

    /// Whether the ContextStream MCP's own hook hands checks over here.
    pub fn contextstream_does_it(&self) -> bool {
        let text = self.text().ok().flatten().unwrap_or_default();
        let settings: Value = parse(rules::without_mark(&text))
            .ok()
            .and_then(|root| root.to_serde_value())
            .unwrap_or_default();
        settings
            .pointer("/hooks/PreToolUse")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|group| group["hooks"].as_array())
            .flatten()
            .filter_map(|hook| hook["command"].as_str())
            .any(|command| {
                command.contains("contextstream-mcp") && command.contains("--remote-checks")
            })
    }

    /// Other hooks here that are called before a shell command, each cut to a line's length.
    pub fn other_hooks(&self) -> Vec<String> {
        let text = self.text().ok().flatten().unwrap_or_default();
        let settings: Value = serde_json::from_str(rules::without_mark(&text)).unwrap_or_default();
        rules::hooks_before_commands(&settings)
            .map(|command| command.chars().take(100).collect())
            .collect()
    }
}

/// Whether Claude Code hands its checks over here, through this program or the ContextStream
/// MCP. `None` when that is nothing to speak of: there is no Claude Code on this machine, its
/// settings cannot be read, or it cannot be turned on.
pub fn sends_checks() -> Option<bool> {
    let file = file()?;
    if !file.path.parent()?.is_dir() {
        return None;
    }
    match file.state() {
        State::On(program) => Some(program.is_file()),
        State::Off if file.contextstream_does_it() => Some(true),
        State::Off => super::cli::possible().is_ok().then_some(false),
        State::Unreadable(_) => None,
    }
}

/// Whether it hands them over through this program.
pub fn on() -> bool {
    file().is_some_and(|file| matches!(file.state(), State::On(program) if program.is_file()))
}

/// Whether the rules of a session in `project` leave a way for a check to go: the `check` tool of
/// this server, or a typed one, when it is handed over.
pub fn lets_checks_go(project: &Path) -> bool {
    let rules = rules_for(project);
    rules.let_tool_go(crate::engine::CHECK_TOOL)
        || (on()
            && config::own_program()
                .is_ok_and(|program| rules.let_checks_go(&super::shell_word(&program))))
}

/// Whether this process was started by Claude Code.
pub fn started_us() -> bool {
    std::env::var_os("CLAUDECODE").is_some()
}

/// The rules that hold for a session in `project`: those of its settings files, and those the
/// session above this process was started with.
pub fn rules_for(project: &Path) -> Rules {
    let config = dirs::home_dir().map_or_else(PathBuf::new, |home| config_dir(&home));
    let mut rules = Rules::read(&rules::settings_files(&config, project));
    super::started::add_to(&mut rules);
    rules
}

/// Answer one hook call: what to print, when there is anything to say.
pub fn answer(call: &str) -> Option<String> {
    let call: Value = serde_json::from_str(call).ok()?;
    // Other editors read these settings too. Their shells are not like this one.
    if call["tool_name"] != "Bash" || !call["cursor_version"].is_null() {
        return None;
    }
    let line = call["tool_input"]["command"].as_str()?;
    let cwd = PathBuf::from(call["cwd"].as_str()?);
    match call["hook_event_name"].as_str()? {
        "PreToolUse" => before(&call, line, &cwd),
        "PostToolUse" | "PostToolUseFailure" => {
            after(&call, line, &cwd);
            None
        }
        _ => None,
    }
}

fn before(call: &Value, line: &str, cwd: &Path) -> Option<String> {
    if Switch::in_env() == Some(Switch::Off) {
        return None;
    }
    let machine = Machine::read(&Settings::resolve())?;
    let program = super::shell_word(&config::own_program().ok()?);
    let project = std::env::var_os("CLAUDE_PROJECT_DIR").map_or_else(|| cwd.into(), PathBuf::from);
    let outside = call["tool_input"]["dangerouslyDisableSandbox"] == true;
    let rules = || {
        let mut rules = rules_for(&project);
        if outside {
            rules.sandbox_is_off();
        }
        rules
    };
    // A session in this mode runs every line at once.
    let session = if call["permission_mode"] == "bypassPermissions" {
        Session::RunsAll
    } else {
        Session::Asks
    };
    let handed = machine.hand_over(line, cwd, &program, session, &rules);
    let Changed { line: new, checks } = match handed {
        Ok(changed) => changed,
        Err(stays) => {
            if stays != Stays::NoCheck {
                tracing::debug!(?stays, "the line stays as typed");
            }
            // A check may come soon, and this line does not wake the machine for it.
            let may_wake = !matches!(stays, Stays::SwitchedOff | Stays::HandedOver);
            let may_go = || rules().let_checks_go(&program);
            if may_wake && ready::take_turn(&machine.times, &machine.memory, cwd, may_go) {
                super::in_the_background("ready", Some(cwd));
            }
            return None;
        }
    };
    if Switch::on_line(line) == Some(Switch::On) {
        let checkout = mcp_client::check_routing::checkout_key(cwd);
        Memory::change(|memory| {
            for (command, _) in &checks {
                memory.send_again(&checkout, &super::key_of(command));
            }
        });
    }
    let mut input = call["tool_input"].clone();
    input["command"] = Value::String(new);
    Some(
        json!({"hookSpecificOutput": {"hookEventName": "PreToolUse", "updatedInput": input}})
            .to_string(),
    )
}

/// Note what a command that ran here says about the checks in it.
fn after(call: &Value, line: &str, cwd: &Path) {
    let input = &call["tool_input"];
    let response = &call["tool_response"];
    let ended = input["run_in_background"] != true
        && response["backgroundTaskId"].is_null()
        && response["interrupted"] != true
        && call["is_interrupt"] != true;
    let Some(took) = call["duration_ms"].as_u64().filter(|_| ended) else {
        return;
    };
    let failed = call["hook_event_name"] == "PostToolUseFailure";
    // A program that is not there ends at once, which says nothing about the check.
    let error = call["error"].as_str().unwrap_or("");
    if failed && (error.starts_with("Exit code 127") || error.starts_with("Exit code 126")) {
        return;
    }
    let Some(machine) = Machine::read(&Settings::resolve()) else {
        return;
    };
    super::ran_here(&machine, line, cwd, Duration::from_millis(took), !failed);
}

#[cfg(test)]
#[path = "claude_tests.rs"]
mod tests;
