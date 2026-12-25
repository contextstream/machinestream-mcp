use std::path::Path;

use super::*;

/// What the service of these tests takes: `fixture` or `eslint` with plain words, after a `cd` into a
/// relative folder, several of them after one another, and with a `tail` at the end. One that
/// fixes files belongs on this machine.
fn takes(command: &str, _folder: Option<&Path>) -> Takes {
    use std::sync::OnceLock;
    static PATTERN: OnceLock<regex::Regex> = OnceLock::new();
    let taken = PATTERN
        .get_or_init(|| {
            let one = "([A-Z]+=[a-z0-9]+ )*(timeout [0-9]+ )?(fixture|eslint)( [A-Za-z0-9:._=-]+| '[a-z ]+')*";
            regex::Regex::new(&format!(
                r"^(cd [a-z][a-z/]* && )?{one}( && {one})*( 2>&1)?( ?\| ?tail( -n ?[0-9]+| -[0-9]+)?)?$"
            ))
            .unwrap()
        })
        .is_match(command);
    match taken {
        false => Takes::No,
        true if command.contains("--fix") => Takes::InPieces,
        true => Takes::Yes,
    }
}

const HERE: &str = "/work/project";

/// The line with every check that is handed over in brackets, with what the line says about
/// its errors.
fn marked(line: &str) -> String {
    match checks(line, Path::new(HERE), &takes) {
        Some(mut found) => {
            found.retain(|check| check.here.is_none());
            replaced(line, &found, &|check| {
                let words: Vec<&str> = check.typed.split([' ', '\n', '\\']).collect();
                format!(
                    "[{}]",
                    words
                        .join(" ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            })
        }
        None => format!("NOT FOLLOWED {line}"),
    }
}

#[test]
fn a_check_is_found_wherever_it_stands() {
    for (line, expected) in [
        ("fixture pass", "[fixture pass]"),
        ("  fixture pass  ", "  [fixture pass]  "),
        // Where the shell is afterwards is a part of what the line does.
        ("cd web && fixture pass", "cd web && [fixture pass]"),
        (
            "cd web && fixture pass 2>&1 | tail -5",
            "cd web && [fixture pass 2>&1 | tail -5]",
        ),
        (
            "fixture lint && cd web && fixture test",
            "[fixture lint] && cd web && [fixture test]",
        ),
        (
            "fixture pass 2>&1 | tail -5",
            "[fixture pass 2>&1 | tail -5]",
        ),
        (
            "cd /work/project/web && fixture pass 2>&1 | tail -20",
            "cd /work/project/web && [fixture pass 2>&1 | tail -20]",
        ),
        (
            "cd /work/project/web && fixture lint && fixture test",
            "cd /work/project/web && [fixture lint && fixture test]",
        ),
        (
            "cd \"$ROOT\" && fixture pass",
            "cd \"$ROOT\" && [fixture pass]",
        ),
        // Only the check, with the commands around it as they were.
        (
            "sed -i s/a/b/ x.rs && fixture lint; fixture test 2>&1 | grep -c ok",
            "sed -i s/a/b/ x.rs && [fixture lint]; [fixture test 2>&1] | grep -c ok",
        ),
        (
            "fixture pass; echo \"exit: $?\"",
            "[fixture pass]; echo \"exit: $?\"",
        ),
        ("fixture pass || true", "[fixture pass] || true"),
        ("! fixture pass", "! [fixture pass]"),
        ("time fixture pass", "time [fixture pass]"),
        (
            "if fixture pass; then echo yes; else echo no; fi",
            "if [fixture pass]; then echo yes; else echo no; fi",
        ),
        ("(cd web && fixture pass)", "(cd web && [fixture pass])"),
        (
            "(cd web && fixture pass) 2>&1 | tail -3",
            "(cd web && [fixture pass]) 2>&1 | tail -3",
        ),
        (
            "{ fixture pass; } && echo done",
            "{ [fixture pass]; } && echo done",
        ),
        (
            "# Run them all\ncd /srv/app\nfixture lint\nfixture test",
            "# Run them all\ncd /srv/app\n[fixture lint]\n[fixture test]",
        ),
        ("CI=1 fixture pass && ls", "[CI=1 fixture pass] && ls"),
        ("fixture pass < /dev/null", "[fixture pass] < /dev/null"),
        ("fixture pass 2>/dev/null", "[fixture pass 2>/dev/null]"),
        (
            "fixture pass > out.log 2>&1",
            "[fixture pass 2>&1] > out.log",
        ),
        ("fixture pass &> out.log", "[fixture pass 2>&1] > out.log"),
        (
            "fixture \\\n  pass \\\n  --all; ls",
            "[fixture pass --all]; ls",
        ),
        (
            "cat > a.txt <<'EOF'\nfixture not a command; (\nEOF\nfixture pass",
            "cat > a.txt <<'EOF'\nfixture not a command; (\nEOF\n[fixture pass]",
        ),
        (
            "set -o pipefail; fixture pass 2>&1 | tail -3",
            "set -o pipefail; [fixture pass 2>&1 | tail -3]",
        ),
        (
            "set -euo pipefail; fixture pass",
            "set -euo pipefail; [fixture pass]",
        ),
        (
            "export PATH=/opt/bin:$PATH && fixture pass",
            "export PATH=/opt/bin:$PATH && [fixture pass]",
        ),
        ("fixture -t 'adds two' ; ls", "[fixture -t 'adds two'] ; ls"),
        // Each on its own, when one of them belongs here.
        (
            "cd web && fixture --fix && fixture pass",
            "cd web && [fixture --fix] && [fixture pass]",
        ),
        (
            "cd /srv/web && fixture pass && fixture --fix 2>&1 | tail -3",
            "cd /srv/web && [fixture pass] && [fixture --fix 2>&1] | tail -3",
        ),
        // Checks in a row go as one, wherever they stand, so that they run in one place.
        (
            "cd web && fixture build && fixture test && echo ok",
            "cd web && [fixture build && fixture test] && echo ok",
        ),
        (
            "git pull; fixture lint && \\\n  fixture test 2>&1 | tail -3",
            "git pull; [fixture lint && fixture test 2>&1 | tail -3]",
        ),
        (
            "(fixture lint && fixture test) || true",
            "([fixture lint && fixture test]) || true",
        ),
        (
            "fixture lint 2>&1 | tail -3 && fixture test",
            "[fixture lint 2>&1] | tail -3 && [fixture test]",
        ),
        (
            "fixture lint && fixture test > out.log 2>&1",
            "[fixture lint] && [fixture test 2>&1] > out.log",
        ),
        // But not across what is about one of them alone.
        (
            "ls || fixture lint && fixture test",
            "ls || [fixture lint] && [fixture test]",
        ),
        (
            "ls || (fixture lint && fixture test)",
            "ls || ([fixture lint && fixture test])",
        ),
        (
            "(cd web; ls) || fixture lint && fixture test",
            "(cd web; ls) || [fixture lint] && [fixture test]",
        ),
        (
            "{ ls; } || { fixture lint && fixture test; }",
            "{ ls; } || { [fixture lint && fixture test]; }",
        ),
        (
            "cd web && ! fixture lint && fixture test",
            "cd web && ! [fixture lint] && [fixture test]",
        ),
        (
            "time fixture lint && fixture test",
            "time [fixture lint] && [fixture test]",
        ),
        (
            "fixture lint && ! fixture test",
            "[fixture lint] && ! [fixture test]",
        ),
        (
            "fixture lint && # then\nfixture test",
            "[fixture lint] && # then\n[fixture test]",
        ),
        // The service puts the packages in place there by itself.
        ("npm ci && fixture build", "npm ci && [fixture build]"),
    ] {
        assert_eq!(marked(line), expected, "{line}");
    }
}

#[test]
fn what_only_finds_programs_changes_nothing_for_a_check() {
    for before in [
        "source ~/.cargo/env",
        ". \"$HOME/.cargo/env\"",
        "source ~/.nvm/nvm.sh",
        ". $NVM_DIR/nvm.sh",
        "source .venv/bin/activate",
        "eval \"$(fnm env)\"",
        "eval \"$(fnm env --use-on-cd --shell bash)\"",
        "eval \"$(/opt/homebrew/bin/brew shellenv)\"",
        "eval $(opam env)",
        "nvm use 22",
        "export PATH=\"$HOME/.bun/bin:$PATH\"",
        "export NVM_DIR=\"$HOME/.nvm\" && [ -s \"$NVM_DIR/nvm.sh\" ] && \\. \"$NVM_DIR/nvm.sh\"",
        // The service asks this shell for these.
        "export CI=true",
        "export NODE_ENV=test TZ=America/New_York",
        "export NODE_OPTIONS='--max-old-space-size=4096'",
    ] {
        let line = format!("{before} && fixture pass");
        assert_eq!(marked(&line), format!("{before} && [fixture pass]"));
    }
}

#[test]
fn a_line_that_counts_on_this_shell_or_this_machine_stays_as_typed() {
    for line in [
        // Not one of the service's.
        "ls -la",
        "git commit -m 'fixture pass'",
        "echo fixture pass",
        // Read from somewhere, or written where another program reads.
        "yes | fixture pass",
        "fixture pass < answers.txt",
        "fixture pass <<< yes",
        "fixture pass | node read.js",
        "fixture pass | jq .",
        "fixture pass 2>&1 | tee log | python3 read.py",
        "fixture pass > out.txt",
        "fixture pass 2> errors.txt",
        "fixture pass 2>/dev/null | tee out.txt",
        "fixture pass 2>&1 >&2",
        "fixture pass 2>&1 > out.txt",
        "fixture pass | sort > out.txt",
        "fixture --reporter=json 2>&1 | tee out.json",
        "fixture --reporter=json 2>/dev/null | head -5",
        "2>&1 fixture pass | tail -3",
        "fixture --reporter=json > out.json 2>&1",
        // What came before it is known to this shell alone.
        "export TOKEN=x && fixture pass",
        "export CI=true DB=x && fixture pass",
        "export NODE_OPTIONS='--require /home/me/x.js' && fixture pass",
        "export RUSTFLAGS=\"$FLAGS\"; fixture pass",
        "\\. ./env.sh && fixture pass",
        "source .env && fixture pass",
        "source ~/.bashrc && fixture pass",
        ". ~/.profile; fixture pass",
        ". ./env.sh; fixture pass",
        "set -a; X=1; fixture pass",
        "docker compose up -d && fixture pass",
        "npx prisma generate && fixture pass",
        "npm run codegen; fixture pass 2>&1 | tail -5",
        "npm run generate:types && fixture pass",
        // A build whose files the rest of the line wants, and what follows it.
        "fixture build && node dist/main.js",
        "rm -rf dist && fixture build",
        "fixture build && cp -r dist /srv && fixture test",
        "fixture build && cat dist/index.html",
        "fixture build && cd dist && ls",
        "npm run clean && fixture build",
        "fixture build 2>&1 | tail -3; test -f dist/index.html && echo built",
        "fixture build; git diff --exit-code dist && echo 'up to date'",
        "fixture build && echo \"$(wc -c < dist/x)\"",
        // Written into the middle of a word, or into another command.
        "OUT=$(fixture pass)",
        "bash -c 'fixture pass'",
        "nohup fixture pass",
    ] {
        assert_eq!(marked(line), line);
    }
}

#[test]
fn what_the_reader_does_not_follow_it_says_nothing_about() {
    for line in [
        "fixture pass &",
        "npm run dev & fixture pass",
        "for i in 1 2 3; do fixture pass; done",
        "while ! fixture pass; do sleep 1; done",
        "until curl -s localhost; do sleep 1; done; fixture pass",
        "case $1 in a) fixture pass;; esac",
        "run() { fixture pass; }; run",
        "function run { fixture pass; }; run",
        "fixture 'pass",
        "fixture pass; echo \"open",
        "cat <<EOF\nfixture pass",
        "(fixture pass",
        "fixture pass)",
        "{ fixture pass; } > out.txt",
        "ls | { cd web; fixture pass; }",
        "ls | if read x; then fixture pass; fi",
        "ls | ! fixture pass",
        "then fixture pass",
        "fixture pass; fi",
        "(fixture pass) | node read.js",
        "&& fixture pass",
        "((fixture + 1)); fixture pass",
        "",
    ] {
        assert_eq!(
            checks(line, Path::new(HERE), &takes),
            None,
            "{line} is left alone"
        );
    }
}

/// A bash forgets there that it could not open the file (`PIPESTATUS`), where an `if` stands for
/// the check.
#[test]
fn a_status_that_a_shell_would_not_note_keeps_a_check_here() {
    let folder = tempfile::tempdir().unwrap();
    let stays = |line: &str| {
        let found = checks(line, folder.path(), &takes).unwrap();
        found[0].here == Some(Here::CountsOnIt)
    };
    assert!(stays("fixture a > logs/a.log 2>&1; echo ${PIPESTATUS[0]}"));
    assert!(!stays("fixture a > logs/a.log 2>&1; echo $?"));
    assert!(!stays("fixture a > a.log 2>&1; echo ${PIPESTATUS[0]}"));
    assert!(!stays("fixture a 2>&1 | tail -3; echo ${PIPESTATUS[0]}"));
}

#[test]
fn a_line_says_what_keeps_a_check_here() {
    let here = |line: &str| -> Vec<Option<Here>> {
        let found = checks(line, Path::new(HERE), &takes).unwrap();
        found.into_iter().map(|check| check.here).collect()
    };
    assert_eq!(
        here("fixture a; source .env; fixture b"),
        [None, Some(Here::CountsOnIt)]
    );
    assert_eq!(
        here("fixture a; fixture build; node dist/x.js; fixture b"),
        [None, Some(Here::FilesWanted), Some(Here::FilesWanted)]
    );
    assert!(here("ls -la").is_empty());
}

#[test]
fn the_programs_of_a_line_are_named_without_what_stands_around_them() {
    assert_eq!(
        programs("cd web && X=1 npm test 2>&1 | tail -5; ./bin/run.sh; echo $?"),
        Some(vec!["npm", "run.sh"])
    );
    assert_eq!(programs("echo hi | wc -l"), Some(vec![]));
    assert_eq!(programs("npm test &"), None);
    assert_eq!(
        commands("a 'b c' && d | e"),
        [vec!["a", "'b c'"], vec!["d"], vec!["e"]]
    );
    assert_eq!(
        commands("npm start & wait-on x"),
        [["npm", "start", "&", "wait-on", "x"]]
    );
}

#[test]
fn a_build_that_nothing_else_wants_is_handed_over() {
    assert_eq!(
        marked("cd /srv/app && fixture build"),
        "cd /srv/app && [fixture build]"
    );
    assert_eq!(
        marked("fixture build && git add -A && git commit -m x"),
        "[fixture build] && git add -A && git commit -m x"
    );
    for (line, expected) in [
        (
            "fixture build; [ $? -eq 0 ] && echo ok",
            "[fixture build]; [ $? -eq 0 ] && echo ok",
        ),
        ("ls && fixture build", "ls && [fixture build]"),
        ("node -v; fixture build", "node -v; [fixture build]"),
        ("fixture build && cd ../api", "[fixture build] && cd ../api"),
        // The log is written here, by the line itself.
        (
            "fixture build > build.log 2>&1; tail -5 build.log",
            "[fixture build 2>&1] > build.log; tail -5 build.log",
        ),
        (
            "fixture build 2>&1 | tee build.log; grep -c warn build.log",
            "[fixture build 2>&1] | tee build.log; grep -c warn build.log",
        ),
    ] {
        assert_eq!(marked(line), expected, "{line}");
    }
    // The checks before the build still go.
    assert_eq!(
        marked("fixture lint && fixture build; ls dist; fixture test"),
        "[fixture lint] && fixture build; ls dist; fixture test"
    );
}

#[test]
fn a_line_says_whether_a_check_that_did_not_run_would_be_noticed() {
    let told = |line: &str| -> Vec<Told> {
        let found = checks(line, Path::new(HERE), &takes).unwrap();
        found.into_iter().map(|check| check.told).collect()
    };
    for line in [
        "fixture a",
        "cd web && fixture a && fixture b 2>&1 | tail -20",
        "fixture a; echo \"exit: $?\"",
        "fixture a && git push",
        "fixture a && echo ok; ls",
        "fixture a && exit 0; echo failed; exit 1",
        "fixture a || exit 1; ls",
        "fixture a && [ -f x ] && echo ok; ls",
        "fixture a; cd web; ls",
        "fixture a && git push; echo $?",
        "fixture a || true",
        "fixture a || echo failed; ls",
        "fixture a 2>/dev/null",
        "fixture a 2>&1",
        "fixture a; [ $? -eq 0 ] && echo PASS || echo FAIL",
        "fixture a > /dev/null 2>&1 && echo fine",
        // What only reads misses nothing.
        "fixture a && git add -A && git commit -qm x; git status --short",
        "fixture a && cd web || echo no; ls",
        "fixture a && export X=1; ls; git log -1",
        // The file is begun at once.
        "fixture a > out.log 2>&1; grep -c error out.log",
        "fixture a &> out.log && echo PASS || echo FAIL",
        "fixture a > out.log 2>&1 || tail -50 out.log",
        "fixture a > out.log 2>&1 || { cat out.log; exit 1; }",
        "fixture a 2>&1 | tee out.log | tail -3; ls",
        "fixture a 2>&1 | sort -o out.log",
        // The pipeline has to fail.
        "set -eo pipefail; fixture a 2>&1 | tail -5; git commit -qm x",
        "set -o errexit; fixture a | grep x; ls",
        // Its first command is not the whole of it.
        "ls || fixture a 2>&1 | grep error",
        "time fixture a 2>&1 | grep error",
        "(cd web && fixture a) 2>&1 | tail -3",
        "(cd web && fixture a) | grep error",
        "if [ -d web ]; then fixture a; fi",
        "if [ -d web ]; then fixture a; else rm -rf x; fi",
        "fixture a || { echo failed; exit 1; }",
        "fixture a || (echo failed; date)",
        "(cd web && fixture a) || true",
        "(cd web && fixture a) && git push",
        "{ fixture a; } && (cd web; git push)",
    ] {
        assert!(told(line).iter().all(|told| *told == Told::There), "{line}");
    }
    for line in [
        "fixture a | grep error",
        "fixture a 2>&1 | tail -5; ls",
        "fixture a 2>/dev/null | head -5",
        "fixture a 2>&1 | sort | uniq -d; ls",
        "fixture a 2>&1 | grep error",
        "cd web && fixture a 2>&1 | grep -c error; ls",
        "fixture a 2>/dev/null | wc -l",
        "fixture a 2>&1 | tail -n +3; ls",
        "fixture a 2>&1 | tail -c 30; ls",
        "fixture a 2>&1 | grep -q error && echo yes",
        "fixture a 2>&1 | grep error || true",
        "if [ -d web ]; then fixture a 2>&1 | grep error; fi",
    ] {
        assert_eq!(told(line), [Told::Before], "{line}");
    }

    for line in [
        // Taken for a check that failed.
        "fixture a || git checkout -- x.rs",
        "fixture a && ls || git stash",
        "fixture a || { echo failed; git stash; }",
        "fixture a || false || git stash",
        "fixture a || [ -f x ] || git stash",
        "fixture a || grep -q x log || git stash",
        "{ fixture a || tail out.log; } || git stash",
        "fixture a || grep x out.log && cd web; rm -rf x",
        "fixture a || echo no > state.txt",
        "(fixture a) || git stash",
        "{ ls; fixture a; } || git stash",
        "(ls; (cd web; fixture a)) && ls || git stash",
        "fixture a && (cd web; ls) || git stash",
        "fixture a && (ls; false) | sort || git stash",
        "{ fixture a; } 2>&1 | tail -3 || git stash",
        "if ls; then fixture a; fi || git stash",
        "if ls; then ls; else fixture a; fi && ls || git stash",
        "if ls; then ls; fi && fixture a || git stash",
        "fixture a || { echo failed; false; } || git stash",
        "fixture a || (echo failed; git stash)",
        "fixture a || if ls; then git stash; fi",
        "if fixture a; then echo yes; else git stash; fi",
        "if ls; then ls; elif fixture a; then ls; fi",
        "! fixture a",
        // Goes on without what was left out.
        "fixture a && cd web; rm -rf x",
        "fixture a && git add -A; git commit -m x",
        "(cd web && fixture a) && git add -A; git commit -m x",
        "{ fixture a && cd web; }; rm -rf x",
        "{ fixture a; } && { cd web; }\nrm -rf x",
        "if ls; then fixture a; fi && exit 0; rm -rf x",
        "fixture a && cd web || echo no; make",
        "fixture a && exit 0; git stash",
        // Where a zsh takes this for an error, it ends the line too.
        "fixture a && echo ===; git stash",
        "fixture a && echo done?; git stash",
        "fixture a && export X=1; make",
        "fixture a && X=1; node x.js",
        "fixture a && echo ok > state; cp state x",
        "fixture a && cd web; find . -name x -delete",
        "fixture a && cd web; git diff --output=x",
        "fixture a 2>&1 | grep error || git stash",
        "if fixture a 2>&1 | grep -q error; then ls; fi",
        "fixture a && sed -i s/a/b/ x; git commit -qam x",
        "fixture a; if [ $? -ne 0 ]; then git stash; fi",
        "fixture a; code=$?; ls; exit $code",
        "fixture a 2>&1 | tail -3; [ ${PIPESTATUS[0]} -eq 0 ] || git stash",
        // The filter's status is good news, and so is what is said because of it.
        "fixture a 2>&1 | grep error || echo 'No errors'",
        "fixture a | grep error || echo 'No errors'",
        "fixture a 2>&1 | grep -q error && echo yes || echo no",
        "fixture a 2>&1 | grep -c error; [ $? -ne 0 ] && echo clean",
        "fixture a 2>&1 | grep error && exit 1; echo clean",
        "time fixture a 2>&1 | grep error || echo 'No errors'",
        "(cd web && fixture a) | grep error || echo 'No errors'",
        "{ fixture a; } | grep -c error; [ $? -ne 0 ] && echo clean",
        // And so may be what a file does not hold.
        "fixture a > out.log 2>&1; grep -q error out.log || echo clean",
        "fixture a &> out.log; [ -s out.log ] && cat out.log || echo clean",
        "fixture a > ./out.log 2>&1; grep -q error out.log || echo clean",
        "fixture a > \"out.log\" 2>&1; cat ./out.log | grep error || echo clean",
        "fixture a > out.log 2>&1; [ \"$(grep -c error out.log)\" = 0 ] && echo clean",
        "fixture a > out.log 2>&1; n=$(grep -c error out.log); [ $n = 0 ] && echo clean",
        "fixture a > out.log 2>&1; wc -l < out.log && echo few",
        "fixture a 2>&1 | tee out.log; if grep -q error out.log; then echo bad; else echo ok; fi",
        // Taken for one that has nothing to say.
        "{ fixture a; } 2>&1 | grep error",
        "{ fixture a 2>&1 | grep x; } 2>&1 | grep error",
        "! fixture a 2>&1 | grep error",
    ] {
        assert!(told(line).iter().all(|told| *told == Told::Never), "{line}");
    }
    // Each check for itself.
    assert_eq!(
        told("fixture a; fixture b || git stash"),
        [Told::There, Told::Never]
    );
    assert_eq!(
        told("fixture a || git stash; fixture b | grep x"),
        [Told::Never, Told::Before]
    );
}

#[test]
fn nothing_is_said_where_a_word_would_count() {
    let quiet = |line: &str| -> Vec<bool> {
        let found = checks(line, Path::new(HERE), &takes).unwrap();
        found.into_iter().map(|check| check.quiet).collect()
    };
    for line in [
        "fixture a",
        "fixture a 2>&1",
        "fixture a 2>&1 | tail -5",
        "fixture a 2>&1 | tail -5; ls",
        "fixture a 2>&1 | wc -l",
        "fixture a > out.log 2>&1",
        "(fixture a; ls)",
        // Only the group's output goes there, and not what a check says of itself.
        "(fixture a 2>&1; ls) | wc -l",
        "fixture a; (ls; pwd) 2>&1 | wc -l",
        // Somebody has to know where the files of a build are.
        "(cd web && fixture build) 2>&1 | tail -5",
    ] {
        assert_eq!(quiet(line), [false], "{line}");
    }
    for line in [
        "(fixture a; ls) 2>&1 | cat",
        "(fixture a; ls) |& wc -l",
        "(ls; (fixture a) | cat) 2>&1 | cat",
        "(cd web && fixture build) 2>&1 | wc -l",
        "if ls; then fixture a; fi 2>&1 | tail -3",
    ] {
        assert_eq!(quiet(line), [true], "{line}");
    }
}

/// What the check says of itself goes past a pipe or a file, because the line sends its errors
/// there no more. The command as it was typed still does.
#[test]
fn a_pipe_or_a_file_gets_the_output_alone() {
    for (line, expected) in [
        ("fixture a 2>&1", "<fixture a 2>&1>"),
        ("fixture a 2>&1 | wc -l", "<fixture a 2>&1> | wc -l"),
        (
            "fixture a 2>/dev/null | wc -l",
            "<fixture a 2>/dev/null> | wc -l",
        ),
        ("fixture a |& wc -l", "<fixture a 2>&1> | wc -l"),
        ("fixture a |wc -l", "<fixture a> |wc -l"),
        ("fixture a > out 2>&1; ls", "<fixture a 2>&1> > out; ls"),
        ("fixture a &> out; ls", "<fixture a 2>&1> > out; ls"),
        ("fixture a &>>out; ls", "<fixture a 2>&1> >>out; ls"),
        ("fixture a >& out; ls", "<fixture a 2>&1> > out; ls"),
        (
            "fixture a >/dev/null 2>/dev/null",
            "<fixture a 2>/dev/null> >/dev/null",
        ),
        (
            "fixture a 2>/dev/null </dev/null | head -3",
            "<fixture a 2>/dev/null> </dev/null | head -3",
        ),
        (
            "fixture a 2>&1 | tee out && fixture b &>/dev/null",
            "<fixture a 2>&1> | tee out && <fixture b 2>&1> >/dev/null",
        ),
        // With nothing left over of what stood between.
        (
            "fixture a \\\n    2>&1 | wc -l; ls",
            "<fixture a 2>&1> | wc -l; ls",
        ),
        (
            "fixture a \\\n  > out \\\n  2>&1; tail -3 out",
            "<fixture a 2>&1>   > out; tail -3 out",
        ),
        (
            "fixture a\t2>/dev/null\\\n| wc -l",
            "<fixture a 2>/dev/null>| wc -l",
        ),
        (
            "fixture a \\\n \\\n &> out; ls",
            "<fixture a 2>&1>   > out; ls",
        ),
        ("fixture a \\\n  && ls", "<fixture a>   && ls"),
        ("fixture a>out 2>&1;ls", "<fixture a 2>&1>>out;ls"),
        ("fixture a 2>&1|wc -l", "<fixture a 2>&1>|wc -l"),
        ("fixture a >&2", "<fixture a> >&2"),
        // One that takes its `tail` along takes all of it.
        (
            "ls; fixture a 2>&1 | tail -3",
            "ls; <fixture a 2>&1 | tail -3>",
        ),
    ] {
        let found = checks(line, Path::new(HERE), &takes).unwrap();
        let changed = replaced(line, &found, &|check| format!("<{}>", check.typed));
        assert_eq!(changed, expected, "{line}");
    }
}

#[test]
fn checks_in_a_row_are_told_apart() {
    let parts = |text: &'static str| in_a_row(text);
    assert_eq!(
        parts("npm run lint && CI=1 npm test -- 'a && b'"),
        Some(vec!["npm run lint", "CI=1 npm test -- 'a && b'"])
    );
    assert_eq!(parts("npm test"), None);
    assert_eq!(parts("npm run lint; npm test"), None);
    assert_eq!(parts("npm run lint && ! npm test"), None);
}

#[test]
fn variables_are_found_where_they_are_set() {
    let set = |text: &str| -> Vec<String> {
        let words = variables(text).into_iter();
        words.map(|word| text[word].to_string()).collect()
    };
    assert_eq!(set("A=1 B='x y' npm test C=2"), ["A=1", "B='x y'"]);
    assert_eq!(set("cd web && A=1 npm test; export B=2"), ["A=1", "B=2"]);
    assert_eq!(set("npm test -- -t 'x A=a(A=b'"), [""; 0]);
    assert_eq!(set("A=1 npm test 'open"), [""; 0]);
}

#[test]
fn a_check_knows_its_folder_when_the_line_says_it_plainly() {
    let folders = |line: &str| -> Vec<Option<String>> {
        checks(line, Path::new(HERE), &takes)
            .unwrap()
            .into_iter()
            .map(|check| {
                check
                    .folder
                    .map(|folder| folder.to_string_lossy().into_owned())
            })
            .collect()
    };
    let some = |text: &str| Some(text.to_string());
    assert_eq!(folders("ls; fixture a"), [some("/work/project")]);
    assert_eq!(folders("cd /srv/app && fixture a"), [some("/srv/app")]);
    assert_eq!(
        folders("cd 'my app'; ls; fixture a"),
        [some("/work/project/my app")]
    );
    assert_eq!(
        folders("(cd web && fixture a; ls); (cd api; fixture b; ls); fixture c; ls"),
        [
            some("/work/project/web"),
            some("/work/project/api"),
            some("/work/project")
        ]
    );
    assert_eq!(folders("cd $HOME/x && ls && fixture a"), [None]);
    assert_eq!(folders("cd a || cd b; fixture a"), [None]);
    assert_eq!(folders("{ cd web; ls; } | cat; fixture a"), [None]);
    assert_eq!(
        folders("(cd web; ls) | cat; fixture a"),
        [some("/work/project")]
    );
    assert_eq!(
        folders("cd a; cd ../b; ls; fixture a"),
        [some("/work/project/b")]
    );
}

/// A shell comes back from a link to where it was, and not to the folder around the place that
/// the link names.
#[cfg(unix)]
#[test]
fn a_shell_goes_by_the_names_of_folders() {
    let place = tempfile::tempdir().unwrap();
    let top = place.path().canonicalize().unwrap();
    std::fs::create_dir_all(top.join("real/inner")).unwrap();
    std::fs::create_dir_all(top.join("web")).unwrap();
    std::os::unix::fs::symlink("real/inner", top.join("link")).unwrap();
    for steps in [
        "cd link && cd ..",
        "cd link/..",
        "cd link && cd ../web",
        "cd ./web/../link",
    ] {
        let found = checks(&format!("{steps} && fixture a"), &top, &takes).unwrap();
        let said = std::process::Command::new("bash")
            .args(["-c", &format!("{steps} && pwd")])
            .current_dir(&top)
            .env("PWD", &top)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&said.stdout).trim().to_string();
        let folder = found[0].folder.clone().unwrap();
        assert_eq!(folder.to_string_lossy(), said, "{steps}");
        assert_ne!(found[0].lead, Lead::Matters, "{steps}");
    }
}

#[test]
fn a_check_is_alone_when_nothing_else_takes_time() {
    let alone = |line: &str| -> Vec<bool> {
        checks(line, Path::new(HERE), &takes)
            .unwrap()
            .into_iter()
            .map(|check| check.alone)
            .collect()
    };
    assert_eq!(alone("fixture a"), [true]);
    assert_eq!(alone("cd /srv && fixture a 2>&1 | grep x; echo $?"), [true]);
    assert_eq!(alone("npm ci && fixture a"), [false]);
    assert_eq!(alone("sleep 3; fixture a"), [false]);
    assert_eq!(alone("X=$(slow); fixture a"), [false]);
    assert_eq!(alone("ls; fixture a; fixture b"), [false, false]);
}

#[test]
fn a_check_can_run_before_its_line_when_nothing_before_it_matters() {
    // Of each check: whether it can (`-` when not), and what is set for it. A `?` in front:
    // when the one before it passed.
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(folder.path().join("web")).unwrap();
    std::fs::create_dir_all(folder.path().join("src")).unwrap();
    for file in ["package.json", "src/a.ts"] {
        std::fs::write(folder.path().join(file), "a\n").unwrap();
    }
    let leads = |line: &str| -> Vec<String> {
        checks(line, folder.path(), &takes)
            .unwrap()
            .into_iter()
            .map(|check| match check.lead {
                Lead::Matters => "-".to_string(),
                Lead::Clear {
                    set, after_a_pass, ..
                } => {
                    let set: Vec<String> = set
                        .iter()
                        .map(|(name, value)| format!("{name}={value}"))
                        .collect();
                    format!("{}{}", if after_a_pass { "?" } else { "" }, set.join(" "))
                }
            })
            .collect()
    };
    for line in [
        "fixture a",
        "fixture a 2>&1 | tail -5",
        "cd web && fixture a",
        "(cd web && fixture a)",
        "{ cd web; fixture a; }",
        "echo start; ls -la; git status --short; fixture a; rm -rf made",
        "git diff --stat | tail -3 && fixture a",
        "cat package.json | head -20; grep -n x src/a.ts; fixture a",
        "set -e; pwd && fixture a",
        "sed -n 1,20p src/a.ts && fixture a",
        "find . -name '*.ts' | wc -l; fixture a || echo failed",
        // In a pipe it is the last command that decides.
        "grep -n x src/a.ts | head -3 && fixture a",
        "ls nothing; cat nothing | tail -3; which x; fixture a",
        "node -v; npm -v; fixture a",
        "[ -f package.json ] && fixture a",
        "fixture a > test.log 2>&1",
        "set -e; cat package.json; fixture a",
        "set -u; pwd; fixture a",
    ] {
        assert_eq!(leads(line), [""], "{line}");
    }
    assert_eq!(leads("export CI=true && fixture a"), ["CI=true"]);
    assert_eq!(
        leads("export NODE_ENV='test' TZ=\"UTC\"; cd web; fixture a"),
        ["NODE_ENV=test TZ=UTC"]
    );
    for line in [
        // It may change what the check runs on.
        "rm -rf made; fixture a",
        "echo x > made.txt; fixture a",
        "npm ci && fixture a",
        "git checkout other && fixture a",
        "sed -i s/a/b/ src/a.ts && fixture a",
        "sed 's/a/b/w made.txt' src/a.ts; fixture a",
        "awk '{ print > \"made.txt\" }' src/a.ts; fixture a",
        "find . -name x -delete; fixture a",
        "python3 gen.py; fixture a",
        "echo $(touch made.txt); fixture a",
        "cat <<'EOF' > made.txt\nx\nEOF\nfixture a",
        "sort -uo src/a.ts src/a.ts && fixture a",
        "ls 2> made.txt; fixture a",
        "cat <(touch made.txt); fixture a",
        "./gen.sh -v; fixture a",
        // The line may not come to it.
        "cat package.json | grep x && fixture a",
        "ls nothing && fixture a",
        "node -v && fixture a",
        "sleep 4; fixture a",
        "sed 's/a/b/' -i src/a.ts; fixture a",
        "echo ===; fixture a",
        "fixture a > logs/test.log 2>&1; tail -3 logs/test.log",
        "cat nothing && fixture a",
        "which x && fixture a",
        "git diff --quiet && fixture a",
        "set -e\ngrep -q x src/a.ts\nfixture a",
        "set -euo pipefail; test -d x; fixture a",
        "set -o pipefail; cat package.json | head -1 && fixture a",
        "set -u; echo $UNSET; fixture a",
        "echo ${X:?none}; fixture a",
        "cd nothing; fixture a",
        "test -f made.txt && fixture a",
        "grep -q x src/a.ts && fixture a",
        "false || fixture a",
        "ls || exit 1; fixture a",
        "exit 0; fixture a",
        "if fixture a; then echo yes; fi",
        "if true; then fixture a; fi",
        "false || (fixture a)",
        "(cd web) || { fixture a; }",
        "{ (export CI=true); } || (echo one && fixture a)",
        "{ true; } || { { fixture a; }; }",
        "(true) || (true); fixture a",
        // Only the shell knows, or the time is asked for.
        "X=1; fixture a",
        "export X=1; fixture a",
        "export PATH=/opt/bin:$PATH; fixture a",
        "source ~/.nvm/nvm.sh && fixture a",
        "time fixture a",
        "! fixture a",
    ] {
        assert_eq!(leads(line), ["-"], "{line}");
    }
    for (line, expected) in [
        ("fixture a; fixture b", ["", ""]),
        ("fixture a | tail -2; echo; fixture b | tail -2", ["", ""]),
        ("fixture a | tail -2 && fixture b", ["", ""]),
        (
            "fixture a 2>&1 | tail -2; echo \"exit: ${PIPESTATUS[0]}\"; fixture b",
            ["", ""],
        ),
        ("fixture a 2>&1 && fixture b", ["", "?"]),
        ("fixture a 2>&1 && echo ok && fixture b", ["", "?"]),
        ("fixture a 2>&1 && echo ok; fixture b", ["", ""]),
        ("set -e; fixture a; fixture b", ["", "?"]),
        (
            "set -o pipefail; fixture a | tail -2 && fixture b",
            ["", "?"],
        ),
        ("fixture a | grep x && fixture b", ["", "-"]),
        ("fixture a | grep x; fixture b", ["", ""]),
        (
            "fixture a 2>&1 | tee /elsewhere/a.log | tail -3 && fixture b",
            ["", ""],
        ),
        (
            r"fixture a | sed 's/\x1b\[[0-9;]*m//g' | tail -3; fixture b",
            ["", ""],
        ),
        ("fixture a 2>&1 | tee a.log; fixture b", ["", "-"]),
        ("fixture a 2>&1 | sort -o a.log; fixture b", ["", "-"]),
        (
            "fixture a 2>&1 | awk '{ print > \"a.log\" }'; fixture b",
            ["", "-"],
        ),
        ("fixture a || fixture b", ["", "-"]),
        ("fixture a > a.log 2>&1; fixture b", ["", "-"]),
        ("fixture a; touch made; fixture b", ["", "-"]),
        ("(fixture a); fixture b", ["", "-"]),
        // What is done only when the one before it passes.
        ("fixture a 2>&1 && export CI=1; fixture b", ["", "-"]),
        ("fixture a 2>&1 && cd web; fixture b", ["", "-"]),
        ("fixture a 2>&1 && echo ok && cd web\nfixture b", ["", "-"]),
        ("fixture a 2>&1 && export CI=1 && fixture b", ["", "?CI=1"]),
        ("fixture a 2>&1; export CI=1; fixture b", ["", "CI=1"]),
        // What is exported holds from there on, and only in its own shell.
        (
            "export CI=1; fixture a; export TZ=UTC; fixture b",
            ["CI=1", "CI=1 TZ=UTC"],
        ),
        ("(export CI=1); fixture a | tail -1; fixture b", ["", ""]),
        (
            "{ export CI=1; }; fixture a | tail -1; fixture b",
            ["CI=1", "CI=1"],
        ),
        (
            "{ export CI=1; } | cat; fixture a | tail -1; fixture b",
            ["", ""],
        ),
        (
            "export CI=1; (export TZ=UTC; fixture a; fixture b)",
            ["CI=1 TZ=UTC", "CI=1 TZ=UTC"],
        ),
    ] {
        assert_eq!(leads(line), expected, "{line}");
    }
}

#[test]
fn a_very_long_line_is_read_in_no_time() {
    let started = std::time::Instant::now();
    for join in [" && ", " || ", "; ", " | "] {
        let line = vec!["fixture a"; 4000].join(join);
        assert!(line.len() < MAX_LINE);
        let _ = checks(&line, Path::new(HERE), &takes);
    }
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    assert_eq!(
        checks(&"x ".repeat(MAX_LINE), Path::new(HERE), &takes),
        None
    );
}

/// Whatever the line, handing its checks over changes nothing but where they run: the same
/// output, the same exit status, the same files. Random lines are run by bash as they are and
/// as they are changed, with a stand-in that runs what it is handed.
#[cfg(unix)]
mod random {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use super::*;
    use crate::routing::ahead::{run_with, steps_of};
    use crate::routing::{carried, purpose, Route, Session, Why};

    /// A small generator of its own: the same seed gives the same lines everywhere.
    struct Dice(u64);

    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % sides as u64) as usize
        }

        fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
            of[self.roll(of.len())]
        }
    }

    const CHECKS: &[&str] = &[
        "fixture pass",
        "fixture fail",
        "fixture pass --all",
        "X=1 fixture show",
        "fixture  pass   'two words'",
        "fixture \\\n  fail",
        "fixture pass\\\n  --all",
        "fixture pa\\\nss",
        "timeout 5 fixture pass",
        "fixture build",
        "eslint --fix .",
        "eslint .",
    ];
    const OTHERS: &[&str] = &[
        "echo one",
        "echo 'a; fixture pass' \"b && (c\"",
        "true",
        "false",
        "ls",
        "cat fixed.txt",
        "printf '%s\\n' \"$(fixture pass)\"",
        "echo \"in $(basename \"$PWD\")\"",
        "X=2",
        "export X=3",
        "export CI=true",
        "export CI=two TZ=UTC",
        "export PATH=\"$HOME/none/bin:$PATH\"",
        "[ -s \"$HOME/none/nvm.sh\" ] && \\. \"$HOME/none/nvm.sh\"",
        "unset CI",
        "CI=three",
        "touch made.txt",
        "test -f made.txt",
        "grep -c fix fixed.txt",
        "echo ${X:-none}",
        "echo `fixture pass`",
        "cd web",
        "cd ..",
        "cat <<'EOF'\nfixture pass; ( \" \nEOF\n",
        "cat <<-EOF | sort\n\tb\n\ta\n\tEOF\n",
        "[ -d web ]",
        "echo x > written.txt",
        "exit 4",
        "set -e",
        "set -o pipefail",
        "set -eo pipefail",
        "[ $? -eq 0 ] && touch after.txt",
        "echo \"status: $?\"",
        "printf '--- x\\n'",
        "cat web",
        "sort -c fixed.txt",
        "no-such-tool --version",
        "sed 's/fixed/tidy/' -i fixed.txt",
        "echo ===",
        "echo did it work?",
        "echo \"exit: ${PIPESTATUS[0]}\"",
        "[ -f fixed.txt ]",
        "[ \"$X\" == \"\" ]",
        "wc -l < fixed.txt",
    ];
    const ENDS: &[&str] = &[
        "",
        "",
        "",
        " 2>&1",
        " 2>/dev/null",
        " >/dev/null 2>&1",
        " > out.txt 2>&1",
        " &> out.txt",
        " < /dev/null",
        " > only.txt",
        " > nowhere/out.txt 2>&1",
        " 2>&1 | tail -2",
        " | tail -n 1",
        " | cat",
        " 2>&1 | grep -v two | sort",
        " |& cat -n",
        " | wc -c",
        " > data.json 2>&1",
        " \\\n  2>&1 | grep -v two",
        " \\\n  > out.txt \\\n  2>&1",
        "\\\n&> out.txt",
        "\\\n  2>&1\\\n| sort",
        " 2>/dev/null \\\n >/dev/null",
        " \\\n |& \\\n sort",
        " >&2",
    ];
    /// Ends that show it when errors come with the output: left out where the stand-in sends
    /// both as one, which is all right for the filters and is tested above.
    const TELLS_THEM_APART: &[&str] = &[" 2>/dev/null", " | tail -n 1", " | wc -c"];
    const JOINS: &[&str] = &[
        " && ",
        " || ",
        "; ",
        "\n",
        " ; ",
        " &&\n",
        ";",
        "\n\n# fixture pass (\n",
    ];

    fn item(dice: &mut Dice, depth: usize, one_stream: bool) -> String {
        let mut end = dice.pick(ENDS);
        if one_stream && TELLS_THEM_APART.contains(&end) {
            end = "";
        }
        match dice.roll(12) {
            0..=4 => format!("{}{end}", dice.pick(CHECKS)),
            5..=8 => dice.pick(OTHERS).to_string(),
            9 if depth < 2 => {
                let after = dice.pick(&["", "", " 2>&1 | cat", " | sort"]);
                format!("({}){after}", list(dice, depth + 1, one_stream).trim_end())
            }
            10 if depth < 2 => format!("{{ {}\n}}", list(dice, depth + 1, one_stream)),
            11 if depth < 2 => format!(
                "if {}\nthen {}\nelse {}\nfi{}",
                item(dice, 2, one_stream),
                list(dice, 2, one_stream),
                item(dice, 2, one_stream),
                dice.pick(&["", "", " | cat", " || touch other.txt"]),
            ),
            _ => format!("! {}", dice.pick(CHECKS)),
        }
    }

    fn list(dice: &mut Dice, depth: usize, one_stream: bool) -> String {
        let mut line = item(dice, depth, one_stream);
        for _ in 0..dice.roll(4) {
            // A here-document ends its own line.
            let join = if line.ends_with('\n') {
                ""
            } else {
                dice.pick(JOINS)
            };
            line.push_str(join);
            line.push_str(&item(dice, depth, one_stream));
        }
        line
    }

    struct Room {
        dir: tempfile::TempDir,
    }

    impl Room {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let bin = dir.path().join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let script = |name: &str, text: &str| {
                let path = bin.join(name);
                std::fs::write(&path, text).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            };
            // Says what it was given and where, on both streams, and ends as it is told.
            script(
                "fixture",
                "#!/bin/bash\necho \"fixture $* in $(basename \"$PWD\") X=$X CI=$CI $(cat fixed.txt | wc -l)\"\necho \"errors of $1\" >&2\n[ \"$1\" = build ] && echo built > built.txt\n[ \"$1\" != fail ]\n",
            );
            // Fails for as long as nobody has let it change the file.
            script(
                "eslint",
                "#!/bin/bash\n[ \"$1\" = --fix ] && echo tidy >> fixed.txt\necho \"eslint $*\"\ngrep -q tidy fixed.txt\n",
            );
            // Runs what it is handed as `check` does, without what only the shell of the line
            // knows. The second sends output and errors as one stream, as the service does, and
            // the third leaves the errors out.
            let service = |streams: &str| {
                format!(
                    r#"#!/bin/bash
unset X; [ "$1" = check ] && shift; [ "$1" = --quiet ] && shift; [ "$1" = --hold ] && hold=1 && shift
case $1 in
    --taken) key=$2; shift 2 ;;
    --status)
        touch "$ROOM/$2.asked"
        [ -f "$ROOM/$2.out" ] && cat "$ROOM/$2.out" && cat "$ROOM/$2.err" >&2
        status=$(cat "$ROOM/$2") || exit 98; exit "$status" ;;
esac
[ $# = 1 ] || {{ echo "handed $# words"; exit 99; }}
[ "$SERVICE" = refuses ] && [ -n "$key" ] && exit 75
if [ -n "$hold" ]; then exec > "$ROOM/$key.out" 2> "$ROOM/$key.err"; fi
bash -c "$1" {streams}; status=$?
[ -z "$key" ] && exit $status
echo $status > "$ROOM/$key"
"#
                )
            };
            script("handed", &service(""));
            script("handed-one", &service("2>&1"));
            script("handed-out", &service("2>/dev/null"));
            // Runs nothing, and says so. The next two say nothing, and end as a check does that
            // passed, or that failed. The last is not there any more.
            script(
                "refuses",
                "#!/bin/bash\ntouch \"$ROOM/refused\"\necho NOT-RUN >&2\nexit 75\n",
            );
            script("passes", "#!/bin/bash\nexit 0\n");
            script("fails", "#!/bin/bash\n[ \"$2\" = --hold ]\n");
            script("gone", "#!/bin/bash\nexit 127\n");
            Self { dir }
        }

        /// A folder for a line, and the project in it.
        fn place(&self, name: &str) -> (PathBuf, PathBuf) {
            // Deep enough for every `cd ..` of a line.
            let top = self.dir.path().join(name);
            let folder = top.join("1/2/3/4/5/6/7/8/9/10/11/12/project");
            std::fs::create_dir_all(folder.join("web")).unwrap();
            for place in [&folder, &folder.join("web")] {
                std::fs::write(place.join("fixed.txt"), "a fixed line\n").unwrap();
            }
            (top, folder)
        }

        /// A program in `folder`, with what every one of these gets.
        fn command(&self, program: &str, folder: &Path) -> std::process::Command {
            let bin = self.dir.path().join("bin");
            let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
            let kept = self.dir.path().join("kept");
            std::fs::create_dir_all(&kept).unwrap();
            let mut command = std::process::Command::new(program);
            command
                .current_dir(folder)
                .env("PATH", path)
                .env("ROOM", kept)
                .env_remove("X")
                .env_remove("CI")
                .stdin(std::process::Stdio::null());
            command
        }

        /// Run what can be run of `line` before it is, as a hook does outside the sandbox of
        /// its client, and make the line that shows it. With the keys of the results. Some
        /// checks are better run here, by `dice`.
        fn ahead(
            &self,
            name: &str,
            line: &str,
            one_stream: bool,
            dice: &mut Dice,
        ) -> Option<(String, Vec<String>)> {
            let (_, project) = self.place(name);
            let routed = checks(line, &project, &takes)?.into_iter().map(|check| {
                let not_by_this_stand_in = line.contains("pipefail") && check.command.contains('|');
                let stays = check.here.is_some()
                    || purpose::of(&check.command, None).is_some()
                    || not_by_this_stand_in
                    || dice.roll(5) == 0;
                let route = match stays {
                    true => Route::here(Why::Small),
                    false => Route::there(Why::FirstTime),
                };
                (check, route)
            });
            let steps = steps_of(routed.collect());
            let kept = self.dir.path().join("kept");
            let mut keys = Vec::new();
            let ran = run_with(line, steps, "PROGRAM", &mut |step, key| {
                let program = self
                    .dir
                    .path()
                    .join("bin")
                    .join(stand_in(&step.check, one_stream));
                let status = self
                    .command(program.to_str().unwrap(), &step.folder)
                    .args(["check", "--hold", "--taken", key, &step.check.command])
                    .envs(step.set.iter().map(|(name, value)| (name, value)))
                    .status();
                assert!(status.unwrap().success());
                keys.push((key.to_string(), stand_in(&step.check, one_stream)));
                let status = std::fs::read_to_string(kept.join(key)).unwrap();
                Ok(status.trim().parse().unwrap())
            });
            let mut shown = ran.line?;
            for (key, program) in &keys {
                let named = format!("PROGRAM check --status {key}");
                shown = shown.replace(&named, &format!("{program} check --status {key}"));
            }
            Some((shown, keys.into_iter().map(|(key, _)| key).collect()))
        }

        /// Run `line` in a fresh folder, as a client does: its exit status, its output and
        /// errors as sorted lines with the folder it ended in, and the files it left.
        fn run(&self, name: &str, line: &str, service: &str) -> Ran {
            let (top, folder) = self.place(name);
            // Claude Code types into bash or zsh, whichever the person has, and puts an `&&`
            // behind the line. A `set -e` on it does nothing then. For bash it is left out, so
            // that it does. (On its own zsh takes `{ …; } && x` and `{ …; } && if …` for two
            // things.)
            let shell = std::env::var("ROUTING_SHELL").unwrap_or_else(|_| "bash".into());
            let run = if shell == "zsh" {
                "eval \"$LINE\" && true; ended=$?; pwd; exit $ended"
            } else {
                "trap pwd EXIT; eval \"$LINE\""
            };
            let done = self
                .command(&shell, &folder)
                .args(["-c", run])
                .env("LINE", line)
                .env("SERVICE", service)
                .output()
                .unwrap();
            let sorted = |text: &str| {
                let mut lines: Vec<&str> = text.lines().collect();
                lines.sort_unstable();
                lines.join("\n")
            };
            // The shell names the line it was at, and a command written over two is handed over
            // in one.
            let place = regex::Regex::new(r"(line |zsh:|\(eval\):)([\w.]+:)?\d+:").unwrap();
            let mut said: Vec<String> = [&done.stdout, &done.stderr]
                .iter()
                .flat_map(|bytes| {
                    String::from_utf8_lossy(bytes)
                        .lines()
                        .map(|line| line.replace(name, "ROOM"))
                        .map(|line| place.replace(&line, "line:").into_owned())
                        .collect::<Vec<_>>()
                })
                .collect();
            said.sort();
            let mut files = Vec::new();
            let mut open: Vec<PathBuf> = vec![top.clone()];
            while let Some(place) = open.pop() {
                for path in std::fs::read_dir(&place)
                    .unwrap()
                    .flatten()
                    .map(|entry| entry.path())
                {
                    if path.is_dir() {
                        open.push(path);
                    } else {
                        let text = std::fs::read_to_string(&path).unwrap();
                        let name = path.strip_prefix(&top).unwrap().display();
                        files.push(format!("{name}: {}", sorted(&text)));
                    }
                }
            }
            files.sort();
            (done.status.code(), said, files)
        }
    }

    type Ran = (Option<i32>, Vec<String>, Vec<String>);

    /// Lines with checks to hand over, each with its number and whether the stand-in may send
    /// output and errors as one.
    fn lines() -> impl Iterator<Item = (u64, String, Vec<Check>, bool)> {
        let seed = number("ROUTING_SEED", 1);
        (0..number("ROUTING_ROUNDS", 250)).filter_map(move |round| {
            let mut dice = Dice((seed + round).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            for _ in 0..8 {
                dice.roll(2);
            }
            let one_stream = dice.roll(2) == 0;
            let line = list(&mut dice, 0, one_stream);
            let mut found = checks(&line, Path::new(HERE), &takes).unwrap_or_default();
            found.retain(|check| check.here.is_none());
            // The service ends as the check does. The stand-in ends as its last filter, which is
            // what the shell does too, but not after a `pipefail`.
            if line.contains("pipefail") {
                found.retain(|check| !check.command.contains('|'));
            }

            (!found.is_empty()).then_some((seed + round, line, found, one_stream))
        })
    }

    /// The stand-in for one check: it does with the errors what the line says, because the line
    /// does not do so any more.
    fn stand_in(check: &Check, one_stream: bool) -> &'static str {
        if check.typed.ends_with("2>&1") {
            "handed-one"
        } else if check.typed.ends_with("2>/dev/null") {
            "handed-out"
        } else if one_stream {
            "handed-one"
        } else {
            "handed"
        }
    }

    fn again(seed: u64, line: &str, changed: &str) -> String {
        format!(
            "ROUTING_SEED={seed} ROUTING_ROUNDS=1\n--- as typed:\n{line}\n--- changed:\n{changed}"
        )
    }

    fn number(name: &str, default: u64) -> u64 {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    }

    #[test]
    fn handing_checks_over_changes_nothing_but_where_they_run() {
        let room = Room::new();
        let mut handed = 0;
        for (seed, line, found, one_stream) in lines() {
            handed += 1;
            let changed = replaced(&line, &found, &|check| {
                carried(stand_in(check, one_stream), check, Session::Asks)
            });
            let before = room.run(&format!("{seed}-before"), &line, "");
            let after = room.run(&format!("{seed}-after"), &changed, "");
            assert_eq!(after, before, "{}", again(seed, &line, &changed));
        }
        let rounds = number("ROUTING_ROUNDS", 250);
        assert!(
            handed >= rounds / 5,
            "{handed} of {rounds} lines were changed"
        );
    }

    /// A client with a sandbox has a check run before its line. That has to come out as if it
    /// had run in its place.
    #[test]
    fn a_check_that_runs_before_its_line_comes_out_as_in_its_place() {
        let room = Room::new();
        let mut changed = 0;
        for (seed, line, _, one_stream) in lines() {
            // What it builds is there, and the stand-in leaves it here before its time.
            if line.contains("fixture build") {
                continue;
            }
            let name = format!("{seed}-ahead");
            let mut dice = Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let Some((shown, keys)) = room.ahead(&name, &line, one_stream, &mut dice) else {
                continue;
            };
            changed += 1;
            let before = room.run(&format!("{seed}-typed"), &line, "");
            let after = room.run(&name, &shown, "");
            let hint = again(seed, &line, &shown);
            assert_eq!(after, before, "{hint}");
            // Each one is paid for, so each one has to be seen.
            for key in keys {
                let asked = room.dir.path().join("kept").join(format!("{key}.asked"));
                assert!(asked.exists(), "nobody asked for {key}, {hint}");
            }
        }
        let rounds = number("ROUTING_ROUNDS", 250);
        assert!(
            changed >= rounds / 12,
            "{changed} of {rounds} lines were changed"
        );
    }

    /// Where nobody is asked, a line does the same whether the service runs a check or not.
    #[test]
    fn a_line_that_holds_the_command_too_does_not_need_the_service() {
        let room = Room::new();
        for (seed, line, found, one_stream) in lines() {
            let handed = |stand_in: &dyn Fn(&Check) -> &'static str| {
                replaced(&line, &found, &|check| {
                    carried(stand_in(check), check, Session::RunsAll)
                })
            };
            let changed = handed(&|check| stand_in(check, one_stream));
            let before = room.run(&format!("{seed}-before"), &line, "");
            for service in ["runs it", "refuses"] {
                let name = format!("{seed}-{}", &service[..4].trim());
                let after = room.run(&name, &changed, service);
                let hint = again(seed, &line, &changed);
                assert_eq!(after, before, "the service {service}, {hint}");
            }
            // Nor this program.
            let gone = handed(&|_| "gone");
            let after = room.run(&format!("{seed}-gone"), &gone, "");
            assert_eq!(after, before, "it is gone, {}", again(seed, &line, &gone));
        }
    }

    /// Anywhere else, whoever typed the line learns that a check did not run, and only that is
    /// done which is done after a check that passed and after one that failed.
    #[test]
    fn a_check_that_did_not_run_is_taken_for_no_other() {
        let room = Room::new();
        let mut handed = 0;
        for (seed, line, mut found, _) in lines() {
            found.retain(|check| check.told != Told::Never);
            // One at a time: after the first the rest of the line is another line.
            let mut dice = Dice(seed | 1);
            let one = dice.roll(found.len().max(1));
            let Some(check) = found.get(one) else {
                continue;
            };
            handed += 1;
            let with = |stand_in: &str| {
                let only = std::slice::from_ref(check);
                replaced(&line, only, &|check| {
                    carried(stand_in, check, Session::Asks)
                })
            };
            let refused = with("refuses");
            let hint = again(seed, &line, &refused);
            let mark = room.dir.path().join("kept/refused");
            let _ = std::fs::remove_file(&mark);
            let (_, said, files) = room.run(&format!("{seed}-refused"), &refused, "");
            // It may stand where the line did not come by.
            if mark.exists() {
                let told = said.iter().any(|line| line.contains("NOT-RUN"));
                assert!(told, "{said:#?} {files:#?} {hint}");
            }
            let without_words = |files: &[String]| -> Vec<String> {
                let name = |file: &String| file.split(": ").next().unwrap_or("").to_string();
                files.iter().map(name).collect()
            };
            let files = without_words(&files);
            for ends in ["passes", "fails"] {
                let (_, _, others) = room.run(&format!("{seed}-{ends}"), &with(ends), "");
                let others = without_words(&others);
                for file in &files {
                    assert!(
                        others.contains(file),
                        "{file} is not there when it {ends}, {hint}"
                    );
                }
            }
        }
        let rounds = number("ROUTING_ROUNDS", 250);
        assert!(handed >= rounds / 12, "{handed} checks of {rounds} lines");
    }
}
