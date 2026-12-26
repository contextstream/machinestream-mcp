//! Claude Code: the entries in its settings file, and its hook calls.
//!
//! Three hooks and one permission. The hook before a shell command changes the line
//! ([`super::Machine::hand_over`]) and gives no decision of its own. The two after a command
//! note how long it took here, and nobody waits for them. The permission lets
//! `machinestream-mcp check ...` through without a question, which it can do because `check`
//! runs nothing on this machine. Whatever else stands on the line is judged as before.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use jsonc_parser::cst::{CstArray, CstInputValue, CstNode, CstObject, CstRootNode};
use jsonc_parser::ParseOptions;
use serde_json::{json, Value};

use super::rules::{self, Rules};
use super::{Changed, Machine, Memory, Session, Stays, Switch, PROGRAM};
use crate::config::{self, Settings};
use crate::ready;

/// The words after the program that make it answer a hook call.
const HOOK: &str = "hook claude-code";

/// The hooks: the event, whether nobody waits for it, and its time limit in seconds.
const HOOKS: [(&str, bool, u32); 3] = [
    ("PreToolUse", false, 5),
    ("PostToolUse", true, 10),
    ("PostToolUseFailure", true, 10),
];

/// `~/.claude`, or the folder Claude Code was told to use instead.
pub fn config_dir(home: &Path) -> PathBuf {
    std::env::var_os(crate::install::ENV_CLAUDE_FOLDER)
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| home.join(".claude"), PathBuf::from)
}

/// Claude Code's user-wide settings file.
#[derive(Debug, Clone)]
pub struct SettingsFile {
    pub path: PathBuf,
}

/// What a settings file says about handing checks over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Off,
    /// On, through the program at this path.
    On(PathBuf),
    /// It cannot be read, and why.
    Unreadable(String),
}

/// What a change came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    Written,
    /// The file said so already.
    Already,
}

impl SettingsFile {
    pub fn of_user() -> Option<Self> {
        let home = dirs::home_dir()?;
        Some(Self {
            path: config_dir(&home).join("settings.json"),
        })
    }

    fn text(&self) -> std::io::Result<Option<String>> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn state(&self) -> State {
        match self.text() {
            Ok(None) => State::Off,
            Ok(Some(text)) => state_of(&text),
            Err(error) => State::Unreadable(error.to_string()),
        }
    }

