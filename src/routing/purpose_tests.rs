use serde_json::Value;

use super::*;

fn typed(command: &str) -> Option<Why> {
    of(command, None)
}

#[test]
fn a_plain_check_is_only_a_check() {
    for command in [
        "npm run test:unit -- src/a.test.ts 2>&1 | tail -80",
        "npm test -- --run src/a1.test.ts",
        "npx vitest run --reporter=verbose src/Auth.test.ts",
        "npx vitest run src/a.test.ts -t 'adds two numbers'",
        "npx eslint src --ext .ts,.tsx",
        "npx tsc --noEmit -p tsconfig.build.json --pretty false",
        "npx playwright test tests/login.spec.ts --project=chromium",
        "cargo test -p x some_test -- --nocapture",
        "RUSTFLAGS='-D warnings' cargo check",
        "NODE_OPTIONS=--max-old-space-size=4096 npm run build",
        "uv run pytest tests/test_a.py::test_token -vv",
        "go test ./pkg/... -run TestKey -v",
        "timeout 300 npm test",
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
        "npx prettier . -c",
        "uv run ruff format --check .",
        "cargo fmt --all -- --check",
        "npx jest -w 4",
        "CI=1 FORCE_COLOR=0 npm test",
        "NO_UPDATE_NOTIFIER=1 npm test",
        "UPDATE_SNAPSHOTS=0 npm test",
        "npx jest -t '/api/users' tests/api",
        "npx vitest run git",
        "npx vitest run src/generateToken.test.ts",
        "cargo test -p codegen",
        "npx mocha --ui tdd",
        "npx svelte-check --output human",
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
        "npx pyright -w",
        "./node_modules/.bin/tsc --noEmit -w",
        "PWDEBUG=1 npx playwright test",
        "go test -fuzz=FuzzParse ./parse",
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
        "npx prettier -w .",
        "npx prettier . -w",
        "uv run ruff format .",
        "python -m black src",
        "poetry run isort .",
        "cargo fmt",
        "gofmt -l -w .",
        "UPDATE_EXPECT=1 cargo test",
        "INSTA_UPDATE=always cargo test",
        "uv run pytest --inline-snapshot=fix",
        "uv run pytest --force-regen",
        "uv run pytest --record-mode=once",
        "bundle exec rubocop --autocorrect",
    ] {
        assert_eq!(typed(command), Some(Why::ChangesFiles), "{command}");
    }
    assert_eq!(typed("uv run pytest --record-mode=none"), None);
}

#[test]
fn a_check_that_asks_what_was_before_stays() {
    for command in [
        "npx vitest run --changed",
        "npx jest --changedSince=main",
        "npx jest --onlyFailures",
        "npx playwright test --only-changed=main",
        "uv run pytest --lf",
        "npx turbo run test --affected",
        "npx nx affected -t test",
        "npx lint-staged",
    ] {
        assert_eq!(typed(command), Some(Why::OnlyHere), "{command}");
    }
}

#[test]
fn a_check_about_something_outside_the_checkout_stays() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    std::fs::create_dir_all(project.join("web/src")).unwrap();
    std::fs::write(project.join("web/a.test.mjs"), "").unwrap();
    std::fs::write(dir.path().join("scratch.test.mjs"), "").unwrap();
    let said = |command: &str| of(command, Some(&project.join("web")));
    let outside = dir.path().join("scratch.test.mjs");
    for command in [
        format!("node --test {}", outside.display()),
        format!("npx vitest run --config={}", outside.display()),
        "node --test ../../scratch.test.mjs".to_string(),
        "node --test '~/x.test.mjs'".replace('\'', ""),
        "npx playwright test --base-url http://localhost:3000".to_string(),
        "API=http://127.0.0.1:8080 npm test".to_string(),
        "DATABASE=$URL npm test".to_string(),
    ] {
        assert_eq!(said(&command), Some(Why::OnlyHere), "{command}");
    }
    for command in [
        "node --test a.test.mjs",
        "node --test ../web/a.test.mjs",
        // Nothing is there: it is not a path, or the check says so itself.
        "node --test ../../missing.test.mjs",
        "npx jest -t '/api/users'",
        "npx eslint . -o /dev/null",
    ] {
        assert_eq!(said(command), None, "{command}");
    }
    assert_eq!(
        typed(&format!("node --test {}", outside.display())),
        Some(Why::OnlyHere)
    );

    // A toolchain the checkout names by its path is on this machine alone.
    let toolchain = "[toolchain]\npath = \"/x/rust\"\n";
    std::fs::write(project.join("rust-toolchain.toml"), toolchain).unwrap();
    assert_eq!(said("cargo test"), Some(Why::OnlyHere));
    assert_eq!(said("npm test"), None);
}

