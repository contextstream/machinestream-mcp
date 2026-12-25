//! A command as others may read it: in a pull request, or in a file of the repository.
//!
//! What belongs to a person or to a machine has no place there: a secret, an address, the name
//! of an account, a folder outside the project. [`for_others`] puts `…` where it stood. What ran
//! can still be read then, so a word that is left out without need costs little, and one that is
//! shown by mistake may cost a lot.

use std::ops::Range;
use std::path::Path;

use crate::routing::{line, purpose};

/// `command`, which ran in the folder `dir` of its repository, as others may read it.
pub fn for_others(command: &str, dir: &str) -> String {
    let command = purpose::masked(command);
    let mut depth = depth_at(0, dir).unwrap_or_default();
    let mut out = String::with_capacity(command.len());
    let mut done = 0;
    let mut before = "";
    // Whether what the command starts with so far only sets variables for it.
    let mut only_sets = true;
    for word in words(&command) {
        let text = &command[word.at.clone()];
        if word.is_first {
            (before, only_sets) = ("", true);
        }
        let own = own_part(text, before, only_sets, depth);
        if before == "cd" {
            let shown = own.is_none().then(|| unquoted(text));
            depth = shown.and_then(|to| depth_at(depth, to)).unwrap_or_default();
        }
        if let Some(own) = own {
            out.push_str(&command[done..word.at.start + own.start]);
            out.push('…');
            done = word.at.start + own.end;
        }
        only_sets &= line::is_assignment(text) || matches!(text, "env" | "export");
        before = text;
    }
    out.push_str(&command[done..]);
    out
}

/// Whether something in `command`, which runs in the folder `dir` of its repository, belongs to a
/// person or to a machine.
pub fn names_somebodys_own(command: &str, dir: &str) -> bool {
    for_others(command, dir) != command
}

struct Word {
    at: Range<usize>,
    /// It is the first one of a command.
    is_first: bool,
}

/// The words of a command, and the files it reads and writes. What stands in quotes is one word,
/// whether or not a shell would take the whole of it.
fn words(text: &str) -> Vec<Word> {
    let mut found = Vec::new();
    let mut start = None;
    let mut is_first = true;
    let mut quote = None;
    let mut is_escaped = false;
    for (at, c) in text.char_indices() {
        let ends = c.is_whitespace() || ";&|<>()".contains(c);
        if ends && quote.is_none() && !is_escaped {
            if let Some(start) = start.take() {
                let at = start..at;
                found.push(Word { at, is_first });
                is_first = false;
            }
            is_first |= ";&|(\n".contains(c);
            continue;
        }
        start.get_or_insert(at);
        is_escaped = c == '\\' && !is_escaped && quote != Some('\'');
        match quote {
            None if matches!(c, '\'' | '"') => quote = Some(c),
            Some(open) if open == c => quote = None,
            _ => {}
        }
    }
    if let Some(start) = start {
        let at = start..text.len();
        found.push(Word { at, is_first });
    }
    found
}

/// What of a word is somebody's own. `before` stands in front of it, and `sets` says that a
/// `name=value` here sets a variable.
fn own_part(word: &str, before: &str, sets: bool, depth: usize) -> Option<Range<usize>> {
    let whole = 0..word.len();
    let names_one = |option: &str| option.starts_with('-') && is_about_somebody(option);
    let is_name = |name: &str| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "_-.:/@".contains(c);
        !name.is_empty() && name.chars().all(is_plain) && !is_private(name, depth)
    };
    if let Some((name, value)) = word.split_once('=').filter(|(name, _)| is_name(name)) {
        // `make test RELEASE=acme` is about somebody too, and nobody here knows whom.
        let is_a_variable =
            line::is_assignment(word) && (sets || name == name.to_uppercase()) && !is_known(word);
        let names = is_a_variable || is_about_somebody(name);
        let is_own = is_private(value, depth) || (names && !says_nothing(value));
        return is_own.then_some(name.len() + 1..word.len());
    }
    if names_one(before) && !before.contains('=') && !word.starts_with('-') && !says_nothing(word) {
        return Some(whole);
    }
    is_private(word, depth).then(|| {
        // `-C/home/me` is an option with its value.
        let letters = word.trim_start_matches('-');
        let letters = letters.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        let is_joined = word.starts_with('-') && letters.starts_with(['/', '~']);
        let start = if is_joined {
            word.len() - letters.len()
        } else {
            0
        };
        start..word.len()
    })
}

