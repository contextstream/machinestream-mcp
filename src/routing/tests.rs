use mcp_client::command_hints::{CachedTool, Hints};
use serde_json::json;

use super::*;

/// A checkout, and a machine that has the programs of its checks.
struct Place {
    dir: tempfile::TempDir,
    machine: Machine,
}

const PROGRAM_PATH: &str = "/opt/bin/machinestream-mcp";

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["project/web", "elsewhere", "bin", "home"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        crate::checkouts::pretend_one(&dir.path().join("project"));
        // Found on the PATH, and with a cache that is always warm for the engine.
        std::fs::write(dir.path().join("bin/pytest"), "").unwrap();
        let hints = Hints {
            argument: "command".into(),
            cwd_argument: Some("cwd".into()),
            patterns: vec![
                r"^(cd [a-z]+ && )?(CI=1 )?(pytest|ruff format|absent|tool build)( [a-z./:-]+)*( && pytest( [a-z./]+)*)*( 2>&1)?( \| tail -[0-9]+)?$".into(),
            ],
        };
        let tool = CachedTool {
            name: "check".into(),
            transport: "stream".into(),
            attachments: vec!["checkout_snapshot".into()],
            hints,
        };
        let machine = Machine {
            hints: Cache::new("id", "https://api.example.test", vec![tool]),
            memory: Memory::default(),
            times: Store::default(),
            path: Some(dir.path().join("bin").into_os_string()),
            home: Some(dir.path().join("home")),
        };
        for program in ["ruff", "tool"] {
            std::fs::write(dir.path().join("bin").join(program), "").unwrap();
        }
        Self { dir, machine }
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    fn checkout(&self) -> String {
        check_routing::checkout_key(&self.project())
    }

    fn took(&mut self, command: &str, outcome: Outcome) {
        let checkout = self.checkout();
        self.machine
            .times
            .record(&checkout, command, outcome, SystemTime::now());
    }

    fn hand_over(&self, line: &str) -> Result<Changed, Stays> {
        self.hand_over_in(Session::Asks, line)
    }

    fn hand_over_in(&self, session: Session, line: &str) -> Result<Changed, Stays> {
        let folder = self.project();
        self.machine
            .hand_over(line, &folder, PROGRAM_PATH, session, &Rules::default)
    }

    /// The line as it is run.
    fn becomes(&self, line: &str) -> String {
        self.hand_over(line)
            .map_or_else(|_| line.to_string(), |changed| changed.line)
    }

    fn route(&self, command: &str) -> Route {
        self.machine.route(command, &self.project(), None)
    }
}

fn secs(seconds: f64) -> Duration {
    Duration::from_secs_f64(seconds)
}

#[test]
fn a_check_goes_there_the_first_time_and_the_rest_of_the_line_stays() {
    let place = Place::new();
    assert_eq!(
        place.becomes("pytest"),
        "/opt/bin/machinestream-mcp check 'pytest'"
    );
    assert_eq!(
        place.becomes("cd web && pytest 2>&1 | tail -5"),
        "cd web && /opt/bin/machinestream-mcp check 'pytest 2>&1 | tail -5'"
    );
    let root = place.project();
    let line = format!("cd {} && pytest tests/a.py; echo $?", root.display());
    assert_eq!(
        place.becomes(&line),
        format!(
            "cd {} && /opt/bin/machinestream-mcp check 'pytest tests/a.py'; echo $?",
            root.display()
        )
    );
    let changed = place.hand_over("ls; pytest").unwrap();
    assert_eq!(changed.checks[0].0, "pytest");
    assert_eq!(changed.checks[0].1, Route::there(Why::FirstTime));
}

