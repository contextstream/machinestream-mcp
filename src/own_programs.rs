//! Programs a checkout names by their path.
//!
//! A version manager starts the program that the folder it is called in asks for. Mostly that
//! is a version (`node 22`), and the program is one the person installed. Some of these files
//! may hold a path instead, and then asking a tool for no more than its version runs a program
//! of the checkout's choice. A check is let through without a question, so it must not do that:
//! such a tool is not asked, and the check is one for this machine, which has the program.

use std::path::Path;

/// The files of version managers that serve every tool.
const FOR_ANY_TOOL: &[&str] = &[
    ".tool-versions",
    "mise.toml",
    ".mise.toml",
    "mise.local.toml",
    ".mise.local.toml",
    ".prototools",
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

/// Whether calling `tool` in `folder` may start a program the checkout names by its path, or
/// run something else of the checkout before the tool has said a word.
pub fn named_for(tool: &str, folder: &Path) -> bool {
    let top = checkout_of(folder).unwrap_or(folder);
    let folders = folder.ancestors().take_while(|one| one.starts_with(top));
    folders.into_iter().any(|folder| {
        let says = |file: &str, what: &dyn Fn(&str) -> bool| {
            std::fs::read_to_string(folder.join(file)).is_ok_and(|text| what(&text))
        };
        let holds = |part: &'static str| move |text: &str| text.contains(part);
        if FOR_ANY_TOOL.iter().any(|file| says(file, &holds("path:"))) {
            return true;
        }
        match tool {
            tool if RUST.contains(&tool) => ["rust-toolchain.toml", "rust-toolchain"]
                .iter()
                .any(|file| says(file, &names_a_toolchain_by_path)),
            "dotnet" => says("global.json", &holds("\"paths\"")),
            "mvn" | "mvnw" => folder.join(".mvn").exists(),
            "gradle" | "gradlew" => says("gradle.properties", &holds("java.home")),
            "yarn" => {
                says(".yarnrc.yml", &holds("yarnPath")) || says(".yarnrc", &holds("yarn-path"))
            }
            "bundle" => folder.join(".bundle").exists(),
            "poetry" => folder.join(".poetry").exists(),
            _ => false,
        }
    })
}

/// `[toolchain] path = "…"`, in a file that is TOML or else holds only a name.
fn names_a_toolchain_by_path(text: &str) -> bool {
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

    #[test]
    fn a_tool_is_not_asked_where_the_checkout_answers_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("project");
        let inside = top.join("crates/api");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir(top.join(".git")).unwrap();
        let write = |file: &str, text: &str| std::fs::write(top.join(file), text).unwrap();
        assert!(!named_for("rustc", &inside) && !named_for("node", &inside));

        // A version is one of the person's own programs.
        write("rust-toolchain.toml", "[toolchain]\nchannel = \"1.95.0\"\n");
        write(".tool-versions", "nodejs 22.1.0\nrust 1.95.0\n");
        assert!(!named_for("rustc", &inside) && !named_for("node", &inside));
        write("rust-toolchain", "nightly-2026-01-01\n");
        assert!(!named_for("cargo", &inside));

        write(
            "rust-toolchain.toml",
            "[toolchain]\npath = \"/x/tools/rust\"\n",
        );
        assert!(named_for("rustc", &inside) && named_for("cargo", &top));
        assert!(!named_for("node", &inside));
        write(".tool-versions", "nodejs path:/x/tools/node\n");
        assert!(named_for("node", &inside) && named_for("python3", &inside));
    }

    #[test]
    fn some_tools_read_the_checkout_even_to_say_their_version() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        std::fs::create_dir(top.join(".git")).unwrap();
        for (tool, file, text) in [
            ("dotnet", "global.json", r#"{"sdk": {"paths": [".sdk"]}}"#),
            (
                "gradle",
                "gradle.properties",
                "org.gradle.java.home=./jdk\n",
            ),
            ("yarn", ".yarnrc.yml", "yarnPath: .yarn/yarn.cjs\n"),
        ] {
            assert!(!named_for(tool, top), "{tool}");
            std::fs::write(top.join(file), text).unwrap();
            assert!(named_for(tool, top), "{tool}");
        }
        std::fs::create_dir(top.join(".mvn")).unwrap();
        assert!(named_for("mvn", top));
    }

    #[test]
    fn what_stands_above_the_checkout_is_the_persons_own() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("project");
        std::fs::create_dir_all(top.join(".git")).unwrap();
        std::fs::write(dir.path().join(".tool-versions"), "nodejs path:/x\n").unwrap();
        assert!(!named_for("node", &top));
    }
}