/// Whether a variable is one that says how the checks of a project run.
fn is_known(word: &str) -> bool {
    const NAMES: &[&str] = &[
        "APP_ENV",
        "DJANGO_SETTINGS_MODULE",
        "GOFLAGS",
        "PYTEST_ADDOPTS",
        "PYTHONPATH",
        "RUST_LOG",
        "TS_NODE_PROJECT",
    ];
    let name = word.split('=').next().unwrap_or(word);
    purpose::is_asked_for(word) || NAMES.contains(&name)
}

/// Whether an option or a variable is there to name a machine, an account or a service:
/// `--host`, `--baseUrl`, `-Dspring.datasource.username`.
fn is_about_somebody(name: &str) -> bool {
    /// Also as the start or the end of a word: `dbhost`, `username`.
    const PARTS: &[&str] = &[
        "endpoint", "host", "password", "proxy", "registry", "secret", "token", "uri", "url",
        "user",
    ];
    const WORDS: &[&str] = &[
        "account",
        "address",
        "bucket",
        "customer",
        "database",
        "db",
        "domain",
        "dsn",
        "email",
        "ip",
        "login",
        "mail",
        "org",
        "organisation",
        "organization",
        "owner",
        "pass",
        "profile",
        "server",
        "subscription",
        "tenant",
        "vault",
    ];
    // These are followed by something else than a name.
    const SWITCHES: &[&str] = &["no", "skip", "use", "with", "without"];
    let bare = name.trim_start_matches('-');
    let is_short = name.starts_with('-') && !name.starts_with("--");
    let bare = match bare.strip_prefix(['D', 'P']) {
        // `-Dname=value`, `-Pname=value`.
        Some(rest) if is_short && !rest.is_empty() => rest,
        _ => bare,
    };
    let last = bare.rsplit('.').next().unwrap_or(bare);
    let mut words: Vec<String> = Vec::new();
    let mut was_small = false;
    for c in last.chars() {
        let is_sign = !c.is_ascii_alphanumeric();
        if is_sign || (was_small && c.is_ascii_uppercase()) || words.is_empty() {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut().filter(|_| !is_sign) {
            word.push(c.to_ascii_lowercase());
        }
        was_small = c.is_ascii_lowercase() || c.is_ascii_digit();
    }
    words.retain(|word| !word.is_empty());
    let is_a_switch = words
        .first()
        .is_some_and(|word| SWITCHES.contains(&word.as_str()));
    let names = |word: &String| {
        WORDS.contains(&word.as_str())
            || PARTS
                .iter()
                .any(|part| word.starts_with(part) || word.ends_with(part))
    };
    !is_a_switch && words.iter().any(names)
}

/// Whether a value is one that anybody could have written: a number, a yes or a no, a kind of
/// environment, how much to log, or this very machine.
fn says_nothing(value: &str) -> bool {
    const WORDS: &[&str] = &[
        "always",
        "auto",
        "bench",
        "ci",
        "coverage",
        "debug",
        "default",
        "dev",
        "development",
        "error",
        "false",
        "full",
        "info",
        "local",
        "never",
        "no",
        "none",
        "off",
        "on",
        "prod",
        "production",
        "release",
        "silent",
        "strict",
        "test",
        "testing",
        "trace",
        "true",
        "verbose",
        "warn",
        "warning",
        "yes",
    ];
    let value = unquoted(value);
    let is_number = value.parse::<f64>().is_ok();
    is_number || matches!(value, "" | "/" | ".") || WORDS.contains(&value) || is_this_machine(value)
}

/// Whether a text names a place or a person: an address, a host, somebody's mailbox, a folder
/// outside the project. `depth`: how far below the top of the repository it is written.
fn is_private(text: &str, depth: usize) -> bool {
    // What the shell puts there is not known here.
    let is_made = |rest: &str| {
        rest.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '{' | '('))
    };
    if text.contains('`') || text.split('$').skip(1).any(is_made) {
        return true;
    }
    let mut addresses = text.split("://").skip(1);
    if addresses.any(|rest| !is_this_machine(rest)) || is_of_windows(text) {
        return true;
    }
    let is_between =
        |c: char| c.is_whitespace() || matches!(c, '=' | ',' | ';' | '|' | '&' | '<' | '>');
    let is_around = |c: char| matches!(c, '(' | ')' | '[' | ']' | '{' | '}' | '\'' | '"');
    text.split(|c| is_between(c) || is_around(c)).any(|word| {
        has_a_port(word)
            || is_an_address_of_six(word)
            || word.split(':').any(|part| is_a_place(part, depth))
    })
}