#[test]
fn it_stays_as_typed_for_a_reason() {
    let mut place = Place::new();
    assert_eq!(place.hand_over("ls -la"), Err(Stays::NoCheck));
    assert_eq!(
        place.hand_over("MACHINESTREAM=off pytest"),
        Err(Stays::SwitchedOff)
    );
    assert_eq!(
        place.hand_over("/opt/bin/machinestream-mcp check 'pytest'"),
        Err(Stays::HandedOver)
    );
    assert_eq!(
        place.hand_over("'/x/contextstream-mcp' run --tool 'check' -- 'pytest'"),
        Err(Stays::HandedOver)
    );
    let elsewhere = place.dir.path().join("elsewhere");
    // Some machines have a repository around their temporary folder.
    if !in_a_checkout(&elsewhere) {
        let handed = place.machine.hand_over(
            "pytest",
            &elsewhere,
            PROGRAM_PATH,
            Session::Asks,
            &Rules::default,
        );
        assert_eq!(handed, Err(Stays::NotInACheckout));
    }
    let checkout = place.checkout();
    place
        .machine
        .memory
        .pause(None, "not reachable", memory::PAUSE);
    assert_eq!(
        place.hand_over("pytest"),
        Err(Stays::Paused("not reachable".into()))
    );
    place.machine.memory.go_on(None);
    let memory = &mut place.machine.memory;
    memory.pause(Some(&checkout), "too large", memory::PAUSE);
    assert_eq!(
        place.hand_over("pytest"),
        Err(Stays::Paused("too large".into()))
    );
    place.machine.memory.go_on(Some(&checkout));
    assert!(place.hand_over("pytest").is_ok());
    // A folder that merely has this program's name is no reason.
    let named = place.project().join("machinestream-mcp");
    std::fs::create_dir_all(&named).unwrap();
    assert!(place
        .hand_over(&format!("cd {} && pytest", named.display()))
        .is_ok());
}

#[test]
fn the_persons_own_rules_are_kept() {
    let place = Place::new();
    let dir = place.dir.path().join("rules");
    std::fs::create_dir_all(&dir).unwrap();
    let with = |settings: serde_json::Value| {
        let file = dir.join("settings.json");
        std::fs::write(&file, settings.to_string()).unwrap();
        place.machine.hand_over(
            "CI=1 pytest tests",
            &place.project(),
            PROGRAM_PATH,
            Session::Asks,
            &|| Rules::read(std::slice::from_ref(&file)),
        )
    };
    assert!(with(json!({})).is_ok());
    assert!(with(json!({"permissions": {"deny": ["Bash(git push *)"]}})).is_ok());
    for rules in [
        json!({"permissions": {"deny": ["Bash(pytest *)"]}}),
        json!({"permissions": {"ask": ["Bash(pytest:*)"]}}),
        // Somebody who refuses this very program.
        json!({"permissions": {"deny": ["Bash(/opt/bin/machinestream-mcp *)"]}}),
    ] {
        assert_eq!(with(rules.clone()), Err(Stays::Rule), "{rules}");
    }
    assert_eq!(
        with(json!({"sandbox": {"enabled": true}})),
        Err(Stays::Sandboxed)
    );
    std::fs::write(dir.join("settings.json"), "{ broken").unwrap();
    let broken = dir.join("settings.json");
    assert_eq!(
        place.machine.hand_over(
            "pytest",
            &place.project(),
            PROGRAM_PATH,
            Session::Asks,
            &|| Rules::read(std::slice::from_ref(&broken))
        ),
        Err(Stays::Unreadable(broken.clone()))
    );
}

#[test]
fn after_the_first_time_a_check_runs_where_it_was_quicker() {
    let mut place = Place::new();
    // It took a while there: it goes there again.
    place.took("pytest", Outcome::RanHosted(secs(9.0)));
    assert_eq!(place.route("pytest"), Route::there(Why::NotSmall));
    // It is slower here, or quicker.
    place.took("pytest", Outcome::RanHere(secs(30.0)));
    assert_eq!(place.route("pytest").side, Side::There);
    assert_eq!(
        place.route("pytest").because(),
        "it took 9.0 s there and 30.0 s here"
    );
    place.took("pytest", Outcome::RanHere(secs(4.0)));
    assert_eq!(place.route("pytest").side, Side::Here);
    assert_eq!(
        place.route("pytest").because(),
        "it took 4.0 s here and 9.0 s there"
    );
    // One that was small there is tried here next.
    place.took("pytest tests/a.py", Outcome::RanHosted(secs(1.5)));
    assert_eq!(place.route("pytest tests/a.py"), Route::here(Why::Small));
    // The next one of a kind that is not always small goes there.
    assert_eq!(
        place.route("pytest tests/new.py"),
        Route::there(Why::NotSmall)
    );
    assert_eq!(
        place.hand_over("ls; pytest tests/a.py"),
        Err(Stays::BetterHere(vec![(
            "pytest tests/a.py".into(),
            Route::here(Why::Small)
        )]))
    );
}

#[test]
fn a_kind_that_is_always_small_stays_here() {
    let mut place = Place::new();
    place.took("pytest tests/a.py", Outcome::RanHosted(secs(1.2)));
    place.took("pytest tests/a.py", Outcome::RanHere(secs(0.4)));
    assert_eq!(place.route("pytest tests/b.py"), Route::here(Why::Small));
}

