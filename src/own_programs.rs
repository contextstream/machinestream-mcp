//! Programs a checkout brings along.
//!
//! A version manager starts the program that the folder it is called in asks for. Mostly that
//! is a version (`node 22`), and the program is one the person installed. But the files that
//! say so may hold a path instead, a script to run first, or variables for the program, and
//! some tools read the project before they have said a word. Then asking a tool for no more
//! than its version starts something of the checkout. A check is let through without a
//! question, so it must not do that.
//!
//! What does harm has too many forms to list. So this module knows what does none: the tools
//! that read nothing of a project, and files with plain versions in them. Nothing here runs
//! anything.

use std::path::{Path, PathBuf};

/// Tools that say their version without reading the project, unless a version
/// manager stands in for them, by their names without a number (`python3.12`).
/// Others read it first: Maven its `.mvn`, Yarn the release it is to start, sbt
/// the options of its Java.
const READS_NO_PROJECT: &[&str] = &[
    "bun",
    "cargo",
    "cc",
    "clang",
    "clippy-driver",
    "cmake",
    "deno",
    "dotnet",
    "elixir",
    "erl",
    "gcc",
    "gem",
    "go",
    "java",
    "javac",
    "ld",
    "ld.lld",
    "lld",
    "mold",
    "node",
    "npm",
    "perl",
    "php",
    "pip",
    "protoc",
    "python",
    "ruby",
    "rustc",
    "rustdoc",
    "rustfmt",
    "swift",
    "zig",
];

/// Files that hold versions, a line for each or one alone.
const LINES_OF_VERSIONS: &[&str] = &[
    ".tool-versions",
    ".go-version",
    ".java-version",
    ".node-version",
    ".nvmrc",
    ".php-version",
    ".python-version",
    ".ruby-version",
    ".swift-version",
];

/// Files that hold versions as TOML, and the table they stand in.
const TABLES_OF_VERSIONS: &[(&str, Option<&str>)] = &[
    ("mise.toml", Some("tools")),
    (".mise.toml", Some("tools")),
    (".prototools", None),
];

/// How the names of a version manager's other files and folders begin. There are
/// too many to read them all, so one is a sign because it is there. `.erlang` is
/// a script that Erlang runs when it starts.
const OTHER_FILES: &[&str] = &["mise", ".mise", ".prototools.", ".erlang"];

/// More files that serve every tool, for [`names_one`].
const MORE_TABLES: &[&str] = &["mise.local.toml", ".mise.local.toml", ".config/mise.toml"];

const RUST: &[&str] = &[
    "rustc",
    "cargo",
    "rustdoc",
    "rustfmt",
    "rustup",
    "clippy-driver",
];

/// The top folder of the checkout `folder` is in.
pub fn checkout_of(folder: &Path) -> Option<&Path> {
    folder
        .ancestors()
        .find(|folder| folder.join(".git").exists())
}

/// The main checkout of the repository whose linked worktree `top` is: its `.git` is a file
/// that names a folder in the main one's.
pub fn main_checkout(top: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(top.join(".git")).ok()?;
    let folder = top.join(text.strip_prefix("gitdir:")?.trim());
    let common = std::fs::read_to_string(folder.join("commondir")).ok()?;
    let common = folder.join(common.trim()).canonicalize().ok()?;
    let main = common.parent().filter(|_| common.ends_with(".git"))?;
    Some(main.to_path_buf())
}

/// Whether the checkout names a program of its own for `tool`, called in `folder`: by its
/// path, so it is on this machine alone.
pub fn names_one(tool: &str, folder: &Path) -> bool {
    let top = checkout_of(folder).unwrap_or(folder);
    let mut folders = folder.ancestors().take_while(|one| one.starts_with(top));
    folders.any(|folder| {
        let read = |file: &str| std::fs::read_to_string(folder.join(file)).unwrap_or_default();
        let tables = TABLES_OF_VERSIONS.iter().map(|(file, _)| file);
        let has_path = |file: &str| read(file).contains("path:");
        let leads = |file: &str| read(file).lines().any(leads_somewhere);
        tables.chain(MORE_TABLES).any(|file| has_path(file))
            || LINES_OF_VERSIONS
                .iter()
                .any(|file| has_path(file) || leads(file))
            || (RUST.contains(&tool)
                && ["rust-toolchain.toml", "rust-toolchain"]
                    .iter()
                    .any(|file| has_toolchain_path(&read(file))))
    })
}

