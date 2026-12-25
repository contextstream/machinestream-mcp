//! How tools say that what they were asked for is not there: a test, a script, a package.
//!
//! On a commit from before a test came, its check fails, and that says nothing of what broke it
//! later. Or it passes, because no test is left to fail. Whoever compares a check on two commits
//! goes by this. A failure that names a test is never read so: in a project of many packages one
//! may have nothing to check, and another one fails.

use std::sync::LazyLock;

use regex::Regex;

use crate::format::strip_ansi;
use crate::how_it_fails::{Signs, OF_A_PACKAGE};

/// What a line begins with, and what it has to have after that.
const LINES: &[(&str, &str)] = &[
    // cargo
    ("error: no bench target named `", "`"),
    ("error: no bin target named `", "`"),
    ("error: no example target named `", "`"),
    ("error: no test target named `", "`"),
    ("error: no such command: `", "`"),
    (
        "error: package ID specification `",
        "` did not match any packages",
    ),
    ("error: the package '", " does not contain th"),
    ("error: none of the selected packages contains th", ""),
    ("error: could not find `Cargo.toml` in `", ""),
    ("error: manifest path `", "` does not exist"),
    // npm, pnpm, yarn and bun
    ("Error: no test specified", ""),
    ("npm error Missing script: ", ""),
    ("npm ERR! Missing script: ", ""),
    ("npm error enoent Could not read package.json", ""),
    ("npm ERR! enoent Could not read package.json", ""),
    ("ERR_PNPM_NO_SCRIPT", ""),
    ("ERR_PNPM_RECURSIVE_RUN_NO_SCRIPT", ""),
    ("ERR_PNPM_NO_IMPORTER_MANIFEST_FOUND", ""),
    ("error Command \"", "\" not found."),
    ("Usage Error: Couldn't find a script named \"", ""),
    ("error: Script not found \"", ""),
    // What scripts of such projects run
    ("No test files found, exiting with code ", "1"),
    ("Error: No test files found", ""),
    ("No tests found, exiting with code ", "1"),
    ("No files matching the pattern \"", "\" were found"),
    ("error TS5057: ", ""),
    ("error TS5058: ", ""),
    ("error TS18003: ", ""),
    ("tsc: The TypeScript Compiler - Version ", ""),
    // node and pytest
    ("Could not find '", "'"),
    ("ERROR: file or directory not found: ", ""),
    ("ERROR: not found: ", ""),
    // go
    ("stat ", ": directory not found"),
    ("pattern ", ": no such file or directory"),
    // make, just, and the tools of Java, .NET and Ruby
    ("make: *** No targets specified and no makefile found.", ""),
    ("error: Justfile does not contain recipe", ""),
    ("error: justfile does not contain recipe", ""),
    ("Task '", "' not found in "),
    ("Cannot locate tasks that match '", ""),
    (
        "[ERROR] Could not find the selected project in the reactor",
        "",
    ),
    ("MSBUILD : error MSB1003: ", ""),
    ("MSBUILD : error MSB1009: ", ""),
    ("Could not locate Gemfile", ""),
    ("Don't know how to build task '", ""),
];

/// What `output` says is not there, when that is why the check ended with `exit`: the line that
/// says it.
pub fn nothing_there(exit: i32, output: &str) -> Option<String> {
    // A target that make needs for another one is not what it was asked for.
    static NO_TARGET: LazyLock<Regex> = LazyLock::new(|| {
        let whole = r"^make: \*\*\* No rule to make target '[^']*'\.\s+Stop\.$";
        Regex::new(whole).expect("a valid pattern")
    });
    // pytest sums up with this. It ends with 5 then, and with 3 when it broke down itself.
    static NO_TEST: LazyLock<Regex> = LazyLock::new(|| {
        let whole = r"^=*\s*(?:no tests ran|\d+ deselected) in [\d.]+s\b[^a-z]*$";
        Regex::new(whole).expect("a valid pattern")
    });
    let plain = strip_ansi(output);
    if exit == 0 {
        return ran_nothing(&plain).then(|| "no test ran".to_string());
    }
    if Signs::of(&plain).name_a_test() {
        return None;
    }
    let is_one = |line: &&str| {
        let says = |(start, then): &(&str, &str)| {
            let rest = line.strip_prefix(start);
            rest.is_some_and(|rest| rest.contains(then))
        };
        let is_no_test = matches!(exit, 4 | 5) && NO_TEST.is_match(line);
        LINES.iter().any(says) || NO_TARGET.is_match(line) || is_no_test
    };
    let mut lines = plain.lines().map(str::trim);
    let found = lines.find(is_one)?;
    Some(crate::status::one_line(found.trim_matches(['=', ' ']), 160))
}