    /// Whether Claude Code has the MachineStream plugin, which brings this server along.
    pub fn has_our_plugin(&self, folder: &Path) -> bool {
        // The plugin starts a shell script. Windows needs the standalone server.
        if cfg!(windows) {
            return false;
        }
        let top = crate::checkouts::checkout_of(folder).unwrap_or(folder);
        let project = top.join(".claude");
        // A local or shared project setting, including an explicit false, wins.
        [
            project.join("settings.local.json"),
            project.join("settings.json"),
            self.path.clone(),
        ]
        .into_iter()
        .find_map(|path| {
            let text = std::fs::read_to_string(path).ok()?;
            let settings = parse(rules::without_mark(&text)).ok()?.to_serde_value()?;
            settings["enabledPlugins"]
                .as_object()?
                .iter()
                .find_map(|(name, on)| {
                    (name.split('@').next() == Some(crate::install::ENTRY_NAME))
                        .then(|| on.as_bool())
                        .flatten()
                })
        })
        .unwrap_or(false)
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

    /// Hand checks over from now on, through `program`.
    pub fn turn_on(&self, program: &Path) -> Result<Done, String> {
        let text = self.text().map_err(|error| error.to_string())?;
        // An entry in a file that nobody reads would turn nothing on.
        if let Some(reason) = text.as_deref().and_then(not_read) {
            return Err(reason);
        }
        let program = super::shell_word(program);
        self.write(match text {
            Some(text) => beside_its_mark(&text, |text| with_routing(Some(text), &program))?,
            None => with_routing(None, &program)?,
        })
    }

    /// Stop it, and leave the file as it was without it.
    pub fn turn_off(&self) -> Result<Done, String> {
        match self.text().map_err(|error| error.to_string())? {
            Some(text) => self.write(beside_its_mark(&text, without_routing)?),
            None => Ok(Done::Already),
        }
    }

    fn write(&self, text: Option<String>) -> Result<Done, String> {
        let Some(text) = text else {
            return Ok(Done::Already);
        };
        // Where a link leads, so that the file it stands for is the one that changes.
        let path = std::fs::canonicalize(&self.path).unwrap_or_else(|_| self.path.clone());
        let write = || -> std::io::Result<()> {
            let folder = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
            std::fs::create_dir_all(folder)?;
            let mut file = tempfile::NamedTempFile::new_in(folder)?;
            file.write_all(text.as_bytes())?;
            if let Ok(metadata) = std::fs::metadata(&path) {
                std::fs::set_permissions(file.path(), metadata.permissions())?;
            }
            file.persist(&path).map_err(|error| error.error)?;
            Ok(())
        };
        write().map_err(|error| error.to_string())?;
        Ok(Done::Written)
    }
}

/// Change a text and leave the mark at its start, which some editors put there, where it is.
fn beside_its_mark(
    text: &str,
    change: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Option<String>, String> {
    let bare = rules::without_mark(text);
    let mark = &text[..text.len() - bare.len()];
    Ok(change(bare)?.map(|changed| format!("{mark}{changed}")))
}

/// Why Claude Code does not read a settings file with this text: it takes plain JSON only, and
/// passes over a file with a comment in it as a whole.
fn not_read(text: &str) -> Option<String> {
    let text = rules::without_mark(text);
    let error = serde_json::from_str::<Value>(text).err()?;
    if text.trim().is_empty() {
        return None;
    }
    let what = if parse(text).is_ok() {
        "a comment or a comma too many"
    } else {
        "a mistake"
    };
    let line = error.line();
    Some(format!(
        "Claude Code does not read this file at all, because of {what} at line {line}"
    ))
}

/// A settings file as JSON that may hold comments, with every character of it kept.
fn parse(text: &str) -> Result<CstRootNode, String> {
    let options = ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        allow_loose_object_property_names: false,
        allow_missing_commas: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
        allow_bare_decimal_point_numbers: false,
        allow_non_finite_numbers: false,
        allow_extended_string_escapes: false,
    };
    CstRootNode::parse(text, &options).map_err(|_| "the file is not valid JSON".to_string())
}

/// The command of our hooks. It ends quietly once the program was removed.
fn hook_command(program: &str) -> String {
    format!("[ ! -x {program} ] || {program} {HOOK}")
}

fn is_our_hook(command: &str) -> bool {
    command.contains(PROGRAM) && command.trim_end().ends_with(HOOK)
}

fn permission(program: &str) -> String {
    format!("Bash({program} check *)")
}

fn is_our_permission(rule: &str) -> bool {
    rule.starts_with("Bash(") && rule.contains(PROGRAM) && rule.ends_with(" check *)")
}

fn string_of(node: &CstNode) -> Option<String> {
    node.as_string_lit()?.decoded_value().ok()
}

fn state_of(text: &str) -> State {
    if let Some(reason) = not_read(text) {
        return State::Unreadable(reason);
    }
    let root = match parse(rules::without_mark(text)) {
        Ok(root) => root,
        Err(reason) => return State::Unreadable(reason),
    };
    let settings = root.to_serde_value().unwrap_or_default();
    let hook = settings
        .pointer("/hooks/PreToolUse")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|group| group["hooks"].as_array())
        .flatten()
        .filter_map(|hook| hook["command"].as_str())
        .find(|command| is_our_hook(command));
    match hook.and_then(program_in) {
        Some(program) => State::On(program),
        None => State::Off,
    }
}

