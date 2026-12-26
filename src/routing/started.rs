//! The rules a Claude Code session was started with.
//!
//! `claude --disallowedTools "Bash(npm *)"` and `claude --settings <file or JSON>` hold for one
//! session and stand in none of the settings files. A hook is started by that session, so they
//! are read where it stands: on the command line of the process above this one. Where that
//! cannot be read nothing is known of them.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::rules::Rules;
use super::PROGRAM;

/// How far up the session is looked for. A hook has a shell between itself and the session,
/// and a command that it runs has one or two.
const MOST: usize = 8;

/// What is known of a process.
struct Process {
    above: u32,
    words: Words,
    /// The folder it is in, which is where its relative paths start.
    folder: Option<PathBuf>,
}

/// What a process was started with. Each system tells it in one of the two ways.
#[allow(dead_code)]
enum Words {
    /// Word by word.
    Apart(Vec<String>),
    /// As one text, in which a blank may be a part of a word.
    Joined(String),
}

/// Whether `process` is one of those above this one: whoever started it, and who started that.
pub fn is_above(process: u32) -> bool {
    static ABOVE: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    let above = ABOVE.get_or_init(|| {
        let next = |process: &u32| look(*process).map(|found| found.above);
        let all = std::iter::successors(Some(std::process::id()), next);
        all.skip(1)
            .take(MOST)
            .take_while(|process| *process > 1)
            .collect()
    });
    above.contains(&process)
}

/// Add what the session above this process was started with.
pub fn add_to(rules: &mut Rules) {
    let mut process = std::process::id();
    for _ in 0..MOST {
        let Some(found) = look(process) else {
            return;
        };
        if is_a_session(&found.words) {
            let project = std::env::var_os("CLAUDE_PROJECT_DIR").map(PathBuf::from);
            let folders: Vec<PathBuf> = found.folder.into_iter().chain(project).collect();
            return add_given(rules, &found.words, &folders);
        }
        if found.above <= 1 {
            return;
        }
        process = found.above;
    }
}

