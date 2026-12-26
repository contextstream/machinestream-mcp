//! What a check does beside checking, and why that keeps it on this machine.
//!
//! The service says which commands it takes. Some of them are about this machine all the same:
//! `jest --watch` waits for the files here to change, `eslint --fix` changes them, a check
//! may name a file outside the checkout, and a `test` script may start a container. This is
//! read from the words of a command and, when it names a script of a package, from that
//! script. It is a guess in one direction only: at worst a check runs here, as it was typed.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};

use mcp_client::frames::env_name_forwardable;

use super::line::{self, is_assignment};
use super::packages::{self, Package, Script};
use super::Why;
use crate::checkouts;
use crate::own_programs;

/// Options that keep a check running until somebody stops it, or open a window for somebody.
const KEEPS_RUNNING: &[&str] = &[
    "--watch",
    "--watchAll",
    "--watch-all",
    "--looponfail",
    "--headed",
    "--inspect",
    "--inspect-brk",
    "--inspect-wait",
    "--pdb",
];

/// Programs that watch with `-w`. For others it is a number of workers, or a workspace.
const WATCHES_WITH_W: &[&str] = &[
    "tsc",
    "vue-tsc",
    "tsgo",
    "vite",
    "vitest",
    "mocha",
    "rollup",
    "webpack",
    "pyright",
    "ava",
    "babel",
    "swc",
    "sass",
    "tailwindcss",
];

/// Options that make it change files of the project: what it finds, or what it compares with.
const CHANGES_FILES: &[&str] = &[
    "--fix",
    "--fix-only",
    "--write",
    "--apply",
    "--apply-unsafe",
    "--add-noqa",
    "--autocorrect",
    "--auto-correct",
    "--autocorrect-all",
    "-u",
    "--update",
    "-update",
    "--updateSnapshot",
    "--update-snapshots",
    "--snapshot-update",
    "--test-update-snapshots",
    "--accept",
    "--bless",
    "--force-regen",
    "--regen-all",
    "--suppress-all",
    "--suppress-rule",
    "--prune-suppressions",
];

/// Programs that rewrite files, unless one of the options after them tells them only to look.
const REWRITES: &[(&[&str], &[&str])] = &[
    (&["black"], &["--check", "--diff"]),
    (&["cargo", "fmt"], &["--check"]),
    (&["composer", "fix"], &[]),
    (
        &["dart", "format"],
        &["--output=none", "--set-exit-if-changed"],
    ),
    (&["deno", "fmt"], &["--check"]),
    (&["dprint", "fmt"], &["--diff"]),
    (&["go", "fmt"], &[]),
    (&["isort"], &["--check", "--check-only", "-c", "--diff"]),
    (&["mix", "format"], &["--check-formatted"]),
    (&["php-cs-fixer", "fix"], &["--dry-run"]),
    (&["phpcbf"], &[]),
    (&["pint"], &["--test"]),
    (&["ruff", "format"], &["--check", "--diff"]),
    (&["rustfmt"], &["--check"]),
    (&["swiftformat"], &["--lint", "--dryrun"]),
    (&["zig", "fmt"], &["--check"]),
];

/// Programs that write with `-w` what they would print otherwise.
const WRITES_WITH_W: &[&str] = &["prettier", "gofmt", "gofumpt", "goimports"];

/// Options that name a file it is to write.
const WRITES_A_FILE: &[&str] = &[
    "-o",
    "--out",
    "--outfile",
    "--outDir",
    "--out-dir",
    "--outdir",
    "--output",
    "--output-file",
    "--outputFile",
    "--junitxml",
    "--junit-xml",
    "--html",
    "--report-log",
    "--generateTrace",
];

/// The same for `go test`, which takes one dash or two.
const GO_WRITES_A_FILE: &[&str] = &[
    "outputdir",
    "coverprofile",
    "cpuprofile",
    "memprofile",
    "blockprofile",
    "mutexprofile",
    "trace",
];

/// Options that ask what changed since a commit, or since the last run here: the service has
/// neither the history nor what a run left on this machine.
const ASKS_THE_PAST: &[&str] = &[
    "--changed",
    "--changedSince",
    "--onlyChanged",
    "--only-changed",
    "--lastCommit",
    "--affected",
    "--since",
    "--staged",
    "--onlyFailures",
    "--last-failed",
    "--lf",
    "--failed-first",
    "--ff",
    "--stepwise",
    "--sw",
    "--picked",
    "--testmon",
];

/// Programs that ask git.
const ASKS_GIT: &[&str] = &[
    "changeset",
    "commitlint",
    "git",
    "gitlint",
    "lint-staged",
    "pre-commit",
    "pretty-quick",
];

/// Programs that use something only this machine has: its containers, its sign-ins, its devices.
const USES_THIS_MACHINE: &[&str] = &[
    "docker",
    "docker-compose",
    "podman",
    "kubectl",
    "helm",
    "terraform",
    "aws",
    "gcloud",
    "az",
    "ssh",
    "scp",
    "rsync",
    "xcodebuild",
    "xcrun",
    "adb",
    "supabase",
    "wrangler",
    "vercel",
    "netlify",
    "firebase",
    "flyctl",
];

