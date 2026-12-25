//! The file that has every push checked, made of what was checked here.
//!
//! MachineStream runs the checks a repository names in `.machinestream.yml` on every push to
//! GitHub. Which ones that should be is known on this machine: those that ran on this checkout
//! and pass. One that looks at a single file, or at the tests of one name, was somebody's
//! question of the moment and is left out. So is one with something in it that belongs to a
//! person or a machine: the file is committed.

use std::collections::BTreeSet;
use std::path::Path;

use crate::green::{GreenStore, Passing};
use crate::own_programs::checkout_of;
use crate::routing::{line, purpose};

pub const FILE: &str = ".machinestream.yml";
const DOCS: &str = "https://machinestream.io/docs/push-checks";
const PRICE: &str = "https://machinestream.io/pricing";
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
    let Some(store) = GreenStore::enabled() else {
        println!(
            "Which checks pass here is not remembered, because {}=off is set. What the file can hold: {DOCS}",
            crate::config::ENV_LAST_GREEN
        );
        return 1;
    };
    let checks = proposed(&store.passing(&top), &top);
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
    println!("\nA push's checks use Context Credits by their run time, as those of your agent do: {PRICE}\n");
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
    let named = named_in(text);
    let is_named = |check: &Check| {
        named
            .iter()
            .any(|(run, dir)| *run == check.run && *dir == check.dir)
    };
    let missing: Vec<Check> = checks.into_iter().filter(|one| !is_named(one)).collect();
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

/// The commands that a file names, each with its folder, by the lines of the plain kind that
/// it is made of. What is written in another way is not found, and no harm comes of that.
fn named_in(text: &str) -> Vec<(String, String)> {
    let value = |text: &str| {
        let text = text.trim();
        match text.chars().next() {
            Some('"') => serde_json::from_str(text).unwrap_or_default(),
            Some('\'') => text.trim_matches('\'').replace("''", "'"),
            _ => text.to_string(),
        }
    };
    let mut named: Vec<(String, String)> = Vec::new();
    let mut in_checks = false;
    // How far in the names of the checks stand.
    let mut names_at = None;
    for line in text.lines() {
        let line = line.split(" #").next().unwrap_or("").trim_end();
        let bare = line.trim_start();
        if bare.is_empty() || bare.starts_with('#') {
            continue;
        }
        let at = line.len() - bare.len();
        if at == 0 {
            in_checks = bare == "checks:";
            continue;
        }
        let Some((key, given)) = bare.split_once(':').filter(|_| in_checks) else {
            continue;
        };
        if at <= *names_at.get_or_insert(at) {
            named.push((value(given), String::new()));
        } else if let Some(last) = named.last_mut() {
            match key.trim() {
                "run" => last.0 = value(given),
                "dir" => last.1 = value(given).trim_matches('/').to_string(),
                _ => {}
            }
        }
    }
    named
}