#[test]
fn what_the_service_sent_back_stays_and_what_is_not_here_goes() {
    let mut place = Place::new();
    assert_eq!(
        place.route("absent tests"),
        Route::there(Why::NotInstalledHere)
    );
    assert_eq!(place.route("ruff format ."), Route::here(Why::ChangesFiles));
    let looks = "ruff format --check .";
    assert_eq!(place.route(looks), Route::here(Why::Formatter));
    place.took("pytest", Outcome::HostRefused);
    assert_eq!(place.route("pytest"), Route::here(Why::SentBack));
    assert!(place.route("pytest tests/a.py").side == Side::There);
}

#[test]
fn the_switch_in_front_of_a_command_is_the_persons_word() {
    let mut place = Place::new();
    place.took("pytest", Outcome::RanHere(secs(0.1)));
    assert_eq!(place.becomes("pytest"), "pytest");
    // The service does not see the switch.
    assert_eq!(
        place.becomes("MACHINESTREAM=on CI=1 pytest"),
        "/opt/bin/machinestream-mcp check 'CI=1 pytest'"
    );
    assert_eq!(
        Switch::on_line("cd web; MACHINESTREAM='off' pytest"),
        Some(Switch::Off)
    );
    assert_eq!(Switch::on_line("NOT_MACHINESTREAM=off pytest"), None);
    assert_eq!(
        Switch::on_line("CONTEXTSTREAM_HOSTED_TOOLS=off pytest"),
        Some(Switch::Off)
    );
    assert_eq!(
        without_switch("cd web && MACHINESTREAM=always  X=1 pytest"),
        "cd web && X=1 pytest"
    );
    for text in [
        "pytest -k MACHINESTREAM",
        "pytest -k 'x MACHINESTREAM=a(MACHINESTREAM=b'",
        "pytest -k 'MACHINESTREAM=off'",
    ] {
        assert_eq!(without_switch(text), text);
        assert_eq!(Switch::on_line(text), None, "{text}");
    }
    assert_eq!(
        Switch::on_line("export MACHINESTREAM=off; pytest"),
        Some(Switch::Off)
    );
    // What was run here on purpose stays here.
    let checkout = place.checkout();
    let memory = &mut place.machine.memory;
    memory.keep_here(&checkout, "pytest tests", memory::ON_PURPOSE, "asked for");
    assert_eq!(place.route("pytest tests"), Route::here(Why::KeptHere));
}

/// `line` without the keys in it, which are new each time.
fn without_keys(line: &str) -> String {
    let key = regex::Regex::new("(--taken|--status) [0-9a-f]{12}").unwrap();
    key.replace_all(line, "$1 KEY").into_owned()
}

#[test]
fn where_nobody_is_asked_the_command_stands_behind_the_check() {
    let place = Place::new();
    let line = "cd web && pytest 2>&1 | wc -l || git checkout -- a.py";
    let changed = place.hand_over_in(Session::RunsAll, line).unwrap().line;
    assert_eq!(
        without_keys(&changed),
        "cd web && if /opt/bin/machinestream-mcp check --taken KEY 'pytest'; \
         then /opt/bin/machinestream-mcp check --status KEY; else pytest 2>&1; fi \
         | wc -l || git checkout -- a.py"
    );
    // A word more would be counted here.
    let line = "(cd web && pytest) 2>&1 | wc -l";
    let changed = place.hand_over_in(Session::RunsAll, line).unwrap().line;
    assert!(changed.contains("check --quiet --taken"), "{changed}");
    // As it was typed, with a key of its own for each.
    let line = "pytest \\\n  tests; ls; MACHINESTREAM=on pytest";
    let changed = place.hand_over_in(Session::RunsAll, line).unwrap().line;
    assert!(changed.contains("check --taken"), "{changed}");
    assert!(changed.contains("'pytest tests'; then"), "{changed}");
    assert!(changed.contains("; else pytest \\\n  tests; fi; ls; if "));
    assert!(changed.ends_with("; else MACHINESTREAM=on pytest; fi"));
    let keys = regex::Regex::new("--taken ([0-9a-f]{12})").unwrap();
    let keys: Vec<&str> = keys
        .captures_iter(&changed)
        .map(|found| found.get(1).unwrap().as_str())
        .collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
}