/// Programs that write code for others to be built from.
const MAKES_CODE: &[&str] = &[
    "buf",
    "openapi-generator",
    "openapi-typescript",
    "orval",
    "protoc",
    "quicktype",
    "sqlc",
];

/// Programs that look at sources and at nothing a build made, or that build what they need by
/// themselves.
const LOOKS_AT_SOURCES: &[&str] = &[
    "actionlint",
    "biome",
    "black",
    "cargo",
    "cd",
    "cspell",
    "echo",
    "eslint",
    "flake8",
    "go",
    "gofmt",
    "golangci-lint",
    "isort",
    "markdownlint",
    "mypy",
    "oxlint",
    "prettier",
    "pylint",
    "pyright",
    "ruff",
    "shellcheck",
    "staticcheck",
    "stylelint",
];

/// Folders a build writes to, by their name.
const OUTPUT_FOLDERS: &[&str] = &[
    ".next",
    ".output",
    ".svelte-kit",
    "_site",
    "bin",
    "build",
    "coverage",
    "dist",
    "out",
    "output",
    "release",
    "target",
];

/// How keys of well-known services begin.
const KEYS_BEGIN: &[&str] = &[
    "-----BEGIN",
    "AIza",
    "AKIA",
    "ASIA",
    "SG.",
    "dop_v1_",
    "eyJ",
    "ghp_",
    "gho_",
    "ghr_",
    "ghs_",
    "ghu_",
    "github_pat_",
    "glpat-",
    "hf_",
    "npm_",
    "pypi-",
    "rk_live_",
    "rk_test_",
    "shpat_",
    "sk-",
    "sk_live_",
    "sk_test_",
    "whsec_",
    "xapp-",
    "xoxa-",
    "xoxb-",
    "xoxp-",
    "ya29.",
];

/// Names of this machine, in an address.
const THIS_MACHINE: &[&str] = &["localhost", "127.0.0.1", "0.0.0.0", "[::1]"];

/// Programs that only check. A report one of them writes in a script is a thing beside it.
const ONLY_CHECKS: &[&str] = &[
    "vitest",
    "jest",
    "mocha",
    "ava",
    "playwright",
    "cypress",
    "pytest",
    "eslint",
    "biome",
    "oxlint",
    "stylelint",
    "nyc",
    "c8",
    "ruff",
    "mypy",
    "pyright",
];

/// How many scripts are followed from one command at most.
const MOST_SCRIPTS: usize = 256;

/// Parts of a script's name that say the same, for a script that cannot be read.
const TELLING_NAMES: &[&str] = &[
    "watch", "fix", "write", "update", "open", "headed", "debug", "dev", "deploy", "publish",
    "release", "docker",
];

/// What a command is called that is there to make files.
const BUILDS: &[&str] = &["build", "bundle", "compile", "package", "assemble"];

/// Why `text`, typed in `folder`, belongs on this machine although the service takes it.
pub fn of(text: &str, folder: Option<&Path>) -> Option<Why> {
    if !secrets(text).is_empty() {
        return Some(Why::Secret);
    }
    let mut folder = folder.map(Path::to_path_buf);
    for words in line::commands(text) {
        if let ["cd", to] = words[..] {
            folder = folder.map(|folder| folder.join(to));
            continue;
        }
        let why = of_variables(&words)
            .or_else(|| of_options(&words))
            .or_else(|| makes_code(&words).then_some(Why::ChangesFiles))
            .or_else(|| of_files(&words))
            .or_else(|| of_places(&words, folder.as_deref()))
            .or_else(|| of_script(&words, folder.as_deref()));
        if why.is_some() {
            return why;
        }
    }
    None
}

/// Whether a command, or a script it runs, writes code that others are built from. What it
/// writes is often ignored by git, and then only this machine has it.
pub fn generates(words: &[&str], folder: Option<&Path>) -> bool {
    let in_a_script = |words: &[&str]| {
        makes_code(words) || (of_files(words).is_some() && !is_check_or_build(words))
    };
    makes_code(words) || (Script::read(words).is_some() && runs_one(words, folder, &in_a_script))
}

/// [`generates`] for a text with several commands.
pub fn generates_in(text: &str, folder: Option<&Path>) -> bool {
    let commands = line::commands(text);
    commands.iter().any(|words| generates(words, folder))
}

/// Whether a command says that it writes code, by its tool, its first word or its script.
fn makes_code(words: &[&str]) -> bool {
    let says_so = |name: &str| {
        let part = |part: &str| part == "gen";
        !name.contains(['/', '.', '='])
            && (["generate", "codegen", "typegen"]
                .iter()
                .any(|word| name.contains(word))
                || name.split(|c: char| !c.is_ascii_alphanumeric()).any(part))
    };
    if let Some(script) = Script::read(words) {
        return says_so(script.name);
    }
    let tool = tool_words(words);
    let Some((name, rest)) = tool.split_first() else {
        return false;
    };
    let first = rest.iter().find(|word| !word.starts_with(['-', '+']));
    MAKES_CODE.contains(name)
        || says_so(name)
        || (*name == "svelte-kit" && first == Some(&"sync"))
        || (!ONLY_CHECKS.contains(name) && first.is_some_and(|word| says_so(word)))
}

