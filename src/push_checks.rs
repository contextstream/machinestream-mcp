//! The file that has every push checked, made of what was checked here.
//!
//! MachineStream runs the checks a repository names in `.machinestream.yml` on every push to
//! GitHub. Which ones that should be is known on this machine: those that ran on this checkout
//! and pass. One that looks at a single file, or at the tests of one name, was somebody's
//! question of the moment and is left out.

use std::collections::BTreeSet;
use std::path::Path;

use crate::green::{GreenStore, Passing};
use crate::own_programs::checkout_of;
use crate::routing::{line, purpose};

pub const FILE: &str = ".machinestream.yml";
const DOCS: &str = "https://machinestream.io/docs/push-checks";
const CONSOLE: &str = "https://console.machinestream.io/pushes";

/// How many checks a push runs.
const MOST: usize = 12;

/// A check for the file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Check {
    name: String,
    run: String,
    /// Its folder from the top of the repository, empty for the top.
    dir: String,
}

/// `push-checks`: propose the file, and write it after a yes (`write` is one). Returns the
/// process's exit status.
pub async fn run(folder: &Path, write: bool) -> i32 {
    let Some(top) = checkout_of(folder).map(Path::to_path_buf) else {
        eprintln!("This folder is in no git repository.");
        return 1;
    };
    let passing = match GreenStore::enabled() {
        Some(store) => store.passing(&top),
        None => Vec::new(),
    };
    let checks = proposed(&passing, &top);
    let path = top.join(FILE);
    if let Ok(text) = std::fs::read_to_string(&path) {
        return with_a_file(&text, checks);
    }
    if checks.is_empty() {
        println!("No check of the whole project passed on MachineStream from this checkout yet.");
        println!("Once your agent ran some there, this writes them into {FILE}, and every push to GitHub is checked too.");
        println!("What the file can hold: {DOCS}");
        return 0;
    }
    let text = yaml(&checks);
    println!(
        "These checks pass here on MachineStream. With them in {FILE}, every push to GitHub runs them too:\n"
    );
    for line in text.lines() {
        println!("    {line}");
    }
    println!();
    let agreed = write
        || crate::setup_cli::confirm(&format!("Write this to {}?", path.display()))
            .unwrap_or(false);
    if !agreed {
        println!("Nothing was written. Write it with: machinestream-mcp push-checks --write");
        return 0;
    }
    // Another one may have come up while somebody was thinking.
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
    if let Err(error) = written {
        eprintln!("{} could not be written: {error}.", path.display());
        return 1;
    }
    println!("Written: {}", path.display());
    println!("Two steps are left:");
    println!("  1. Commit the file and push it.");
    println!("  2. Turn the repository on: {CONSOLE}");
    println!("     (GitHub is connected in ContextStream first, under Integrations.)");
    println!("Everybody who can push to it then runs its commands on your account's machines. More: {DOCS}");
    0
}

/// What there is to say when the repository has the file already: it is somebody's own.
fn with_a_file(text: &str, checks: Vec<Check>) -> i32 {
    let missing: Vec<Check> = checks
        .into_iter()
        .filter(|check| !text.contains(&check.run))
        .collect();
    if missing.is_empty() {
        println!("{FILE} is there, and names every check that passes here on MachineStream.");
        return 0;
    }
    println!(
        "{FILE} is there and is left as it is. These checks pass here too, and are not in it:\n"
    );
    for line in yaml(&missing).lines().skip(1) {
        println!("  {line}");
    }
    0
}

/// The checks for the file, by what passed in the checkout at `top`: the newest first, in the
/// order of what a person looks at.
fn proposed(passing: &[Passing], top: &Path) -> Vec<Check> {
    let mut found: Vec<Check> = Vec::new();
    for one in passing {
        let mut dir = one.cwd.clone();
        // Steps in a row are checks of their own, in the folder a `cd` before them goes to.
        let steps = line::in_a_row(&one.command).unwrap_or_else(|| vec![one.command.as_str()]);
        for step in steps {
            let step = step.trim();
            if let Some(to) = step.strip_prefix("cd ") {
                match inside(&dir, to) {
                    Some(there) => dir = there,
                    None => break,
                }
                continue;
            }
            let says_something = line::programs(step).is_some_and(|names| names.is_empty());
            let is_there = found.iter().any(|it| it.run == step && it.dir == dir);
            if says_something || is_there || !is_for_everybody(step, &top.join(&dir)) {
                continue;
            }
            found.push(Check {
                name: String::new(),
                run: step.to_string(),
                dir: dir.clone(),
            });
        }
    }
    found.truncate(MOST);
    found.sort_by_key(|check| (rank(&kind_of(&check.run)), check.dir.clone()));
    let mut taken = BTreeSet::new();
    for check in &mut found {
        let kind = kind_of(&check.run);
        let base = match check.dir.rsplit('/').next() {
            Some(folder) if !folder.is_empty() => format!("{}-{kind}", plain(folder)),
            _ => kind,
        };
        let numbered = (2..).map(|number| format!("{base}-{number}"));
        let name = std::iter::once(base.clone())
            .chain(numbered)
            .find(|name| !taken.contains(name));
        check.name = name.unwrap_or(base);
        taken.insert(check.name.clone());
    }
    found
}