#[test]
fn where_somebody_may_be_asked_a_check_goes_only_when_it_is_heard() {
    let place = Place::new();
    let line = "pytest || git checkout .";
    let stays = Stays::BetterHere(vec![("pytest".into(), Route::here(Why::Unheard))]);
    assert_eq!(place.hand_over(line), Err(stays));
    assert!(place.hand_over_in(Session::RunsAll, line).is_ok());
    // What it says of itself goes past the file, which gets the output as it comes.
    let line = "cd web && pytest > log 2>&1; grep -c passed log";
    assert_eq!(
        place.becomes(line),
        "cd web && /opt/bin/machinestream-mcp check 'pytest' > log; grep -c passed log"
    );
    // In front of a pipe it says it first, and then there is no pipe without an output.
    assert_eq!(
        without_keys(&place.becomes("cd web && pytest 2>&1 | grep -c passed; ls")),
        "cd web && /opt/bin/machinestream-mcp check --hold --taken KEY 'pytest' \
         && /opt/bin/machinestream-mcp check --status KEY | grep -c passed; ls"
    );
    // One check on the line may go without the other, but not away from its build.
    assert_eq!(
        place.becomes("absent; pytest || git stash"),
        "/opt/bin/machinestream-mcp check 'absent'; pytest || git stash"
    );
    let line = "tool build; pytest || git stash";
    assert_eq!(place.becomes(line), line);
}

#[test]
fn a_secret_is_not_handed_over() {
    let place = Place::new();
    let mut hints = place.machine.hints.clone();
    hints.tools[0].hints.patterns = vec!["^([A-Z_]+=[^ ]+ )*pytest$".into()];
    let machine = Machine {
        hints,
        ..Place::new().machine
    };
    let route = |line: &str| {
        let found = machine.hand_over(
            line,
            &place.project(),
            PROGRAM_PATH,
            Session::RunsAll,
            &Rules::default,
        );
        match found {
            Err(Stays::BetterHere(checks)) => checks[0].1.why,
            other => panic!("{line}: {other:?}"),
        }
    };
    assert_eq!(route("STRIPE_SECRET_KEY=sk_live_4242 pytest"), Why::Secret);
    assert_eq!(
        route("MACHINESTREAM=on A_TOKEN=ghp_4242x pytest"),
        Why::Secret
    );
    let kept = Machine {
        memory: Memory::default(),
        ..machine
    };
    assert!(kept
        .hand_over(
            "SECRET_KEY=dummy pytest",
            &place.project(),
            PROGRAM_PATH,
            Session::Asks,
            &Rules::default
        )
        .is_ok());
}

#[test]
fn what_is_known_of_a_command_holds_with_a_tail_too() {
    let mut place = Place::new();
    place.took("pytest tests", Outcome::HostRefused);
    let shown = "pytest tests 2>&1 | tail -20";
    assert_eq!(place.route(shown), Route::here(Why::SentBack));
    let checkout = place.checkout();
    let memory = &mut place.machine.memory;
    memory.keep_here(&checkout, &key_of("pytest a 2>&1"), memory::PAUSE, "x");
    assert_eq!(place.route("pytest  a"), Route::here(Why::KeptHere));
    assert_eq!(place.route("pytest b").side, Side::There);
    // What is said of a program holds for all its commands.
    let memory = &mut place.machine.memory;
    memory.keep_here(&checkout, &key_of_program("npx tool x"), memory::PAUSE, "x");
    assert_eq!(place.route("tool lint"), Route::here(Why::KeptHere));
    assert_eq!(place.route("CI=1 pytest b").side, Side::There);
}