#[cfg(target_os = "linux")]
fn look(process: u32) -> Option<Process> {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // The second field is its name in brackets, which may hold anything.
    let above = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
    let words = std::fs::read(format!("/proc/{process}/cmdline")).ok()?;
    let words = words.strip_suffix(b"\0").unwrap_or(&words);
    let apart = words.split(|byte| *byte == 0);
    Some(Process {
        above: above.parse().ok()?,
        words: Words::Apart(
            apart
                .map(|word| String::from_utf8_lossy(word).into_owned())
                .collect(),
        ),
        folder: std::fs::read_link(format!("/proc/{process}/cwd")).ok(),
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn look(process: u32) -> Option<Process> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-ww", "-o", "ppid=,command=", "-p", &process.to_string()])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let (above, line) = text.trim().split_once(char::is_whitespace)?;
    Some(Process {
        above: above.parse().ok()?,
        words: Words::Joined(line.trim_start().to_string()),
        folder: None,
    })
}

#[cfg(not(unix))]
fn look(_process: u32) -> Option<Process> {
    None
}

/// Whether a process is Claude Code, and not the shell that runs its hook, which has our own
/// words in it.
fn is_a_session(words: &Words) -> bool {
    let (program, line) = match words {
        Words::Apart(words) => (words.first().map_or("", String::as_str), words.join(" ")),
        Words::Joined(line) => (line.split_whitespace().next().unwrap_or(""), line.clone()),
    };
    let name = program.rsplit('/').next().unwrap_or(program);
    let name = name.trim_start_matches('-');
    let other = matches!(
        name,
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish" | "env"
    );
    !other && !name.starts_with(PROGRAM) && line.to_ascii_lowercase().contains("claude")
}

/// Add the rules and the settings among `words`. Relative paths start in one of `folders`.
fn add_given(rules: &mut Rules, words: &Words, folders: &[PathBuf]) {
    match words {
        Words::Apart(words) => {
            let mut words = words.iter().map(String::as_str).peekable();
            while let Some(word) = words.next() {
                let (option, value) = match word.split_once('=') {
                    Some((option, value)) => (option, Some(value)),
                    None => (word, None),
                };
                match option {
                    "--disallowedTools" | "--disallowed-tools" => {
                        let mut lists: Vec<&str> = value.into_iter().collect();
                        while let Some(more) = words.next_if(|word| !word.starts_with('-')) {
                            lists.push(more);
                        }
                        let given = lists.into_iter().flat_map(listed);
                        given.for_each(|rule| rules.add_rule(rule));
                    }
                    "--settings" => {
                        if let Some(value) = value.or_else(|| words.next()) {
                            add_settings(rules, value, &[value], folders);
                        }
                    }
                    _ => {}
                }
            }
        }
        Words::Joined(line) => {
            for option in ["--disallowedTools", "--disallowed-tools"] {
                let given = values_of(line, option).flat_map(listed);
                given.for_each(|rule| rules.add_rule(rule));
            }
            for value in values_of(line, "--settings") {
                // Where a path ends is not known, so the longest one that is a file is it.
                let ends = value.match_indices(' ').map(|(at, _)| at);
                let mut paths: Vec<&str> = ends.map(|end| &value[..end]).collect();
                paths.push(value);
                paths.reverse();
                add_settings(rules, value, &paths, folders);
            }
        }
    }
}

/// Add the settings that a session was given: JSON, or a file at the first of `paths` that is
/// one. What cannot be read may hold rules, and is told so.
fn add_settings(rules: &mut Rules, value: &str, paths: &[&str], folders: &[PathBuf]) {
    if value.trim_start().starts_with('{') {
        let mut read = serde_json::Deserializer::from_str(value).into_iter::<Value>();
        match read.next() {
            Some(Ok(settings)) => rules.add(&settings),
            _ => rules.unreadable = Some(PathBuf::from("--settings")),
        }
        return;
    }
    let here = |path: &&str| {
        let path = Path::new(*path);
        let mut places = folders.iter().map(|folder| folder.join(path));
        if path.is_absolute() {
            Some(path.to_path_buf()).filter(|path| path.is_file())
        } else {
            places.find(|path| path.is_file())
        }
    };
    match paths.iter().find_map(here) {
        Some(file) => rules.add_file(&file),
        None => rules.unreadable = paths.last().map(PathBuf::from),
    }
}

/// What stands after each `option` of `line`, up to the end.
fn values_of<'a>(line: &'a str, option: &'a str) -> impl Iterator<Item = &'a str> {
    line.match_indices(option).filter_map(move |(at, _)| {
        let starts = at == 0 || line[..at].ends_with(' ');
        let rest = &line[at + option.len()..];
        (starts && rest.starts_with([' ', '='])).then(|| rest[1..].trim_start())
    })
}

/// The rules of a list, up to the next option. They stand apart by commas or blanks, and may
/// have both inside their brackets.
fn listed(text: &str) -> Vec<&str> {
    let mut rules = Vec::new();
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches([' ', ',']);
        if rest.is_empty() || rest.starts_with('-') {
            return rules;
        }
        let mut depth = 0usize;
        let end = rest.find(|c: char| {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ => {}
            }
            depth == 0 && matches!(c, ' ' | ',')
        });
        let (rule, more) = rest.split_at(end.unwrap_or(rest.len()));
        rules.push(rule);
        rest = more;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a session knows of rules that was started with these words, told apart or not.
    fn given(words: &[&str], folder: &Path) -> [Rules; 2] {
        let apart = Words::Apart(words.iter().map(|word| word.to_string()).collect());
        [apart, Words::Joined(words.join(" "))].map(|words| {
            let mut rules = Rules::default();
            add_given(&mut rules, &words, &[folder.to_path_buf()]);
            rules
        })
    }

    #[test]
    fn the_rules_of_a_command_line_are_read() {
        let refuses = |words: &[&str], command: &str| {
            let [apart, joined] = given(words, Path::new("/nowhere"));
            assert_eq!(
                apart.may_mean(command),
                joined.may_mean(command),
                "{words:?}"
            );
            assert_eq!(apart.unreadable, None);
            apart.may_mean(command)
        };
        let words = &[
            "claude",
            "-p",
            "fix it",
            "--disallowedTools",
            "Bash(npm test *),Edit",
            "Bash(npx -y *)",
            "--model",
            "x",
        ];
        assert!(refuses(words, "npm test"));
        assert!(refuses(words, "npx -y vitest"));
        assert!(!refuses(words, "npm run lint"));
        assert!(refuses(
            &["claude", "--disallowed-tools=Bash(cargo:*)"],
            "cargo test"
        ));
        let allowed = &["claude", "--allowedTools", "Bash(npm test *)"];
        assert!(!refuses(allowed, "npm test"));
        let settings = r#"{"permissions": {"deny": ["Bash(npm test *)"]}}"#;
        let words = &["claude", "--settings", settings, "-p", "hi"];
        assert!(refuses(words, "npm test -- a"));
    }

    #[test]
    fn a_settings_file_is_found_where_the_session_is() {
        let dir = tempfile::tempdir().unwrap();
        let text = r#"{"permissions": {"ask": ["Bash(npm test *)"]}}"#;
        std::fs::write(dir.path().join("my rules.json"), text).unwrap();
        let whole = dir.path().join("my rules.json").display().to_string();
        for path in ["my rules.json", whole.as_str()] {
            for more in [&["-d"][..], &["--verbose"], &["-p", "go on"], &[]] {
                let words = [&["claude", "--settings", path], more].concat();
                for rules in given(&words, dir.path()) {
                    assert!(rules.may_mean("npm test"), "{words:?}");
                    assert_eq!(rules.unreadable, None);
                }
            }
        }
        // One that is not found, or not understood, may hold a rule.
        for value in ["missing.json", "{ broken"] {
            for rules in given(&["claude", "--settings", value, "-p", "hi"], dir.path()) {
                assert!(rules.unreadable.is_some(), "{value}");
            }
        }
    }

    #[test]
    fn a_session_is_told_from_what_it_starts() {
        let is_one = |line: &str| {
            let apart = Words::Apart(line.split(' ').map(str::to_string).collect());
            let joined = is_a_session(&Words::Joined(line.to_string()));
            assert_eq!(is_a_session(&apart), joined);
            joined
        };
        for line in [
            "claude",
            "/home/me/.local/bin/claude --resume",
            "node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js -p hi",
        ] {
            assert!(is_one(line), "{line}");
        }
        for line in [
            "",
            "/bin/sh -c [ ! -x /x/machinestream-mcp ] || /x/machinestream-mcp hook claude-code",
            "-zsh",
            "/x/machinestream-mcp hook claude-code",
            "node server.js",
        ] {
            assert!(!is_one(line), "{line}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_process_above_is_found() {
        let this = look(std::process::id()).unwrap();
        assert!(this.above > 1, "a test has a parent");
        let line = match &this.words {
            Words::Apart(words) => words.join(" "),
            Words::Joined(line) => line.clone(),
        };
        assert!(line.contains("machinestream"), "{line}");
        assert!(look(this.above).is_some());
    }
}
