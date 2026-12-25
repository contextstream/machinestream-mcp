//! What a check does beside checking, and why that keeps it on this machine.
//!
//! The service says which commands it takes. Some of them are about this machine all the same:
//! `jest --watch` waits for the files here to change, `eslint --fix` changes them, and a
//! `test` script may start a container. This is read from the options of a command and, when
//! it names a script of a package, from that script. It is a guess in one direction only: at
//! worst a check runs here, as it was typed.

use std::path::Path;

use serde_json::{Map, Value};

use super::line::{self, is_assignment};
use super::Why;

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

/// Options that make it change files of the project: what it finds, or what it compares with.
const CHANGES_FILES: &[&str] = &[
    "--fix",
    "--fix-only",
    "--write",
    "--apply",
    "--apply-unsafe",
    "--add-noqa",
    "-u",
    "--update",
    "-update",
    "--updateSnapshot",
    "--update-snapshots",
    "--snapshot-update",
    "--test-update-snapshots",
    "--accept",
    "--suppress-all",
    "--suppress-rule",
    "--prune-suppressions",
];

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
    "-outputdir",
    "-coverprofile",
    "-cpuprofile",
    "-memprofile",
    "-blockprofile",
    "-mutexprofile",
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

/// Parts of a script's name that say the same, for a script that cannot be read.
const TELLING_NAMES: &[&str] = &[
    "watch", "fix", "write", "update", "open", "headed", "debug", "dev", "deploy", "publish",
    "release", "docker",
];

/// Why `text`, typed in `folder`, belongs on this machine although the service takes it.
pub fn of(text: &str, folder: Option<&Path>) -> Option<Why> {
    let mut folder = folder.map(Path::to_path_buf);
    for words in line::commands(text) {
        if let ["cd", to] = words[..] {
            folder = folder.map(|folder| folder.join(to));
            continue;
        }
        let why = of_options(&words)
            .or_else(|| of_files(&words))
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
                || matches!(*word, "gen" | "protoc" | "sqlc"))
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

/// Whether a command leaves files somebody may look for, though it is a check first.
pub fn leaves_files(command: &str) -> bool {
    line::commands(command)
        .iter()
        .any(|words| has_option(words, &["--coverage"]))
}

fn is_no(value: &str) -> bool {
    matches!(value, "false" | "0" | "no" | "off" | "never")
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

/// What its options and its program say.
fn of_options(words: &[&str]) -> Option<Why> {
    let has = |word: &str| words.contains(&word);
    let watches = has_option(words, KEEPS_RUNNING)
        || (has("-w")
            && [
                "tsc", "vue-tsc", "tsgo", "vite", "vitest", "mocha", "rollup",
            ]
            .iter()
            .any(|name| has(name)))
        || (has("playwright") && has_option(words, &["--debug"]));
    if watches || watches_unasked(words) {
        return Some(Why::KeepsRunning);
    }
    if has_option(words, CHANGES_FILES) || generates(words) {
        return Some(Why::ChangesFiles);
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
    let binary = words.windows(2).any(|pair| pair == ["go", "test"]) && has("-c");
    let trace = has("playwright") && has_option(words, &["--trace"]);
    (names_a_file || report || program || binary || trace).then_some(Why::WritesAFile)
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
        let (mut folder, mut elsewhere) = (None, false);
        while let Some(word) = rest.next() {
            let (option, value) = word
                .split_once('=')
                .map_or((word, None), |(option, value)| (option, Some(value)));
            match option {
                "-C" | "--dir" | "--prefix" | "--cwd" => {
                    folder = value.or_else(|| rest.next());
                }
                "-r" | "--recursive" | "-ws" | "--workspaces" => elsewhere = true,
                "-w" if manager != "npm" => elsewhere = true,
                "-F" | "--filter" | "-w" | "--workspace" | "workspace" => {
                    elsewhere = true;
                    if value.is_none() {
                        rest.next();
                    }
                }
                "run" | "run-script" => {}
                "exec" | "x" | "dlx" => return None,
                _ if option.starts_with('-') => {}
                _ => {
                    return Some(Self {
                        name: if word == "t" { "test" } else { word },
                        more: rest.collect(),
                        folder,
                        elsewhere,
                    })
                }
            }
        }
        None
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
            if let Some(why) = of_options(&words) {
                return Some(why);
            }
            if words.iter().any(|word| USES_THIS_MACHINE.contains(word)) {
                return Some(Why::OnlyHere);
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