#[test]
fn a_secret_is_told_from_a_word_that_stands_for_one() {
    for (command, name) in [
        (
            "STRIPE_SECRET_KEY=sk_live_4242 npm test",
            "STRIPE_SECRET_KEY",
        ),
        ("CI=1 GITHUB_TOKEN='ghp_42Abc99' npm test", "GITHUB_TOKEN"),
        (
            "npm run lint && DB_PASSWORD=Hunter2Hunter2 npm test",
            "DB_PASSWORD",
        ),
        (
            "DATABASE_URL=postgres://me:pw@db.example.com/x npm test",
            "DATABASE_URL",
        ),
        ("env API_KEY=0123456789 npm test", "API_KEY"),
        ("DB_PASS=Hunter2 npm test", "DB_PASS"),
        ("DB_PASSWORD=hunter2 npm test", "DB_PASSWORD"),
        ("STRIPE=sk_live_4242424242 npm test", "STRIPE"),
        (
            "SLACK_WEBHOOK=https://hooks.example.com/T0/B1/x npm test",
            "SLACK_WEBHOOK",
        ),
        (
            "SENTRY_DSN=https://4242abcd4242@s.example.com/1 npm test",
            "SENTRY_DSN",
        ),
        (
            "AUTH_URL=https://me:Abc123@s.example.com npm test",
            "AUTH_URL",
        ),
        (
            "NEXT_PUBLIC_KEY=sk_live_4242Abcd4242 npm test",
            "NEXT_PUBLIC_KEY",
        ),
        ("MY_PAT=4242-abcd-4242 npm test", "MY_PAT"),
    ] {
        let what = format!("the value of {name}");
        assert_eq!(secret_in(command), Some(what), "{command}");
        assert_eq!(typed(command), Some(Why::Secret), "{command}");
        assert!(
            masked(command).contains(&format!("{name}=… npm test")),
            "{command}"
        );
    }
    for (command, hidden) in [
        ("npm test -- --token=Abc123456", "npm test -- --token=…"),
        (
            "npm test -- --api-key Abc123456 --ci",
            "npm test -- --api-key … --ci",
        ),
        ("npm test -- ghp_4242Abcd4242", "npm test -- …"),
        ("A=1 npm test -- 'sk_test_4242Abcd'", "A=1 npm test -- …"),
    ] {
        assert_eq!(typed(command), Some(Why::Secret), "{command}");
        assert_eq!(masked(command), hidden);
    }
    for command in [
        "API_KEY=dummy npm test",
        "SECRET_KEY=test-key-for-tests npm test",
        "AUTH=1 npm test",
        "NODE_ENV=production npm test",
        "BASE_URL=https://example.com/a@b npm test",
        "npm test -- API_KEY=0123456789",
        "PYTHONPATH=src/App1 pytest",
        "DB_PASSWORD=postgres npm test",
        "npx playwright test --grep 'session token 42'",
        "npm test -- --fix-dry-run src/A1.ts",
        "npx jest sk-button",
        // For everybody to see.
        "NEXT_PUBLIC_API_KEY=pk_test_4242Abcd npm run build",
        "VITE_MAPS_KEY=Abcd12345678 npm run build",
        "CACHE_KEY=node-modules-v3 npm test",
        "KEYCLOAK_URL=https://auth.example.com/realms/a1 npm test",
    ] {
        assert_eq!(secret_in(command), None, "{command}");
        assert_eq!(masked(command), command);
    }
}

#[test]
fn a_build_is_told_from_a_check_that_has_such_a_word_in_it() {
    for command in [
        "npm run build",
        "npm run build:prod",
        "yarn web:build",
        "pnpm --filter web run compile",
        "npx tsc --build",
        "npx tsc -b packages/a",
        "npx vite build",
        "cargo build --release",
        "cargo +nightly build",
        "go build ./...",
        "npx webpack",
        "npx turbo run build test",
        "npx nx build app",
        "npx nx run-many -t build",
        "npx nx run app:build",
        "./gradlew assembleDebug",
        "mvn -q clean package",
        "make build",
        "python -m build",
        "cd web && CI=1 npm run build 2>&1 | tail -5",
        "npm run lint && npm run build",
    ] {
        assert!(builds(command), "{command}");
        assert!(makes_files(command, None), "{command}");
    }
    for command in [
        "cargo test --package api",
        "cargo test build_index",
        "npx eslint packages",
        "npm test -- packages/one",
        "npm test -- build",
        "npx nx test build-tools",
        "npx vitest run src/build.test.ts",
        "npx tsc --noEmit",
        "go test ./build/...",
    ] {
        assert!(!builds(command), "{command}");
        assert!(!makes_files(command, None), "{command}");
    }
    for command in [
        "npx tsc",
        "npx tsc -p tsconfig.build.json",
        "npx vitest run --coverage",
        "uv run pytest --cov=app",
        "npx playwright test",
    ] {
        assert!(makes_files(command, None), "{command}");
        assert!(!builds(command), "{command}");
    }
    let package = package(serde_json::json!({
        "ci": "npm run lint && npm run make",
        "lint": "eslint .",
        "make": "tsc -p . && node copy.js",
    }));
    let folder = Some(package.path());
    assert!(makes_files("npm run ci", folder));
    assert!(!makes_files("npm run lint", folder));
}

