use super::*;

fn typed(command: &str) -> Option<Why> {
    of(command, None)
}

#[test]
fn a_plain_check_is_only_a_check() {
    for command in [
        "cargo test -p api",
        "cargo clippy --all-targets -- -D warnings",
        "npx tsc --noEmit",
        "npx tsc --noEmit --watch=false",
        "npx eslint . --max-warnings 0",
        "npx eslint . --fix-dry-run",
        "npx prettier --check .",
        "npx jest --watchAll=false --ci",
        "npx vitest run --coverage",
        "npx playwright test --reporter=line",
        "npx playwright test --trace off",
        "npm test -- --watch false",
        "pytest -q --cov=app --cov-report=term-missing",
        "uv run pytest --cov-report term -o addopts=",
        "uv run ruff check --output-format=github",
        "go build ./...",
        "go build -o /dev/null ./cmd/api",
        "go test ./... -run 'Test_a|b'",
        "cd web && npm test 2>&1 | tail -20",
    ] {
        assert_eq!(typed(command), None, "{command}");
    }
}

#[test]
fn a_check_that_waits_for_somebody_stays() {
    for command in [
        "npx tsc --noEmit --watch",
        "npx tsc -b -w",
        "npx jest --watch",
        "npx jest --watchAll",
        "npm test -- --watch",
        "npx vite build --watch",
        "npx playwright test --ui",
        "npx playwright test --headed",
        "npx playwright test --debug",
        "node --inspect-brk --test",
        "uv run pytest --pdb",
        "cd web && npx jest --watch",
        "npx react-scripts test",
    ] {
        assert_eq!(typed(command), Some(Why::KeepsRunning), "{command}");
    }
    assert_eq!(typed("CI=true npx react-scripts test"), None);
    assert_eq!(typed("npx react-scripts test --watchAll=false"), None);
}

#[test]
fn a_check_that_changes_files_stays() {
    for command in [
        "npx eslint . --fix",
        "npx eslint src --fix --max-warnings=0 2>&1 | tail -5",
        "npx biome check --write src",
        "npx prettier --write .",
        "npx jest -u",
        "npx vitest run --update",
        "npx playwright test --update-snapshots",
        "npm test -- -u",
        "cargo clippy --fix --allow-dirty",
        "uv run ruff check --fix",
        "uv run pytest --snapshot-update",
        "go test ./... -update",
        "npx prisma generate && npx tsc --noEmit",
        "npx next typegen && npx tsc --noEmit",
        "npx svelte-kit sync && npx svelte-check",
        "npm run lint && npx eslint . --fix",
    ] {
        assert_eq!(typed(command), Some(Why::ChangesFiles), "{command}");
    }
}

#[test]
fn a_check_that_is_asked_for_a_file_stays() {
    for command in [
        "go test ./... -coverprofile=c.out",
        "go test -coverprofile c.out ./...",
        "go test -c ./pkg",
        "go build -o bin/api ./cmd/api",
        "go build ./cmd/api",
        "go build",
        "npx eslint . -f json -o report.json",
        "npx vitest run --reporter=junit --outputFile=junit.xml",
        "uv run pytest --junitxml=report.xml",
        "uv run pytest --cov-report=html",
        "uv run pytest --cov-report xml",
        "uv run mypy --html-report out src",
        "npx playwright test --trace on",
    ] {
        assert_eq!(typed(command), Some(Why::WritesAFile), "{command}");
    }
}

/// A package with `scripts`, in a folder of its own.
fn package(scripts: Value) -> tempfile::TempDir {
    let folder = tempfile::tempdir().unwrap();
    let text = serde_json::json!({"name": "demo", "scripts": scripts}).to_string();
    std::fs::write(folder.path().join("package.json"), text).unwrap();
    folder
}