/// Whether a command only puts programs on the `PATH`, as people do in front of a check when
/// their shell does not: `source ~/.nvm/nvm.sh`, `eval "$(fnm env)"`.
pub fn finds_programs(words: &[&str]) -> bool {
    const SCRIPTS: &[&str] = &[
        "/.cargo/env",
        "/nvm.sh",
        "/asdf.sh",
        "/bin/activate",
        "/sdkman-init.sh",
    ];
    // Each with the word that makes it print such a script.
    const PRINTS_ONE: &[(&str, &str)] = &[
        ("brew", "shellenv"),
        ("fnm", "env"),
        ("goenv", "init"),
        ("jenv", "init"),
        ("mise", "activate"),
        ("nodenv", "init"),
        ("opam", "env"),
        ("phpenv", "init"),
        ("pyenv", "init"),
        ("rbenv", "init"),
    ];
    match words {
        ["source" | "." | "\\.", script] => {
            let script = unquoted(script);
            SCRIPTS.iter().any(|known| script.ends_with(known))
        }
        ["eval", given] => {
            let inside = unquoted(given)
                .strip_prefix("$(")
                .and_then(|rest| rest.strip_suffix(')'));
            let words: Vec<&str> = inside.unwrap_or("").split_whitespace().collect();
            let plain = |word: &&str| !word.contains([';', '&', '|', '$', '`', '(', '<', '>']);
            words.iter().all(plain)
                && matches!(words[..], [program, sub, ..]
                    if PRINTS_ONE.contains(&(base(program), sub)))
        }
        _ => false,
    }
}

/// Variables by which programs are found.
const WHERE_PROGRAMS_ARE: &[&str] = &[
    "ASDF_DATA_DIR",
    "ASDF_DIR",
    "BUN_INSTALL",
    "CARGO_HOME",
    "DENO_INSTALL",
    "FNM_DIR",
    "HOMEBREW_PREFIX",
    "NVM_DIR",
    "N_PREFIX",
    "PATH",
    "PNPM_HOME",
    "PYENV_ROOT",
    "RBENV_ROOT",
    "RUSTUP_HOME",
    "SDKMAN_DIR",
    "VOLTA_HOME",
];

/// Variables that the service asks the session of a check for.
const ASKED_FOR: &[&str] = &[
    "CARGO_INCREMENTAL",
    "CARGO_TERM_COLOR",
    "CI",
    "COLUMNS",
    "FORCE_COLOR",
    "LANG",
    "LC_ALL",
    "NODE_ENV",
    "NODE_OPTIONS",
    "NO_COLOR",
    "RUSTFLAGS",
    "RUST_BACKTRACE",
    "RUST_MIN_STACK",
    "TERM",
    "TZ",
];

/// Whether a word of an `export` changes nothing for a check that is sent: it says where programs
/// are, which the check finds out itself, or it is one of those that the service asks the
/// session for, and that a check started by the same shell has.
pub fn goes_along(word: &str) -> bool {
    let name = word.split('=').next().unwrap_or(word);
    WHERE_PROGRAMS_ARE.contains(&name) || is_asked_for(word)
}

/// Whether a check wants the variable `name` from the session it is typed in: to find the same
/// programs, or because the service asks for it.
pub fn is_for_a_check(name: &str) -> bool {
    WHERE_PROGRAMS_ARE.contains(&name) || ASKED_FOR.contains(&name)
}

/// Whether `NAME=value` is one of those that the service asks the session for, with a value that
/// means the same on any machine.
pub fn is_asked_for(word: &str) -> bool {
    let (name, value) = word.split_once('=').unwrap_or((word, ""));
    let value = unquoted(value);
    let is_about_here = value.starts_with(['/', '~'])
        || [" /", "=/", "$", "`"]
            .iter()
            .any(|sign| value.contains(sign));
    ASKED_FOR.contains(&name) && !is_about_here
}

/// Whether a command puts a project's packages in place, which the service does by itself.
pub fn installs(words: &[&str]) -> bool {
    match words {
        ["yarn"] => true,
        [program, sub, ..] => matches!(
            (*program, *sub),
            ("npm", "ci" | "install" | "i")
                | ("pnpm" | "yarn" | "bun", "install" | "i")
                | ("uv", "sync")
                | ("poetry" | "pip" | "pip3", "install")
                | ("cargo", "fetch")
                | ("go", "mod")
        ),
        _ => false,
    }
}

