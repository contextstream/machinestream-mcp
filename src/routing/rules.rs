//! The person's own rules in Claude Code.
//!
//! Claude Code holds its deny and ask rules against the command it is about to run. When a
//! hook changes that command, `Bash(npm test *)` no longer speaks of it, and what the person
//! refused would run after all. So the rules are read here too, and a line one of them may
//! mean stays as it was typed: then Claude Code applies the rule itself.
//!
//! The comparison is wider than Claude Code's on purpose. It can only keep a line as typed.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::PROGRAM;
use crate::own_programs;

/// What the settings files say that a handed-over command must respect.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Rules {
    /// Each deny or ask rule for a shell command, cut at its `*`.
    patterns: Vec<Pattern>,
    /// Those for a tool of an MCP server (`mcp__server__tool`).
    tools: Vec<String>,
    /// Commands run in a sandbox, which keeps them off the network.
    sandboxed: bool,
    /// The commands that run outside it.
    outside: Vec<String>,
    /// A file that is there and could not be read as settings.
    pub unreadable: Option<PathBuf>,
    /// A hook that changes shell commands as well.
    pub another_changes: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Pattern {
    pieces: Vec<String>,
    /// The rule starts with `*`: its first piece may stand anywhere.
    floating: bool,
}

impl Rules {
    /// Read `files`, in any order; one that is not there says nothing.
    pub fn read(files: &[PathBuf]) -> Self {
        let mut rules = Self::default();
        for file in files {
            rules.add_file(file);
        }
        rules
    }

    pub fn add_file(&mut self, file: &Path) {
        let settings = match std::fs::read_to_string(file) {
            Ok(text) if text.trim().is_empty() => return,
            Ok(text) => serde_json::from_str::<Value>(without_mark(&text)).ok(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => None,
        };
        match settings {
            Some(settings) => self.add(&settings),
            None => self.unreadable = Some(file.to_path_buf()),
        }
    }

    /// Add one deny or ask rule.
    pub fn add_rule(&mut self, rule: &str) {
        self.patterns.extend(Pattern::of(rule));
        if rule.trim().starts_with("mcp__") {
            self.tools.push(rule.trim().to_string());
        }
    }

    pub fn add(&mut self, settings: &Value) {
        let strings = |pointer: &str| {
            settings
                .pointer(pointer)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
        };
        for rule in strings("/permissions/deny").chain(strings("/permissions/ask")) {
            self.add_rule(rule);
        }
        self.sandboxed |= settings
            .pointer("/sandbox/enabled")
            .and_then(Value::as_bool)
            == Some(true);
        self.outside
            .extend(strings("/sandbox/excludedCommands").map(str::to_string));
        let mut others = hooks_before_commands(settings);
        if let Some(hook) = others.find(|command| changes_commands(command)) {
            self.another_changes = Some(hook.to_string());
        }
    }

    /// Whether a deny or ask rule may mean something on `line`.
    pub fn may_mean(&self, line: &str) -> bool {
        let line = one_blank(line);
        self.patterns.iter().any(|pattern| pattern.is_in(&line))
    }

    /// Whether a check can go at all, handed over by `program` (a word of the shell).
    pub fn let_checks_go(&self, program: &str) -> bool {
        self.unreadable.is_none()
            && !self.keeps_inside(super::PROGRAM)
            && !self.may_mean(&format!("{program} check 'npm test'"))
    }

    /// Whether an agent can call `tool` of this server, by whatever name with this program's in
    /// it the server goes.
    pub fn let_tool_go(&self, tool: &str) -> bool {
        let means_it = |rule: &String| {
            let mut parts = rule["mcp__".len()..].splitn(2, "__");
            let server = parts.next().unwrap_or("");
            let named = parts.next();
            (server == "*" || server.contains("machinestream"))
                && named.is_none_or(|one| one == "*" || one == tool)
        };
        self.unreadable.is_none() && !self.tools.iter().any(means_it)
    }

    /// This one command runs outside the sandbox.
    pub fn sandbox_is_off(&mut self) {
        self.sandboxed = false;
    }

    /// Whether commands are kept off the network, and `program` with them.
    pub fn keeps_inside(&self, program: &str) -> bool {
        self.sandboxed && !self.outside.iter().any(|command| command.contains(program))
    }
}

impl Pattern {
    /// The pattern of `Bash(<pattern>)`. `None` for a rule about something else, and for one
    /// that means every command: it means the changed one as well.
    fn of(rule: &str) -> Option<Self> {
        let pattern = rule.trim().strip_prefix("Bash(")?.strip_suffix(')')?.trim();
        // `:*` at the end is another way to write ` *`.
        let pattern = match pattern.strip_suffix(":*") {
            Some(start) => format!("{start} *"),
            None => pattern.to_string(),
        };
        let floating = pattern.starts_with('*');
        let pieces: Vec<String> = pattern
            .split('*')
            .map(|piece| one_blank(piece).trim_end().to_string())
            .filter(|piece| !piece.is_empty())
            .collect();
        (!pieces.is_empty()).then_some(Self { pieces, floating })
    }

