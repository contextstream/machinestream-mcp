//! The rules a Claude Code session was started with.
//!
//! `claude --disallowedTools "Bash(npm *)"` and `claude --settings <file or JSON>` hold for one
//! session and stand in none of the settings files. A hook is started by that session, so they
//! are read where it stands: on the command line of the process above this one. Where that
//! cannot be read nothing is known of them.

use std::path::Path;

use serde_json::Value;

use super::rules::Rules;
use super::PROGRAM;

/// How far up the session is looked for. A hook has a shell between itself and the session,
/// and a command that it runs has one or two.
const MOST: usize = 8;

/// Add what the session above this process was started with.
pub fn add_to(rules: &mut Rules) {
    let mut process = std::process::id();
    for _ in 0..MOST {
        let Some((above, line)) = look(process) else {
            return;
        };
        if is_a_session(&line) {
            return add_given(rules, &line);
        }
        if above <= 1 {
            return;
        }
        process = above;
    }
}

/// The process above `process`, and the command line `process` was started with.
#[cfg(target_os = "linux")]
fn look(process: u32) -> Option<(u32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // The second field is its name in brackets, which may hold anything.
    let above = stat.rsplit_once(')')?.1.split_whitespace().nth(1)?;
    let words = std::fs::read(format!("/proc/{process}/cmdline")).ok()?;
    let line = String::from_utf8_lossy(&words).replace('\0', " ");
    Some((above.parse().ok()?, line))
}

#[cfg(all(unix, not(target_os = "linux")))]
fn look(process: u32) -> Option<(u32, String)> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-ww", "-o", "ppid=,command=", "-p", &process.to_string()])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let (above, line) = text.trim().split_once(char::is_whitespace)?;
    Some((above.parse().ok()?, line.trim_start().to_string()))
}

#[cfg(not(unix))]
fn look(_process: u32) -> Option<(u32, String)> {
    None
}

/// Whether a command line is that of Claude Code, and not of the shell that runs its hook,
/// which has our own words in it.
fn is_a_session(line: &str) -> bool {
    let program = line.split_whitespace().next().unwrap_or("");
    let name = program.rsplit('/').next().unwrap_or(program);
    let name = name.trim_start_matches('-');
    let other = matches!(
        name,
        "sh" | "bash" | "dash" | "zsh" | "ksh" | "fish" | "env"
    );
    !other && !name.starts_with(PROGRAM) && line.to_ascii_lowercase().contains("claude")
}

/// Add the rules and the settings among the words of `line`.
fn add_given(rules: &mut Rules, line: &str) {
    for option in ["--disallowedTools", "--disallowed-tools"] {
        for value in values_of(line, option) {
            for rule in listed(value) {
                rules.add_rule(rule);
            }
        }
    }
    for value in values_of(line, "--settings") {
        if value.starts_with('{') {
            let mut read = serde_json::Deserializer::from_str(value).into_iter::<Value>();
            if let Some(Ok(settings)) = read.next() {
                rules.add(&settings);
            }
        } else {
            // A path may have blanks in it, and what comes after it is not part of it.
            let whole = value.split(" --").next().unwrap_or(value).trim_end();
            let first = value.split_whitespace().next().unwrap_or("");
            let path = [whole, first].map(Path::new);
            if let Some(path) = path.iter().find(|path| path.is_file()) {
                rules.add_file(path);
            }
        }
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

    #[test]
    fn the_rules_of_a_command_line_are_read() {
        let refuses = |line: &str, command: &str| {
            let mut rules = Rules::default();
            add_given(&mut rules, line);
            rules.may_mean(command)
        };
        let line =
            "claude -p fix it --disallowedTools Bash(npm test *),Edit Bash(npx -y *) --model x";
        assert!(refuses(line, "npm test"));
        assert!(refuses(line, "npx -y vitest"));
        assert!(!refuses(line, "npm run lint"));
        assert!(refuses(
            "claude --disallowed-tools=Bash(cargo:*)",
            "cargo test"
        ));
        assert!(!refuses(
            "claude --allowedTools Bash(npm test *)",
            "npm test"
        ));
        assert!(!refuses(
            "claude -p say --disallowedToolsX Bash(npm test *)",
            "npm test"
        ));
        let settings = r#"claude --settings {"permissions": {"deny": ["Bash(npm test *)"]}} -p hi"#;
        assert!(refuses(settings, "npm test -- a"));
        assert!(!refuses("claude --settings {broken -p hi", "npm test"));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my settings.json");
        std::fs::write(&file, r#"{"permissions": {"ask": ["Bash(npm test *)"]}}"#).unwrap();
        for more in ["", " --verbose", " -p hi"] {
            let line = format!("claude --settings {}{more}", file.display());
            // With one dash after it the end of the path cannot be told, and nothing is.
            assert_eq!(refuses(&line, "npm test"), more != " -p hi", "{line}");
        }
    }

    #[test]
    fn a_session_is_told_from_what_it_starts() {
        for line in [
            "claude",
            "/home/me/.local/bin/claude --resume",
            "node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js -p hi",
        ] {
            assert!(is_a_session(line), "{line}");
        }
        for line in [
            "",
            "/bin/sh -c [ ! -x /x/machinestream-mcp ] || /x/machinestream-mcp hook claude-code",
            "-zsh",
            "/x/machinestream-mcp hook claude-code",
            "node server.js",
        ] {
            assert!(!is_a_session(line), "{line}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_process_above_is_found() {
        let (above, line) = look(std::process::id()).unwrap();
        assert!(above > 1, "a test has a parent");
        assert!(line.contains("machinestream"), "{line}");
        assert!(look(above).is_some());
    }
}
