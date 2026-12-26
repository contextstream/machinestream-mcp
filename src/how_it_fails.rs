//! What a failed check's output says of the failure.
//!
//! [`failing_part`] is the part to show. [`Signs`] tell whether a check fails on two commits in
//! the same way. That matters to whoever looks for the commit that broke it: a new test does not
//! even compile on a commit from before the code it is about, and a suite may have been red for
//! another reason once, or always.
//!
//! Nothing here knows which tool ran. It goes by how a line looks.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use crate::format::{cut_line, strip_ansi, tail, Tail};
use crate::status::one_line;

/// Signs that are kept of one output.
const MOST: usize = 500;
/// Tests that may be new, for the others to tell whether a failure is the same.
const MOST_NEW: usize = 5;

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
    r"^\s*[✖✗✘✕×●]\s",
    r"^\s*not ok \d+ - ",
    r"^\s+\d+:\d+\s+error\s",
    r":\d+(?::\d+)?:?\s+(?:fatal )?error\b",
    r"^\s*\S+\.\w+:\d+(?::\d+)?: \S",
    // What formatters say of a file.
    r"^\[warn\] \S+\.\w+$",
    r"^[Ww]ould reformat:? \S",
    r"^Diff in \S",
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

/// The package that a runner of many packages puts before each line of one.
pub const OF_A_PACKAGE: &str = r"(?:\[[\w@./-]+\]:? |[\w@./-]+(?: [\w:.-]+)?: )?";

/// How a line looks that names a test that failed, as the runners of tests write it.
const A_TEST: &[&str] = &[
    // cargo, and nextest
    r"test (.+) \.\.\. FAILED",
    r"FAIL \[\s*[\d.]+s\](?: \(\s*\d+/\d+\))? (.+)",
    // vitest: the file, then the test's place in it. Then jest, and node.
    r"FAIL\s+(\S+ > .+)",
    r"● (.+)",
    r"not ok \d+ - (.+)",
    // pytest and unittest
    r"(?:FAILED|ERROR) (\S+::.+?)(?: - .*)?",
    r"(?:FAIL|ERROR): (\w+ \(.+\))",
    // go, and the tools of Java, .NET and Ruby
    r"--- FAIL: (\S+) \(.*",
    r"(\S+ > .+) FAILED",
    r"\[ERROR\]\s+([\w.$]+[.:]\w+):\d+.*",
    r"\[ERROR\]\s+([\w.$]+)\b.*<<< (?:FAILURE|ERROR)!",
    r"Failed ([\w.]+(?:\(.*\))?) \[.*",
    r"rspec (\S+(?: # .+)?)",
];

/// A mark before the bare name of a test. Vitest and jest name it once more, with its place, and
/// then this one says nothing new. Node has only this.
const MARKED: &str = r"[✖✗✘✕×] (.+?)(?: \(?[\d.]+\s?m?s\)?)?(?: \((?:retry|repeat) x\d+\))*";

/// How a line looks that says where a test that failed is from: a target of cargo, a file, a
/// package of go. Two of the same name are told apart by it.
const FROM: &[&str] = &[
    r"error: test failed, to rerun pass `(.+)`",
    r"`((?:-p \S+ )?--(?:lib|bin|test|doc|example|bench)\b.*)`",
    r"FAIL\s+(\S+\.\w+)(?: \(?[\d.]+\s?m?s\)?)?",
    r"FAIL\t(\S+)\t[\d.]+s",
    r"location: '(.+?):\d+:\d+'",
    r"test at (\S+?):\d+:\d+",
];

/// A test in a numbered list, as mocha, rspec, PHPUnit, ExUnit and Playwright have it. Any list
/// looks so, so it takes a sum of failures as well.
const LISTED: &str = r"\d+\) (.+)";
const FAILED_IN_ALL: &str = r"^\s*(?:\d+ failing\b|[1-9]\d* failed$|\d+ (?:examples?|tests?|specs?), [1-9]\d* failures?|FAILURES!|Tests: \d+, .*(?:Failures|Errors): [1-9])";