    /// Whether the pieces stand in `line` one after another, the first at the start of a word.
    fn is_in(&self, line: &str) -> bool {
        let first = &self.pieces[0];
        let starts_a_word = |at: usize| {
            self.floating
                || line[..at]
                    .chars()
                    .next_back()
                    .is_none_or(|before| before.is_whitespace() || ";|&(){}'\"`!".contains(before))
        };
        line.match_indices(first.as_str())
            .filter(|(at, _)| starts_a_word(*at))
            .any(|(at, _)| {
                let mut rest = &line[at + first.len()..];
                self.pieces[1..].iter().all(|piece| {
                    // The blank in front of a piece may be the one that ended the last.
                    let piece = piece.trim_start();
                    match rest.find(piece) {
                        Some(found) => {
                            rest = &rest[found + piece.len()..];
                            true
                        }
                        None => false,
                    }
                })
            })
    }
}

/// The commands of the hooks that are called before a shell command, ours and the
/// ContextStream MCP's left out.
pub fn hooks_before_commands(settings: &Value) -> impl Iterator<Item = &str> {
    let groups = settings.pointer("/hooks/PreToolUse");
    let for_commands = |group: &&Value| {
        let matcher = group["matcher"].as_str().unwrap_or("");
        matches!(matcher, "" | "*" | ".*") || matcher.contains("Bash")
    };
    groups
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(for_commands)
        .filter_map(|group| group["hooks"].as_array())
        .flatten()
        .filter_map(|hook| hook["command"].as_str())
        .filter(|command| !command.contains(PROGRAM) && !command.contains("contextstream-mcp"))
}

/// Whether a hook changes the commands it is asked about, as far as that can be read from it
/// or from the script it runs: a change is answered as `updatedInput`.
pub fn changes_commands(command: &str) -> bool {
    const SIGN: &str = "updatedInput";
    // Also a program that is made of a script and all it needs.
    const MOST_BYTES: u64 = 64 * 1024 * 1024;
    let home = dirs::home_dir().unwrap_or_default();
    let project = std::env::var("CLAUDE_PROJECT_DIR").unwrap_or_default();
    // One that is called by its name alone is where the shell finds it.
    let on_the_path = |name: &str| {
        let path = std::env::var_os("PATH")?;
        std::env::split_paths(&path)
            .map(|folder| folder.join(name))
            .find(|place| place.is_file())
    };
    let is_a_changer = |(at, word): (usize, &str)| {
        let word = word.replace(['"', '\''], "");
        let word = ["$CLAUDE_PROJECT_DIR", "${CLAUDE_PROJECT_DIR}"]
            .iter()
            .fold(word, |word, name| word.replace(name, &project));
        let path = match word.strip_prefix("~/").or(word.strip_prefix("$HOME/")) {
            Some(rest) => home.join(rest),
            None if at == 0 && !word.contains('/') => on_the_path(&word).unwrap_or_default(),
            None => PathBuf::from(word),
        };
        let small =
            std::fs::metadata(&path).is_ok_and(|file| file.is_file() && file.len() <= MOST_BYTES);
        let holds = |bytes: Vec<u8>| {
            bytes
                .windows(SIGN.len())
                .any(|part| part == SIGN.as_bytes())
        };
        small && std::fs::read(&path).is_ok_and(holds)
    };
    command.contains(SIGN) || command.split_whitespace().enumerate().any(is_a_changer)
}

/// The text of a file without the mark some editors put at its start.
pub fn without_mark(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// `text` with every run of blanks, and every line that goes on after a `\`, made one blank.
fn one_blank(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let joined = text.replace("\\\r\n", " ").replace("\\\n", " ");
    for c in joined.chars() {
        if c.is_whitespace() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The folders whose settings hold for a session in `project`: itself, those above it up to
/// the top of its checkout, and in a linked worktree the main one.
fn folders_with_settings(project: &Path) -> Vec<PathBuf> {
    let Some(top) = own_programs::checkout_of(project) else {
        return vec![project.to_path_buf()];
    };
    let mut folders: Vec<PathBuf> = project
        .ancestors()
        .take_while(|folder| folder.starts_with(top))
        .map(Path::to_path_buf)
        .collect();
    folders.extend(own_programs::main_checkout(top));
    folders
}

/// The settings files Claude Code reads for a session in `project`, as far as they are files.
pub fn settings_files(config: &Path, project: &Path) -> Vec<PathBuf> {
    let system = if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/ClaudeCode")
    } else if cfg!(windows) {
        PathBuf::from("C:\\Program Files\\ClaudeCode")
    } else {
        PathBuf::from("/etc/claude-code")
    };
    let mut files = vec![
        config.join("settings.json"),
        config.join("remote-settings.json"),
        system.join("managed-settings.json"),
    ];
    for folder in folders_with_settings(project) {
        for name in ["settings.json", "settings.local.json"] {
            files.push(folder.join(".claude").join(name));
        }
    }
    if let Ok(entries) = std::fs::read_dir(system.join("managed-settings.d")) {
        files.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        }));
    }
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules(settings: Value) -> Rules {
        let mut rules = Rules::default();
        rules.add(&settings);
        rules
    }