/// Whether a part of a word is a place: `/home/me/app`, `../other`, `db.acme.internal`,
/// `me@host`, `10.1.2.3`.
fn is_a_place(part: &str, depth: usize) -> bool {
    let before_a_slash = part.split('/').next().unwrap_or(part);
    let is_a_package = part
        .rsplit_once('@')
        .is_some_and(|(_, version)| is_a_version(version));
    let is_a_mailbox = part
        .rsplit_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty() && !is_a_package);
    is_a_mailbox
        || (is_an_address(before_a_slash) && !is_this_machine(before_a_slash))
        || (is_a_host(before_a_slash) && !is_a_package)
        || is_a_folder_of_this_machine(part)
        || (part.split('/').any(|name| name == "..") && depth_at(depth, part).is_none())
}

/// `10.1.2.3`
fn is_an_address(text: &str) -> bool {
    let numbers: Vec<&str> = text.split('.').collect();
    numbers.len() == 4 && numbers.iter().all(|number| number.parse::<u8>().is_ok())
}

/// `fd00::12`, and not `db::host`, which is a name in a program.
fn is_an_address_of_six(word: &str) -> bool {
    let is_a_group = |group: &str| {
        group.len() <= 4 && group.chars().all(|c| c.is_ascii_hexdigit()) && !is_this_machine(word)
    };
    word.contains("::")
        && word.contains(|c: char| c.is_ascii_digit())
        && word.split(':').all(is_a_group)
}

/// A host by how its name ends.
fn is_a_host(text: &str) -> bool {
    const ENDINGS: &[&str] = &[
        "ai", "app", "biz", "cloud", "co", "com", "corp", "de", "dev", "edu", "eu", "example",
        "fr", "gov", "home", "internal", "intranet", "io", "lan", "local", "net", "nl", "org",
        "tech", "uk", "us", "xyz",
    ];
    let is_a_label = |label: &str| {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
        !label.is_empty() && label.chars().all(is_plain)
    };
    text.rsplit_once('.').is_some_and(|(name, last)| {
        ENDINGS.contains(&last.to_ascii_lowercase().as_str()) && name.split('.').all(is_a_label)
    })
}

/// `buildbox:8080`
fn has_a_port(word: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
    word.split_once(':').is_some_and(|(name, port)| {
        let port = port.split('/').next().unwrap_or(port);
        let is_a_port = (4..=5).contains(&port.len()) && port.chars().all(|c| c.is_ascii_digit());
        is_a_port && !name.is_empty() && name.chars().all(is_plain) && !is_this_machine(name)
    })
}

/// Whether an address, with its port or path, is the machine that a check runs on.
fn is_this_machine(address: &str) -> bool {
    let address = address.rsplit("://").next().unwrap_or(address);
    let host = address.split(['/', '?', '\'', '"', ' ']).next();
    let host = host.unwrap_or(address);
    let host = match host.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) && !host.ends_with(':') => {
            host
        }
        _ => host,
    };
    matches!(
        host,
        "localhost" | "127.0.0.1" | "0.0.0.0" | "::1" | "[::1]"
    ) || host.ends_with(".localhost")
}

/// What follows the `@` of a package: `4.0.16`, `v2`, `latest`.
fn is_a_version(text: &str) -> bool {
    const TAGS: &[&str] = &[
        "alpha",
        "beta",
        "canary",
        "experimental",
        "latest",
        "main",
        "master",
        "next",
        "nightly",
        "rc",
        "stable",
    ];
    let number = text.trim_start_matches(['^', '~', 'v']);
    TAGS.contains(&text)
        || (number.starts_with(|c: char| c.is_ascii_digit()) && !is_an_address(text))
}