#[test]
fn a_linter_does_not_care_where_it_was_built() {
    let package = package(serde_json::json!({
        "lint": "eslint . && prettier --check .",
        "types": "tsc --noEmit",
        "test": "vitest run",
        "all": "npm run lint && npm run test",
    }));
    let folder = Some(package.path());
    for command in [
        "npx eslint .",
        "npm run lint",
        "npm run types",
        "npx tsc --noEmit 2>&1 | tail -5",
        "cargo test",
        "go test ./...",
        "uv run ruff check . && uv run mypy .",
    ] {
        assert!(!reads_builds(command, folder), "{command}");
    }
    for command in ["npm test", "npm run all", "npx vitest run", "npm run other"] {
        assert!(reads_builds(command, folder), "{command}");
    }
    // Packages that depend on one another read each other's types.
    std::fs::write(package.path().join("pnpm-workspace.yaml"), "").unwrap();
    assert!(reads_builds("npm run types", folder));
    assert!(!reads_builds("npm run lint", folder));
}

#[test]
fn what_stands_before_a_build_shows_whether_its_files_are_wanted() {
    let prepares = |text: &str| prepares_files(&text.split(' ').collect::<Vec<_>>());
    for text in [
        "rm -rf dist",
        "npx rimraf dist",
        "npm run clean",
        "cp a b",
        "find . -delete",
    ] {
        assert!(prepares(text), "{text}");
    }
    for text in [
        "ls -la",
        "node -v",
        "npm --version",
        "git pull",
        "npm ci",
        "which node",
    ] {
        assert!(!prepares(text), "{text}");
    }
    assert!(is_an_output_folder("web/dist/") && is_an_output_folder("'.next'"));
    assert!(!is_an_output_folder("web") && !is_an_output_folder("../api"));
}

#[test]
fn the_program_of_a_command_is_named_without_what_starts_it() {
    for (command, name) in [
        ("npx --yes tsc --noEmit", "tsc"),
        ("CI=1 timeout 60 npm test", "npm"),
        ("uv run --frozen pytest -q", "pytest"),
        ("python3 -m pytest", "pytest"),
        ("./gradlew test", "gradlew"),
        ("pnpm exec eslint .", "eslint"),
        ("", ""),
    ] {
        assert_eq!(program(command), name, "{command}");
    }
}