/// Whether what stands where a version should leads to a folder. (`lts/jod` is a version.)
fn leads_somewhere(line: &str) -> bool {
    let line = line.trim();
    line.starts_with(['/', '~']) || line.contains("..")
}

/// `[toolchain] path = "…"`, or a file that is no TOML and holds the path alone.
fn has_toolchain_path(text: &str) -> bool {
    match text.parse::<toml_edit::DocumentMut>() {
        Ok(file) => file
            .get("toolchain")
            .is_some_and(|toolchain| toolchain.get("path").is_some()),
        Err(_) => text.contains("path") || text.lines().any(leads_somewhere),
    }
}

/// Whether asking `tool` for its version in `folder` may start something of the checkout. In
/// doubt it may.
pub fn may_answer(tool: &str, folder: &Path) -> bool {
    let root = checkout_of(folder).unwrap_or(folder);
    !reads_no_project(tool)
        || finds_more_than_versions(tool, folder, &outermost(root, dirs::home_dir()))
}

fn reads_no_project(tool: &str) -> bool {
    let is_number = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-');
    READS_NO_PROJECT.contains(&tool.trim_end_matches(is_number))
}

/// Whether a file from `folder` up to `top` holds more than versions for `tool`.
fn finds_more_than_versions(tool: &str, folder: &Path, top: &Path) -> bool {
    folder
        .ancestors()
        .take_while(|one| one.starts_with(top))
        .any(|one| holds_more_than_versions(tool, one))
}

/// The top folder of the checkout around the one at `root`, when there is one: a
/// worktree may stand in its own main checkout, and version managers read the files
/// of both. The home folder and what is above it are the person's own.
fn outermost(root: &Path, home: Option<PathBuf>) -> PathBuf {
    let is_the_persons = |folder: &Path| home.as_ref().is_some_and(|home| home.starts_with(folder));
    root.ancestors()
        .take_while(|one| !is_the_persons(one))
        .filter(|one| one.join(".git").exists())
        .last()
        .unwrap_or(root)
        .to_path_buf()
}

/// [`finds_more_than_versions`] in `folder` alone.
fn holds_more_than_versions(tool: &str, folder: &Path) -> bool {
    let more = |file: &str, is_plain: &dyn Fn(&str) -> bool| match std::fs::read(folder.join(file))
    {
        Ok(bytes) => !std::str::from_utf8(&bytes).is_ok_and(is_plain),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    };
    LINES_OF_VERSIONS
        .iter()
        .any(|file| more(file, &lines_of_versions))
        || TABLES_OF_VERSIONS
            .iter()
            .any(|(file, table)| more(file, &|text| is_a_table_of_versions(text, *table)))
        || match tool {
            "cargo" | "clippy-driver" | "rustc" | "rustdoc" | "rustfmt" => {
                ["rust-toolchain", "rust-toolchain.toml"]
                    .iter()
                    .any(|file| more(file, &is_a_toolchain))
            }
            // .NET 10 looks for itself in the folders that `paths` names.
            "dotnet" => more("global.json", &|text| {
                !text.contains(['\\']) && !text.contains("paths")
            }),
            _ => false,
        }
        || has_other_files(folder)
}

/// Whether `folder` has one of [`OTHER_FILES`] in it, also under `.config`.
fn has_other_files(folder: &Path) -> bool {
    [folder.to_path_buf(), folder.join(".config")]
        .iter()
        .filter_map(|place| std::fs::read_dir(place).ok())
        .flat_map(|entries| entries.flatten())
        .any(|entry| {
            // Where the file system does not tell `MISE.toml` from `mise.toml`, neither may we.
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let in_config = entry.path().parent() != Some(folder);
            let is_read = matches!(&*name, "mise.toml" | ".mise.toml") && !in_config;
            !is_read && OTHER_FILES.iter().any(|start| name.starts_with(start))
        })
}

/// Whether a text is made of versions, of names, and of comments.
fn lines_of_versions(text: &str) -> bool {
    text.lines().all(|line| {
        let plain = line.split('#').next().unwrap_or("");
        plain.split_whitespace().all(is_a_version)
    })
}

