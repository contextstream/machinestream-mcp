//! The settings file of a client, and this program's entries in it.
//!
//! The clients keep their hooks in JSON of the same form: under `hooks` a list for every event,
//! in it groups with a `matcher`, and in those the commands. What people wrote there stays as it
//! is, down to its comments and its blanks, and a file that would change in anything but our
//! entries is not written.

use std::io::Write;
use std::path::{Path, PathBuf};

use jsonc_parser::cst::{CstArray, CstInputValue, CstNode, CstObject, CstRootNode};
use jsonc_parser::ParseOptions;
use serde_json::{json, Value};

use super::{rules, PROGRAM};

/// What this program puts into the file of a client.
#[derive(Debug, PartialEq, Eq)]
pub struct Entries {
    /// The client, as people call it.
    pub client: &'static str,
    /// The words after the program that make it answer a hook call.
    pub words: &'static str,
    pub hooks: &'static [Entry],
    /// With them a permission for `check`.
    pub permission: bool,
    /// The client knows a hook by its place in the list, so those behind ours keep theirs when
    /// ours goes: an empty group stays in between.
    pub places_count: bool,
}

/// One hook.
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub event: &'static str,
    pub matcher: &'static str,
    /// Nobody waits for it.
    pub in_background: bool,
    /// Its time limit in seconds.
    pub limit: u32,
    /// What the client shows while it runs.
    pub message: Option<&'static str>,
}