#[test]
fn a_check_that_is_asked_for_a_file_stays() {
    for command in [
        "go test ./... -coverprofile=c.out",
        "go test -coverprofile c.out ./...",
        "go test --coverprofile=c.out ./...",
        "go test -trace=t.out ./...",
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
        "types": "tsc --noEmit",
        "types:api": "openapi-typescript api.yaml -o src/api.ts",
        "schema": "node tools/schema.js --out schema.json",
        "client": "prisma generate && echo done",
        "site": "prisma generate && next build",
        "svelte": "svelte-kit sync && svelte-check --tsconfig ./tsconfig.json",
        "pretypes": "openapi-typescript api.yaml -o src/api.ts",
        "report": "vitest run --reporter=junit --outputFile=junit.xml",
        "bundle": "esbuild src/a.ts --outfile=dist/a.js",
        "touched": "eslint $(git diff --name-only main)",
        "local": "BASE_URL=http://localhost:3000 playwright test",
        "golden": "UPDATE_GOLDEN=1 jest"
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
    assert_eq!(said("npm run types:api"), Some(Why::ChangesFiles));
    assert_eq!(said("npm run schema"), Some(Why::WritesAFile));
    assert_eq!(said("npm run client"), Some(Why::ChangesFiles));
    // What is made on the way is used on the way.
    assert_eq!(said("npm run site"), None);
    assert_eq!(said("npm run svelte"), None);
    let generates_here = |text: &str| generates_in(text, Some(&inside));
    assert!(generates_here("npm run client") && generates_here("npm run schema"));
    assert!(!generates_here("npm run lint") && !generates_here("npm run report"));
    assert_eq!(said("npm run report"), None, "a report beside the check");
    assert_eq!(
        said("npm run bundle"),
        None,
        "a build is there for its files"
    );
    assert_eq!(said("npm run touched"), Some(Why::OnlyHere));
    assert_eq!(said("npm run local"), Some(Why::OnlyHere));
    assert_eq!(said("npm run golden"), Some(Why::ChangesFiles));
    // The package of another folder, wherever npm is told so.
    let name = package.path().file_name().unwrap().to_string_lossy();
    for command in [
        format!("npm run watch --prefix {name}"),
        format!("npm run --prefix={name} watch -- --ci"),
    ] {
        let said = of(&command, package.path().parent());
        assert_eq!(said, Some(Why::KeepsRunning), "{command}");
    }
    assert_eq!(
        said("npm run lint:css -w web"),
        None,
        "only npm knows where that is"
    );
    assert_eq!(
        said("npm run lint:fix --workspace web"),
        Some(Why::OnlyHere)
    );
    let above = of(
        &format!("npm --prefix {name} run watch"),
        package.path().parent(),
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
        assert!(generates(&words(text), None), "{text}");
    }
    for text in [
        "npm run build",
        "set -o pipefail",
        "npm test -- --generateCoverage",
        "node gen.js",
        // A word in a name says nothing.
        "npx vitest run src/generateToken.test.ts",
        "npx jest generateToken",
        "cargo test -p codegen",
        "git add src/generateToken.ts",
        "go test ./codegen/...",
    ] {
        assert!(!generates(&words(text), None), "{text}");
    }
    assert!(leaves_a_report("npm test -- --coverage"));
    assert!(!leaves_a_report("npm test -- --coverage=false"));
    assert!(!leaves_a_report("npm test"));
}

#[test]
fn a_script_of_another_package_is_read_too() {
    let dir = tempfile::tempdir().unwrap();
    let write = |file: &str, scripts: serde_json::Value| {
        let path = dir.path().join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let name = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let mut package = serde_json::json!({"name": name, "scripts": scripts});
        if file == "package.json" {
            package["workspaces"] = serde_json::json!(["packages/*"]);
        }
        std::fs::write(path, package.to_string()).unwrap();
    };
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    write(
        "package.json",
        serde_json::json!({
            "lint": "turbo run lint",
            "test": "npm run test --workspaces --if-present",
            "types": "npm run types -w web && npm run types -w api",
            "check": "run-s 'types' lint:api",
            "lint:api": "npm run lint -w api",
            "both": "concurrently \"npm run lint -w web\" \"npm run types\"",
            "nx:lint": "nx run-many --target=lint",
            "nx:both": "nx run-many -t types,lint",
            "nx:one": "nx run web:lint",
            "nx:types": "nx run-many --targets=types,test",
            "turbo:one": "turbo run web#lint",
            "filter": "pnpm --filter './packages/*' lint",
            "yarn:all": "yarn workspaces foreach -A run lint",
        }),
    );
    write(
        "packages/web/package.json",
        serde_json::json!({"lint": "eslint . --fix", "test": "vitest run", "types": "tsc --noEmit"}),
    );
    write(
        "packages/api/package.json",
        serde_json::json!({
            "lint": "eslint .",
            "test": "node --test",
            "types": "tsc --noEmit",
            "e2e": "docker compose up -d && node --test e2e",
        }),
    );
    let said = |text: &str| of(text, Some(dir.path()));
    for text in [
        "npm run lint -w api",
        "npm test -w web",
        "npm test",
        "npm run types",
        "npm run check",
        "npm run nx:types",
        "yarn workspace api lint",
        "pnpm -r --filter api lint",
        "pnpm --filter ./packages/api lint",
    ] {
        assert_eq!(said(text), None, "{text}");
    }
    for text in [
        "npm run lint -w web",
        "npm run lint --workspaces",
        "pnpm -r lint",
        "npm run lint",
        "npm run both",
        "npm run nx:lint",
        "npm run nx:both",
        "npm run nx:one",
        "npm run turbo:one",
        "npm run filter",
        "npm run yarn:all",
    ] {
        assert_eq!(said(text), Some(Why::ChangesFiles), "{text}");
    }
    assert_eq!(said("npm run e2e --workspace=api"), Some(Why::OnlyHere));
    assert!(!reads_builds("npm run lint -w api", Some(dir.path())));
}
