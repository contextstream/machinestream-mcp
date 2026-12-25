//! What a failed check's output says of the failure.
//!
//! [`failing_part`] is the part to show. [`Signs`] tell whether a check fails on two commits in
//! the same way. That matters to whoever looks for the commit that broke it: a new test does not
//! even compile on a commit from before the code it is about, and a suite may have been red for
//! another reason once.
//!
//! Nothing here knows which tool ran. It goes by how a line looks, and when that says nothing,
//! two failures count as the same.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::format::{cut_line, strip_ansi, tail, Tail};
use crate::status::one_line;

/// Signs that are kept of one output.
const MOST: usize = 500;

/// How a line looks that says what failed.
const SAYS_IT: &[&str] = &[
    r"\bpanicked at\b",
    r"^error(?:\[|:)",
    r"\berror TS\d+:",
    r"^\s*(?:FAIL|FAILED)\b",
    r"^\s*--- FAIL: ",
    r"^E\s{2,}\S",
    r"\b[A-Z][A-Za-z]*(?:Error|Exception)\b",
    r"\bError(?: \[\w+\])?: ",
    r"^\s*[✖✗✘×●]\s",
    r"^\s*not ok \d+ - ",
    r"^\s+\d+:\d+\s+error\s",
    r":\d+(?::\d+)?:?\s+(?:fatal )?error\b",
    r"^\s*\S+\.\w+:\d+(?::\d+)?: \S",
];

/// Lines of that look that stand below any failure, or below none.
const SAYS_NOTHING: &[&str] = &[
    r"^error: (?:test failed, to rerun|\d+ targets? failed|aborting due to|could not compile|build failed)",
    r"^error Command failed with exit code",
    r"^npm (?:error|ERR!)",
    r"\bELIFECYCLE\b",
    // jest, vitest and go name the file or the package on a line of its own.
    r"^\s*FAIL(?:\s+\S+(?:\s+(?:\[.*\]|\(?[\d.]+\s?m?s\)?))?)?\s*$",
    r"^FAILED \((?:failures|errors)=",
    r"^\s*[✖✗✘×] (?:\d+ problems?\b|failing tests:)",
    r"(?i)\bwarning\b",
];

/// How a line looks that names a test that failed, as the runners of tests write it.
const A_TEST: &[&str] = &[
    // cargo
    r"^test (?P<cargo>.+) \.\.\. FAILED$",
    // vitest: the file, then the test's place in it. Then vitest, node, mocha and jest.
    r"^\s*FAIL\s+(?P<vitest>\S+ > .+)$",
    r"^\s*[✖✗✘×●] (?P<mark>.+?)(?: \(?[\d.]+\s?m?s\)?)?$",
    r"^\s*not ok \d+ - (?P<tap>.+)$",
    // pytest and unittest
    r"^FAILED (?P<pytest>\S+::.+?)(?: - .*)?$",
    r"^(?:FAIL|ERROR): (?P<unittest>\w+ \(.+\))$",
    // go, and the tools of Java, .NET, Ruby and PHP
    r"^\s*--- FAIL: (?P<go>\S+) \(",
    r"^(?P<gradle>\S+ > .+) FAILED$",
    r"^\[ERROR\]\s+(?P<maven>[\w.$]+[.:]\w+):\d+",
    r"^\s*Failed (?P<dotnet>[\w.]+(?:\(.*\))?) \[",
    r"^rspec (?P<rspec>\S+)",
    r"^\d+\) (?P<phpunit>[\w\\]+::\w+)",
];

/// What stands in the place of a test's name and is none: jest, when nothing of a file could run,
/// node's heading, and the sums of linters.
const NO_TEST: &str =
    r"^(?:Test suite failed to run|Console|Validation Error:?|failing tests:|\d+ problems?\b.*)$";

fn any_of(patterns: &[&str]) -> Regex {
    Regex::new(&patterns.join("|")).expect("a valid pattern")
}