/// What stands in the place of a test's name and is none: what jest says beside its tests,
/// node's heading, the sums of linters, and a test that may fail.
const NO_TEST: &str = r"^(?:Console|Validation (?:Error|Warning):?|failing tests:|\d+ problems?\b.*|.* # (?:TODO|SKIP)\b.*)$";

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
    tests: BTreeSet<String>,
    /// The lines that say what failed, without their numbers: those change with every line that
    /// is added above.
    lines: BTreeSet<String>,
    /// Where that is: files, packages and targets, as the output has them.
    places: BTreeSet<String>,
    /// There was more than is kept here.
    is_cut: bool,
    /// The first one, as it stands in the output.
    first: Option<String>,
}

/// How a failure compares to one on another commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Likeness {
    /// All that fails here fails there too.
    Same,
    /// The same, if this is what makes the difference.
    SameWith(Changes),
    Another,
}

/// What may have changed between two commits, so that one failure has two looks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// Files that are here now, and that had the other path then.
    pub moved: Vec<(String, String)>,
    /// Files and tests that were not there yet. The others fail on both.
    pub new_files: Vec<String>,
    pub new_tests: Vec<String>,
}

/// What a line is that begins with one of `patterns`, after the package it may be from.
struct Named(Vec<Regex>);

impl Named {
    fn new(patterns: &[&str]) -> Self {
        let whole = |one: &&str| format!(r"^({OF_A_PACKAGE})\s*(?:{one})\s*$");
        let patterns = patterns.iter().map(whole);
        Self(patterns.map(|one| any_of(&[&one])).collect())
    }

    /// The name in `line`, with its package.
    fn find(&self, line: &str) -> Option<String> {
        let found = self.0.iter().find_map(|one| one.captures(line))?;
        let (package, name) = (found.get(1)?.as_str(), found.get(2)?.as_str());
        Some(format!("{package}{}", name.trim()))
    }
}

impl Signs {
    pub fn of(output: &str) -> Self {
        static A_SIGN: LazyLock<Regex> = LazyLock::new(|| any_of(SAYS_IT));
        static NONE: LazyLock<Regex> = LazyLock::new(|| any_of(SAYS_NOTHING));
        static TEST: LazyLock<Named> = LazyLock::new(|| Named::new(A_TEST));
        static PLACE: LazyLock<Named> = LazyLock::new(|| Named::new(FROM));
        static NUMBERED: LazyLock<Named> = LazyLock::new(|| Named::new(&[LISTED]));
        static MARK: LazyLock<Named> = LazyLock::new(|| Named::new(&[MARKED]));
        static SUM: LazyLock<Regex> = LazyLock::new(|| any_of(&[FAILED_IN_ALL]));
        static NO_NAME: LazyLock<Regex> = LazyLock::new(|| any_of(&[NO_TEST]));
        // A file alone on its line, as eslint has it above what it says of the file.
        static A_FILE: LazyLock<Regex> = LazyLock::new(|| any_of(&[r"^(\S+\.\w+)$"]));
        static OF_A_FILE: LazyLock<Regex> = LazyLock::new(|| any_of(&[r"^\s+\d+:\d+\s+error\s"]));
        // rustc says on the line after it where an error is.
        static IS_AT: LazyLock<Regex> =
            LazyLock::new(|| any_of(&[r"^\s*--> (\S+?):\d+(?::\d+)?$"]));
        // The tools of TypeScript, Python and Go have it in front.
        static BEGINS_WITH: LazyLock<Regex> =
            LazyLock::new(|| any_of(&[r"^\s*(\S+?\.\w+)(?:\(\d+,\d+\)|(?::\d+){1,2})"]));

        let plain = strip_ansi(output);
        let mut signs = Self::default();
        let mut numbered = Vec::new();
        let mut marked = Vec::new();
        let mut of_lines = Vec::new();
        let mut has_sum = false;
        let mut file = None;
        let mut lines = plain.lines().peekable();
        while let Some(line) = lines.next() {
            has_sum |= SUM.is_match(line);
            file = match A_FILE.is_match(line) {
                true => Some(line),
                false => file.filter(|_| !line.is_empty()),
            };
            if let Some(name) = NUMBERED.find(line) {
                numbered.push((name, one_line(line, 1000)));
            }
            let test = TEST.find(line).filter(|name| !NO_NAME.is_match(name));
            if let Some(name) = test {
                signs.first.get_or_insert_with(|| one_line(line, 1000));
                signs.names(&name);
            } else if let Some(name) = MARK.find(line).filter(|name| !NO_NAME.is_match(name)) {
                signs.first.get_or_insert_with(|| one_line(line, 1000));
                marked.push(name);
            } else if let Some(place) = PLACE.find(line) {
                signs.places.insert(place);
            } else if A_SIGN.is_match(line) && !NONE.is_match(line) {
                signs.first.get_or_insert_with(|| one_line(line, 1000));
                let begins = BEGINS_WITH.captures(line).and_then(|found| found.get(1));
                let after = lines.peek().and_then(|next| IS_AT.captures(next));
                let after = after.and_then(|at| at.get(1)).map(|at| at.as_str());
                let place = begins.map(|at| at.as_str()).or(after);
                let place = place.or(file.filter(|_| OF_A_FILE.is_match(line)));
                let said = &line[begins.map_or(0, |at| at.end())..];
                signs.is_cut |= signs.lines.len() >= MOST;
                if !signs.is_cut {
                    signs.lines.insert(without_numbers(&one_line(said, 300)));
                    of_lines.extend(place.map(str::to_string));
                }
            }
        }
        if has_sum {
            for (name, line) in numbered {
                signs.first.get_or_insert(line);
                signs.names(&name);
            }
        }
        let is_told = |mark: &String| {
            let mark = without_places(mark);
            let is_it = |by: &str, name: &String| name.ends_with(&format!("{by}{mark}"));
            let mut names = signs.tests.iter();
            names.any(|name| *name == mark || is_it(" > ", name) || is_it(" › ", name))
        };
        marked.retain(|mark| !is_told(mark));
        marked.iter().for_each(|mark| signs.names(mark));
        // With a test's name, what else is said of its failure may change.
        match signs.name_a_test() {
            true => signs.lines.clear(),
            false => signs.places.extend(of_lines),
        }
        signs
    }