/// A folder from the top of the machine, also behind an option's letters (`-C/home/me`). A `/`
/// alone does not make one: `/node_modules/` is a pattern, `/p:x` a switch, and `/api/users` a
/// page of the project.
fn is_a_folder_of_this_machine(part: &str) -> bool {
    /// Programs and devices that every machine has.
    const EVERYWHERE: &[&str] = &["/bin/", "/dev/", "/usr/bin/", "/usr/local/bin/"];
    const TOPS: &[&str] = &[
        "applications",
        "data",
        "etc",
        "home",
        "library",
        "media",
        "mnt",
        "nix",
        "opt",
        "private",
        "root",
        "run",
        "srv",
        "tmp",
        "users",
        "usr",
        "var",
        "volumes",
        "work",
        "workspace",
        "workspaces",
    ];
    let behind = part
        .trim_start_matches('-')
        .trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let path = if part.starts_with('-') { behind } else { part };
    if path.starts_with('~') {
        return path.len() == 1 || path.contains('/');
    }
    // `//server/share`, and what is left of `http://localhost` here.
    if let Some(share) = path.strip_prefix("//") {
        return !share.is_empty() && !is_this_machine(share);
    }
    let mut names = path.split('/').skip(1).filter(|name| !name.is_empty());
    let (top, next) = (names.next(), names.next());
    let is_top = |name: &str| {
        TOPS.contains(&name.to_ascii_lowercase().as_str()) || Path::new("/").join(name).exists()
    };
    path.starts_with('/')
        && next.is_some()
        && !EVERYWHERE.iter().any(|start| path.starts_with(start))
        && top.is_some_and(is_top)
}

/// `C:\Users\me`, `C:/Users/me`, `\\server\share`, `..\other`, `%USERPROFILE%`.
fn is_of_windows(text: &str) -> bool {
    let has_a_drive = text.match_indices(':').any(|(at, _)| {
        let mut before = text[..at].chars().rev();
        let letter = before.next();
        letter.is_some_and(|c| c.is_ascii_alphabetic())
            && before.next().is_none_or(|c| !c.is_alphanumeric())
            && text[at + 1..].starts_with(['\\', '/'])
            // `a://b` is an address.
            && !text[at + 1..].starts_with("//")
    });
    // `\d+` and `a\b` are patterns.
    let has_a_folder = text.split('\\').skip(1).any(|rest| {
        let name = rest.chars().take_while(|c| c.is_ascii_alphanumeric());
        name.count() > 1
    });
    let mut marked = text.split('%').skip(1).step_by(2);
    let is_a_name = |name: &str| {
        name.len() > 1
            && name
                .chars()
                .all(|c| c.is_ascii_uppercase() || matches!(c, '_' | '(' | ')'))
    };
    has_a_drive || has_a_folder || (text.matches('%').count() > 1 && marked.any(is_a_name))
}

/// How far below the top of the repository `path` leads from `depth`. `None`: out of it.
fn depth_at(depth: usize, path: &str) -> Option<usize> {
    path.split('/').try_fold(depth, |depth, name| match name {
        "" | "." => Some(depth),
        ".." => depth.checked_sub(1),
        _ => Some(depth + 1),
    })
}