/// How the sums of test runners look when a test ran. A package may have some, and another none.
const RAN: &[&str] = &[
    r"test result: \w+\. (?:0 passed; )?(?:0 failed; )?(?:0 ignored; )?[1-9]",
    r"ok  \t\S+\t(?:[\d.]+s|\(cached\))(?:\s+coverage: .*)?$",
    r"(?:#|ℹ) (?:pass|fail)\s+[1-9]",
    r"Tests:?\s.*\b[1-9]\d* (?:passed|failed)\b",
    r"Tests run: [1-9]",
    r"[1-9]\d* (?:passing|failing|pass|fail)\b",
    r"[1-9]\d* tests? (?:passed|failed)\b",
    r"ok \| [1-9]\d* passed\b",
    r"[1-9]\d* (?:examples?|specs?), ",
    r"=* ?.*\b[1-9]\d* passed\b.* in [\d.]+s\b",
    r"OK \([1-9]",
    r"Passed!",
];

/// How they look when none did.
const RAN_NONE: &[&str] = &[
    r"test result: ok\. 0 passed; 0 failed; 0 ignored; 0 measured",
    r"ok  \t\S+\t.*\[no tests to run\]",
    r"\?   \t\S+\t\[no test files\]",
    r"(?:#|ℹ) (?:tests|pass) 0$",
    r"Tests:?\s+(?:\d+ (?:skipped|todo|total)[,| ]*)+(?:\(\d+\))?$",
    r"No test(?:s| files) found, exiting with code 0",
    r"0 passing\b",
    r"0 (?:examples?|specs?), ",
    r"Tests run: 0,",
    r"=* ?\d+ (?:skipped|deselected)\b.* in [\d.]+s\b",
    r"No tests executed!",
    r"No test matches the given testcase filter",
];

/// Whether a check passed without any test: `cargo test total` where no test has that name, `go
/// test ./... -run Total`, `jest -t total`.
fn ran_nothing(output: &str) -> bool {
    static SOME: LazyLock<Regex> = LazyLock::new(|| sums(RAN));
    static NONE: LazyLock<Regex> = LazyLock::new(|| sums(RAN_NONE));
    static SCRIPT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^> \S+@\S* \S").expect("a valid pattern"));
    // With several packages, each of them has to say so. One of the scripts may start the others.
    let scripts = SCRIPT.find_iter(output).count();
    let least = scripts.saturating_sub(1).max(1);
    !SOME.is_match(output) && NONE.find_iter(output).count() >= least
}