/// Whether a command looks at what is there and changes nothing.
pub fn only_looks(words: &[&str]) -> bool {
    const LOOKS: &[&str] = &[
        "basename", "cat", "clear", "date", "df", "diff", "dirname", "du", "file", "id", "jq",
        "ls", "nproc", "printenv", "ps", "pwd", "readlink", "realpath", "seq", "sleep", "stat",
        "type", "uname", "uptime", "which", "whoami",
    ];
    const IN_GIT: &[&str] = &[
        "blame",
        "describe",
        "diff",
        "log",
        "ls-files",
        "rev-parse",
        "show",
        "shortlog",
        "status",
    ];
    let changes = |word: &&str| word.starts_with("-exec") || matches!(*word, "-delete" | "-ok");
    let to_a_file = |word: &&str| word.starts_with("-fprint") || word.starts_with("--output");
    match words {
        ["git", rest @ ..] => {
            let sub = rest.iter().find(|word| !word.starts_with('-'));
            sub.is_some_and(|sub| IN_GIT.contains(sub)) && !rest.iter().any(to_a_file)
        }
        ["find", rest @ ..] => !rest.iter().any(|word| changes(word) || to_a_file(word)),
        [_, "--version" | "-v" | "-V"] => true,
        [name, ..] => LOOKS.contains(&base(name)),
        // It sets a variable.
        [] => false,
    }
}

/// Whether a command clears the way for a build's files (`rm -rf dist`), or puts files
/// somewhere itself.
pub fn prepares_files(words: &[&str]) -> bool {
    let brings_sources = words.first() == Some(&"git");
    !(only_looks(words) || brings_sources || installs(words))
}

/// Whether a folder is one that builds write to, by its name.
pub fn is_an_output_folder(path: &str) -> bool {
    let path = unquoted(path).trim_end_matches('/');
    OUTPUT_FOLDERS.contains(&base(path))
}

/// Whether a command is a build: it is there to make files.
pub fn builds(text: &str) -> bool {
    line::commands(text).iter().any(|words| is_build(words))
}

/// Whether a command may leave files that another one reads: a build, a compiler that writes
/// what it made, a report.
pub fn makes_files(text: &str, folder: Option<&Path>) -> bool {
    line::commands(text).iter().any(|words| {
        runs_one(words, folder, &|words| {
            let tool = tool_words(words);
            let emits = matches!(
                tool.first(),
                Some(&("tsc" | "vue-tsc" | "tsgo" | "babel" | "swc"))
            ) && !has_option(&tool, &["--noEmit"]);
            let results =
                matches!(tool[..], ["playwright", "test", ..]) || has_option(&tool, &["--cov"]);
            emits || results || reports(words) || is_build(words)
        })
    })
}

/// Whether a check may read files that a build made before it, so that it matters where the
/// last build ran.
pub fn reads_builds(text: &str, folder: Option<&Path>) -> bool {
    let many = folder.is_some_and(is_a_workspace);
    line::commands(text).iter().any(|words| {
        runs_one(words, folder, &|words| {
            // What a script runs is asked for itself.
            if words.is_empty()
                || Script::read(words).is_some_and(|script| !script.is_unknown(folder))
            {
                return false;
            }
            let tool = tool_words(words);
            let checks_types = matches!(
                tool.first(),
                Some(&("tsc" | "vue-tsc" | "tsgo" | "svelte-check"))
            );
            let looks = tool
                .first()
                .is_some_and(|tool| LOOKS_AT_SOURCES.contains(tool) || line::is_filter(tool));
            // The packages of a workspace read each other's built types.
            !(looks || (checks_types && !many))
        })
    })
}

/// Whether a folder is in a checkout of several packages that depend on one another.
fn is_a_workspace(folder: &Path) -> bool {
    let holds = |folder: &Path, file: &str, sign: &str| {
        std::fs::read_to_string(folder.join(file)).is_ok_and(|text| text.contains(sign))
    };
    let top = checkouts::checkout_of(folder).unwrap_or(folder);
    folder
        .ancestors()
        .take_while(|one| one.starts_with(top))
        .any(|one| {
            one.join("pnpm-workspace.yaml").exists()
                || one.join("lerna.json").exists()
                || holds(one, "package.json", "\"workspaces\"")
                || holds(one, "tsconfig.json", "\"references\"")
        })
}

/// Whether a check leaves a report somebody may look for.
pub fn leaves_a_report(text: &str) -> bool {
    line::commands(text).iter().any(|words| reports(words))
}

fn reports(words: &[&str]) -> bool {
    has_option(words, &["--coverage"])
}

/// Whether `is_so` holds for a command, or for one that the script it names runs in turn.
fn runs_one(words: &[&str], folder: Option<&Path>, is_so: &dyn Fn(&[&str]) -> bool) -> bool {
    if is_so(words) {
        return true;
    }
    let Some(script) = Script::read(words) else {
        return false;
    };
    let packages = script.packages(folder).into_iter();
    let mut open: Vec<(Package, String)> =
        packages.map(|one| (one, script.name.to_string())).collect();
    let mut seen: Vec<(PathBuf, String)> = Vec::new();
    while let Some((package, name)) = open.pop() {
        let this = (package.folder.clone(), name.clone());
        if seen.len() >= MOST_SCRIPTS || seen.contains(&this) {
            continue;
        }
        seen.push(this);
        for words in line::commands(package.script(&name).unwrap_or("")) {
            if is_so(&words) {
                return true;
            }
            let more = scripts_run_by(&words, &package).into_iter();
            open.extend(more.map(|(package, name, _)| (package, name)));
        }
    }
    false
}