    /// A test, whose name may begin with its file, as in vitest and pytest.
    fn names(&mut self, test: &str) {
        self.is_cut |= self.tests.len() >= MOST;
        if self.is_cut {
            return;
        }
        let split = [" > ", "::", " # "]
            .iter()
            .find_map(|by| test.split_once(by));
        let (file, name) = match split {
            Some((file, name)) if is_a_file(&without_places(file)) => (Some(file), name),
            _ => (None, test),
        };
        self.places.extend(file.map(without_places));
        self.tests.insert(without_places(name));
    }

    /// The first one, and where it is when it does not say that itself.
    pub fn told(&self) -> Option<String> {
        let first = self.first.clone()?;
        let mut places = self.places.iter();
        match (places.next(), places.next()) {
            (Some(place), None) if !first.contains(place.as_str()) => {
                Some(format!("{first} ({place})"))
            }
            _ => Some(first),
        }
    }

    /// The names of the tests that failed.
    pub fn tests(&self) -> impl Iterator<Item = &str> {
        self.tests.iter().map(String::as_str)
    }

    /// Whether they tell which test failed.
    pub fn name_a_test(&self) -> bool {
        !self.tests.is_empty()
    }

    /// Whether all that fails here fails in `other` too. More may fail there.
    ///
    /// Every test of a runner fails with the same words, so where tests are named, only their
    /// names count, and where they are.
    pub fn compared_to(&self, other: &Self) -> Likeness {
        let is_named = self.name_a_test();
        if is_named != other.name_a_test() {
            return Likeness::Another;
        }
        let (own, others) = match is_named {
            true => (&self.tests, &other.tests),
            false => (&self.lines, &other.lines),
        };
        let or_another = |is_the_same: bool| match is_the_same {
            true => Likeness::Same,
            false => Likeness::Another,
        };
        // Whoever tells nothing is the same as another one that tells nothing.
        if own.is_empty() {
            return or_another(others.is_empty());
        }
        if self.is_cut || other.is_cut {
            return or_another(!own.is_disjoint(others));
        }
        let missing: Vec<String> = own.difference(others).cloned().collect();
        let may_be_new = is_named && missing.len() < own.len() && missing.len() <= MOST_NEW;
        if !missing.is_empty() && !may_be_new {
            return Likeness::Another;
        }
        let mut changes = Changes {
            new_tests: missing,
            ..Changes::default()
        };
        let mut have_a_place = self.places.is_empty();
        for place in &self.places {
            let is_it = |one: &String| one == place || are_one_target(one, place);
            if other.places.iter().any(is_it) {
                have_a_place = true;
                continue;
            }
            if !is_a_file(place) {
                return Likeness::Another;
            }
            let was_it = |one: &&String| name_of(one) == name_of(place);
            let mut before = other.places.difference(&self.places);
            match before.find(was_it) {
                Some(before) => {
                    have_a_place = true;
                    changes.moved.push((place.clone(), before.clone()));
                }
                None => changes.new_files.push(place.clone()),
            }
        }
        match have_a_place {
            false => Likeness::Another,
            true if changes == Changes::default() => Likeness::Same,
            true => Likeness::SameWith(changes),
        }
    }

