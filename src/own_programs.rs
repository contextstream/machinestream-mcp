//! Programs a checkout brings along.
//!
//! A version manager starts the program that the folder it is called in asks for. Mostly that
//! is a version (`node 22`), and the program is one the person installed. But these files may
//! hold a path instead, or a script to run first, and some tools read the project before they
//! have said a word. Then asking a tool for no more than its version starts something of the
//! checkout. A check is let through without a question, so it must not do that.

use std::path::Path;

/// The files of version managers that serve every tool, and what in one of them stands for
/// more than a version.
const FOR_EVERY_TOOL: &[(&str, &[&str])] = &[
    (".tool-versions", &["path:"]),
    ("mise.toml", MISE),
    (".mise.toml", MISE),
    ("mise.local.toml", MISE),
    (".mise.local.toml", MISE),
    (".config/mise.toml", MISE),
    (".prototools", &["path:", "[plugins", "file:"]),
];

/// A path, a script (`_.source`), a hook, or a template, which may run something.
const MISE: &[&str] = &["path:", "_.", "[hooks", "{{"];

/// Files that hold a version, and nothing else.
const VERSION_FILES: &[&str] = &[
    ".go-version",
    ".java-version",
    ".node-version",
    ".nvmrc",
    ".php-version",
    ".python-version",
    ".ruby-version",
    ".swift-version",
];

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

/// Whether the checkout names a program of its own for `tool`, called in `folder`: by its
/// path, so it is on this machine alone.
pub fn names_one(tool: &str, folder: &Path) -> bool {
    in_the_checkout(folder, |folder| {
        let has_path = |file: &str| holds(folder, file, &["path:"]);
        FOR_EVERY_TOOL.iter().any(|(file, _)| has_path(file))
            || VERSION_FILES.iter().any(|file| {
                read(folder, file).is_some_and(|text| text.lines().any(leads_somewhere))
            })
            || (RUST.contains(&tool)
                && ["rust-toolchain.toml", "rust-toolchain"]
                    .iter()
                    .any(|file| read(folder, file).is_some_and(|text| has_toolchain_path(&text))))
    })
}

/// Whether asking `tool` for its version in `folder` may start something of the checkout. In
/// doubt it may.
pub fn may_answer(tool: &str, folder: &Path) -> bool {
    names_one(tool, folder)
        || in_the_checkout(folder, |folder| {
            let every_tool = FOR_EVERY_TOOL
                .iter()
                .any(|(file, signs)| holds(folder, file, signs));
            let there = |name: &str| folder.join(name).exists();
            every_tool
                || match tool {
                    "mvn" | "mvnw" => there(".mvn"),
                    "gradle" | "gradlew" => {
                        holds(folder, "gradle.properties", &["java.home", "jvmargs"])
                    }
                    "dotnet" => holds(folder, "global.json", &["\"paths\""]),
                    "yarn" => {
                        holds(folder, ".yarnrc.yml", &["yarnPath"])
                            || holds(folder, ".yarnrc", &["yarn-path"])
                    }
                    "bundle" => there(".bundle"),
                    "poetry" => there(".poetry"),
                    _ => false,
                }
        })
}

/// Whether `is_so` holds in `folder` or in one above it, up to the top of the checkout.
fn in_the_checkout(folder: &Path, is_so: impl Fn(&Path) -> bool) -> bool {
    let top = checkout_of(folder).unwrap_or(folder);
    folder
        .ancestors()
        .take_while(|one| one.starts_with(top))
        .any(is_so)
}

fn read(folder: &Path, file: &str) -> Option<String> {
    std::fs::read_to_string(folder.join(file)).ok()
}

fn holds(folder: &Path, file: &str, signs: &[&str]) -> bool {
    read(folder, file).is_some_and(|text| signs.iter().any(|sign| text.contains(sign)))
}

/// Whether what stands where a version should leads to a folder. (`lts/jod` is a version.)
fn leads_somewhere(line: &str) -> bool {
    let line = line.trim();
    line.starts_with(['/', '~']) || line.contains("..") || line.starts_with("path:")
}

/// `[toolchain] path = "…"`, in a file that is TOML or else holds only a name.
fn has_toolchain_path(text: &str) -> bool {
    match text.parse::<toml_edit::DocumentMut>() {
        Ok(file) => file
            .get("toolchain")
            .is_some_and(|toolchain| toolchain.get("path").is_some()),
        Err(_) => text.contains("path"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A checkout with a folder in it.
    fn checkout() -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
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
        write("rust-toolchain.toml", "[toolchain]\nchannel = \"1.95.0\"\n");
        write("rust-toolchain", "nightly-2026-01-01\n");
        write(".tool-versions", "nodejs 22.1.0\nrust 1.95.0\n");
        write(".nvmrc", "lts/jod\n");
        write(".python-version", "3.12\n");
        write("mise.toml", "[tools]\nnode = \"22\"\n");
        for tool in ["rustc", "cargo", "node", "python3", "mvn"] {
            assert!(!names_one(tool, &inside), "{tool}");
            assert!(!may_answer(tool, &inside), "{tool}");
        }
        write(
            "rust-toolchain.toml",
            "[toolchain]\npath = \"/x/tools/rust\"\n",
        );
        assert!(names_one("rustc", &inside) && names_one("cargo", &top));
        assert!(!names_one("node", &inside));
        for (file, text) in [
            (".tool-versions", "nodejs path:/x/tools/node\n"),
            ("mise.toml", "[tools]\nnode = \"path:./tools/node\"\n"),
            (".python-version", "../../x/tools/python\n"),
        ] {
            let (_dir, top, inside) = checkout();
            std::fs::write(top.join(file), text).unwrap();
            assert!(names_one("node", &inside), "{file}");
            assert!(may_answer("node", &inside), "{file}");
        }
    }

    #[test]
    fn a_tool_that_starts_something_of_the_project_is_not_asked() {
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
            assert!(!may_answer(tool, &inside), "{tool}");
            let path = top.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
            assert!(may_answer(tool, &inside), "{tool}");
            // That alone does not make it a program of this machine.
            assert!(!names_one(tool, &inside), "{tool}");
        }
    }

    #[test]
    fn what_stands_above_the_checkout_is_the_persons_own() {
        let (dir, top, _) = checkout();
        std::fs::write(dir.path().join(".tool-versions"), "nodejs path:/x\n").unwrap();
        assert!(!names_one("node", &top) && !may_answer("node", &top));
    }
}