/// What of a failed check's output tells the failure: from the first line that looks like one on,
/// without the stack below it. The end of the output, when no line does.
pub fn failing_part(text: &str, max_lines: usize) -> Tail {
    static BEGINS: LazyLock<Regex> = LazyLock::new(|| any_of(SAYS_IT));
    static FRAME: LazyLock<Regex> = LazyLock::new(|| {
        any_of(&[
            "^stack backtrace:$",
            r"^\s+\d+: \S",
            r"^\s+at \S",
            "^note: Some details are omitted",
        ])
    });
    let plain = strip_ansi(text);
    let all = plain.trim_end().lines();
    let lines = all.clone().skip_while(|line| !BEGINS.is_match(line));
    let told = lines.filter(|line| !FRAME.is_match(line)).take(max_lines);
    let told: Vec<String> = told.map(cut_line).collect();
    if told.is_empty() {
        return tail(text, max_lines);
    }
    Tail {
        shown: told.len(),
        truncated: told.len() < all.count(),
        text: told.join("\n").trim_end().to_string(),
    }
}

/// What names a failure, in a form that is the same on another commit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signs {
    /// The names of the tests that failed.
    tests: HashSet<String>,
    /// The lines that say what failed, without their numbers: those change with every line that
    /// is added above.
    lines: HashSet<String>,
    /// The first one, as it stands in the output.
    pub first: Option<String>,
}

impl Signs {
    pub fn of(output: &str) -> Self {
        static A_SIGN: LazyLock<Regex> = LazyLock::new(|| any_of(SAYS_IT));
        static TEST: LazyLock<Vec<Regex>> =
            LazyLock::new(|| A_TEST.iter().map(|one| any_of(&[one])).collect());
        static NO_NAME: LazyLock<Regex> = LazyLock::new(|| any_of(&[NO_TEST]));
        // A test in the documentation, and one of rspec, are named by their line too.
        static PLACE: LazyLock<Regex> = LazyLock::new(|| any_of(&[r" \(line \d+\)$", r":\d+$"]));
        static NONE: LazyLock<Regex> = LazyLock::new(|| any_of(SAYS_NOTHING));
        static NUMBER: LazyLock<Regex> =
            LazyLock::new(|| any_of(&[r"\b[0-9a-f]*\d[0-9a-f]{7,}\b", r"\d+(?:\.\d+)?"]));
        let plain = strip_ansi(output);
        let mut signs = Self::default();
        for line in plain.lines() {
            let test = TEST.iter().find_map(|test| test.captures(line));
            let test = test.and_then(|found| found.iter().skip(1).flatten().next());
            let test = test.map(|test| test.as_str().trim());
            if let Some(test) = test.filter(|test| !NO_NAME.is_match(test)) {
                if signs.tests.len() < MOST {
                    signs.tests.insert(PLACE.replace(test, "").into_owned());
                }
            } else if !A_SIGN.is_match(line) || NONE.is_match(line) || signs.lines.len() >= MOST {
                continue;
            } else {
                let line = one_line(line, 300);
                signs
                    .lines
                    .insert(NUMBER.replace_all(&line, "#").into_owned());
            }
            signs.first.get_or_insert_with(|| one_line(line, 300));
        }
        signs
    }

    /// Whether they tell which test failed.
    pub fn name_a_test(&self) -> bool {
        !self.tests.is_empty()
    }