/// Any of these at the start of a line, behind the package that the line may be from.
fn sums(patterns: &[&str]) -> Regex {
    let whole = format!(r"(?m)^{OF_A_PACKAGE}\s*(?:{})", patterns.join("|"));
    Regex::new(&whole).expect("a valid pattern")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_there_is_told_from_what_fails() {
        // As the tools themselves say it.
        for (output, line) in [
            (
                "\u{1b}[1m\u{1b}[91merror\u{1b}[0m: no test target named `total` in default-run packages\n",
                "error: no test target named `total` in default-run packages",
            ),
            (
                "error: the package 'prices' does not contain this feature: tax\n",
                "error: the package 'prices' does not contain this feature: tax",
            ),
            (
                "\n> shop@1.0.0 test\n> echo \"Error: no test specified\" && exit 1\n\nError: no test specified\n",
                "Error: no test specified",
            ),
            (
                "npm error Missing script: \"test:unit\"\nnpm error\nnpm error To see a list of scripts, run:\n",
                "npm error Missing script: \"test:unit\"",
            ),
            (
                " ERR_PNPM_NO_SCRIPT  Missing script: lint\n\nCommand \"lint\" not found.\n",
                "ERR_PNPM_NO_SCRIPT Missing script: lint",
            ),
            (
                "\n RUN  v5.1.2 /srv/web\n\nNo test files found, exiting with code 1\n\nfilter: src/tax.test.ts\n",
                "No test files found, exiting with code 1",
            ),
            (
                "Oops! Something went wrong! :(\n\nESLint: 10.17.0\n\nNo files matching the pattern \"lib\" were found.\n",
                "No files matching the pattern \"lib\" were found.",
            ),
            (
                "ERROR: file or directory not found: tests/test_tax.py\n\ncollected 0 items\n",
                "ERROR: file or directory not found: tests/test_tax.py",
            ),
            (
                "collected 1 item / 1 deselected / 0 selected\n\n============ 1 deselected in 0.00s ============\n",
                "1 deselected in 0.00s",
            ),
            ("\nno tests ran in 0.01s\n", "no tests ran in 0.01s"),
            (
                "# ./tax\nstat /srv/api/tax: directory not found\nFAIL\t./tax [setup failed]\nFAIL\n",
                "stat /srv/api/tax: directory not found",
            ),
            (
                "make: *** No rule to make target 'lint'.  Stop.\n",
                "make: *** No rule to make target 'lint'. Stop.",
            ),
        ] {
            assert_eq!(nothing_there(5, output).as_deref(), Some(line), "{output}");
        }
        for output in [
            "",
            "test adds ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed\nerror: test failed, to rerun pass `--test total`\n",
            "error[E0432]: unresolved import `prices::tax`\n",
            "make: *** No rule to make target 'tax.c', needed by 'tax.o'.  Stop.\n",
            "FAILED tests/test_tax.py::test_total - assert 5 == 6\n======= 1 failed, 1 deselected in 0.02s =======\n",
            "AssertionError: expected 'No tests found' to equal 'x'\n",
            "tax/tax.go:3:8: no required module provides package example.test/money\n",
            "error TS2307: Cannot find module './tax' or its corresponding type declarations.\n",
        ] {
            assert_eq!(nothing_there(1, output), None, "{output}");
        }
    }

    #[test]
    fn a_check_that_ran_no_test_did_not_pass() {
        let none = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out; finished in 0.00s\n";
        let some = "running 1 test\ntest adds ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out; finished in 0.00s\n";
        for (output, is_nothing) in [
            (none.to_string(), true),
            (format!("{none}{none}"), true),
            (format!("{none}{some}{none}"), false),
            ("ok  \texample.test/shop/cart\t0.002s [no tests to run]\n?   \texample.test/shop\t[no test files]\n".to_string(), true),
            ("ok  \texample.test/shop/cart\t0.002s\n?   \texample.test/shop\t[no test files]\n".to_string(), false),
            ("TAP version 13\n1..0\n# tests 0\n# suites 0\n# pass 0\n".to_string(), true),
            ("# tests 10\n# pass 10\n".to_string(), false),
            ("No test files found, exiting with code 0\n".to_string(), true),
            // A name that no test has, in jest and in vitest.
            ("Test Suites: 1 skipped, 0 of 1 total\nTests:       1 skipped, 1 total\nSnapshots:   0 total\n".to_string(), true),
            ("\n ↓ test/total.test.js (1 test | 1 skipped)\n\n Test Files  1 skipped (1)\n      Tests  1 skipped (1)\n   Start at  19:53:37\n".to_string(), true),
            ("Tests:       2 skipped, 1 passed, 3 total\n".to_string(), false),
            ("      Tests  1 passed | 1 skipped (2)\n".to_string(), false),
            // One package has tests, and the other one has none.
            ("PASS test/total.test.js\n\nTests:       1 passed, 1 total\n\n> types@1.0.0 test\n> jest --passWithNoTests\n\nNo tests found, exiting with code 0\n".to_string(), false),
            ("No tests found, exiting with code 0\nNo tests found, exiting with code 0\n".to_string(), true),
            ("> cart@1.0.0 test\n> ava\n\n  ✔ adds\n  ─\n\n  1 test passed\n\n> types@1.0.0 test\n\nNo test files found, exiting with code 0\n".to_string(), false),
            // A runner that nobody here knows.
            ("> shop@1.0.0 test\n> npm test --workspaces\n\n> cart@1.0.0 test\n> check-all\n\nall is well\n\n> types@1.0.0 test\n\nNo test files found, exiting with code 0\n".to_string(), false),
            ("> shop@1.0.0 test\n> jest --passWithNoTests\n\nNo tests found, exiting with code 0\n".to_string(), true),
            ("packages/a test: # tests 0\npackages/a test: # pass 0\npackages/b test: # tests 3\npackages/b test: # pass 3\n".to_string(), false),
            ("packages/a test: # tests 0\npackages/a test: # pass 0\n".to_string(), true),
            ("  0 passing (1ms)\n".to_string(), true),
            ("  3 passing (4ms)\n".to_string(), false),
            ("===== 3 skipped in 0.01s =====\n".to_string(), true),
            ("===== 2 passed, 3 skipped in 0.01s =====\n".to_string(), false),
            ("0 examples, 0 failures\n".to_string(), true),
            ("ok  \texample.test/shop\t(cached)\tcoverage: 81.0% of statements\n?   \texample.test/shop/cmd\t[no test files]\n".to_string(), false),
            ("[INFO] Tests run: 0, Failures: 0, Errors: 0, Skipped: 0\n[INFO] Tests run: 4, Failures: 0, Errors: 0, Skipped: 0\n".to_string(), false),
            ("Checked 12 files, no issues.\n".to_string(), false),
            (String::new(), false),
        ] {
            let said = nothing_there(0, &output);
            assert_eq!(said.as_deref(), is_nothing.then_some("no test ran"), "{output}");
        }
        // Beside a test that fails, a package without tests says nothing.
        let one = "  ● adds\n\nTests:       1 failed, 1 total\n\n> types@1.0.0 test\n\nNo tests found, exiting with code 0\n";
        assert_eq!(nothing_there(1, one), None);
        let one = "error: no test target named `gate` in default-run packages\n";
        assert!(nothing_there(101, one).is_some());
        assert_eq!(nothing_there(1, &format!("{one}not ok 1 - adds\n")), None);
        // pytest that broke down itself says the same words.
        let broke = "INTERNALERROR> ZeroDivisionError: division by zero\n\n===== no tests ran in 0.01s =====\n";
        assert_eq!(nothing_there(3, broke), None);
        assert_eq!(
            nothing_there(5, broke).as_deref(),
            Some("no tests ran in 0.01s")
        );
    }
}
