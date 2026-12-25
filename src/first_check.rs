//! A check of the person's own project, to see this work before any agent does.
//!
//! `setup` offers to run it. It is one the project has or its language brings along, that the
//! service takes and that only looks. Types come before lints, and lints before tests: the
//! first one should not take long.

use std::path::Path;

use serde_json::Value;

/// What a package calls a script that checks its types, the usual names first.
const TYPE_SCRIPTS: &[&str] = &[
    "typecheck",
    "type-check",
    "types",
    "check-types",
    "check:types",
    "tsc",
];

/// The command to show. `takes` says whether the service takes one and it belongs there.
pub fn of(project: &Path, takes: &dyn Fn(&str) -> bool) -> Option<String> {
    let has = |file: &str| project.join(file).is_file();
    let read = |file: &str| std::fs::read_to_string(project.join(file)).unwrap_or_default();
    let mut commands = Vec::new();
    if let Ok(package) = serde_json::from_str::<Value>(&read("package.json")) {
        commands.extend(of_a_package(&package, &has));
    }
    if has("Cargo.toml") {
        commands.push("cargo check".to_string());
    }
    if has("go.mod") {
        commands.push("go vet ./...".to_string());
    }
    if has("uv.lock") {
        let wants = read("pyproject.toml");
        for (tool, command) in [
            ("mypy", "uv run mypy ."),
            ("ruff", "uv run ruff check ."),
            ("pytest", "uv run pytest"),
        ] {
            if wants.contains(tool) {
                commands.push(command.to_string());
            }
        }
    }
    commands.into_iter().find(|command| takes(command))
}

/// The candidates of a JavaScript package, typed as its people type them.
fn of_a_package(package: &Value, has: &dyn Fn(&str) -> bool) -> Vec<String> {
    let named = package["packageManager"].as_str().unwrap_or("");
    let is = |name: &str, locks: &[&str]| {
        named.starts_with(name) || (named.is_empty() && locks.iter().any(|lock| has(lock)))
    };
    let (run, exec) = if is("pnpm", &["pnpm-lock.yaml"]) {
        ("pnpm run", "pnpm exec")
    } else if is("yarn", &["yarn.lock"]) {
        ("yarn run", "yarn")
    } else if is("bun", &["bun.lock", "bun.lockb"]) {
        ("bun run", "bunx")
    } else {
        ("npm run", "npx")
    };
    let script = |name: &str| {
        package["scripts"][name]
            .as_str()
            .filter(|text| !text.is_empty())
    };
    let depends = |name: &str| {
        ["dependencies", "devDependencies"]
            .iter()
            .any(|kind| package[*kind][name].is_string())
    };
    let mut commands: Vec<String> = TYPE_SCRIPTS
        .iter()
        .filter(|name| script(name).is_some())
        .map(|name| format!("{run} {name}"))
        .collect();
    if has("tsconfig.json") && depends("typescript") {
        commands.push(format!("{exec} tsc --noEmit"));
    }
    if script("lint").is_some() {
        commands.push(format!("{run} lint"));
    }
    // What `npm init` puts there says that there is none.
    if script("test").is_some_and(|text| !text.contains("no test specified")) {
        commands.push(match run {
            "npm run" => "npm test".to_string(),
            _ => format!("{run} test"),
        });
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is offered in a project with these files, when the service takes what `takes` says.
    fn offered(files: &[(&str, &str)], takes: &dyn Fn(&str) -> bool) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        of(dir.path(), takes)
    }

    #[test]
    fn a_project_is_shown_a_quick_check_of_its_own() {
        let all = |_: &str| true;
        let package = |text: &'static str| ("package.json", text);
        for (files, expected) in [
            (
                vec![package(
                    r#"{"scripts": {"test": "vitest run", "typecheck": "tsc -b"}}"#,
                )],
                "npm run typecheck",
            ),
            (
                vec![
                    package(
                        r#"{"devDependencies": {"typescript": "5"}, "scripts": {"lint": "eslint ."}}"#,
                    ),
                    ("tsconfig.json", "{}"),
                    ("pnpm-lock.yaml", ""),
                ],
                "pnpm exec tsc --noEmit",
            ),
            (
                vec![
                    package(r#"{"scripts": {"lint": "eslint ."}}"#),
                    ("yarn.lock", ""),
                ],
                "yarn run lint",
            ),
            (
                vec![
                    package(r#"{"packageManager": "pnpm@10.1.0", "scripts": {"test": "jest"}}"#),
                    ("package-lock.json", "{}"),
                ],
                "pnpm run test",
            ),
            (
                vec![package(r#"{"scripts": {"test": "node --test"}}"#)],
                "npm test",
            ),
            (vec![("Cargo.toml", "[package]\n")], "cargo check"),
            (vec![("go.mod", "module x\n")], "go vet ./..."),
            (
                vec![
                    ("uv.lock", ""),
                    ("pyproject.toml", "[dependency-groups]\ndev = [\"ruff\"]\n"),
                ],
                "uv run ruff check .",
            ),
        ] {
            assert_eq!(
                offered(&files, &all).as_deref(),
                Some(expected),
                "{files:?}"
            );
        }
    }

    #[test]
    fn nothing_is_offered_that_would_not_run() {
        let all = |_: &str| true;
        assert_eq!(offered(&[], &all), None);
        assert_eq!(offered(&[("package.json", "not json")], &all), None);
        let new = r#"{"scripts": {"test": "echo \"Error: no test specified\" && exit 1"}}"#;
        assert_eq!(offered(&[("package.json", new)], &all), None);
        // The next one, when the service does not take the first.
        let both = [("package.json", r#"{"scripts": {"lint": "x", "test": "y"}}"#)];
        assert_eq!(
            offered(&both, &|command| command != "npm run lint").as_deref(),
            Some("npm test")
        );
        assert_eq!(offered(&both, &|_| false), None);
    }
}