/// The script of a package that a command runs, by its name, and what it is given.
pub fn script_of<'a>(words: &[&'a str]) -> Option<(&'a str, Vec<&'a str>)> {
    Script::read(words).map(|script| (script.name, script.more))
}

/// The program a command runs, without what only starts it.
pub fn program(text: &str) -> String {
    let words = line::commands(text).into_iter().next().unwrap_or_default();
    tool_words(&words).first().unwrap_or(&"").to_string()
}

/// What on a command looks like a secret, in words. Such a command is not sent.
pub fn secret_in(text: &str) -> Option<String> {
    secrets(text).into_iter().next().map(|(_, what)| what)
}

/// A command as it may be written down: what looks like a secret in it is left out.
pub fn masked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (value, _) in secrets(text) {
        out.push_str(&text[at..value.start]);
        out.push('…');
        at = value.end;
    }
    out.push_str(&text[at..]);
    out
}

/// Where secrets stand in `text`, each with what it is: the value of a variable or an option
/// with a telling name, or a word that begins as such keys do.
fn secrets(text: &str) -> Vec<(Range<usize>, String)> {
    let variables = line::variables(text);
    let mut found = Vec::new();
    for words in line::words_in(text) {
        for (at, word) in words.iter().enumerate() {
            let whole = &text[word.clone()];
            let (name, value) = match whole.split_once('=') {
                Some((name, value)) => (name, word.end - value.len()..word.end),
                // `--token x`, and not what stands behind a bare `--`.
                None => {
                    let before = at.checked_sub(1).map_or("", |at| &text[words[at].clone()]);
                    let is_option =
                        before.starts_with("--") && before.len() > 2 && !before.contains('=');
                    (if is_option { before } else { "" }, word.clone())
                }
            };
            let telling = variables.contains(word) || name.starts_with("--");
            let secret = unquoted(&text[value.clone()]);
            if is_a_key(secret) || (telling && is_secret(name, secret)) {
                let what = if name.is_empty() {
                    "a word of the command".to_string()
                } else {
                    format!("the value of {name}")
                };
                found.push((value, what));
            }
        }
    }
    found
}

/// Whether a word is a key, by how it begins.
fn is_a_key(word: &str) -> bool {
    KEYS_BEGIN.iter().any(|start| {
        word.strip_prefix(start)
            .is_some_and(|rest| rest.len() >= 8 && !is_a_word(rest))
    })
}

/// What people write where a secret stands when none is needed: `test`, `dummy-key`.
fn is_a_word(value: &str) -> bool {
    value
        .chars()
        .all(|c| c.is_ascii_lowercase() || matches!(c, '-' | '_'))
}

/// Whether a value is a secret, going by the name of its variable or option and by how it
/// looks.
fn is_secret(name: &str, value: &str) -> bool {
    let logs_in = value.split("://").skip(1).any(|rest| {
        let place = rest.split(['/', '?', '#']).next().unwrap_or("");
        place
            .split_once('@')
            .is_some_and(|(login, _)| login.contains(':') || login.len() >= 8)
    });
    if logs_in {
        return true;
    }
    if value.starts_with('$') || is_a_word(value) || is_made_public(name, value) {
        return false;
    }
    let name = name
        .trim_start_matches('-')
        .replace('-', "_")
        .to_ascii_uppercase();
    let parts: Vec<&str> = name.split('_').collect();
    let has = |words: &[&str]| parts.iter().any(|part| words.contains(part));
    let password = name.contains("PASSWORD")
        || name.contains("PASSWD")
        || has(&["PASS"])
        || (parts.len() > 1 && has(&["PWD"]));
    // What is no name at all is not forwarded either, and says nothing. Neither does the name
    // of a server (`KEYCLOAK_URL`).
    let is_a_name = !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let is_a_place = value.contains("://") && has(&["URL", "URI", "HOST", "ENDPOINT", "ORIGIN"]);
    let telling = (is_a_name && !is_a_place && !env_name_forwardable(&name))
        || has(&["PAT", "DSN", "WEBHOOK", "CREDS", "BEARER", "JWT"]);
    password || (telling && value.len() >= 8)
}

/// Whether a value with a telling name is one that everybody may see: a key that a tool
/// builds into a page, the name of a cache.
fn is_made_public(name: &str, value: &str) -> bool {
    let name = name.to_ascii_uppercase();
    name.contains("PUBLIC")
        || name.contains("CACHE_KEY")
        || ["VITE_", "REACT_APP_", "GATSBY_"]
            .iter()
            .any(|start| name.starts_with(start))
        || value.starts_with("pk_")
}

/// The variables set in front of a command.
fn variables<'a, 'b>(words: &'b [&'a str]) -> impl Iterator<Item = &'b &'a str> {
    let starters = ["env", "cross-env"];
    words
        .iter()
        .take_while(move |word| is_assignment(word) || starters.contains(*word))
        .filter(|word| is_assignment(word))
}

