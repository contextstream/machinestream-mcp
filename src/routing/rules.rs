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

/// What the settings files say that a handed-over command must respect.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Rules {
    /// Each deny or ask rule for a shell command, cut at its `*`.
    patterns: Vec<Pattern>,
    /// Commands run in a sandbox, which keeps them off the network.
    sandboxed: bool,
    /// The commands that run outside it.
    outside: Vec<String>,
    /// A file that is there and could not be read as settings.
    pub unreadable: Option<PathBuf>,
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
            let text = match std::fs::read_to_string(file) {
                Ok(text) if text.trim().is_empty() => continue,
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    rules.unreadable = Some(file.clone());
                    continue;
                }
            };
            match serde_json::from_str::<Value>(&text) {
                Ok(settings) => rules.add(&settings),
                Err(_) => rules.unreadable = Some(file.clone()),
            }
        }
        rules
    }

    fn add(&mut self, settings: &Value) {
        let strings = |pointer: &str| {
            settings
                .pointer(pointer)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
        };
        for rule in strings("/permissions/deny").chain(strings("/permissions/ask")) {
            self.patterns.extend(Pattern::of(rule));
        }
        self.sandboxed |= settings
            .pointer("/sandbox/enabled")
            .and_then(Value::as_bool)
            == Some(true);
        self.outside
            .extend(strings("/sandbox/excludedCommands").map(str::to_string));
    }

    /// Whether a deny or ask rule may mean something on `line`.
    pub fn may_mean(&self, line: &str) -> bool {
        let line = one_blank(line);
        self.patterns.iter().any(|pattern| pattern.is_in(&line))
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
        project.join(".claude").join("settings.json"),
        project.join(".claude").join("settings.local.json"),
        system.join("managed-settings.json"),
    ];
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
        let broken = file("broken.json", "{ not json");
        let rules = Rules::read(&[user, broken.clone()]);
        assert_eq!(rules.unreadable, Some(broken));
    }
}