/// The folder `to` from `dir`, both from the top of the repository. `None`: it leads out of it,
/// or it is not said in plain words.
fn inside(dir: &str, to: &str) -> Option<String> {
    let to = to.trim().trim_matches(['\'', '"']);
    if to.starts_with(['/', '~', '-']) || to.contains(['$', '`', '*', '\\']) {
        return None;
    }
    let mut parts: Vec<&str> = dir.split('/').filter(|part| !part.is_empty()).collect();
    for part in to.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// Whether a command is a check of the project, for anybody who pushes: not of one file or of
/// the tests of one name, with nothing in it that only this machine or this shell has.
fn is_for_everybody(command: &str, folder: &Path) -> bool {
    const ONE_NAME: &[&str] = &[
        "-t",
        "-k",
        "-g",
        "-run",
        "--exact",
        "--grep",
        "--only",
        "--testNamePattern",
        "--test-name-pattern",
    ];
    if purpose::of(command, Some(folder)).is_some() || command.contains(['$', '`', '\n', '\\']) {
        return false;
    }
    let commands = line::commands(command);
    let [words] = commands.as_slice() else {
        return false;
    };
    let is_a_file = |word: &str| {
        let word = word.trim_matches(['\'', '"']);
        let path = word.split("::").next().unwrap_or(word);
        let path = path.split(':').next().unwrap_or(path);
        path.contains('.') && folder.join(path).is_file()
    };
    // `cargo test some_name`, `npm test -- some_name`.
    let after = |sign: &str| {
        let at = words.iter().position(|word| *word == sign)?;
        words.get(at + 1).copied()
    };
    let named = match words.first() {
        Some(&"cargo") => after("test"),
        Some(&("npm" | "pnpm" | "yarn" | "bun")) => after("--"),
        _ => None,
    };
    let of_a_name = named.is_some_and(|word| !word.starts_with('-'));
    let one =
        |word: &&str| ONE_NAME.contains(&word.split('=').next().unwrap_or(word)) || is_a_file(word);
    // A tool's own configuration is a file, too (`-p tsconfig.build.json`).
    let configured =
        |word: &str| word.ends_with(".json") || word.ends_with(".toml") || word.contains("config");
    !of_a_name
        && !words
            .iter()
            .skip(1)
            .any(|word| one(word) && !configured(word))
}

/// What a check is called: the script's own name, or what its tool does.
fn kind_of(command: &str) -> String {
    let commands = line::commands(command);
    let words: Vec<&str> = commands.into_iter().next().unwrap_or_default();
    let words: Vec<&str> = words
        .into_iter()
        .skip_while(|word| line::is_assignment(word))
        .collect();
    if let Some(name) = purpose::script_of(&words) {
        return plain(name);
    }
    let tool = purpose::program(command);
    let sub = words
        .iter()
        .position(|word| *word == tool || word.ends_with(&format!("/{tool}")));
    let sub = sub.and_then(|at| words.get(at + 1)).copied().unwrap_or("");
    let kind = match (tool.as_str(), sub) {
        ("cargo" | "go" | "make" | "just" | "task", sub)
            if !sub.is_empty() && !sub.starts_with('-') =>
        {
            sub
        }
        ("tsc" | "vue-tsc" | "tsgo" | "mypy" | "pyright", _) => "types",
        ("eslint" | "oxlint" | "stylelint" | "ruff" | "golangci-lint", _) => "lint",
        ("vitest" | "jest" | "mocha" | "pytest" | "ava", _) => "test",
        ("playwright", _) => "e2e",
        (tool, _) => tool,
    };
    plain(kind)
}

/// A name of plain letters.
fn plain(name: &str) -> String {
    let dashed: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let parts: Vec<&str> = dashed.split('-').filter(|part| !part.is_empty()).collect();
    if parts.is_empty() {
        "check".to_string()
    } else {
        parts.join("-")
    }
}

/// Types and lints say the most in the shortest time.
fn rank(kind: &str) -> usize {
    const RANKS: &[&[&str]] = &[
        &["type", "vet", "check"],
        &["lint", "clippy", "fmt", "format"],
        &[],
        &["test"],
        &["build"],
        &["e2e"],
    ];
    let is_one = |known: &&&[&str]| known.iter().any(|word| kind.contains(word));
    let found = RANKS.iter().find(is_one);
    found.map_or(2, |known| {
        RANKS.iter().position(|one| one == known).unwrap_or(2)
    })
}

fn yaml(checks: &[Check]) -> String {
    let mut text = String::from("checks:\n");
    for check in checks {
        let run = scalar(&check.run);
        text.push_str(&if check.dir.is_empty() {
            format!("  {}: {run}\n", check.name)
        } else {
            format!(
                "  {}:\n    run: {run}\n    dir: {}\n",
                check.name,
                scalar(&check.dir)
            )
        });
    }
    text
}

/// A text as YAML has it: as it is, where nothing in it means something else there, or quoted
/// as in JSON.
fn scalar(text: &str) -> String {
    let first = text.starts_with(|c: char| c.is_ascii_alphanumeric());
    let plain = text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " ./_=@+-,".contains(c));
    let special = matches!(
        text,
        "true" | "false" | "null" | "yes" | "no" | "on" | "off"
    ) || text.parse::<f64>().is_ok()
        || text.ends_with(' ');
    if first && plain && !special {
        text.to_string()
    } else {
        serde_json::Value::from(text).to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passed(cwd: &str, command: &str) -> Passing {
        Passing {
            cwd: cwd.to_string(),
            command: command.to_string(),
        }
    }

    fn file(passing: &[Passing]) -> String {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("web/src")).unwrap();
        std::fs::write(dir.path().join("web/src/a.test.ts"), "").unwrap();
        std::fs::write(dir.path().join("tsconfig.build.json"), "").unwrap();
        yaml(&proposed(passing, dir.path()))
    }

    #[test]
    fn what_passed_here_becomes_what_every_push_runs() {
        assert_eq!(
            file(&[
                passed("", "cargo test --workspace"),
                passed("", "cargo clippy --all-targets -- -D warnings"),
                passed("web", "npm test"),
                passed("", "npx tsc --noEmit -p tsconfig.build.json"),
                passed("web", "npm run lint && npm test && echo done"),
                passed("", "cd web/src && npm run build"),
                passed("web", "cd ../.. && npm run build"),
            ]),
            "checks:\n  \
               types: npx tsc --noEmit -p tsconfig.build.json\n  \
               clippy: cargo clippy --all-targets -- -D warnings\n  \
               web-lint:\n    run: npm run lint\n    dir: web\n  \
               test: cargo test --workspace\n  \
               web-test:\n    run: npm test\n    dir: web\n  \
               src-build:\n    run: npm run build\n    dir: web/src\n"
        );
    }

    #[test]
    fn a_question_of_the_moment_is_left_out() {
        for (cwd, command) in [
            ("web", "npx vitest run src/a.test.ts"),
            ("web", "npm test -- src/a.test.ts"),
            ("web", "npm test -- adds"),
            ("web", "npx jest -t 'adds two'"),
            ("", "cargo test some_name"),
            ("", "go test -run TestKey ./..."),
            ("", "uv run pytest -k key"),
            ("", "npx eslint . --fix"),
            ("", "npm test -- $HOME"),
            ("", "echo done"),
            ("", "API_KEY=0123456789 npm test"),
        ] {
            assert_eq!(file(&[passed(cwd, command)]), "checks:\n", "{command}");
        }
        for command in [
            "cargo test -p api",
            "cargo test",
            "go test ./...",
            "npm test -- --ci",
        ] {
            assert_ne!(file(&[passed("", command)]), "checks:\n", "{command}");
        }
    }

    #[test]
    fn names_are_plain_and_each_is_there_once() {
        let names = |commands: &[&str]| -> Vec<String> {
            let passing: Vec<Passing> = commands.iter().map(|one| passed("", one)).collect();
            let checks = proposed(&passing, Path::new("/nowhere"));
            checks.into_iter().map(|check| check.name).collect()
        };
        assert_eq!(
            names(&[
                "npm run test:unit",
                "npx vitest run",
                "uv run pytest",
                "go vet ./...",
                "make check-all"
            ]),
            ["vet", "check-all", "test-unit", "test", "test-2"]
        );
        let many: Vec<String> = (0..20).map(|number| format!("npm run a{number}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(names(&many).len(), MOST);
    }

    #[test]
    fn a_command_is_the_same_after_it_was_read_as_yaml() {
        assert_eq!(scalar("npm test"), "npm test");
        assert_eq!(
            scalar("npx playwright test --project='a b'"),
            r#""npx playwright test --project='a b'""#
        );
        assert_eq!(scalar("npm test: all # x"), r#""npm test: all # x""#);
        assert_eq!(scalar("--check"), r#""--check""#);
        assert_eq!(scalar("true"), r#""true""#);
        assert_eq!(scalar("1.5"), r#""1.5""#);
    }
}