fn unquoted(word: &str) -> &str {
    word.trim_matches(['\'', '"'])
}

fn is_no(value: &str) -> bool {
    matches!(value, "false" | "0" | "no" | "off" | "never" | "none")
}

/// Whether one of `options` is given, and not switched off by its value.
fn has_option(words: &[&str], options: &[&str]) -> bool {
    value_of(words, options).is_some()
}

/// The value of the first of `options` that is given, empty when it has none. An option that
/// is switched off is not given.
fn value_of<'a>(words: &[&'a str], options: &[&str]) -> Option<&'a str> {
    words.iter().enumerate().find_map(|(at, word)| {
        let (name, value) = word
            .split_once('=')
            .map_or((*word, None), |(name, value)| (name, Some(value)));
        let next = || words.get(at + 1).copied().unwrap_or("");
        let value = value.unwrap_or_else(next);
        (options.contains(&name) && !is_no(value)).then_some(value)
    })
}

/// A program's name without its folder.
fn base(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

/// A command from its tool on: without the variables, the time limit and the program that only
/// starts it (`npx`, `uv run`, `python -m`), and without the folder of the tool.
pub fn tool_words<'a>(words: &[&'a str]) -> Vec<&'a str> {
    let mut rest = words;
    let options = |words: &[&str]| {
        words
            .iter()
            .take_while(|word| word.starts_with('-'))
            .count()
    };
    while let Some(first) = rest.first() {
        if is_assignment(first) {
            rest = &rest[1..];
            continue;
        }
        let starter = match (base(first), rest.get(1).copied().unwrap_or("")) {
            ("timeout", _) => 2 + options(&rest[1..]),
            ("env" | "cross-env" | "nice" | "nohup" | "corepack" | "npx" | "bunx" | "pnpx", _) => {
                1 + options(&rest[1..])
            }
            ("npm" | "pnpm" | "yarn" | "bun", "exec" | "x" | "dlx")
            | ("uv" | "poetry" | "pdm" | "pipenv" | "hatch" | "rye", "run")
            | ("bundle", "exec") => 2 + options(&rest[2..]),
            ("python" | "python3", "-m") => 2,
            _ => break,
        };
        rest = rest.get(starter..).unwrap_or(&[]);
    }
    let mut words = rest.to_vec();
    if let Some(tool) = words.first_mut() {
        *tool = base(tool);
    }
    words
}

/// Whether the name of a script or a task says that it builds. A path says nothing.
fn names_a_build(name: &str) -> bool {
    !name.contains(['/', '.'])
        && name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| BUILDS.contains(&part))
}

fn is_build(words: &[&str]) -> bool {
    if let Some(script) = Script::read(words) {
        return names_a_build(script.name);
    }
    let tool = tool_words(words);
    let Some((name, rest)) = tool.split_first() else {
        return false;
    };
    let mut plain = rest.iter().filter(|word| !word.starts_with(['-', '+']));
    match *name {
        "webpack" | "rollup" | "tsup" | "esbuild" => true,
        "tsc" | "tsgo" => has_option(&tool, &["-b", "--build"]),
        // Each word that is no option is something to make.
        "make" | "just" | "task" | "ant" | "rake" | "mvn" | "mvnw" | "gradle" | "gradlew"
        | "turbo" | "lerna" => plain.any(|word| {
            // `assembleDebug`, `compileJava`.
            names_a_build(word) || BUILDS.iter().any(|build| word.starts_with(build))
        }),
        "nx" => {
            let target = value_of(rest, &["-t", "--target", "--targets"]);
            let mut named = plain.filter(|word| **word != "run");
            target.is_some_and(names_a_build)
                || named.next().is_some_and(|word| names_a_build(word))
        }
        name => names_a_build(name) || plain.next().is_some_and(|word| names_a_build(word)),
    }
}

/// Whether a command only checks, or builds: a file it writes is a thing beside it.
fn is_check_or_build(words: &[&str]) -> bool {
    let tool = tool_words(words);
    tool.first().is_some_and(|tool| ONLY_CHECKS.contains(tool)) || is_build(words)
}

/// What the variables in front of it say.
fn of_variables(words: &[&str]) -> Option<Why> {
    variables(words).find_map(|word| {
        let (name, value) = word.split_once('=')?;
        let value = unquoted(value);
        if value.contains('$') || THIS_MACHINE.iter().any(|host| value.contains(host)) {
            return Some(Why::OnlyHere);
        }
        if value.is_empty() || is_no(value) || name.starts_with("NO_") {
            return None;
        }
        let name = name.to_ascii_uppercase();
        let speaks_of = |words: &[&str]| words.iter().any(|word| name.contains(word));
        if speaks_of(&["UPDATE", "REGENERATE", "BLESS", "OVERWRITE", "RECORD"]) {
            return Some(Why::ChangesFiles);
        }
        matches!(name.as_str(), "PWDEBUG" | "HEADED").then_some(Why::KeepsRunning)
    })
}

