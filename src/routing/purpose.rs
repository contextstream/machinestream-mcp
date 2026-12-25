//! What a check does beside checking, and why that keeps it on this machine.
//!
//! The service says which commands it takes. Some of them are about this machine all the same:
//! `jest --watch` waits for the files here to change, `eslint --fix` changes them, a check
//! may name a file outside the checkout, and a `test` script may start a container. This is
//! read from the words of a command and, when it names a script of a package, from that
//! script. It is a guess in one direction only: at worst a check runs here, as it was typed.

use std::path::{Component, Path, PathBuf};

use mcp_client::frames::env_name_forwardable;
use serde_json::{Map, Value};

use super::line::{self, is_assignment};
use super::Why;
use crate::own_programs;

/// Options that keep a check running until somebody stops it, or open a window for somebody.
const KEEPS_RUNNING: &[&str] = &[
    "--watch",
    "--watchAll",
    "--watch-all",
    "--looponfail",
    "--ui",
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

/// Parts of a script's name that say the same, for a script that cannot be read.
const TELLING_NAMES: &[&str] = &[
    "watch", "fix", "write", "update", "open", "headed", "debug", "dev", "deploy", "publish",
    "release", "docker",
];

/// What a command is called that is there to make files.
const BUILDS: &[&str] = &["build", "bundle", "compile", "package", "assemble"];

/// Why `text`, typed in `folder`, belongs on this machine although the service takes it.
pub fn of(text: &str, folder: Option<&Path>) -> Option<Why> {
    let mut folder = folder.map(Path::to_path_buf);
    for words in line::commands(text) {
        if let ["cd", to] = words[..] {
            folder = folder.map(|folder| folder.join(to));
            continue;
        }
        let why = of_variables(&words)
            .or_else(|| of_options(&words))
            .or_else(|| of_files(&words))
            .or_else(|| of_places(&words, folder.as_deref()))
            .or_else(|| of_script(&words, folder.as_deref()));
        if why.is_some() {
            return why;
        }
    }
    None
}

/// Whether a command writes code that others are built from. What it writes is often ignored
/// by git, and then only this machine has it.
pub fn generates(words: &[&str]) -> bool {
    words.iter().any(|word| {
        !word.starts_with('-')
            && (word.contains("generate")
                || word.contains("codegen")
                || word.contains("typegen")
                || matches!(
                    *word,
                    "gen" | "protoc" | "sqlc" | "openapi-typescript" | "orval" | "quicktype"
                ))
    }) || words.windows(2).any(|pair| pair == ["svelte-kit", "sync"])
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

/// Whether a command is a build: it is there to make files.
pub fn builds(text: &str) -> bool {
    line::commands(text).iter().any(|words| is_build(words))
}

/// Whether a command may leave files that another one reads: a build, a compiler that writes
/// what it made, a report.
pub fn makes_files(text: &str, folder: Option<&Path>) -> bool {
    line::commands(text)
        .iter()
        .any(|words| leaves_files(words, folder, &mut Vec::new()))
}

/// Whether a check leaves a report somebody may look for.
pub fn leaves_a_report(text: &str) -> bool {
    line::commands(text).iter().any(|words| reports(words))
}

fn reports(words: &[&str]) -> bool {
    has_option(words, &["--coverage"])
}

/// The program a command runs, without what only starts it.
pub fn program(text: &str) -> String {
    let words = line::commands(text).into_iter().next().unwrap_or_default();
    tool_words(&words).first().unwrap_or(&"").to_string()
}

/// The variable of a command that holds what looks like a secret. Such a command is not sent.
pub fn secret_in(text: &str) -> Option<String> {
    let holds_one = |word: &&&str| {
        word.split_once('=')
            .is_some_and(|(name, value)| is_secret(name, unquoted(value)))
    };
    line::commands(text).iter().find_map(|words| {
        let word = variables(words).find(holds_one)?;
        Some(word.split('=').next()?.to_string())
    })
}

/// A command as it may be written down: what looks like a secret in it is left out.
pub fn masked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for word in line::variables(text) {
        let (name, value) = text[word.clone()].split_once('=').unwrap_or_default();
        if is_secret(name, unquoted(value)) {
            out.push_str(&text[at..word.start]);
            out.push_str(&format!("{name}=…"));
            at = word.end;
        }
    }
    out.push_str(&text[at..]);
    out
}

/// Whether a value is a secret, going by its variable's name and by how it looks. A word in
/// small letters (`test`, `dummy-key`) is what people write when none is needed.
fn is_secret(name: &str, value: &str) -> bool {
    let a_word = value
        .chars()
        .all(|c| c.is_ascii_lowercase() || matches!(c, '-' | '_'));
    let has_login = value.split("://").skip(1).any(|rest| {
        let place = rest.split(['/', '?', '#']).next().unwrap_or("");
        place
            .split_once('@')
            .is_some_and(|(login, _)| login.contains(':'))
    });
    has_login || (!env_name_forwardable(name) && value.len() >= 8 && !a_word)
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
fn tool_words<'a>(words: &[&'a str]) -> Vec<&'a str> {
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