/// Whether a `rust-toolchain` file names a toolchain: alone, or in the table that
/// may name a folder too.
fn is_a_toolchain(text: &str) -> bool {
    lines_of_versions(text) || is_a_table_of_versions(text, Some("toolchain"))
}

/// Whether a TOML file holds only `name = "version"`, or lists of them, under
/// `table`, or under none.
fn is_a_table_of_versions(text: &str, table: Option<&str>) -> bool {
    let mut inside = table.is_none();
    text.lines().all(|line| {
        let Some(line) = without_comment(line) else {
            return false;
        };
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            inside = table.is_some_and(|table| line == format!("[{table}]"));
            return inside;
        }
        let (name, value) = line.split_once('=').unwrap_or(("", line));
        let name = name.trim();
        let plain_name = name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
        let mut words = value
            .split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | ',' | '"' | '\''))
            .filter(|word| !word.is_empty());
        line.is_empty() || (inside && plain_name && name != "path" && words.all(is_a_version))
    })
}

/// A line of TOML without its comment. `None`: it is not plain where that starts.
fn without_comment(line: &str) -> Option<&str> {
    match line.split_once('#') {
        Some((before, _)) => {
            let quotes = before.matches(['"', '\'']).count();
            (quotes % 2 == 0).then_some(before)
        }
        None => Some(line),
    }
}