    #[test]
    fn a_line_a_deny_or_ask_rule_means_is_known() {
        for (rule, line) in [
            ("Bash(npm test)", "npm test"),
            ("Bash(npm test *)", "npm test"),
            ("Bash(npm test:*)", "npm test -- --watch"),
            ("Bash(npm run *)", "cd web && npm run build 2>&1 | tail -5"),
            ("Bash(npm run build:*)", "CI=1 timeout 60 npm run build"),
            ("Bash(npm  run build)", "npm run  \\\n  build"),
            ("Bash(* --force)", "npm run deploy --force"),
            ("Bash(npm * build)", "npm --prefix web run build"),
            ("Bash(cargo*)", "cargo test"),
            ("Bash(rm -rf *)", "rm -rf dist && npm test"),
            ("Bash(npm test *)", "(npm test)"),
        ] {
            for list in ["deny", "ask"] {
                let rules = rules(json!({"permissions": {list: [rule]}}));
                assert!(rules.may_mean(line), "{rule} means {line}");
            }
        }
    }

    #[test]
    fn a_rule_against_the_tool_or_the_command_is_a_no() {
        let program = "/home/me/.local/bin/machinestream-mcp";
        // The settings, whether the tool may be called, and whether a typed check may go.
        for (settings, tool, typed) in [
            (json!({}), true, true),
            (
                json!({"permissions": {"deny": ["mcp__machinestream"]}}),
                false,
                true,
            ),
            (
                json!({"permissions": {"deny": ["mcp__machinestream__*"]}}),
                false,
                true,
            ),
            (
                json!({"permissions": {"ask": ["mcp__machinestream__check"]}}),
                false,
                true,
            ),
            (
                json!({"permissions": {"deny": ["mcp__machinestream__setup", "mcp__other__check"]}}),
                true,
                true,
            ),
            (
                json!({"permissions": {"deny": ["Bash(*machinestream-mcp *)"]}}),
                true,
                false,
            ),
            (json!({"sandbox": {"enabled": true}}), true, false),
        ] {
            let rules = rules(settings.clone());
            assert_eq!(rules.let_tool_go("check"), tool, "{settings}");
            assert_eq!(rules.let_checks_go(program), typed, "{settings}");
        }
        let unreadable = Rules {
            unreadable: Some(PathBuf::from("settings.json")),
            ..Rules::default()
        };
        assert!(!unreadable.let_tool_go("check"));
        assert!(!unreadable.let_checks_go(program));
    }

    #[test]
    fn a_rule_about_something_else_keeps_nothing_back() {
        for (rule, line) in [
            ("Bash(npm test *)", "npm run lint"),
            ("Bash(test *)", "npm run test"),
            ("Bash(est *)", "npm test"),
            ("Bash(git push *)", "npm test"),
            // These mean the changed command as much as the typed one.
            ("Bash", "npm test"),
            ("Bash(*)", "npm test"),
            ("Read(./.env)", "npm test"),
            ("mcp__github__*", "npm test"),
            ("Bash(run_in_background:true)", "npm test"),
        ] {
            let rules = rules(json!({"permissions": {"deny": [rule]}}));
            let expected = rule == "Bash(test *)";
            assert_eq!(rules.may_mean(line), expected, "{rule} and {line}");
        }
        // An allow rule holds nothing back.
        let allowed = rules(json!({"permissions": {"allow": ["Bash(npm test *)"]}}));
        assert!(!allowed.may_mean("npm test"));
    }