/// The settings file of a client.
#[derive(Debug, Clone)]
pub struct SettingsFile {
    pub path: PathBuf,
    pub entries: &'static Entries,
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
    pub(super) fn text(&self) -> std::io::Result<Option<String>> {
        match std::fs::read_to_string(&self.path) {
            Ok(text) => Ok(Some(text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn state(&self) -> State {
        match self.text() {
            Ok(None) => State::Off,
            Ok(Some(text)) => self.entries.state_of(&text),
            Err(error) => State::Unreadable(error.to_string()),
        }
    }

    /// Where our hook for `event` stands: its group in the list, and its place in that.
    pub fn place_of(&self, event: &str) -> Option<(usize, usize)> {
        let settings = parse(rules::without_mark(&self.text().ok()??)).ok()?;
        let settings = settings.to_serde_value()?;
        let groups = settings["hooks"][event].as_array()?;
        groups.iter().enumerate().find_map(|(group, one)| {
            let hooks = one["hooks"].as_array()?;
            let ours = |hook: &Value| {
                hook["command"]
                    .as_str()
                    .is_some_and(|command| self.entries.is_our_hook(command))
            };
            hooks.iter().position(ours).map(|hook| (group, hook))
        })
    }

    /// Hand checks over from now on, through `program`.
    pub fn turn_on(&self, program: &Path) -> Result<Done, String> {
        let text = self.text().map_err(|error| error.to_string())?;
        // An entry in a file that nobody reads would turn nothing on.
        if let Some(reason) = text.as_deref().and_then(|text| self.entries.not_read(text)) {
            return Err(reason);
        }
        let program = super::shell_word(program);
        self.write(match text {
            Some(text) => {
                beside_its_mark(&text, |text| self.entries.put_into(Some(text), &program))?
            }
            None => self.entries.put_into(None, &program)?,
        })
    }

    /// Stop it, and leave the file as it was without it.
    pub fn turn_off(&self) -> Result<Done, String> {
        match self.text().map_err(|error| error.to_string())? {
            Some(text) => self.write(beside_its_mark(&text, |text| self.entries.take_out(text))?),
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

impl Entries {
    /// Why the client does not read a settings file with this text: it takes plain JSON only, and
    /// passes over a file with a comment in it as a whole.
    fn not_read(&self, text: &str) -> Option<String> {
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
            "{} does not read this file at all, because of {what} at line {line}",
            self.client
        ))
    }

    /// The command of our hooks. It ends quietly once the program was removed.
    fn hook_command(&self, program: &str) -> String {
        let words = self.words;
        format!("[ ! -x {program} ] || {program} {words}")
    }

    fn is_our_hook(&self, command: &str) -> bool {
        command.contains(PROGRAM) && command.trim_end().ends_with(self.words)
    }

    pub fn state_of(&self, text: &str) -> State {
        if let Some(reason) = self.not_read(text) {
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
            .find(|command| self.is_our_hook(command));
        match hook.and_then(|command| self.program_in(command)) {
            Some(program) => State::On(program),
            None => State::Off,
        }
    }

    /// The path of the program in our hook's command.
    fn program_in(&self, command: &str) -> Option<PathBuf> {
        let word = command
            .split_once("|| ")?
            .1
            .trim_end()
            .strip_suffix(self.words)?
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
    pub fn put_into(&self, text: Option<&str>, program: &str) -> Result<Option<String>, String> {
        let before = text.unwrap_or("");
        let root = parse(before)?;
        let not = |what: &str| format!("{what} in the file is not what {} expects", self.client);
        let settings = root
            .object_value_or_create()
            .ok_or_else(|| not("the text"))?;
        let command = self.hook_command(program);
        let hooks = settings
            .object_value_or_create("hooks")
            .ok_or_else(|| not("hooks"))?;
        for entry in self.hooks {
            let event = entry.event;
            let groups = hooks
                .array_value_or_create(event)
                .ok_or_else(|| not(event))?;
            let ours = self.our_hooks(&groups);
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
                ("timeout".to_string(), CstInputValue::from(entry.limit)),
            ];
            if entry.in_background {
                hook.push(("async".to_string(), CstInputValue::from(true)));
            }
            if let Some(message) = entry.message {
                hook.push(("statusMessage".to_string(), CstInputValue::from(message)));
            }
            groups.append(CstInputValue::Object(vec![
                ("matcher".to_string(), CstInputValue::from(entry.matcher)),
                (
                    "hooks".to_string(),
                    CstInputValue::Array(vec![CstInputValue::Object(hook)]),
                ),
            ]));
        }
        if !self.permission {
            return self.finished(before, &root);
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
        self.finished(before, &root)
    }

    /// `text` without our entries. `None` when there are none.
    pub fn take_out(&self, text: &str) -> Result<Option<String>, String> {
        let root = parse(text)?;
        let Some(settings) = root.object_value() else {
            return Ok(None);
        };
        if let Some(hooks) = settings.object_value("hooks") {
            for entry in self.hooks {
                let event = entry.event;
                let Some(groups) = hooks.array_value(event) else {
                    continue;
                };
                let ours = self.our_hooks(&groups);
                if ours.is_empty() {
                    continue;
                }
                let last = groups.elements().len() - 1;
                for (at, group) in groups.elements().into_iter().enumerate() {
                    let hooks = || group.as_object()?.array_value("hooks");
                    let count = hooks().map_or(0, |hooks| hooks.elements().len());
                    for hook in hooks().into_iter().flat_map(|hooks| self.our_among(&hooks)) {
                        hook.remove();
                    }
                    // One that is empty now, and was not before.
                    let is_empty = hooks().is_some_and(|hooks| hooks.elements().is_empty());
                    let holds_a_place = self.places_count && at < last;
                    if count > 0 && is_empty && !holds_a_place {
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
        self.finished(text, &root)
    }

    /// Our hooks among the groups of an event.
    fn our_hooks(&self, groups: &CstArray) -> Vec<CstObject> {
        groups
            .elements()
            .iter()
            .filter_map(CstNode::as_object)
            .filter_map(|group| group.array_value("hooks"))
            .flat_map(|hooks| self.our_among(&hooks))
            .collect()
    }

    /// Our hooks among those of a group.
    fn our_among(&self, hooks: &CstArray) -> Vec<CstObject> {
        hooks
            .elements()
            .iter()
            .filter_map(CstNode::as_object)
            .filter(|hook| {
                hook.get("command")
                    .and_then(|entry| entry.value())
                    .and_then(|value| string_of(&value))
                    .is_some_and(|command| self.is_our_hook(&command))
            })
            .collect()
    }

    /// The changed text, once it is certain that nothing but our entries is different in it.
    fn finished(&self, before: &str, root: &CstRootNode) -> Result<Option<String>, String> {
        let mut after = root.to_string();
        if after == before {
            return Ok(None);
        }
        if before.trim().is_empty() && !after.ends_with('\n') {
            after.push('\n');
        }
        let others = |text: &str| -> Result<Value, String> {
            let mut settings = parse(text)?.to_serde_value().unwrap_or_else(|| json!({}));
            self.leave_ours_out(&mut settings);
            Ok(settings)
        };
        if others(before)? != others(&after)? {
            return Err("changing the file would have changed something else in it".to_string());
        }
        Ok(Some(after))
    }

    /// Take our entries out of `settings`, and what is empty without them.
    fn leave_ours_out(&self, settings: &mut Value) {
        if let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) {
            for groups in hooks.values_mut().filter_map(Value::as_array_mut) {
                groups.retain_mut(|group| {
                    let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                        return true;
                    };
                    let count = hooks.len();
                    hooks.retain(|hook| {
                        !hook["command"]
                            .as_str()
                            .is_some_and(|command| self.is_our_hook(command))
                    });
                    // An empty group that holds a place says nothing.
                    let was_empty = count == 0 && !self.places_count;
                    was_empty || !hooks.is_empty()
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

/// A settings file as JSON that may hold comments, with every character of it kept.
pub(super) fn parse(text: &str) -> Result<CstRootNode, String> {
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

fn permission(program: &str) -> String {
    format!("Bash({program} check *)")
}

fn is_our_permission(rule: &str) -> bool {
    rule.starts_with("Bash(") && rule.contains(PROGRAM) && rule.ends_with(" check *)")
}

fn string_of(node: &CstNode) -> Option<String> {
    node.as_string_lit()?.decoded_value().ok()
}

fn remove_entry(object: &CstObject, name: &str) {
    if let Some(entry) = object.get(name) {
        entry.remove();
    }
}

fn our_permissions(allowed: &CstArray) -> Vec<CstNode> {
    allowed
        .elements()
        .into_iter()
        .filter(|rule| string_of(rule).is_some_and(|rule| is_our_permission(&rule)))
        .collect()
}