/// Whether a word is a version, a range of them, or a name (`3.12`, `>=22`,
/// `lts/jod`, `temurin-21.0.5+11`), and leads nowhere.
fn is_a_version(word: &str) -> bool {
    let word = word.strip_prefix("lts/").unwrap_or(word);
    !word.contains("..")
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-+*^<>=".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A checkout with a folder in it.
    fn checkout() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("project");
        let inside = top.join("crates/api");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir(top.join(".git")).unwrap();
        (dir, top, inside)
    }

    #[test]
    fn a_program_named_by_its_path_is_told_from_a_version() {
        let (_dir, top, inside) = checkout();
        let write = |file: &str, text: &str| std::fs::write(top.join(file), text).unwrap();
        write(
            "rust-toolchain.toml",
            "# ../README.md says why.\n[toolchain]\nchannel = \"1.95.0\"\n",
        );
        write("rust-toolchain", "nightly-2026-01-01\n");
        write(".tool-versions", "nodejs 22.1.0\nrust 1.95.0\n");
        write(".nvmrc", "lts/jod\n");
        write(".python-version", "3.12\n");
        write("mise.toml", "[tools]\nnode = \"22\"\n");
        for tool in ["rustc", "cargo", "node", "python3", "mvn"] {
            assert!(!names_one(tool, &inside), "{tool}");
        }
        write(
            "rust-toolchain.toml",
            "[toolchain]\npath = \"/x/tools/rust\"\n",
        );
        assert!(names_one("rustc", &inside) && names_one("cargo", &top));
        assert!(!names_one("node", &inside));
        for (tool, file, text) in [
            ("node", ".tool-versions", "nodejs path:/x/tools/node\n"),
            (
                "node",
                "mise.toml",
                "[tools]\nnode = \"path:./tools/node\"\n",
            ),
            ("node", "mise.local.toml", "[tools]\nnode = \"path:./x\"\n"),
            ("node", ".python-version", "../../x/tools/python\n"),
            ("cargo", "rust-toolchain", "/x/tools/rust\n"),
        ] {
            let (_dir, top, inside) = checkout();
            std::fs::write(top.join(file), text).unwrap();
            assert!(names_one(tool, &inside), "{file}");
            assert!(may_answer(tool, &inside), "{file}");
        }
    }

    #[test]
    fn a_tool_that_may_start_something_of_the_project_does_not_belong_to_this_machine() {
        for (tool, file, text) in [
            ("dotnet", "global.json", r#"{"sdk": {"paths": [".sdk"]}}"#),
            (
                "gradle",
                "gradle.properties",
                "org.gradle.java.home=./jdk\n",
            ),
            ("yarn", ".yarnrc.yml", "yarnPath: .yarn/yarn.cjs\n"),
            ("node", "mise.toml", "[env]\n_.source = \"./env.sh\"\n"),
            ("mvn", ".mvn/jvm.config", "-javaagent:x.jar\n"),
        ] {
            let (_dir, top, inside) = checkout();
            let path = top.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            assert!(may_answer(tool, &inside), "{tool}");
            assert!(!names_one(tool, &inside), "{tool}");
        }
    }

    #[test]
    fn what_stands_above_the_checkout_is_the_persons_own() {
        let (dir, top, _) = checkout();
        std::fs::write(dir.path().join(".tool-versions"), "nodejs path:/x\n").unwrap();
        assert!(!names_one("node", &top));
        assert!(!finds_more_than_versions("node", &top, &top));
        assert_eq!(outermost(&top, Some(dir.path().to_path_buf())), top);
    }

    /// Whether `tool` finds more than versions when it is asked in a folder of a
    /// checkout with this file at its top.
    fn with(tool: &str, file: &str, text: &str) -> bool {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("repo");
        let folder = root.join("pkg/a");
        std::fs::create_dir_all(&folder).unwrap();
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        // What stands above the checkout is the person's own choice.
        assert!(
            !finds_more_than_versions(tool, &folder, &folder),
            "{tool}: {file}"
        );
        finds_more_than_versions(tool, &folder, &root)
    }

    #[test]
    fn plain_versions_do_no_harm() {
        for (tool, file, text) in [
            ("node", "README.md", "path: /x"),
            ("rustc", "rust-toolchain", "nightly-2026-01-01\n"),
            ("rustc", "rust-toolchain", "1.95.0"),
            (
                "cargo",
                "rust-toolchain.toml",
                "# See https://example.com/x\n[toolchain]\nchannel = \"1.95.0\" # path\n\
                 components = [\n  \"rustfmt\",\n  'clippy',\n]\nprofile = \"minimal\"\n",
            ),
            (
                "node",
                "rust-toolchain.toml",
                "[toolchain]\npath = \"/x\"\n",
            ),
            (
                "node",
                ".tool-versions",
                "nodejs 22.1.0 # /x\n\njava temurin-21.0.5+11\npython 3.13.1 3.12.8 system\n",
            ),
            ("node", ".nvmrc", "lts/jod\n"),
            ("node", ".nvmrc", "lts/*"),
            ("node", ".node-version", ">=22 <23\r\n"),
            ("python3", ".python-version", "3.12\nmy-env\n"),
            (
                "node",
                "mise.toml",
                "# versions\n[tools]\nnode = \"22\"\npython = [\"3.13\", '3.12']\n",
            ),
            ("go", ".mise.toml", "[tools]\ngo = \"1.25.4\"\n"),
            (
                "node",
                ".prototools",
                "node = \"22.1.0\"\nnpm = \"bundled\"\n",
            ),
            (
                "dotnet",
                "global.json",
                r#"{"sdk": {"version": "10.0.100"}}"#,
            ),
            ("node", "global.json", r#"{"sdk": {"paths": [".sdk"]}}"#),
        ] {
            assert!(!with(tool, file, text), "{tool}: {file} {text}");
        }
    }

    #[test]
    fn whatever_else_a_file_holds_is_a_sign() {
        for (tool, file, text) in [
            (
                "rustc",
                "rust-toolchain.toml",
                "[toolchain]\npath = \"/x/rust\"\n",
            ),
            (
                "rustc",
                "rust-toolchain.toml",
                "[toolchain]\n\"path\" = \"rust\"\n",
            ),
            (
                "cargo",
                "rust-toolchain",
                "toolchain = { path = \"rust\" }\n",
            ),
            ("cargo", "rust-toolchain", "toolchain.path = \"rust\"\n"),
            // An old form, and a way to hide a word.
            ("rustc", "rust-toolchain", "/x/rust\n"),
            (
                "rustc",
                "rust-toolchain.toml",
                "[toolchain]\n\"p\\u0061th\" = \"/x\"\n",
            ),
            (
                "rustfmt",
                "rust-toolchain.toml",
                "[toolchain]\nchannel = \"1#\"\npath = \"x\"\n",
            ),
            ("node", ".tool-versions", "nodejs path:/x/node\n"),
            ("node", ".tool-versions", "nodejs path:~/x\n"),
            ("node", ".tool-versions", "nodejs {{ exec(command='x') }}\n"),
            ("python3", ".python-version", "../../x/python\n"),
            ("ruby", ".ruby-version", "..\n"),
            ("node", ".nvmrc", "lts/../x\n"),
            ("node", "mise.toml", "[tools]\nnode = \"path:./x\"\n"),
            ("node", "mise.toml", "[tools]\nnode = \"2#/../../x\"\n"),
            (
                "node",
                "mise.toml",
                "[tools]\nnode = { version = \"22\", postinstall = \"x\" }\n",
            ),
            ("node", "mise.toml", "[tools]\nnode.version = \"22\"\n"),
            ("node", "mise.toml", "[env]\n_.source = \"./env.sh\"\n"),
            ("node", "mise.toml", "[ env ]\nNODE_OPTIONS = \"x\"\n"),
            (
                "node",
                "mise.toml",
                "[tools]\nnode = \"22\"\n[env]\nPATH = \"bin\"\n",
            ),
            (
                "node",
                "mise.toml",
                "[env]\nLD_PRELOAD = \"x.so\"\n[tools]\nnode = \"22\"\n",
            ),
            ("node", "mise.toml", "env.NODE_OPTIONS = \"x\"\n"),
            ("node", ".mise.toml", "[hooks]\nenter = \"x\"\n"),
            ("node", ".prototools", "[plugins]\nnode = \"x\"\n"),
            (
                "node",
                ".prototools",
                "node = \"22\"\n[env]\nNODE_OPTIONS = \"x\"\n",
            ),
            ("node", ".prototools", "plugins.node = \"x\"\n"),
            ("dotnet", "global.json", r#"{"sdk": {"paths": [".sdk"]}}"#),
            (
                "dotnet",
                "global.json",
                r#"{"sdk": {"p\u0061ths": [".sdk"]}}"#,
            ),
        ] {
            assert!(with(tool, file, text), "{tool}: {file} {text}");
        }
    }

    #[test]
    fn a_file_that_is_not_read_is_a_sign_because_it_is_there() {
        for file in [
            "mise.local.toml",
            ".mise.local.toml",
            "mise.production.toml",
            ".mise.production.local.toml",
            "mise/config.toml",
            ".mise/config.toml",
            ".mise/conf.d/a.toml",
            ".config/mise.toml",
            ".config/mise.local.toml",
            ".config/mise/config.toml",
            ".config/mise/conf.d/a.toml",
            "MISE.LOCAL.TOML",
            ".prototools.production",
            ".erlang",
        ] {
            assert!(with("node", file, "[tools]\nnode = \"22\"\n"), "{file}");
        }
        // Not to be read as text.
        let scratch = tempfile::tempdir().unwrap();
        std::fs::write(scratch.path().join(".tool-versions"), b"nodejs 22\xff\n").unwrap();
        assert!(finds_more_than_versions(
            "node",
            scratch.path(),
            scratch.path()
        ));
    }

    #[test]
    fn a_tool_that_reads_the_project_is_always_asked_elsewhere() {
        let scratch = tempfile::tempdir().unwrap();
        for tool in ["bundle", "gradle", "mvn", "pnpm", "poetry", "sbt", "yarn"] {
            assert!(may_answer(tool, scratch.path()), "{tool}");
        }
        for tool in [
            "go",
            "ld.lld",
            "node",
            "python3.12",
            "clang-18",
            "rustc",
            "zig",
        ] {
            assert!(reads_no_project(tool), "{tool}");
        }
    }

    #[test]
    fn a_worktree_in_its_main_checkout_has_the_files_of_both() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let repo = home.join("work/repo");
        let worktree = repo.join(".claude/worktrees/x");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(worktree.join(".git"), "gitdir: x\n").unwrap();
        assert_eq!(outermost(&worktree, Some(home.clone())), repo);

        assert_eq!(outermost(&repo, Some(home.clone())), repo);
        // Without a `.git` it is the folder that was named.
        assert_eq!(
            outermost(&home.join("other"), Some(home.clone())),
            home.join("other")
        );
        // A home folder that is a repository itself is the person's own.
        std::fs::create_dir(home.join(".git")).unwrap();
        assert_eq!(outermost(&worktree, Some(home.clone())), repo);
        assert_eq!(outermost(&home, Some(home.clone())), home);
        std::fs::write(repo.join(".tool-versions"), "nodejs path:/x\n").unwrap();
        assert!(may_answer("node", &worktree));
    }
}