fn unquoted(text: &str) -> &str {
    text.trim_matches(['\'', '"'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_any_project_has_is_shown() {
        for command in [
            "npm test",
            "npm run test:unit",
            "npm run test:unit -w web",
            "pnpm --filter @acme/web test",
            "pnpm --filter=@acme/web... test",
            "yarn workspace @acme/web test",
            "npx turbo run test --filter=web",
            "npx nx run web:test",
            "npx tsc --noEmit --pretty false",
            "npx tsc --noEmit -p packages/a/tsconfig.json",
            "npx eslint 'src/**/*.{ts,tsx}' --max-warnings=0",
            "npx eslint src --rule 'no-restricted-imports: [2, \"lodash\"]'",
            "npx eslint src --ext .ts,.tsx",
            "npx prettier --check 'src/**/*.{ts,tsx,css}'",
            "npx vitest@4.0.16 run src/a.test.ts --project=web",
            "npx vitest@latest run --server.deps.inline=vue",
            "npx vitest run -t \"POST /login\"",
            "npm test -- --no-proxy src",
            "npm test -- --use-server src/a.test.ts",
            "npx jest -t 'GET /users returns 200'",
            "npx jest -t 'a\\\\b'",
            "npx jest -t 'costs $5'",
            "npx jest --testPathIgnorePatterns=/node_modules/",
            "npx jest --testPathIgnorePatterns /e2e/",
            "npx playwright test --grep=@smoke",
            "npx playwright test --grep '/checkout'",
            "npx playwright test --host localhost",
            "npx playwright test --host=127.0.0.1",
            "npx playwright test --base-url=http://localhost:3000/shop",
            "npm test -- --url=/",
            "node --test --test-reporter=spec",
            "go test ./... -run 'TestRoutes/api'",
            "go run example.com/tools/lint@v1.2.3 ./...",
            "cargo test module::tests::name -- --nocapture",
            "cargo test --package api --test server",
            "cargo test --features server,token",
            "cargo test -- --skip db::host::tests",
            "cargo test --profile release",
            "cargo nextest run --profile ci -E 'test(/^db::/)'",
            "cargo clippy --all-targets -- -D warnings",
            "uv run pytest tests/test_a.py::test_one -k 'a or b'",
            "uv run mypy --strict src",
            "ruff check . --output-format=github",
            "bundle exec rspec spec/models/user_spec.rb:12",
            "dotnet test /p:CollectCoverage=true",
            "msbuild /t:Test /warnaserror",
            "./gradlew :app:testDebugUnitTest",
            "mvn -q -pl :api -Dtest=UserTest test",
            "/usr/bin/env bash scripts/check.sh",
            "npm test 2>/dev/null | tail -20",
            // Variables that say how the checks of a project run.
            "CI=true NODE_ENV=test npm test",
            "TZ=UTC npx jest",
            "NODE_OPTIONS=--max-old-space-size=4096 npm test",
            "NODE_OPTIONS='--experimental-vm-modules' npx jest",
            "RUSTFLAGS='-D warnings' cargo clippy",
            "RUST_LOG=debug,api=trace cargo test",
            "SQLX_OFFLINE=true cargo test",
            "SKIP_ENV_VALIDATION=1 npm run typecheck",
            "PYTHONPATH=src uv run pytest",
            "DJANGO_SETTINGS_MODULE=app.settings.test uv run pytest",
            "RAILS_ENV=test bundle exec rspec",
            "DB_HOST=localhost DB_PORT=5432 npm test",
            "TS_NODE_PROJECT=tsconfig.test.json npx mocha",
        ] {
            assert_eq!(for_others(command, ""), command);
            assert!(!names_somebodys_own(command, ""), "{command}");
        }
    }

    #[test]
    fn what_belongs_to_somebody_is_left_out() {
        for (command, shown) in [
            // Folders of this machine, also in quotes and behind letters.
            (
                "cargo test --manifest-path /srv/me/Cargo.toml",
                "cargo test --manifest-path …",
            ),
            (
                "cargo test --manifest-path=/srv/me/Cargo.toml",
                "cargo test --manifest-path=…",
            ),
            ("make -C/home/alice/acme test", "make -C… test"),
            ("npm test -- --cache ~/cache", "npm test -- --cache …"),
            ("bash -c 'cd /home/alice/acme && npm test'", "bash -c …"),
            (
                r#"pytest -o "addopts=-q --rootdir /home/alice/acme""#,
                "pytest -o …",
            ),
            (
                r#"cargo test --config "build.rustflags = ['-L', '/home/alice/lib']""#,
                "cargo test --config …",
            ),
            ("npm test > /home/alice/out.log 2>&1", "npm test > … 2>&1"),
            ("npm test 2>/home/alice/out.log", "npm test 2>…"),
            ("npm test | tee /home/alice/out.log", "npm test | tee …"),
            // Outside the project.
            ("pytest ../../clients/acme/tests", "pytest …"),
            ("npm test --prefix ../acme-client", "npm test --prefix …"),
            // Windows.
            (
                r"cargo test --manifest-path C:\Users\alice\acme\Cargo.toml",
                "cargo test --manifest-path …",
            ),
            (
                "cargo test --manifest-path C:/Users/alice/Cargo.toml",
                "cargo test --manifest-path …",
            ),
            (
                r"cargo test --manifest-path \\server\acme\Cargo.toml",
                "cargo test --manifest-path …",
            ),
            (r"npm test --prefix ..\acme", "npm test --prefix …"),
            (
                r"npm test --prefix %USERPROFILE%\acme",
                "npm test --prefix …",
            ),
            ("npm test --prefix //files/alice", "npm test --prefix …"),
            // What the shell puts there.
            ("pytest $HOME/clients/acme", "pytest …"),
            (r#"pytest "${HOME}/clients/acme""#, "pytest …"),
            // Variables.
            (
                "PYTHONPATH=src:/home/alice/acme/lib uv run pytest",
                "PYTHONPATH=… uv run pytest",
            ),
            (
                r#"RUSTFLAGS="-D warnings -L/home/alice/acme/lib" cargo test"#,
                "RUSTFLAGS=… cargo test",
            ),
            (
                "NODE_OPTIONS=--require=/home/alice/setup.js npm test",
                "NODE_OPTIONS=… npm test",
            ),
            ("DB_HOST=db.acme.example npm test", "DB_HOST=… npm test"),
            (
                "npx cross-env DB_NAME=acme npm test",
                "npx cross-env DB_NAME=… npm test",
            ),
            ("db_name=acme pytest", "db_name=… pytest"),
            ("env stage=acme pytest", "env stage=… pytest"),
            // Nobody here knows what it is about.
            ("make test RELEASE=acme", "make test RELEASE=…"),
            // Machines, accounts and services.
            ("npm test -- --host db.staging", "npm test -- --host …"),
            (
                "npm test -- --hostname db.acme.internal",
                "npm test -- --hostname …",
            ),
            ("npm test -- --baseUrl=staging", "npm test -- --baseUrl=…"),
            ("npm test -- --dbhost staging", "npm test -- --dbhost …"),
            ("npm test -- --user alice", "npm test -- --user …"),
            ("npm test -- --org acme", "npm test -- --org …"),
            ("npm test -- --profile acme-prod", "npm test -- --profile …"),
            ("npm test -- --pass hunter2", "npm test -- --pass …"),
            (
                "go test ./... -args -host=staging",
                "go test ./... -args -host=…",
            ),
            (
                "mvn test -Dspring.datasource.username=alice",
                "mvn test -Dspring.datasource.username=…",
            ),
            ("gradle test -PnexusUser=alice", "gradle test -PnexusUser=…"),
            (
                "npx cypress run --env apiUrl=staging,login=alice",
                "npx cypress run --env apiUrl=…",
            ),
            (
                "npx cypress run --config baseUrl=db.acme.internal",
                "npx cypress run --config baseUrl=…",
            ),
            ("npm test -- -h db.acme.internal", "npm test -- -h …"),
            (
                "npx playwright test staging.acme.dev",
                "npx playwright test …",
            ),
            ("npm test -- buildbox:8080", "npm test -- …"),
            ("npm test -- 10.1.2.3:8080", "npm test -- …"),
            ("npm test -- --at fd00::12", "npm test -- --at …"),
            ("npm test -- jane.doe@acme.example", "npm test -- …"),
            ("npm test -- alice@buildbox", "npm test -- …"),
            ("npm test -- alice@10.1.2.3", "npm test -- …"),
            (
                "npm test -- --at=https://staging.example/a",
                "npm test -- --at=…",
            ),
            // Secrets.
            (
                "GITHUB_TOKEN=0123456789abcdef npm test",
                "GITHUB_TOKEN=… npm test",
            ),
        ] {
            assert_eq!(for_others(command, ""), shown, "{command}");
            assert!(names_somebodys_own(command, ""), "{command}");
            assert_eq!(for_others(shown, ""), shown);
        }
    }

    /// Whether a path leads out of the project depends on where the command runs.
    #[test]
    fn a_folder_beside_this_one_is_still_in_the_project() {
        let command = "npx tsc --noEmit -p ../tsconfig.json";
        assert_eq!(for_others(command, "web"), command);
        assert_eq!(for_others(command, ""), "npx tsc --noEmit -p …");
        let command = "cd web/src && npx tsc --noEmit -p ../../tsconfig.json";
        assert_eq!(for_others(command, ""), command);
        let command = "cd web && npx tsc --noEmit -p ../../other/tsconfig.json";
        assert_eq!(for_others(command, ""), "cd web && npx tsc --noEmit -p …");
        assert_eq!(
            for_others("cd /home/me/a && pytest ../b", "web"),
            "cd … && pytest …"
        );
    }
}
