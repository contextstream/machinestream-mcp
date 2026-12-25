//! Programs a checkout brings along: whether it names one of its own for a tool, by its path.
//!
//! Then the program is on this machine alone, and a check with it belongs here. A tool is never
//! asked for its version in the checkout, whatever it names: the engine asks in a folder of its
//! own that holds the plain versions. Nothing here runs anything.

use std::path::{Path, PathBuf};

/// Whether a hidden file of this name holds versions, a line for each or one alone:
/// `.tool-versions`, `.ruby-version`, whatever the tool.
fn is_a_file_of_versions(name: &str) -> bool {
    const OTHERS: &[&str] = &[".dvmrc", ".nvmrc", ".sdkmanrc"];
    let is_one = |end: &&str| name.ends_with(*end);
    let is_called_so = ["-version", "-versions"].iter().any(is_one);
    name.starts_with('.') && (is_called_so || OTHERS.contains(&name))
}

/// Files of mise and proto that serve every tool.
const TABLES: &[&str] = &[
    "mise.toml",
    ".mise.toml",
    ".prototools",
    "mise.local.toml",
    ".mise.local.toml",
    ".config/mise.toml",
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
        let has_path = |file: &str| read(file).contains("path:");
        let leads = |file: &str| read(file).lines().any(leads_somewhere);
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let mut names = entries.map(|entry| entry.file_name().to_string_lossy().into_owned());
        TABLES.iter().any(|file| has_path(file))
            || names.any(|file| is_a_file_of_versions(&file) && (has_path(&file) || leads(&file)))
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
        }
    }

    /// What a tool reads of the project beside that is no program of its own.
    #[test]
    fn what_a_project_sets_for_a_tool_is_no_program_of_its_own() {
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
            assert!(!names_one(tool, &inside), "{tool}");
        }
    }

    #[test]
    fn what_stands_above_the_checkout_is_the_persons_own() {
        let (dir, top, _) = checkout();
        std::fs::write(dir.path().join(".tool-versions"), "nodejs path:/x\n").unwrap();
        assert!(!names_one("node", &top));
    }
}