/// The path of the program in our hook's command.
fn program_in(command: &str) -> Option<PathBuf> {
    let word = command
        .split_once("|| ")?
        .1
        .trim_end()
        .strip_suffix(HOOK)?
        .trim_end();
    let path = match word
        .strip_prefix('\'')
        .and_then(|word| word.strip_suffix('\''))
    {
        Some(quoted) => quoted.replace("'\\''", "'"),
        None => word.to_string(),
    };
    Some(PathBuf::from(path))
}

/// `text` with our entries for `program` (a word of the shell). `None` when they are there.
fn with_routing(text: Option<&str>, program: &str) -> Result<Option<String>, String> {
    let before = text.unwrap_or("");
    let root = parse(before)?;
    let not = |what: &str| format!("{what} in the file is not what Claude Code expects");
    let settings = root
        .object_value_or_create()
        .ok_or_else(|| not("the text"))?;
    let command = hook_command(program);
    let hooks = settings
        .object_value_or_create("hooks")
        .ok_or_else(|| not("hooks"))?;
    for (event, nobody_waits, limit) in HOOKS {
        let groups = hooks
            .array_value_or_create(event)
            .ok_or_else(|| not(event))?;
        let ours = our_hooks(&groups);
        if let Some(first) = ours.first() {
            let same = first
                .get("command")
                .and_then(|entry| entry.value())
                .and_then(|value| string_of(&value))
                .is_some_and(|there| there == command);
            if !same {
                if let Some(entry) = first.get("command") {
                    entry.set_value(CstInputValue::from(command.as_str()));
                }
            }
            continue;
        }
        let mut hook = vec![
            ("type".to_string(), CstInputValue::from("command")),
            ("command".to_string(), CstInputValue::from(command.as_str())),
            ("timeout".to_string(), CstInputValue::from(limit)),
        ];
        if nobody_waits {
            hook.push(("async".to_string(), CstInputValue::from(true)));
        }
        groups.append(CstInputValue::Object(vec![
            ("matcher".to_string(), CstInputValue::from("Bash")),
            (
                "hooks".to_string(),
                CstInputValue::Array(vec![CstInputValue::Object(hook)]),
            ),
        ]));
    }
    let allowed = settings
        .object_value_or_create("permissions")
        .and_then(|permissions| permissions.array_value_or_create("allow"))
        .ok_or_else(|| not("permissions"))?;
    let rule = permission(program);
    let ours: Vec<CstNode> = our_permissions(&allowed);
    match ours.first().and_then(CstNode::as_string_lit) {
        Some(entry) if entry.decoded_value().is_ok_and(|there| there == rule) => {}
        Some(entry) => {
            entry.replace_with(CstInputValue::from(rule.as_str()));
        }
        None => {
            allowed.append(CstInputValue::from(rule.as_str()));
        }
    }
    finished(before, &root)
}

/// `text` without our entries. `None` when there are none.
fn without_routing(text: &str) -> Result<Option<String>, String> {
    let root = parse(text)?;
    let Some(settings) = root.object_value() else {
        return Ok(None);
    };
    if let Some(hooks) = settings.object_value("hooks") {
        for (event, _, _) in HOOKS {
            let Some(groups) = hooks.array_value(event) else {
                continue;
            };
            let ours = our_hooks(&groups);
            if ours.is_empty() {
                continue;
            }
            for group in groups.elements() {
                let hooks = || group.as_object()?.array_value("hooks");
                let count = hooks().map_or(0, |hooks| hooks.elements().len());
                for hook in hooks().into_iter().flat_map(|hooks| our_among(&hooks)) {
                    hook.remove();
                }
                // One that is empty now, and was not before.
                if count > 0 && hooks().is_some_and(|hooks| hooks.elements().is_empty()) {
                    group.remove();
                }
            }
            if groups.elements().is_empty() {
                remove_entry(&hooks, event);
            }
        }
        if hooks.properties().is_empty() {
            remove_entry(&settings, "hooks");
        }
    }
    if let Some(permissions) = settings.object_value("permissions") {
        if let Some(allowed) = permissions.array_value("allow") {
            let ours = our_permissions(&allowed);
            if !ours.is_empty() {
                for rule in ours {
                    rule.remove();
                }
                if allowed.elements().is_empty() {
                    remove_entry(&permissions, "allow");
                }
                if permissions.properties().is_empty() {
                    remove_entry(&settings, "permissions");
                }
            }
        }
    }
    finished(text, &root)
}