    /// Whether all that fails in `other` fails here, and more does here.
    pub fn are_more_than(&self, other: &Self) -> bool {
        let is_more = |own: &BTreeSet<String>, others: &BTreeSet<String>| {
            !others.is_empty() && others.len() < own.len() && others.is_subset(own)
        };
        match (self.name_a_test(), other.name_a_test()) {
            (true, true) => is_more(&self.tests, &other.tests),
            (false, false) => is_more(&self.lines, &other.lines),
            _ => false,
        }
    }

    /// What fails here and in `other`. `None`: they have nothing in common.
    pub fn in_common(&self, other: &Self) -> Option<Self> {
        let both = |one: &BTreeSet<String>, other: &BTreeSet<String>| {
            one.intersection(other).cloned().collect::<BTreeSet<_>>()
        };
        let common = Self {
            tests: both(&self.tests, &other.tests),
            lines: both(&self.lines, &other.lines),
            places: both(&self.places, &other.places),
            is_cut: self.is_cut || other.is_cut,
            first: self.first.clone(),
        };
        let is_named = !common.tests.is_empty();
        let has_none = self.tests.is_empty() && other.tests.is_empty();
        (is_named || (has_none && !common.lines.is_empty())).then_some(common)
    }
}

/// What of a test's name stands in the file that has it: the last part, without its parameters.
/// `None`: too little to look for.
pub fn as_written(test: &str) -> Option<&str> {
    let parts = [" > ", " › ", "::", ": ", "/"];
    let last = parts.iter().fold(test, |name, by| {
        name.rsplit_once(by).map_or(name, |(_, last)| last)
    });
    let last = last.split('[').next().unwrap_or(last);
    let last = last.trim_end_matches("()").trim();
    (last.chars().count() >= 3).then_some(last)
}

/// Whether two targets of cargo are the same one: a project that becomes a workspace has the name
/// of the package in front from then on.
fn are_one_target(one: &str, other: &str) -> bool {
    let split = |target: &str| -> (Option<String>, String) {
        let named = target
            .strip_prefix("-p ")
            .and_then(|rest| rest.split_once(' '));
        match named {
            Some((package, rest)) => (Some(package.to_string()), rest.to_string()),
            None => (None, target.to_string()),
        }
    };
    let ((package, target), (other_package, other_target)) = (split(one), split(other));
    let is_one_without = package.is_none() || other_package.is_none();
    target.starts_with("--") && target == other_target && is_one_without
}

/// Whether something looks like a file and not like a package, a class or a name.
fn is_a_file(place: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| any_of(&[r"^[^\s:]*\w\.[a-z]{1,5}$"]));
    !place.contains("::") && NAME.is_match(name_of(place))
}