/// The checks for the file, by what passed in the checkout at `top`: the newest first, in the
/// order of what a person looks at.
fn proposed(passing: &[Passing], top: &Path) -> Vec<Check> {
    let mut found: Vec<Check> = Vec::new();
    for one in passing {
        for (dir, run) in checks_of(one, top) {
            let is_there = found.iter().any(|it| it.run == run && it.dir == dir);
            let folder = top.join(&dir);
            let steps = line::in_a_row(&run).unwrap_or_else(|| vec![run.as_str()]);
            if !is_there && steps.iter().all(|step| is_for_everybody(step, &folder)) {
                found.push(Check {
                    name: String::new(),
                    run,
                    dir,
                });
            }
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

/// The checks that a command is made of, each with its folder. Steps in a row are checks of
/// their own, but for those that a build is among: each push check has its own files, and those
/// of the build would be missing in the others.
fn checks_of(passed: &Passing, top: &Path) -> Vec<(String, String)> {
    let mut dir = passed.cwd.clone();
    let steps = line::in_a_row(&passed.command).unwrap_or_else(|| vec![&passed.command]);
    let mut found: Vec<(String, String)> = Vec::new();
    let mut builds = false;
    for step in steps {
        let step = step.trim();
        if let Some(to) = step.strip_prefix("cd ") {
            match inside(&dir, to) {
                // From another folder, a row cannot go on in this one.
                Some(there) if !(builds && there != dir) => dir = there,
                _ => return Vec::new(),
            }
            continue;
        }
        if line::programs(step).is_some_and(|names| names.is_empty()) {
            // It says something, or looks.
            continue;
        }
        match found.last_mut().filter(|_| builds) {
            Some((_, row)) => {
                row.push_str(" && ");
                row.push_str(step);
            }
            None => found.push((dir.clone(), step.to_string())),
        }
        builds |= purpose::builds(step) || purpose::makes_files(step, Some(&top.join(&dir)));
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
/// the tests of one name, with nothing in it that belongs to a person, a machine or a shell.
fn is_for_everybody(command: &str, folder: &Path) -> bool {
    if purpose::of(command, Some(folder)).is_some() || command.contains(['$', '`', '\n', '\\']) {
        return false;
    }
    let commands = line::commands(command);
    let [words] = commands.as_slice() else {
        return false;
    };
    let is_set = |word: &&&str| line::is_assignment(word);
    let mut variables = words.iter().take_while(is_set);
    variables.all(|word| purpose::is_asked_for(word))
        && !names_somebodys_own(command)
        && !is_a_question(words, folder)
}

/// Whether something in a command belongs to a person or to a machine, so that it is not for a
/// file or a page that others read: a secret, an address, a folder outside the project, a
/// variable that is set for it and is not one that says how checks run.
pub fn names_somebodys_own(command: &str) -> bool {
    let is_own = |words: &Vec<&str>| {
        let sets_its_own = |word: &&str| {
            let is_a_variable = line::is_assignment(word)
                && word
                    .split('=')
                    .next()
                    .is_some_and(|name| name == name.to_uppercase());
            is_a_variable && !purpose::is_asked_for(word)
        };
        let has_a_value = |at: usize| {
            words[at].contains('=') || words.get(at + 1).is_some_and(|next| !next.starts_with('-'))
        };
        words.iter().any(sets_its_own)
            || words.iter().any(|word| is_somebodys_own(word))
            || (0..words.len()).any(|at| is_about_a_place(words[at]) && has_a_value(at))
    };
    purpose::secret_in(command).is_some() || line::commands(command).iter().any(is_own)
}

/// Whether an option is there to name a machine, an account or a service: `--host`, `--base-url`.
fn is_about_a_place(option: &str) -> bool {
    const PARTS: &[&str] = &[
        "account", "dsn", "email", "endpoint", "host", "password", "proxy", "registry", "secret",
        "server", "token", "uri", "url", "user", "username",
    ];
    let name = option.split('=').next().unwrap_or("").to_ascii_lowercase();
    name.starts_with("--")
        && name
            .split(['-', '_', '.'])
            .any(|part| PARTS.contains(&part))
}

/// Whether a word names a place that not everybody has: an address, a person's mailbox, a
/// folder of this machine. It may stand behind an option (`-C/home/me`, `--config=/etc/x`) or in
/// a list (`src:/home/me/lib`).
fn is_somebodys_own(word: &str) -> bool {
    let is_an_address = |part: &str| {
        let numbers: Vec<&str> = part.split('/').next().unwrap_or("").split('.').collect();
        numbers.len() == 4 && numbers.iter().all(|number| number.parse::<u8>().is_ok())
    };
    let is_a_mailbox = |part: &str| {
        part.split_once('@').is_some_and(|(name, host)| {
            let last = host.rsplit('.').next().unwrap_or("");
            !name.is_empty()
                && host.contains('.')
                && last.len() > 1
                && last.chars().all(|c| c.is_ascii_alphabetic())
        })
    };
    let is_a_folder = |part: &str| {
        let behind_letters = part
            .trim_start_matches('-')
            .trim_start_matches(char::is_alphabetic);
        part.starts_with(['/', '~']) || (part.starts_with('-') && behind_letters.starts_with('/'))
    };
    // `C:\Users\me`, `C:/Users/me`, `\\server\share`.
    let is_of_windows = word.contains("\\\\")
        || word.match_indices([':']).any(|(at, _)| {
            let letter = word[..at].chars().next_back();
            let before = word[..at].chars().rev().nth(1);
            let after = word[at + 1..].chars().next();
            letter.is_some_and(|c| c.is_ascii_alphabetic())
                && before.is_none_or(|c| !c.is_alphanumeric())
                && matches!(after, Some('\\' | '/'))
        });
    let mut parts = word.split([
        '=', ':', ',', ';', '<', '>', '(', ')', '[', ']', '{', '}', '\'', '"',
    ]);
    word.contains("://")
        || is_of_windows
        || parts.any(|part| is_an_address(part) || is_a_mailbox(part) || is_a_folder(part))
}

/// Whether a command asks about one file, or about the tests of one name.
fn is_a_question(words: &[&str], folder: &Path) -> bool {
    /// What follows these is a name.
    const ONE_NAME: &[&str] = &[
        "-t",
        "-k",
        "-g",
        "-E",
        "-run",
        "--exact",
        "--grep",
        "--only",
        "--bench",
        "--bin",
        "--example",
        "--test",
        "--testNamePattern",
        "--testPathPattern",
        "--testPathPatterns",
        "--test-name-pattern",
    ];
    /// What follows these belongs to them.
    const WITH_A_VALUE: &[&str] = &[
        "-F",
        "-c",
        "-j",
        "-m",
        "-n",
        "-o",
        "-p",
        "-r",
        "-Z",
        "-w",
        "-count",
        "-coverprofile",
        "-parallel",
        "-tags",
        "-timeout",
        "--browser",
        "--color",
        "--config",
        "--cov",
        "--environment",
        "--exclude",
        "--features",
        "--format",
        "--jobs",
        "--manifest-path",
        "--maxWorkers",
        "--maxfail",
        "--message-format",
        "--package",
        "--pool",
        "--profile",
        "--project",
        "--reporter",
        "--retries",
        "--shard",
        "--skip",
        "--target",
        "--target-dir",
        "--tb",
        "--test-threads",
        "--testTimeout",
        "--timeout",
        "--workers",
        "--workspace",
    ];
    /// Programs that run the tests of the names they are given.
    const TEST_RUNNERS: &[&str] = &[
        "ava",
        "jasmine",
        "jest",
        "mocha",
        "phpunit",
        "playwright",
        "py.test",
        "pytest",
        "rspec",
        "tap",
        "vitest",
    ];
    let plain = |word: &str| word.trim_matches(['\'', '"']).to_string();
    // A tool's own configuration is a file, too (`-p tsconfig.build.json`).
    let configures =
        |word: &str| word.ends_with(".json") || word.ends_with(".toml") || word.contains("config");
    let is_a_file = |word: &&str| {
        let word = plain(word);
        let path = word.split("::").next().unwrap_or("");
        let path = path.split(':').next().unwrap_or("");
        !configures(&word) && path.contains('.') && folder.join(path).is_file()
    };
    let asks_for_one = |word: &&str| ONE_NAME.contains(&word.split('=').next().unwrap_or(word));
    if words
        .iter()
        .skip(1)
        .any(|word| asks_for_one(word) || is_a_file(word))
    {
        return true;
    }
    // What a test runner, or the script that may be one, is given besides options.
    let given = if let Some((_, more)) = purpose::script_of(words) {
        more
    } else {
        let tool = purpose::tool_words(words);
        match tool[..] {
            ["cargo", "nextest", "run", ref rest @ ..]
            | ["cargo", "test" | "t", ref rest @ ..]
            | ["go" | "bun" | "deno", "test", ref rest @ ..]
            | ["playwright", "test", ref rest @ ..]
            | ["vitest", "run" | "watch" | "bench", ref rest @ ..] => rest.to_vec(),
            [name, ref rest @ ..] if TEST_RUNNERS.contains(&name) => rest.to_vec(),
            _ => Vec::new(),
        }
    };
    let mut is_a_value = false;
    given.iter().any(|word| {
        let belongs = std::mem::replace(&mut is_a_value, WITH_A_VALUE.contains(word));
        let word = plain(word);
        let is_a_place = word.contains(['*', '…']) || word.contains("...");
        !(belongs || word.starts_with('-') || is_a_place || folder.join(&word).is_dir())
    })
}

/// What a check is called: the script's own name, or what its tool does.
fn kind_of(command: &str) -> String {
    // A row is there for its last step.
    let words = line::commands(command).pop().unwrap_or_default();
    if let Some((name, _)) = purpose::script_of(&words) {
        return plain(name);
    }
    let tool = purpose::tool_words(&words);
    let sub = tool.get(1).copied().unwrap_or("");
    let kind = match (tool.first().copied().unwrap_or(""), sub) {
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
    // A number or a date begins with a digit.
    let first = text.starts_with(|c: char| c.is_ascii_alphabetic());
    let plain = text
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " ./_=@+-,:&".contains(c));
    let special = text.contains(": ")
        || text.ends_with([' ', ':'])
        || matches!(
            text.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
        );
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
                passed("web", "npm run build && npm run test:dist && echo done"),
            ]),
            "checks:\n  \
               types: npx tsc --noEmit -p tsconfig.build.json\n  \
               clippy: cargo clippy --all-targets -- -D warnings\n  \
               web-lint:\n    run: npm run lint\n    dir: web\n  \
               test: cargo test --workspace\n  \
               web-test:\n    run: npm test\n    dir: web\n  \
               web-test-dist:\n    run: npm run build && npm run test:dist\n    dir: web\n  \
               src-build:\n    run: npm run build\n    dir: web/src\n"
        );
    }

    #[test]
    fn what_belongs_to_somebody_is_known_wherever_it_stands() {
        for command in [
            "npm test",
            "CI=true NODE_ENV=test npm test",
            "cargo test module::tests::name -- --nocapture",
            "npx vitest@4.0.16 run src/a.test.ts --project=web",
            "npm run test:unit -w web",
            "go test ./... -run Test/a_case",
            "npx tsc --noEmit -p ../tsconfig.json",
            "npx eslint 'src/**/*.{ts,tsx}' --max-warnings=0",
            "uv run pytest tests/test_a.py::test_one -k 'a or b'",
            "npx playwright test --grep=@smoke",
        ] {
            assert!(!names_somebodys_own(command), "{command}");
        }
        for command in [
            "cargo test --manifest-path /srv/me/Cargo.toml",
            "cargo test --manifest-path=/srv/me/Cargo.toml",
            r"cargo test --manifest-path C:\Users\alice\acme\Cargo.toml",
            "cargo test --manifest-path C:/Users/alice/acme/Cargo.toml",
            r"cargo test --manifest-path \\\\server\acme\Cargo.toml",
            "make -C/home/alice/acme test",
            "PYTHONPATH=src:/home/alice/acme/lib uv run pytest",
            "NODE_OPTIONS=--require=/home/alice/setup.js npm test",
            "DB_HOST=db.staging.acme.example npm test",
            "npx cross-env DB_NAME=acme npm test",
            // It says something of its own, and nobody here knows what.
            "make test RELEASE=acme",
            "npm test -- --host db.staging.acme.example",
            "npm test -- --base-url=staging",
            "npm test -- --cache ~/cache",
            "npm test -- --user alice",
            "npm test -- 10.1.2.3:8080",
            "npm test -- jane.doe@acme.example",
            "npm test -- --url=https://staging.example",
            "GITHUB_TOKEN=0123456789abcdef npm test",
        ] {
            assert!(names_somebodys_own(command), "{command}");
        }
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
            ("", "npm test adds"),
            ("", "npx vitest run token"),
            ("", "npx vitest --project unit token"),
            ("", "npx jest auth"),
            ("", "npx playwright test login"),
            ("", "uv run pytest tests/test_none.py"),
            ("", "cargo test -- parse_yaml"),
            ("", "cargo test -p api parse_yaml"),
            ("", "cargo test --lib parse_yaml"),
            ("", "cargo test --test routing"),
            ("", "cargo nextest run parse_yaml"),
            // It belongs to somebody.
            ("", "API_KEY=0123456789 npm test"),
            ("", "TEST_EMAIL=jane.doe@acme.example npm test"),
            ("", "DATABASE_URL=postgres://db.example/app npm test"),
            ("", "npm test -- --host=10.1.2.3"),
            ("", "npm test -- --url=https://staging.example"),
            ("", "npx eslint --config /home/me/eslint.config.js ."),
            ("", "npm run build && cd web && npm test"),
        ] {
            assert_eq!(file(&[passed(cwd, command)]), "checks:\n", "{command}");
        }
        for command in [
            "cargo test -p api",
            "cargo test",
            "cargo test --workspace -- --test-threads 1",
            "cargo nextest run --profile ci",
            "go test ./...",
            "go test -count 1 ./...",
            "npm test -- --ci",
            "npm test -w web",
            "npx vitest run --project unit",
            "npx vitest@2.1 run web",
            "uv run pytest web/src -q",
            "npx mocha 'test/**/*.js'",
            "CI=true npm test",
            "npx eslint .",
            "npx tsc --noEmit -p tsconfig.build.json",
        ] {
            assert_ne!(file(&[passed("", command)]), "checks:\n", "{command}");
        }
    }

    #[test]
    fn a_file_that_is_there_is_read_for_what_it_names() {
        let named = |text: &str| -> Vec<String> {
            let mut all: Vec<String> = named_in(text)
                .into_iter()
                .map(|(run, dir)| format!("{dir}|{run}"))
                .collect();
            all.sort();
            all
        };
        let text = "# npm run lint\nbranches:\n  - main\nchecks:\n  test: npm test  # all\n  lint:\n    run: \"npm run lint: x\"\n    timeout: 20\n  web:\n    dir: ./web/\n    run: 'npm test'\n";
        assert_eq!(
            named(text),
            ["./web|npm test", "|npm run lint: x", "|npm test"]
        );
        // As this program writes it.
        let ours = [
            Check {
                name: "a".into(),
                run: "npx playwright test --project='a b'".into(),
                dir: String::new(),
            },
            Check {
                name: "b".into(),
                run: "npm test".into(),
                dir: "web".into(),
            },
        ];
        assert_eq!(
            named(&yaml(&ours)),
            ["web|npm test", "|npx playwright test --project='a b'"]
        );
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
        for plain in ["npm test", "npm run build && npm run test:dist", "web"] {
            assert_eq!(scalar(plain), plain);
        }
        assert_eq!(scalar("npm run a:"), r#""npm run a:""#);
        assert_eq!(
            scalar("npx playwright test --project='a b'"),
            r#""npx playwright test --project='a b'""#
        );
        assert_eq!(scalar("npm test: all # x"), r#""npm test: all # x""#);
        assert_eq!(scalar("--check"), r#""--check""#);
        for text in ["true", "No", "1.5", "0x10", "2024-01-01", "off"] {
            assert_eq!(scalar(text), format!("\"{text}\""));
        }
    }
}