/// [`makes_files`] for one command, and for the script it runs.
fn leaves_files(words: &[&str], folder: Option<&Path>, seen: &mut Vec<String>) -> bool {
    const MOST: usize = 24;
    let tool = tool_words(words);
    let emits = matches!(
        tool.first(),
        Some(&("tsc" | "vue-tsc" | "tsgo" | "babel" | "swc"))
    ) && !has_option(&tool, &["--noEmit"]);
    let results = matches!(tool[..], ["playwright", "test", ..])
        || has_option(&tool, &["--cov"])
        || reports(words);
    if emits || results || is_build(words) {
        return true;
    }
    let Some(script) = Script::read(words) else {
        return false;
    };
    if seen.len() >= MOST || seen.iter().any(|one| one == script.name) {
        return false;
    }
    seen.push(script.name.to_string());
    let scripts = script.neighbours(folder).unwrap_or_default();
    let text = scripts.get(script.name).and_then(Value::as_str);
    let mut commands = line::commands(text.unwrap_or("")).into_iter();
    commands.any(|words| leaves_files(&words, folder, seen))
}

/// What the variables in front of it say.
fn of_variables(words: &[&str]) -> Option<Why> {
    variables(words).find_map(|word| {
        let (name, value) = word.split_once('=')?;
        let value = unquoted(value);
        if is_secret(name, value) {
            return Some(Why::Secret);
        }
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
    let watches = has_option(words, KEEPS_RUNNING)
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
        || generates(words)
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
        // For pytest it sets an option.
        let other = *option == "-o" && words.iter().any(|word| word.ends_with("pytest"));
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
        let inside = own_programs::checkout_of(folder).is_some_and(|root| full.starts_with(root));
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
    let named = |tool: &str| folder.is_some_and(|folder| own_programs::named_for(tool, folder));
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

/// A script a package manager is asked to run.
struct Script<'a> {
    name: &'a str,
    /// What it is given.
    more: Vec<&'a str>,
    /// Its package's folder, when the line names one.
    folder: Option<&'a str>,
    /// It is another package's, and only the package manager knows where that is.
    elsewhere: bool,
}

impl<'a> Script<'a> {
    fn read(words: &[&'a str]) -> Option<Self> {
        let mut rest = words.iter().copied().skip_while(|word| is_assignment(word));
        let mut manager = rest.next()?;
        if manager == "timeout" {
            rest.next();
            manager = rest.next()?;
        }
        if manager == "corepack" {
            manager = rest.next()?;
        }
        if !matches!(manager, "npm" | "pnpm" | "yarn" | "bun") {
            return None;
        }
        let mut script = Self {
            name: "",
            more: Vec::new(),
            folder: None,
            elsewhere: false,
        };
        while let Some(word) = rest.next() {
            let (option, value) = word
                .split_once('=')
                .map_or((word, None), |(option, value)| (option, Some(value)));
            // npm takes its own options after the script's name too, up to a `--`.
            let its_own = script.name.is_empty() || manager == "npm";
            match option {
                "-C" | "--dir" | "--prefix" | "--cwd" if its_own => {
                    script.folder = value.or_else(|| rest.next());
                }
                "-r" | "--recursive" | "-ws" | "--workspaces" if its_own => script.elsewhere = true,
                "-w" if its_own && manager != "npm" => script.elsewhere = true,
                "-F" | "--filter" | "-w" | "--workspace" if its_own => {
                    script.elsewhere = true;
                    if value.is_none() {
                        rest.next();
                    }
                }
                "workspace" if script.name.is_empty() => {
                    script.elsewhere = true;
                    rest.next();
                }
                "--" if manager == "npm" => {
                    script.more.extend(rest);
                    break;
                }
                _ if !script.name.is_empty() => script.more.push(word),
                "run" | "run-script" => {}
                "exec" | "x" | "dlx" => return None,
                _ if option.starts_with('-') => {}
                _ => script.name = if word == "t" { "test" } else { word },
            }
        }
        (!script.name.is_empty()).then_some(script)
    }

    /// The scripts of its package: of the nearest `package.json`, as the package manager
    /// finds it.
    fn neighbours(&self, folder: Option<&Path>) -> Option<Map<String, Value>> {
        let folder = folder.filter(|_| !self.elsewhere)?;
        let folder = self
            .folder
            .map_or_else(|| folder.into(), |to| folder.join(to));
        let text = folder
            .ancestors()
            .find_map(|folder| std::fs::read(folder.join("package.json")).ok())?;
        let package: Value = serde_json::from_slice(&text).ok()?;
        package.get("scripts")?.as_object().cloned()
    }
}

/// What the script it runs says.
fn of_script(words: &[&str], folder: Option<&Path>) -> Option<Why> {
    let script = Script::read(words)?;
    match script.neighbours(folder) {
        Some(scripts) => of_scripts(script.name, &script.more, &scripts, &mut Vec::new()),
        None => script
            .name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|part| TELLING_NAMES.contains(&part))
            .then_some(Why::OnlyHere),
    }
}

/// Go through a script, what runs before and after it, and the scripts it runs in turn.
fn of_scripts(
    name: &str,
    more: &[&str],
    scripts: &Map<String, Value>,
    seen: &mut Vec<String>,
) -> Option<Why> {
    const MOST: usize = 24;
    if seen.len() >= MOST || seen.iter().any(|one| one == name) {
        return None;
    }
    seen.push(name.to_string());
    for part in [
        format!("pre{name}"),
        name.to_string(),
        format!("post{name}"),
    ] {
        let Some(text) = scripts.get(&part).and_then(Value::as_str) else {
            continue;
        };
        let commands = line::commands(text);
        let last = commands.len();
        for (index, mut words) in commands.into_iter().enumerate() {
            if part == name && index + 1 == last {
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
            // A script that is no check, and no build, is there for the file it writes.
            let tool = tool_words(&words);
            let is_beside_it = tool.first().is_some_and(|tool| ONLY_CHECKS.contains(tool))
                || names_a_build(name)
                || is_build(&words);
            if let Some(why) = of_files(&words).filter(|_| !is_beside_it) {
                return Some(why);
            }
            for word in words {
                let word = word.trim_start_matches("npm:");
                let named: Vec<&String> = match word.strip_suffix('*') {
                    Some(start) => scripts
                        .keys()
                        .filter(|key| key.starts_with(start))
                        .collect(),
                    None => scripts.keys().filter(|key| *key == word).collect(),
                };
                for name in named {
                    if let Some(why) = of_scripts(name, &[], scripts, seen) {
                        return Some(why);
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
#[path = "purpose_tests.rs"]
mod tests;