/// What its options and its program say.
fn of_options(words: &[&str]) -> Option<Why> {
    let has = |word: &str| words.contains(&word);
    let is = |names: &[&str]| words.iter().any(|word| names.contains(&base(word)));
    let tool = tool_words(words);
    // For mocha it is the kind of its tests (`--ui tdd`).
    let ui = tool.first() != Some(&"mocha") && has_option(words, &["--ui"]);
    let watches = ui
        || has_option(words, KEEPS_RUNNING)
        || (has("-w") && is(WATCHES_WITH_W))
        || (is(&["playwright"]) && has_option(words, &["--debug"]))
        || (tool.first() == Some(&"go") && has_option(words, &["-fuzz", "--fuzz"]));
    if watches || watches_unasked(words) {
        return Some(Why::KeepsRunning);
    }
    let rewrites = REWRITES.iter().any(|(names, only_looks)| {
        tool.starts_with(names) && !tool.iter().any(|word| only_looks.contains(word))
    });
    let records = |option: &str| value_of(words, &[option]).is_some_and(|how| !how.is_empty());
    if rewrites
        || (has("-w") && is(WRITES_WITH_W))
        || has_option(words, CHANGES_FILES)
        || records("--inline-snapshot")
        || records("--record-mode")
    {
        return Some(Why::ChangesFiles);
    }
    let asks_git = tool.first().is_some_and(|tool| ASKS_GIT.contains(tool))
        || matches!(tool[..], ["nx", "affected", ..]);
    if asks_git || has_option(words, ASKS_THE_PAST) {
        return Some(Why::OnlyHere);
    }
    None
}

/// Test programs that watch unless they are told not to.
fn watches_unasked(words: &[&str]) -> bool {
    let watches = [
        ["react-scripts", "test"],
        ["ng", "test"],
        ["karma", "start"],
    ];
    let told = |word: &&str| {
        matches!(*word, "CI=true" | "CI=1" | "--single-run" | "--no-watch")
            || ["--watch=", "--watchAll="]
                .iter()
                .any(|option| word.strip_prefix(option).is_some_and(is_no))
    };
    words
        .windows(2)
        .any(|pair| watches.iter().any(|one| pair == one))
        && !words.iter().any(told)
}

/// Whether it is asked, in so many words, for a file.
fn of_files(words: &[&str]) -> Option<Why> {
    let has = |word: &str| words.contains(&word);
    let nowhere = |value: &str| value == "/dev/null";
    let names_a_file = WRITES_A_FILE.iter().any(|option| {
        // For pytest it sets an option, for svelte-check it is how the output looks.
        let runs = |name: &str| words.iter().any(|word| base(word) == name);
        let other =
            (*option == "-o" && runs("pytest")) || (*option == "--output" && runs("svelte-check"));
        !other && value_of(words, &[option]).is_some_and(|value| !nowhere(value))
    });
    let report = words.iter().enumerate().any(|(at, word)| {
        let (name, value) = word
            .split_once('=')
            .unwrap_or((word, words.get(at + 1).copied().unwrap_or("")));
        name.starts_with("--") && name.ends_with("-report") && !value.starts_with("term")
    });
    // `go build` leaves a program in the folder when it is given one package that is one.
    let program = words.windows(2).any(|pair| pair == ["go", "build"])
        && !words.iter().any(|word| word.ends_with("..."))
        && !value_of(words, &["-o"]).is_some_and(nowhere);
    let go_test = words.windows(2).any(|pair| pair == ["go", "test"]);
    let go_file = go_test
        && words.iter().any(|word| {
            let name = word.trim_start_matches('-').split('=').next().unwrap_or("");
            word.starts_with('-') && (GO_WRITES_A_FILE.contains(&name) || *word == "-c")
        });
    let trace = has("playwright") && has_option(words, &["--trace"]);
    (names_a_file || report || program || go_file || trace).then_some(Why::WritesAFile)
}

/// Whether it names a place the service does not have: this machine's address, a path that
/// leads out of the checkout, or a program the checkout itself names by such a path.
fn of_places(words: &[&str], folder: Option<&Path>) -> Option<Why> {
    let program = words.iter().take_while(|word| is_assignment(word)).count();
    let given = words.iter().skip(program + 1).flat_map(|word| {
        let value = word.split_once('=').map(|(_, value)| value);
        [Some(*word), value].into_iter().flatten().map(unquoted)
    });
    let leads_out = |path: &str| {
        let Some(folder) = folder else {
            return path.starts_with('/') && !path.starts_with("/dev/") && Path::new(path).exists();
        };
        let full = plain_path(&folder.join(path));
        let inside = checkouts::checkout_of(folder).is_some_and(|root| full.starts_with(root));
        let names_a_place = path.starts_with('/') || path.split('/').any(|part| part == "..");
        names_a_place && !inside && !full.starts_with("/dev") && full.exists()
    };
    let elsewhere = |word: &str| {
        word.starts_with("~/")
            || THIS_MACHINE.iter().any(|host| word.contains(host))
            || leads_out(word)
    };
    if given.into_iter().any(elsewhere) {
        return Some(Why::OnlyHere);
    }
    let tool = tool_words(words);
    let named = |tool: &str| folder.is_some_and(|folder| own_programs::names_one(tool, folder));
    (tool.first().is_some_and(|tool| named(tool))).then_some(Why::OnlyHere)
}