#[test]
fn a_script_is_read_for_what_it_runs() {
    let package = package(serde_json::json!({
        "test": "jest",
        "test:ui": "playwright test tests/ui",
        "watch": "jest --watch",
        "tdd": "npm run watch",
        "lint": "npm run lint:js && npm run lint:css",
        "lint:js": "eslint . --cache",
        "lint:css": "stylelint '**/*.css' --fix",
        "check": "run-p check:*",
        "check:types": "tsc --noEmit",
        "check:format": "prettier --write .",
        "e2e": "playwright test",
        "pree2e": "docker compose up -d",
        "cra": "react-scripts test",
        "ci": "cross-env CI=true react-scripts test",
        "loop": "npm run loop",
        "build": "next build && aws s3 sync out s3://site",
        "types": "tsc --noEmit"
    }));
    let inside = package.path().join("src");
    std::fs::create_dir(&inside).unwrap();
    let said = |command: &str| of(command, Some(&inside));
    assert_eq!(said("npm test"), None);
    assert_eq!(said("npm t"), None);
    assert_eq!(
        said("npm run test:ui"),
        None,
        "the script says more than its name"
    );
    assert_eq!(said("npm run types"), None);
    assert_eq!(said("npm run types -- -w"), Some(Why::KeepsRunning));
    assert_eq!(said("npm run watch"), Some(Why::KeepsRunning));
    assert_eq!(said("yarn tdd"), Some(Why::KeepsRunning));
    assert_eq!(said("npm run lint:js"), None);
    assert_eq!(said("npm run lint"), Some(Why::ChangesFiles));
    assert_eq!(said("pnpm check"), Some(Why::ChangesFiles));
    assert_eq!(said("npm run e2e"), Some(Why::OnlyHere));
    assert_eq!(said("npm run build"), Some(Why::OnlyHere));
    assert_eq!(said("npm run cra"), Some(Why::KeepsRunning));
    assert_eq!(said("npm run cra -- --watchAll=false"), None);
    assert_eq!(said("npm run ci"), None);
    assert_eq!(said("npm run loop"), None);
    assert_eq!(said("npm run missing"), None);
    // The package of another folder.
    let above = of(
        &format!("npm --prefix {} run watch", package.path().display()),
        Some(Path::new("/")),
    );
    assert_eq!(above, Some(Why::KeepsRunning));
    let beside = of("cd src && timeout 60 npm run watch", Some(package.path()));
    assert_eq!(beside, Some(Why::KeepsRunning));
}

#[test]
fn a_script_that_cannot_be_read_is_judged_by_its_name() {
    for command in [
        "pnpm --filter web test:watch",
        "pnpm --filter=web run lint:fix",
        "yarn workspace web test:update",
        "npm run build:docker",
    ] {
        assert_eq!(typed(command), Some(Why::OnlyHere), "{command}");
    }
    for command in [
        "pnpm -r test",
        "pnpm --filter web test",
        "yarn workspace web run lint",
        "npm run build",
        "pnpm exec vitest run",
        "yarn vitest run",
    ] {
        assert_eq!(typed(command), None, "{command}");
    }
}

#[test]
fn installing_and_generating_are_told_from_checking() {
    let words = |text: &'static str| text.split(' ').collect::<Vec<_>>();
    for text in [
        "npm ci",
        "yarn",
        "pnpm install --frozen-lockfile",
        "uv sync",
        "go mod tidy",
    ] {
        assert!(installs(&words(text)), "{text}");
    }
    for text in ["npm test", "yarn test", "cargo test", "go test ./..."] {
        assert!(!installs(&words(text)), "{text}");
    }
    for text in [
        "npm run codegen",
        "npx prisma generate",
        "make gen",
        "go generate ./...",
    ] {
        assert!(generates(&words(text)), "{text}");
    }
    for text in [
        "npm run build",
        "npm test -- --generateCoverage",
        "node gen.js",
    ] {
        assert!(!generates(&words(text)), "{text}");
    }
    assert!(leaves_files("npm test -- --coverage"));
    assert!(!leaves_files("npm test -- --coverage=false"));
    assert!(!leaves_files("npm test"));
}