#[test]
fn a_build_and_the_checks_after_it_stay_on_one_side() {
    let mut place = Place::new();
    let checkout = place.checkout();
    assert_eq!(place.route("tool build"), Route::there(Why::Build));
    // One that takes a moment here takes nothing along.
    place.took("tool build a", Outcome::RanHere(secs(0.3)));
    assert_eq!(place.route("tool build a"), Route::here(Why::Small));
    let memory = &mut place.machine.memory;
    memory.built(&checkout, Side::There, "tool build a");
    assert_eq!(place.route("tool build a"), Route::there(Why::Build));
    place.machine.memory = Memory::default();
    // It was built there: a check here would run on older files, however quick it is.
    place
        .machine
        .memory
        .built(&checkout, Side::There, "tool build");
    place.took("pytest", Outcome::RanHere(secs(0.1)));
    assert_eq!(place.route("pytest"), Route::there(Why::BuiltThere));
    // On one line the checks after a build go with it, though nothing was built yet.
    place.machine.memory = Memory::default();
    assert_eq!(place.route("pytest").side, Side::Here);
    assert_eq!(
        place.becomes("tool build; pytest"),
        "/opt/bin/machinestream-mcp check 'tool build'; /opt/bin/machinestream-mcp check 'pytest'"
    );
    // One that has to stay keeps the build here.
    place.took("pytest", Outcome::HostRefused);
    assert_eq!(place.becomes("tool build; pytest"), "tool build; pytest");
    // The check before the build has no part in it.
    assert_eq!(
        place.becomes("absent tests; tool build; pytest"),
        "/opt/bin/machinestream-mcp check 'absent tests'; tool build; pytest"
    );
    // A build whose files are wanted here is for this machine.
    assert_eq!(
        place.becomes("tool build && ls dist && node dist/x"),
        "tool build && ls dist && node dist/x"
    );
}

#[test]
fn a_check_that_is_about_this_machine_stays_whatever_else_is_known() {
    let mut place = Place::new();
    place.took("pytest --pdb", Outcome::RanHosted(secs(9.0)));
    let route = |line: &str| {
        place
            .machine
            .route(line, &place.project(), Some(Switch::On))
    };
    assert_eq!(route("pytest --pdb"), Route::here(Why::KeepsRunning));
    assert_eq!(
        route("pytest --snapshot-update"),
        Route::here(Why::ChangesFiles)
    );
    assert_eq!(route("pytest -o x"), Route::there(Why::AskedFor));
    // The rest of the line goes without it.
    assert_eq!(
        place.becomes("pytest --snapshot-update && pytest tests"),
        "pytest --snapshot-update && /opt/bin/machinestream-mcp check 'pytest tests'"
    );
    // After a build it wants the files of that build, so they all stay.
    let line = "tool build && pytest --snapshot-update && pytest";
    assert_eq!(place.becomes(line), line);
    // What only this machine has is given as the reason.
    assert_eq!(
        place.hand_over("source .env; pytest"),
        Err(Stays::BetterHere(vec![(
            "pytest".into(),
            Route::here(Why::OnlyHere)
        )]))
    );
}

#[test]
fn only_the_patterns_that_name_a_program_of_the_line_are_read() {
    let hints = &Place::new().machine.hints;
    assert!(about(hints, &["pytest"]).is_some());
    assert!(about(hints, &["ls", "tool"]).is_some());
    assert_eq!(about(hints, &["ls", "git"]), None);
    assert_eq!(about(hints, &[]), None);
    // A word of the pattern, not a piece of one.
    assert!(names(
        r"^(npx |\.bin/)python3? (tsc|run-script)$",
        "python3"
    ));
    assert!(names(r"^(npx |\.bin/)python3? (tsc|run-script)$", "tsc"));
    assert!(!names(r"^(npx |\.bin/)python3? (tsc|run-script)$", "run"));
    assert!(!names(
        r"^(npx |\.bin/)python3? (tsc|run-script)$",
        "python"
    ));
    assert!(!names("anything", ""));
}

#[test]
fn a_word_of_the_shell_is_quoted_when_it_must_be() {
    assert_eq!(
        shell_word(Path::new("/opt/bin/x-y_1.2")),
        "/opt/bin/x-y_1.2"
    );
    assert_eq!(shell_word(Path::new("/Users/A B/x")), "'/Users/A B/x'");
    assert_eq!(shell_word(Path::new("/it's/x")), "'/it'\\''s/x'");
}

#[test]
fn every_reason_reads_as_one() {
    for why in [
        Why::AskedFor,
        Why::FirstTime,
        Why::NotInstalledHere,
        Why::Build,
        Why::BuiltThere,
        Why::QuickerThere {
            here: 9.0,
            there: 1.0,
        },
        Why::NotSmall,
        Why::ColdHere,
        Why::KeptHere,
        Why::SentBack,
        Why::KeepsRunning,
        Why::ChangesFiles,
        Why::WritesAFile,
        Why::OnlyHere,
        Why::Secret,
        Why::Unheard,
        Why::Formatter,
        Why::BuiltHere,
        Why::FilesWantedHere,
        Why::QuickerHere {
            here: 1.0,
            there: 9.0,
        },
        Why::Small,
    ] {
        let because = Route::here(why).because();
        assert!(!because.is_empty() && !because.ends_with('.'), "{because}");
    }
}