/// The file's own name, without its folders.
fn name_of(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// A name without the lines and columns in it: those of a test in the documentation, of rspec
/// and of Playwright.
fn without_places(name: &str) -> String {
    static PLACE: LazyLock<Regex> =
        LazyLock::new(|| any_of(&[r" \(line \d+\)$", r"(\w)(?::\d+)+( |$)", r"[ ─]+$"]));
    PLACE.replace_all(name, "$1$2").into_owned()
}

fn without_numbers(line: &str) -> String {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| any_of(&[r"\b[0-9a-f]*\d[0-9a-f]{7,}\b", r"\d+(?:\.\d+)?"]));
    NUMBER.replace_all(line, "#").into_owned()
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
            assert!(!is_the_same(fails, without), "{fails}\n{without}");
            assert!(!is_the_same(without, fails), "{fails}\n{without}");

        }
    }

    /// `now` fails, and `then` it failed so.
    fn is_the_same(now: &str, then: &str) -> bool {
        Signs::of(now).compared_to(&Signs::of(then)) == Likeness::Same
    }

    #[test]
    fn the_same_failure_is_the_same_wherever_it_stands() {
        let moved = CARGO
            .replace("rs:3:13", "rs:8:5")
            .replace("(7)", "(4711)")
            .replace("left: 5", "left: 7");
        let types =
            "src/tax.ts(3,5): error TS2322: Type 'string' is not assignable to type 'number'.\n";
        let lint = "/srv/web/src/a.js\n  3:5  error  'x' is never used  no-unused-vars\n\n✖ 1 problem (1 error, 0 warnings)\n";
        let doc = "test src/lib.rs - total (line 3) ... FAILED\n";
        let rspec = "3 examples, 1 failure\n\nrspec ./spec/cart_spec.rb:3 # Cart adds\n";
        let playwright = "  1) [chromium] › e2e/cart.spec.ts:3:1 › adds ─────\n\n  1 failed\n";
        for (now, then) in [
            (CARGO, moved.as_str()),
            (VITEST, &VITEST.replace("8ms", "11ms")),
            (types, &types.replace("(3,5)", "(12,9)")),
            (
                lint,
                &lint
                    .replace("3:5", "7:5")
                    .replace("1 problem (1 error", "4 problems (4 errors"),
            ),
            (doc, &doc.replace('3', "17")),
            (rspec, &rspec.replace(":3 ", ":12 ")),
            (playwright, &playwright.replace(":3:1", ":8:1")),
            // The same test, that failed for another reason then.
            (
                "FAILED test_cart.py::test_total - assert 100 == 350\n",
                "FAILED test_cart.py::test_total - ZeroDivisionError: division by zero\n",
            ),
            // Whoever tells nothing is the same as another one that tells nothing.
            (
                "make: *** [test] Error 1\n",
                "npm error Lifecycle script `test` failed\nFAIL\n",
            ),
        ] {
            assert!(is_the_same(now, then), "{now}\n{then}");
            assert!(is_the_same(then, now), "{now}\n{then}");
        }
        assert_eq!(Signs::of(types).told().as_deref(), Some(types.trim_end()));
        // Where it is, when the line itself does not say it.
        for (output, told) in [
            (lint, "3:5 error 'x' is never used no-unused-vars (/srv/web/src/a.js)"),
            (
                "test tests::adds ... FAILED\n\nerror: test failed, to rerun pass `-p cart --lib`\n",
                "test tests::adds ... FAILED (-p cart --lib)",
            ),
            (VITEST, "× the total has every price 8ms (src/cart.test.js)"),
            ("× adds 97ms (retry x2)\n FAIL  cart.test.js > adds\n", "× adds 97ms (retry x2) (cart.test.js)"),
        ] {
            assert_eq!(Signs::of(output).told().as_deref(), Some(told));
        }
    }

    /// A test, or a file with an error, that moved into another folder. Whether it did, or is
    /// another one of the same name, only the commits can say.
    #[test]
    fn what_moved_may_be_the_same() {
        let node = "not ok 1 - adds\n  ---\n  location: '/srv/web/test/total.test.js:2:1'\n";
        let rust = "error[E0308]: mismatched types\n --> src/cart/total.rs:1:24\n";
        let tsc =
            "lib/tax.ts(1,14): error TS2322: Type 'string' is not assignable to type 'number'.\n";
        for (now, moved, file) in [
            (
                node,
                node.replace("/test/", "/"),
                "/srv/web/test/total.test.js",
            ),
            (
                VITEST,
                VITEST.replace("src/cart.test", "cart.test"),
                "src/cart.test.js",
            ),
            (
                "FAILED tests/test_cart.py::test_total - assert 100 == 350\n",
                "FAILED test_cart.py::test_total - assert 100 == 350\n".to_string(),
                "tests/test_cart.py",
            ),
            (
                rust,
                rust.replace("cart/", "").replace("1:24", "9:4"),
                "src/cart/total.rs",
            ),
            (tsc, tsc.replace("lib/", "src/"), "lib/tax.ts"),
        ] {
            let Likeness::SameWith(changes) = Signs::of(now).compared_to(&Signs::of(&moved)) else {
                panic!("{now}\n{moved}");
            };
            assert_eq!(
                (changes.moved[0].0.as_str(), changes.moved.len()),
                (file, 1)
            );
            assert!(changes.new_files.is_empty() && changes.new_tests.is_empty());
        }
        // Another name of the file, or another package, is no move.
        for (now, then) in [
            (VITEST, VITEST.replace("cart.test.js", "menu.test.js")),
            (tsc, tsc.replace("tax", "cart")),
            (
                "--- FAIL: TestNew (0.00s)\nFAIL\texample.test/shop/cart\t0.002s\n",
                "--- FAIL: TestNew (0.00s)\nFAIL\texample.test/shop/ship\t0.002s\n".to_string(),
            ),
        ] {
            let likeness = Signs::of(now).compared_to(&Signs::of(&then));
            assert_eq!(likeness, Likeness::Another, "{now}\n{then}");
        }
        for (place, is_one) in [
            ("src/cart.test.js", true),
            ("app/(site)/[id]/page.tsx", true),
            ("C:\\web\\src\\a.ts", true),
            ("./spec/cart_spec.rb", true),
            ("example.test/shop/cart", false),
            ("-p cart --lib", false),
            ("tests::adds", false),
            ("CartTest", false),
        ] {
            assert_eq!(is_a_file(place), is_one, "{place}");
        }
    }

    /// The same test keeps failing, and what is printed of it changes with the project.
    #[test]
    fn the_same_failure_has_more_than_one_look() {
        // jest prints more of a file when it is the only one.
        let one = "FAIL test/cart.test.js\n  cart\n    ✕ adds (2 ms)\n\n  ● cart › adds\n";
        let two = "PASS test/old.test.js\nFAIL test/cart.test.js\n  ● cart › adds\n";
        // A crate becomes one of a workspace.
        let alone = "test adds ... FAILED\n\nerror: test failed, to rerun pass `--test total`\n";
        let within = alone.replace("--test", "-p prices --test");
        // vitest tries it again.
        let retried =
            "× adds 97ms (retry x2)\n FAIL  cart.test.js > adds\n FAIL  cart.test.js > adds\n";
        for (now, then) in [
            (one, two),
            (alone, within.as_str()),
            (retried, &retried.replace("97ms", "60ms")),
        ] {
            assert!(
                is_the_same(now, then) && is_the_same(then, now),
                "{now}\n{then}"
            );
        }
        let other = within.replace("prices", "money");
        assert!(!is_the_same(&within, &other));
    }

    /// A test, or a file with tests, that came while another one failed already.
    #[test]
    fn what_was_not_there_yet_says_nothing() {
        let then = "not ok 1 - adds\n  location: '/srv/web/test/total.test.js:2:1'\n";
        let more =
            format!("{then}not ok 2 - adds twice\n  location: '/srv/web/test/total.test.js:9:1'\n");
        let file =
            format!("{then}not ok 1 - ships\n  location: '/srv/web/test/ship.test.js:2:1'\n");
        let like = |now: &str| Signs::of(now).compared_to(&Signs::of(then));
        let changes = |new_files: &[&str], new_tests: &[&str]| {
            let owned = |all: &[&str]| all.iter().map(|one| one.to_string()).collect();
            Likeness::SameWith(Changes {
                moved: Vec::new(),
                new_files: owned(new_files),
                new_tests: owned(new_tests),
            })
        };
        assert_eq!(like(&more), changes(&[], &["adds twice"]));
        assert_eq!(
            like(&file),
            changes(&["/srv/web/test/ship.test.js"], &["ships"])
        );
        // Nothing is left that fails on both.
        let renamed = then.replace("adds", "adds two numbers");
        assert_eq!(like(&renamed), Likeness::Another);
        assert!(Signs::of(&more).are_more_than(&Signs::of(then)));
        assert!(!Signs::of(then).are_more_than(&Signs::of(&more)));
        assert!(!Signs::of(&renamed).are_more_than(&Signs::of(then)));
        for (test, written) in [
            ("cart › adds twice", Some("adds twice")),
            ("tests::adds_twice", Some("adds_twice")),
            ("test_total[eu-2]", Some("test_total")),
            ("CartTest > adds()", Some("adds")),
            ("packages/cart test: adds", Some("adds")),
            ("a::b", None),
        ] {
            assert_eq!(as_written(test), written, "{test}");
        }
    }

    /// Something was always red, or was so once: all that fails now has to fail there.
    #[test]
    fn a_failure_that_came_on_top_of_another_one_is_another() {
        let one = "test adds ... FAILED\n";
        let both = "test adds ... FAILED\ntest ships ... FAILED\n";
        assert!(!is_the_same(both, one) && is_the_same(one, both));
        let one = "src/a.ts(3,5): error TS2322: Type 'x' is not assignable to type 'y'.\n";
        let both = format!("{one}src/b.ts(1,1): error TS2304: Cannot find name 'z'.\n");
        assert!(!is_the_same(&both, one) && is_the_same(one, &both));
        // What tells of a test and what does not are two failures, and so are a word and none.
        let silent = "make: *** [test] Error 1\n";
        for (now, then) in [(CARGO, one), (CARGO, silent), (one, silent)] {
            assert!(
                !is_the_same(now, then) && !is_the_same(then, now),
                "{now}\n{then}"
            );
        }
        // With more of them than are kept, one in common is enough.
        let many = |from: usize| -> String {
            let names = from..from + MOST + 5;
            names
                .map(|n| format!("test takes_{n} ... FAILED\n"))
                .collect()
        };
        assert!(is_the_same(&many(0), &many(3)) && !is_the_same(&many(0), &many(2000)));

        // What is the same each time.
        let now = Signs::of("test adds ... FAILED\ntest now_and_then ... FAILED\n");
        let common = now.in_common(&Signs::of(CARGO)).unwrap();
        let then = Signs::of(CARGO);
        assert_eq!(common.compared_to(&then), Likeness::Same);
        assert_ne!(now.compared_to(&then), Likeness::Same);
        assert_eq!(now.in_common(&Signs::of("test ships ... FAILED\n")), None);
        assert_eq!(now.in_common(&Signs::of(silent)), None);
        assert!(Signs::of(one).in_common(&Signs::of(&both)).is_some());
    }

    /// Another test that fails with the same words is another failure, also when it has the same
    /// name and is from another file or package. As the runners print it.
    #[test]
    fn tests_are_told_apart_by_what_names_them() {
        for (now, name, other) in [
            // cargo, and two crates with the same test
            (CARGO, "adds", "ships"),
            (
                "test tests::adds ... FAILED\n\nerror: test failed, to rerun pass `-p cart --lib`\n",
                "-p cart",
                "-p ship",
            ),
            (
                "test adds ... FAILED\n\nerror: 2 targets failed:\n    `-p cart --lib`\n    `-p shop --test total`\n",
                "-p cart",
                "-p ship",
            ),
            ("        FAIL [   0.005s] shop::total adds\n", "adds", "ships"),
            // node: a test in a suite, which fails too, and the same one in two files
            (
                "# Subtest: cart\n    # Subtest: adds\n    not ok 1 - adds\n      ---\n      error: '-1 == 5'\n      name: 'AssertionError'\n    ok 2 - pays\n    1..2\nnot ok 1 - cart\n  ---\n  error: '1 subtest failed'\n",
                "adds",
                "ships",
            ),
            (
                "not ok 1 - adds\n  ---\n  location: '/srv/web/tests/cart.test.js:3:3'\n",
                "cart.test.js",
                "ship.test.js",
            ),
            (
                "▶ cart\n  ✖ adds (1.1ms)\n    AssertionError [ERR_ASSERTION]: -1 == 5\n✖ cart (1.5ms)\nℹ fail 1\n\n✖ failing tests:\n\ntest at tests/cart.test.js:3:3\n✖ adds (1.1ms)\n",
                "adds",
                "ships",
            ),
            // vitest and jest
            (VITEST, "src/cart.test.js", "src/menu.test.js"),
            (
                "● Validation Warning:\n\n  Unknown option \"verbos\"\n\nFAIL test/cart.test.js\n  cart\n    ✕ adds (2 ms)\n    ✓ pays\n\n  ● cart › adds\n\n    expect(received).toBe(expected) // Object.is equality\n",
                "adds",
                "ships",
            ),
            ("FAIL test/cart.test.js\n  ● adds\n", "cart.test", "ship.test"),
            // mocha, on its own and in one package of many
            (
                "  cart\n    1) adds\n    ✔ pays\n\n  1 passing (3ms)\n  1 failing\n\n  1) cart\n       adds:\n\n      AssertionError [ERR_ASSERTION]: Expected values to be strictly equal:\n",
                "adds",
                "ships",
            ),
            (
                "packages/cart test$ node --test\npackages/cart test: not ok 1 - adds\npackages/cart test:   ---\npackages/cart test:   name: 'AssertionError'\n",
                "adds",
                "ships",
            ),
            (
                "packages/cart test: not ok 1 - adds\n",
                "packages/cart",
                "packages/ship",
            ),
            // pytest and unittest
            (
                "E   assert 5 == 6\nFAILED test_cart.py::TestCart::test_total[eu-2] - assert 5 == 6\n",
                "eu-2",
                "us-3",
            ),
            (
                "FAIL: test_total (ut.T.test_total)\nAssertionError: 100 != 350\n",
                "test_total",
                "test_ships",
            ),
            // go: a test in a test, and the same one in two packages
            (
                "--- FAIL: TestCart (0.00s)\n    --- FAIL: TestCart/adds (0.00s)\n        cart_test.go:15: got -1, want 5\nFAIL\nFAIL\texample.test/shop/cart\t0.002s\nFAIL\n",
                "adds",
                "ships",
            ),
            (
                "--- FAIL: TestNew (0.00s)\n    cart_test.go:7: got 1, want 3\nFAIL\nFAIL\texample.test/shop/cart\t0.002s\nok  \texample.test/shop/menu\t0.002s\n",
                "shop/cart",
                "shop/ship",
            ),
            // The tools of Java, .NET, Ruby, PHP and Elixir
            ("CartTest > adds() FAILED\n    org.opentest4j.AssertionFailedError\n", "adds", "ships"),
            ("[ERROR]   CartTest.adds:12 expected: <5> but was: <-1>\n", "adds", "ships"),
            ("  Failed Shop.CartTests.Adds [12 ms]\n", "Adds", "Ships"),
            ("rspec ./spec/cart_spec.rb:3 # Cart adds\n", "adds", "ships"),
            ("1) CartTest::adds\nFailed asserting that -1 is 5.\n\nFAILURES!\n", "adds", "ships"),
            ("  1) test adds (CartTest)\n\n2 tests, 1 failure\n", "adds", "ships"),
            // Without a test: the file says which one it is.
            (
                "/srv/web/src/b.js\n  1:22  error  Unexpected var, use let or const instead  no-var\n\n✖ 1 problem\n",
                "b.js",
                "c.js",
            ),
            (
                "error[E0308]: mismatched types\n --> src/cart.rs:1:24\n  |\n1 | pub fn cart() -> i64 { \"a\" }\n",
                "cart.rs",
                "ship.rs",
            ),
            (
                "Checking formatting...\n[warn] src/ship.js\n[warn] Code style issues found in the above file.\n",
                "ship.js",
                "cart.js",
            ),
        ] {
            let then = now.replace(name, other);
            assert_ne!(now, then);
            assert!(is_the_same(now, now), "{:?}", Signs::of(now));
            assert!(
                !is_the_same(now, &then) && !is_the_same(&then, now),
                "{:?}\n{:?}",
                Signs::of(now),
                Signs::of(&then)
            );
        }
        // What is red in every output, and is allowed to be, or is no test at all.
        let beside = "not ok 1 - wraps gifts # TODO\n● Console\n1) Started the shop\n";
        assert!(!Signs::of(beside).name_a_test(), "{:?}", Signs::of(beside));
        let logs = "✖ Order 7 is late\n";
        assert!(!is_the_same(&format!("{logs}{CARGO}"), logs));
    }
}