    /// Whether the two outputs tell of different failures. Not when one of them tells nothing.
    pub fn is_another(&self, other: &Self) -> bool {
        // Every test of a runner fails with the same words, so where tests are named, only their
        // names count.
        if !self.tests.is_empty() && !other.tests.is_empty() {
            return self.tests.is_disjoint(&other.tests);
        }
        let says = |one: &Self| !one.tests.is_empty() || !one.lines.is_empty();
        says(self) && says(other) && self.lines.is_disjoint(&other.lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARGO: &str = "   Compiling shop v0.1.0 (/srv/shop)\nrunning 1 test\ntest adds ... FAILED\n\nfailures:\n\n---- adds stdout ----\n\nthread 'adds' (7) panicked at tests/total.rs:3:13:\nassertion `left == right` failed\n  left: 5\n right: 6\nstack backtrace:\n   0: __rustc::rust_begin_unwind\n             at /rustc/59807616/library/std/src/panicking.rs:689:5\nnote: Some details are omitted, run with `RUST_BACKTRACE=full` for a verbose backtrace.\n\n\nfailures:\n    adds\n\ntest result: FAILED. 0 passed; 1 failed\n\nerror: test failed, to rerun pass `--test total`\n";
    const VITEST: &str = " RUN  v5.1.2 /srv/web\n\n ❯ src/cart.test.js (1 test | 1 failed) 9ms\n   × the total has every price 8ms\n\n FAIL  src/cart.test.js > the total has every price\nAssertionError: expected 100 to be 350 // Object.is equality\n\n Test Files  1 failed (1)\n";

    #[test]
    fn the_part_that_tells_the_failure_is_found() {
        for (output, part) in [
            (
                CARGO,
                "thread 'adds' (7) panicked at tests/total.rs:3:13:\nassertion `left == right` failed\n  left: 5\n right: 6",
            ),
            (
                VITEST,
                "   × the total has every price 8ms\n\n FAIL  src/cart.test.js > the total has every price\nAssertionError: expected 100 to be 350 // Object.is equality",
            ),
            (
                "src/tax.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.\n",
                "src/tax.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.",
            ),
            (
                "collected 1 item\n\ntests/test_tax.py F\n\n    def test_total():\n>       assert total() == 6\nE       assert 5 == 6\n",
                "E       assert 5 == 6",
            ),
            (
                "--- FAIL: TestTotal (0.00s)\n    tax_test.go:7: got 5\nFAIL\n",
                "--- FAIL: TestTotal (0.00s)\n    tax_test.go:7: got 5\nFAIL",
            ),
            ("one\ntwo\nthree\nfour\nfive\n", "two\nthree\nfour\nfive"),
        ] {
            assert_eq!(failing_part(output, 4).text, part);
        }
    }

    /// As the tools say it: a test that fails, and the same test without the code it is about.
    #[test]
    fn a_test_that_fails_is_told_from_one_that_has_nothing_to_test() {
        for (fails, without) in [
            (
                CARGO,
                "   Compiling shop v0.1.0 (/srv/shop)\nerror[E0432]: unresolved import `shop::cart`\n --> tests/total.rs:1:11\n  |\n1 | use shop::cart::total;\n  |           ^^^^ could not find `cart` in `shop`\n\nerror: could not compile `shop` (test \"total\") due to 1 previous error\n",
            ),
            (
                VITEST,
                " RUN  v5.1.2 /srv/web\n\n ❯ src/cart.test.js (0 test)\n\n FAIL  src/cart.test.js [ src/cart.test.js ]\nError: Cannot find module './cart.js' imported from /srv/web/src/cart.test.js\n ❯ src/cart.test.js:2:1\n\n Test Files  1 failed (1)\n",
            ),
            (
                "FAIL src/cart.test.js\n  ● the total has every price\n\n    expect(received).toBe(expected) // Object.is equality\n\n      at Object.<anonymous> (src/cart.test.js:2:69)\n\nTest Suites: 1 failed, 1 total\n",
                "FAIL src/cart.test.js\n  ● Test suite failed to run\n\n    Cannot find module './cart.js' from 'src/cart.test.js'\n\nTest Suites: 1 failed, 1 total\n",
            ),
            (
                "TAP version 13\n# Subtest: the total has every price\nnot ok 1 - the total has every price\n  ---\n  duration_ms: 1.050047\n  error: '100 == 350'\n  name: 'AssertionError'\n",
                "TAP version 13\n# node:internal/modules/esm/resolve:275\n# Error [ERR_MODULE_NOT_FOUND]: Cannot find module '/srv/web/src/cart.js' imported from /srv/web/cart.test.js\n#   code: 'ERR_MODULE_NOT_FOUND',\n# Subtest: cart.test.js\nnot ok 1 - cart.test.js\n  ---\n  duration_ms: 75.567775\n  error: 'test failed'\n",
            ),
            (
                "    def test_total():\n>       assert total([250, 100]) == 350\nE       assert 100 == 350\n\ntest_cart.py:4: AssertionError\n=== short test summary info ===\nFAILED test_cart.py::test_total - assert 100 == 350\n",
                "ImportError while importing test module '/srv/api/test_cart.py'.\nE   ModuleNotFoundError: No module named 'cart'\n=== short test summary info ===\nERROR test_cart.py\n!!! Interrupted: 1 error during collection !!!\n",
            ),
            (
                "--- FAIL: TestTotal (0.00s)\n    cart_test.go:7: got 100\nFAIL\nFAIL\texample.test/shop/cart\t0.004s\nFAIL\n",
                "# example.test/shop/cart [example.test/shop/cart.test]\ncart/cart_test.go:6:5: undefined: Total\nFAIL\texample.test/shop/cart [build failed]\nFAIL\n",
            ),
        ] {
            let (fails, without) = (Signs::of(fails), Signs::of(without));
            assert!(fails.is_another(&without), "{fails:?} {without:?}");
            assert!(without.is_another(&fails));
        }
    }

    #[test]
    fn the_same_failure_is_the_same_wherever_it_stands() {
        let moved = CARGO
            .replace("rs:3:13", "rs:8:5")
            .replace("(7)", "(4711)")
            .replace("left: 5", "left: 7");
        // One of two that fail is enough.
        let more = format!("{}test takes ... FAILED\n", VITEST.replace("8ms", "11ms"));
        let types =
            "src/tax.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.\n";
        for (one, other) in [
            (CARGO, moved.as_str()),
            (VITEST, more.as_str()),
            (types, &types.replace("(3,5)", "(12,9)")),
        ] {
            let (one, other) = (Signs::of(one), Signs::of(other));
            assert!(!one.is_another(&other), "{one:?} {other:?}");
        }
        // A linter's sum is no name, and a test in the documentation is not another one when it moves.
        let lint = "/srv/web/src/a.js\n  3:5  error  'x' is never used  no-unused-vars\n\n✖ 1 problem (1 error, 0 warnings)\n";
        let more = lint
            .replace("3:5", "7:5")
            .replace("✖ 1 problem (1 error", "✖ 4 problems (4 errors");
        let doc = "test src/lib.rs - total (line 3) ... FAILED\n";
        for (one, other) in [(lint, &more), (doc, &doc.replace("3", "17"))] {
            let (one, other) = (Signs::of(one), Signs::of(other));
            assert!(!one.is_another(&other), "{one:?} {other:?}");
        }
        // Whoever tells nothing is not told apart.
        let silent = Signs::of("npm error Lifecycle script `test` failed with error:\nFAIL\nmake: *** [test] Error 1\n");
        assert_eq!(silent, Signs::default(), "{silent:?}");
        assert!(!silent.is_another(&Signs::of(CARGO)) && !Signs::of(CARGO).is_another(&silent));
        assert_eq!(Signs::of(types).first.as_deref(), Some(types.trim_end()));
        // Another test that fails with the same words is another failure.
        for (one, name, other) in [
            (
                "not ok 1 - adds\n  ---\n  name: 'AssertionError'\n",
                "adds",
                "ships",
            ),
            (
                "E   assert 5 == 6\nFAILED test_cart.py::test_total - assert 5 == 6\n",
                "test_total",
                "test_ships",
            ),
            (CARGO, "adds", "ships"),
            (
                "--- FAIL: TestTotal (0.00s)\n    cart_test.go:7: got 100\n",
                "TestTotal",
                "TestShips",
            ),
            (
                "FAIL: test_total (ut.T.test_total)\nAssertionError: 100 != 350\n",
                "test_total",
                "test_ships",
            ),
        ] {
            let (one, other) = (Signs::of(one), Signs::of(&one.replace(name, other)));
            assert!(one.is_another(&other), "{one:?} {other:?}");
        }
        let pytest = "FAILED test_cart.py::test_total - assert 100 == 350\n";
        let later = "FAILED test_cart.py::test_total - ZeroDivisionError: division by zero\n";
        assert!(!Signs::of(pytest).is_another(&Signs::of(later)));
    }
}