fn remove_entry(object: &CstObject, name: &str) {
    if let Some(entry) = object.get(name) {
        entry.remove();
    }
}

/// Our hooks among the groups of an event.
fn our_hooks(groups: &CstArray) -> Vec<CstObject> {
    groups
        .elements()
        .iter()
        .filter_map(CstNode::as_object)
        .filter_map(|group| group.array_value("hooks"))
        .flat_map(|hooks| our_among(&hooks))
        .collect()
}

/// Our hooks among those of a group.
fn our_among(hooks: &CstArray) -> Vec<CstObject> {
    hooks
        .elements()
        .iter()
        .filter_map(CstNode::as_object)
        .filter(|hook| {
            hook.get("command")
                .and_then(|entry| entry.value())
                .and_then(|value| string_of(&value))
                .is_some_and(|command| is_our_hook(&command))
        })
        .collect()
}

fn our_permissions(allowed: &CstArray) -> Vec<CstNode> {
    allowed
        .elements()
        .into_iter()
        .filter(|rule| string_of(rule).is_some_and(|rule| is_our_permission(&rule)))
        .collect()
}

/// The changed text, once it is certain that nothing but our entries is different in it.
fn finished(before: &str, root: &CstRootNode) -> Result<Option<String>, String> {
    let mut after = root.to_string();
    if after == before {
        return Ok(None);
    }
    if before.trim().is_empty() && !after.ends_with('\n') {
        after.push('\n');
    }
    let others = |text: &str| -> Result<Value, String> {
        let mut settings = parse(text)?.to_serde_value().unwrap_or_else(|| json!({}));
        leave_ours_out(&mut settings);
        Ok(settings)
    };
    if others(before)? != others(&after)? {
        return Err("changing the file would have changed something else in it".to_string());
    }
    Ok(Some(after))
}

/// Take our entries out of `settings`, and what is empty without them.
fn leave_ours_out(settings: &mut Value) {
    if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) {
        for groups in hooks.values_mut().filter_map(Value::as_array_mut) {
            groups.retain_mut(|group| {
                let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                    return true;
                };
                let count = hooks.len();
                hooks.retain(|hook| !hook["command"].as_str().is_some_and(is_our_hook));
                count == hooks.len() || !hooks.is_empty()
            });
        }
        hooks.retain(|_, groups| groups.as_array().is_none_or(|all| !all.is_empty()));
    }
    if let Some(allowed) = settings
        .pointer_mut("/permissions/allow")
        .and_then(Value::as_array_mut)
    {
        allowed.retain(|rule| !rule.as_str().is_some_and(is_our_permission));
    }
    for (inner, outer) in [("allow", "permissions"), ("", "hooks"), ("", "permissions")] {
        let is_empty = |value: &Value| {
            value.as_array().is_some_and(Vec::is_empty)
                || value.as_object().is_some_and(serde_json::Map::is_empty)
        };
        let Some(object) = settings.as_object_mut() else {
            return;
        };
        if inner.is_empty() {
            if object.get(outer).is_some_and(is_empty) {
                object.remove(outer);
            }
        } else if let Some(entry) = object.get_mut(outer).and_then(Value::as_object_mut) {
            if entry.get(inner).is_some_and(is_empty) {
                entry.remove(inner);
            }
        }
    }
}

/// Whether Claude Code hands its checks over here, through this program or the ContextStream
/// MCP. `None` when that is nothing to speak of: there is no Claude Code on this machine, its
/// settings cannot be read, or it cannot be turned on.
pub fn sends_checks() -> Option<bool> {
    let file = SettingsFile::of_user()?;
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
    SettingsFile::of_user()
        .is_some_and(|file| matches!(file.state(), State::On(program) if program.is_file()))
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