    #[test]
    fn a_sandbox_keeps_checks_here_unless_the_program_runs_outside_it() {
        let program = "machinestream-mcp";
        assert!(!rules(json!({})).keeps_inside(program));
        assert!(!rules(json!({"sandbox": {"enabled": false}})).keeps_inside(program));
        assert!(rules(json!({"sandbox": {"enabled": true}})).keeps_inside(program));
        let outside = json!({"sandbox": {"enabled": true, "excludedCommands": ["/opt/bin/machinestream-mcp check *"]}});
        assert!(!rules(outside).keeps_inside(program));
    }

    #[test]
    fn a_hook_that_changes_commands_too_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path.display().to_string()
        };
        let changes = script("safe-rm.sh", "echo '{\"updatedInput\": {}}'\n");
        let refuses = script("guard.sh", "exit 2\n");
        let another = |matcher: Option<&str>, command: &str| {
            let mut group = json!({"hooks": [{"type": "command", "command": command}]});
            if let Some(matcher) = matcher {
                group["matcher"] = json!(matcher);
            }
            rules(json!({"hooks": {"PreToolUse": [group]}})).another_changes
        };
        assert_eq!(another(Some("Bash"), &changes), Some(changes.clone()));
        let quoted = format!("bash \"{changes}\" --fast");
        assert_eq!(another(None, &quoted), Some(quoted.clone()));
        assert!(another(Some("Edit|Bash"), "jq '{updatedInput: .}'").is_some());
        assert_eq!(another(Some("Edit"), &changes), None);
        assert_eq!(another(Some("Bash"), &refuses), None);
        for ours in ["machinestream-mcp", "contextstream-mcp"] {
            let command = format!("/opt/{ours} hook updatedInput");
            assert_eq!(another(Some("Bash"), &command), None);
        }
    }

    #[test]
    fn the_settings_of_the_whole_checkout_hold_in_every_part_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().canonicalize().unwrap();
        let git = |folder: &Path, args: &[&str]| {
            let done = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(folder)
                .output()
                .unwrap();
            assert!(done.status.success(), "{args:?}: {done:?}");
        };
        let main = top.join("main");
        let inside = main.join("web/src");
        std::fs::create_dir_all(&inside).unwrap();
        git(&main, &["init", "-q"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&main, &["worktree", "add", "-q", "../linked"]);
        let names = |project: &Path| -> Vec<PathBuf> {
            settings_files(&top.join("config"), project)
                .into_iter()
                .filter(|file| file.ends_with(".claude/settings.local.json"))
                .map(|file| file.strip_prefix(&top).unwrap().to_path_buf())
                .collect()
        };
        let of = |folder: &str| Path::new(folder).join(".claude/settings.local.json");
        assert_eq!(
            names(&inside),
            [of("main/web/src"), of("main/web"), of("main")]
        );
        assert_eq!(names(&top.join("linked")), [of("linked"), of("main")]);
    }

    #[test]
    fn files_are_read_together_and_a_broken_one_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let user = file(
            "user.json",
            r#"{"permissions": {"deny": ["Bash(npm test *)"]}}"#,
        );
        let project = file(
            "project.json",
            r#"{"permissions": {"ask": ["Bash(cargo *)"]}}"#,
        );
        let empty = file("empty.json", "");
        let missing = dir.path().join("missing.json");
        let rules = Rules::read(&[user.clone(), project, empty, missing]);
        assert!(rules.may_mean("npm test") && rules.may_mean("cargo test"));
        assert_eq!(rules.unreadable, None);
        let marked = file(
            "marked.json",
            "\u{feff}{\"permissions\": {\"deny\": [\"Bash(ls *)\"]}}",
        );
        assert!(Rules::read(&[marked]).may_mean("ls -la"));
        let broken = file("broken.json", "{ not json");
        let rules = Rules::read(&[user, broken.clone()]);
        assert_eq!(rules.unreadable, Some(broken));
    }
}