/// `path` without its `.` and `..`, which are not asked of the file system.
fn plain_path(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                plain.pop();
            }
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

/// What the script it runs says.
fn of_script(words: &[&str], folder: Option<&Path>) -> Option<Why> {
    let script = Script::read(words)?;
    let packages = script.packages(folder);
    if packages.is_empty() {
        return script
            .name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| TELLING_NAMES.contains(&part))
            .then_some(Why::OnlyHere);
    }
    let mut seen = Vec::new();
    packages
        .iter()
        .find_map(|package| of_scripts(script.name, &script.more, package, &mut seen))
}

/// Go through a script of a package, what runs before and after it, and the scripts it runs in
/// turn, also those of other packages.
fn of_scripts(
    name: &str,
    more: &[&str],
    package: &Package,
    seen: &mut Vec<(PathBuf, String)>,
) -> Option<Why> {
    let this = (package.folder.clone(), name.to_string());
    if seen.len() >= MOST_SCRIPTS || seen.contains(&this) {
        return None;
    }
    seen.push(this);
    for part in [
        format!("pre{name}"),
        name.to_string(),
        format!("post{name}"),
    ] {
        let Some(text) = package.script(&part) else {
            continue;
        };
        let commands = line::commands(text);
        let count = commands.len();
        // What is made on the way serves what comes after it in the same script. What is made
        // last is what the script is for.
        let talks = |words: &Vec<&str>| matches!(words.first(), Some(&("echo" | "printf")));
        let last = commands.iter().rposition(|words| !talks(words));
        let its_purpose = |index: usize| part != format!("pre{name}") && last == Some(index);
        for (index, mut words) in commands.into_iter().enumerate() {
            if part == name && index + 1 == count {
                words.extend(more);
            }
            if let Some(why) = of_variables(&words).or_else(|| of_options(&words)) {
                return Some(why);
            }
            let asks_git = |word: &&str| word.contains("$(git ") || word.contains("`git ");
            if words
                .iter()
                .any(|word| USES_THIS_MACHINE.contains(word) || asks_git(word))
            {
                return Some(Why::OnlyHere);
            }
            if its_purpose(index) {
                if makes_code(&words) {
                    return Some(Why::ChangesFiles);
                }
                let beside_it = is_check_or_build(&words) || names_a_build(name);
                if let Some(why) = of_files(&words).filter(|_| !beside_it) {
                    return Some(why);
                }
            }
            for (package, script, more) in scripts_run_by(&words, package) {
                if let Some(why) = of_scripts(&script, &more, &package, seen) {
                    return Some(why);
                }
            }
        }
    }
    None
}

/// The scripts that a command in a script of `package` runs in turn: whose they are, their
/// names, and what they are given.
fn scripts_run_by<'a>(
    words: &[&'a str],
    package: &Package,
) -> Vec<(Package, String, Vec<&'a str>)> {
    if let Some(script) = Script::read(words) {
        let packages = script.packages(Some(&package.folder)).into_iter();
        let has_it = packages.filter(|one| one.scripts.contains_key(script.name));
        return has_it
            .map(|one| (one, script.name.to_string(), script.more.clone()))
            .collect();
    }
    let tool = tool_words(words);
    let Some((name, given)) = tool.split_first() else {
        return Vec::new();
    };
    // Those that run a script of every package, or start several of the same one.
    let packages = match *name {
        "turbo" | "lerna" | "nx" | "wsrun" => packages::all_around(&package.folder),
        "npm-run-all" | "npm-run-all2" | "run-s" | "run-p" | "concurrently" => {
            vec![package.clone()]
        }
        _ => return Vec::new(),
    };
    let mut found = Vec::new();
    for package in packages {
        for word in given {
            let word = unquoted(word).trim_start_matches("npm:");
            // `--target=lint`, `--targets=lint,test`, `web:lint`, `web#lint`.
            let word = match word.split_once('=') {
                Some((option, value)) if option.starts_with("--target") => value,
                _ => word,
            };
            let of_a_package = matches!(*name, "nx" | "turbo")
                .then(|| word.split([',', ':', '#']))
                .into_iter()
                .flatten();
            // A command of its own, in quotes.
            let inner: Vec<&'a str> = word.split_whitespace().collect();
            if inner.len() > 1 {
                found.extend(scripts_run_by(&inner, &package));
                continue;
            }
            let parts: Vec<&str> = of_a_package.collect();
            let goes_by = |key: &&String| match word.strip_suffix('*') {
                Some(start) => key.starts_with(start),
                None => *key == word || parts.contains(&key.as_str()),
            };
            let keys: Vec<String> = package.scripts.keys().filter(goes_by).cloned().collect();
            found.extend(
                keys.into_iter()
                    .map(|key| (package.clone(), key, Vec::new())),
            );
        }
    }
    found
}

#[cfg(test)]
#[path = "purpose_tests.rs"]
mod tests;
