//! What stands before a check on its line, for a check that is to run before the line does.
//!
//! That is right only when nothing before it changes what the check finds, and when the line is
//! sure to come to it: what is sent is paid for, also when nobody asks for the result. Any
//! command may do anything, so this knows the few of which both are certain, and no others.

use std::path::Path;

use super::{literal, Command, Kind, Lead, Piece, Pipeline, Reader, Redirect, Then};
use crate::own_programs::checkout_of;
use crate::routing::purpose;

/// What a command in front of a check is to it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Effect {
    /// It changes nothing that a check finds, and it passes. With the variables it exports.
    Passes(Vec<(String, String)>),
    /// It changes nothing, and it may say no, or find nothing.
    MayFail,
    /// All others.
    Matters,
}

/// The variables that a line exports: at which pipeline, and which.
pub(super) type Exports = Vec<(usize, Vec<(String, String)>)>;

impl Reader {
    /// Every pipeline that is an `export` of what a check may take along.
    pub(super) fn exports(&self, line: &str) -> Exports {
        let alone =
            |one: &Pipeline| one.commands.len() == 1 && one.commands[0].name(line) == "export";
        let all = self.pipelines.iter().enumerate();
        all.filter(|(_, one)| alone(one))
            .filter_map(|(at, one)| match one.commands[0].effect(line, None) {
                Effect::Passes(set) => Some((at, set)),
                _ => None,
            })
            .collect()
    }

    /// What stands between `piece` and the one before it, or the start of the line. `folders`
    /// has the folder that each pipeline runs in.
    pub(super) fn lead(
        &self,
        line: &str,
        piece: &Piece,
        before: Option<&Piece>,
        folders: &[Option<std::path::PathBuf>],
        exports: &Exports,
    ) -> Lead {
        let first = &self.pipelines[piece.first];
        let from = before.map_or(0, |one| one.last + 1);
        let mut between = (from..piece.first).map(|at| (at, &self.pipelines[at]));
        let sure = self.comes_to(first)
            && between.all(|(at, one)| {
                // Its status decides nothing.
                let either_way =
                    one.then == Then::Next && one.block == first.block && !self.ends_on_failure;
                self.comes_to(one)
                    && one.then != Then::Or
                    && self.goes_on_after(line, one, folders[at].as_deref(), either_way)
            });
        if !sure {
            return Lead::Matters;
        }
        // Also what was exported before the check before it.
        let set: Vec<(String, String)> = exports
            .iter()
            .take_while(|(at, _)| *at < piece.first)
            .filter(|(at, _)| self.share_a_shell(*at, piece.first))
            .flat_map(|(_, set)| set.clone())
            .collect();
        let Some(before) = before else {
            return Lead::Clear {
                set,
                after_a_pass: false,
                behind: None,
            };
        };
        // How the one before it ended may decide whether the line comes to this one. Where a
        // group begins or ends between the two, that is not followed.
        let last = &self.pipelines[before.last];
        let (from, to) = (before.last, piece.first);
        if (from..to).any(|at| self.pipelines[at].block != first.block) {
            return Lead::Matters;
        }
        let folder = folders[before.last].as_deref();
        // A file of the project that is written when the line runs was not there for this one.
        let mut written = self.pipelines[before.first..=from]
            .iter()
            .flat_map(|one| one.files_written(line));
        let filters = last.commands.iter().skip(1);
        let effects: Vec<Effect> = filters
            .map(|one| match one.name(line) {
                // Its files are among those written.
                "tee" => Effect::Passes(Vec::new()),
                _ => one.effect(line, folder),
            })
            .collect();
        if !written.all(|file| is_elsewhere(file, folder)) || effects.contains(&Effect::Matters) {
            return Lead::Matters;
        }
        let and = |at: &usize| self.pipelines[*at].then == Then::And;
        let in_a_row = (from..to).all(|at| and(&at));
        // `a && export CI=1; b`: what is done only when the one before it passes is there for
        // this one or not.
        let row = (from..to).take_while(and).count();
        let leaves_something = |one: &Pipeline| {
            let mut commands = one.commands.iter();
            commands.any(|command| matches!(command.name(line), "cd" | "export" | "set"))
        };
        let depends = self.pipelines[from + 1..to].iter().take(row);
        if !in_a_row && depends.clone().any(leaves_something) {
            return Lead::Matters;
        }
        let whole = before.whole || last.commands.len() == 1 || self.fails_in_pipes;
        let after_a_pass = in_a_row || self.ends_on_failure;
        // Without all that, the pipe ends as its last filter does: `tail` is content with
        // anything, and `grep` is not.
        if after_a_pass && !whole && !matches!(effects.last(), Some(Effect::Passes(_))) {
            return Lead::Matters;
        }
        Lead::Clear {
            set,
            after_a_pass: after_a_pass && whole,
            behind: Some(before.span.start),
        }
    }

    /// Whether the line is sure to go on behind `one`, which runs in `folder` and changes
    /// nothing. `either_way`: whether it passed or not.
    fn goes_on_after(
        &self,
        line: &str,
        one: &Pipeline,
        folder: Option<&Path>,
        either_way: bool,
    ) -> bool {
        let last = one.commands.len() - 1;
        // Then a command also fails when the next one has read enough (`head`).
        let any_may_end_it = self.fails_in_pipes && last > 0;
        one.commands.iter().enumerate().all(|(place, command)| {
            let unset =
                self.ends_on_unset && command.words_of(line).iter().any(|word| word.contains('$'));
            match command.effect(line, folder) {
                _ if unset => false,
                Effect::Passes(_) => either_way || !any_may_end_it,
                Effect::MayFail => either_way || (place < last && !self.fails_in_pipes),
                Effect::Matters => false,
            }
        })
    }

    /// Whether what the pipeline at `from` exports is there for the one at `to`: a subshell, and
    /// a group in front of a pipe, keep it to themselves.
    fn share_a_shell(&self, from: usize, to: usize) -> bool {
        let has_its_own = |block: usize| {
            self.blocks[block].kind == Kind::Subshell
                || self.pipelines.iter().any(|one| one.reads == Some(block))
        };
        let mut shell = self.pipelines[from].block;
        while shell != 0 && !has_its_own(shell) {
            shell = self.blocks[shell].around;
        }
        let mut inner = self.pipelines[to].block;
        while inner != shell && inner != 0 {
            inner = self.blocks[inner].around;
        }
        inner == shell
    }

    /// Whether the line comes to `one` if it comes as far as that: neither it nor a group around
    /// it stands behind an `||`, or in an `if`, and no `!` or `time` is in front of it.
    fn comes_to(&self, one: &Pipeline) -> bool {
        let mut inner = one.block;
        while inner != 0 {
            let block = &self.blocks[inner];
            if block.instead || matches!(block.kind, Kind::If | Kind::Condition | Kind::Branch) {
                return false;
            }
            inner = block.around;
        }
        !one.led && !one.instead
    }
}

impl Command {
    /// What this command is to a check behind it, when it runs in `folder`.
    fn effect(&self, line: &str, folder: Option<&Path>) -> Effect {
        let changes_no_file = |redirect: &Redirect| match redirect {
            Redirect::Out { target, .. } | Redirect::Both { target } => {
                &line[target.clone()] == "/dev/null"
            }
            Redirect::Copy { .. } | Redirect::In { nothing: true } => true,
            Redirect::In { .. } | Redirect::Other => false,
        };
        let is_quiet = self.redirects.iter().all(|(_, one)| changes_no_file(one));
        if !is_quiet || !self.words_of(line).iter().all(|word| is_mere_text(word)) {
            return Effect::Matters;
        }
        let words = self.plain_words(line);
        let Some((&name, given)) = words.split_first() else {
            // The output of a group stands for nothing, and `X=1` alone may be exported already.
            return match self.words.is_empty() {
                true => Effect::Passes(Vec::new()),
                false => Effect::Matters,
            };
        };
        effect_of(name, given, folder)
    }
}

/// [`Command::effect`] for a command without redirections, by its words.
fn effect_of(name: &str, given: &[&str], folder: Option<&Path>) -> Effect {
    use Effect::{Matters, MayFail};
    let passes = || Effect::Passes(Vec::new());
    let sure = |yes: bool| if yes { passes() } else { MayFail };
    // `-abc`, whatever stands behind it.
    let has_letter = |letter: char| {
        let short = given
            .iter()
            .filter(|word| word.starts_with('-') && !word.starts_with("--"));
        short.clone().any(|word| word.contains(letter))
    };
    let starts = |start: &str| given.iter().any(|word| word.starts_with(start));
    let operands = || given.iter().filter(|word| !word.starts_with('-'));
    match name {
        "echo" | "true" | ":" | "pwd" | "whoami" | "uptime" | "nproc" | "uname" => passes(),
        "false" | "test" | "[" | "[[" | "type" | "which" | "printenv" | "jq" | "diff" | "cmp"
        | "basename" | "dirname" | "readlink" | "id" | "seq" | "df" | "ps" => MayFail,
        // Anything else sets the clock.
        "date"
            if given
                .iter()
                .all(|word| word.starts_with('+') || *word == "-u") =>
        {
            passes()
        }
        "printf" if starts("-v") => Matters,
        "printf" => sure(given.first().is_some_and(|format| {
            let rest = format.replace("%%", "").replace("%s", "");
            !rest.contains('%')
        })),
        "sleep" => sure(operands().all(|word| word.trim_end_matches('s').parse::<f64>().is_ok())),
        "command" if matches!(given.first(), Some(&("-v" | "-V"))) => MayFail,
        "cd" => match given {
            [to] if goes_there(folder, to) => passes(),
            _ => Matters,
        },
        // `-n` reads the rest without running it, `-a` exports what is set, `-C` guards files.
        "set" if given.iter().all(|word| is_a_known_setting(word)) => passes(),
        "export" => match given.iter().map(|word| exported(word)).collect() {
            Some(set) => Effect::Passes(set),
            None => Matters,
        },
        // They read what they are told to, or what comes from a pipe.
        "file" if has_letter('C') || starts("--compile") => Matters,
        // It goes on for as long as the file does.
        "tail" if has_letter('f') || has_letter('F') || starts("--") => Matters,
        "sort" if has_letter('o') || starts("--output") || starts("--compress") => Matters,
        // The second one is written.
        "uniq" if operands().filter(|word| !is_number(word)).count() > 1 => Matters,
        "cat" | "head" | "tail" | "wc" | "nl" | "cut" | "tr" | "fold" | "column" | "sort"
        | "uniq" | "ls" | "stat" | "du" | "file" | "realpath" => {
            sure(operands().all(|word| is_number(word) || is_there(folder, word)))
        }
        "rg" if starts("--pre") || starts("--hostname") => Matters,
        "grep" | "egrep" | "fgrep" | "rg" => MayFail,
        "sed" => match given.iter().position(|word| !word.starts_with('-')) {
            Some(at) if only_shows(&given[..at], given[at]) => {
                sure(given[at + 1..].iter().all(|word| is_there(folder, word)))
            }
            _ => Matters,
        },
        "awk" => {
            let signs = [">", "|", "system", "getline", "@"];
            let calls = given
                .iter()
                .any(|word| signs.iter().any(|sign| word.contains(sign)));
            let mut options = given.iter().filter(|word| word.starts_with('-'));
            match calls || !options.all(|word| word.starts_with("-F")) {
                true => Matters,
                false => MayFail,
            }
        }
        "find" => {
            let acts = ["-exec", "-ok", "-delete", "-fprint", "-fls"];
            if acts.iter().any(|act| starts(act)) {
                return Matters;
            }
            let is_a_test = |word: &&&str| word.starts_with(['-', '(', '!', '\\']);
            let mut places = given.iter().take_while(|word| !is_a_test(word));
            sure(places.all(|word| is_there(folder, word)))
        }
        "git" => match given.split_first() {
            Some((sub, given)) => effect_of_git(sub, given, folder),
            None => MayFail,
        },
        // A script of the project may take the word for something else.
        _ if name.contains('/') => Matters,
        _ => match given {
            ["--version"] => passes(),
            ["-v"] if matches!(name, "node" | "npm" | "pnpm" | "yarn" | "bun" | "ruby") => passes(),
            ["-V"] if matches!(name, "python" | "python3" | "cargo" | "rustc") => passes(),
            ["version"] if name == "go" => passes(),
            _ => Matters,
        },
    }
}

/// [`effect_of`] for the parts of git that only show what is there.
fn effect_of_git(sub: &str, given: &[&str], folder: Option<&Path>) -> Effect {
    let writes = |word: &&str| word.starts_with("--output") || word.starts_with("--ext-diff");
    if given.iter().any(writes) {
        return Effect::Matters;
    }
    // `HEAD`, `HEAD~2`, `HEAD^`.
    let is_a_commit = |word: &str| {
        word.strip_prefix("HEAD")
            .is_some_and(|rest| rest.chars().all(|c| matches!(c, '~' | '^' | '0'..='9')))
    };
    let says_no = [
        "--quiet",
        "-q",
        "--exit-code",
        "--check",
        "--no-index",
        "--error-unmatch",
    ];
    let is_sure = given.iter().all(|word| {
        !says_no.contains(word)
            && (word.starts_with('-') || is_a_commit(word) || is_there(folder, word))
    });
    let passes = match sub {
        "status" | "log" | "diff" | "show" | "ls-files" | "shortlog" => is_sure,
        "rev-parse" => is_sure && !given.contains(&"--verify"),
        // With a name it makes a branch.
        "branch" => match given {
            [] | ["--show-current" | "-a" | "-r" | "-v" | "-vv"] => true,
            _ => return Effect::Matters,
        },
        "blame" | "describe" => false,
        _ => return Effect::Matters,
    };
    match passes {
        true => Effect::Passes(Vec::new()),
        false => Effect::MayFail,
    }
}

/// Whether the shell makes text of a word and does nothing else on the way: it runs nothing
/// for it (`$(…)`, `<(…)`), sets nothing (`${X:=1}`), and does not end over it (`${X:?}`).
fn is_mere_text(word: &str) -> bool {
    if ["`", "<(", ">(", "=("]
        .iter()
        .any(|sign| word.contains(sign))
    {
        return false;
    }
    let is_a_name = |name: &str| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    word.split('$')
        .skip(1)
        .all(|rest| match rest.strip_prefix('{') {
            Some(inner) => inner
                .split_once('}')
                .is_some_and(|(name, _)| is_a_name(name)),
            None => !rest.starts_with(['(', '[']),
        })
}

fn is_number(word: &str) -> bool {
    !word.is_empty()
        && word
            .trim_start_matches('+')
            .chars()
            .all(|c| c.is_ascii_digit())
}

/// Whether a word names something that is there, as the shell would look for it in `folder`.
fn is_there(folder: Option<&Path>, word: &str) -> bool {
    match (folder, literal(word)) {
        (Some(folder), Some(name)) => folder.join(name).exists(),
        _ => false,
    }
}

fn goes_there(from: Option<&Path>, to: &str) -> bool {
    let place = from.zip(literal(to));
    place.is_some_and(|(from, to)| super::gone_to(from, &to, &Path::is_dir).is_some())
}

/// Whether a word of a `set` changes only when the line ends, or what it says as it goes.
fn is_a_known_setting(word: &str) -> bool {
    let letters = word.strip_prefix(['-', '+']);
    letters.is_some_and(|letters| {
        letters
            .chars()
            .all(|c| matches!(c, 'e' | 'u' | 'x' | 'o' | 'E'))
    }) || matches!(
        word,
        "pipefail" | "errexit" | "nounset" | "xtrace" | "errtrace"
    )
}

/// `NAME=value` of an `export`, when a check may take it along as it stands there.
fn exported(word: &str) -> Option<(String, String)> {
    let (name, value) = word.split_once('=')?;
    purpose::is_asked_for(word).then_some(())?;
    let value = if value.is_empty() {
        Some(String::new())
    } else {
        literal(value)
    };
    Some((name.to_string(), value?))
}

/// Whether a script of `sed` hands lines on, or leaves some out, or changes words in them, and
/// does nothing else: others write files, and one runs commands.
fn only_shows(options: &[&str], script: &str) -> bool {
    let known = |word: &&str| {
        matches!(
            *word,
            "-n" | "-E" | "-r" | "-u" | "-nE" | "-En" | "-nr" | "-rn"
        )
    };
    if !options.iter().all(known) {
        return false;
    }
    let script = script.trim_matches(['\'', '"']);
    let mut chars = script.chars().peekable();
    // To the next `end` that no backslash stands before.
    let skip = |chars: &mut std::iter::Peekable<std::str::Chars<'_>>, end: char| {
        while let Some(c) = chars.next() {
            match c {
                '\\' => drop(chars.next()),
                c if c == end => return true,
                _ => {}
            }
        }
        false
    };
    while let Some(c) = chars.next() {
        let goes_on = match c {
            '0'..='9' | ',' | '$' | ';' | ' ' | '!' | 'p' | 'd' => true,
            // It ends with the number behind it.
            'q' => !chars.peek().is_some_and(char::is_ascii_digit),
            '/' => skip(&mut chars, '/'),
            's' => {
                let sign = chars.next().filter(char::is_ascii_punctuation);
                let through =
                    sign.is_some_and(|sign| skip(&mut chars, sign) && skip(&mut chars, sign));
                while chars
                    .next_if(|c| matches!(c, 'g' | 'p' | 'I' | 'i' | '0'..='9'))
                    .is_some()
                {}
                through && matches!(chars.peek(), None | Some(';' | ' '))
            }
            _ => false,
        };
        if !goes_on {
            return false;
        }
    }
    true
}

/// Whether a file that a line writes is outside the checkout of `folder`, where no check sees it.
fn is_elsewhere(file: &str, folder: Option<&Path>) -> bool {
    let top = folder.map(|folder| checkout_of(folder).unwrap_or(folder));
    file.starts_with('/') && top.is_some_and(|top| !Path::new(file).starts_with(top))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn effect(command: &str, folder: &Path) -> Effect {
        let read = Reader::read(command).unwrap();
        assert_eq!(read.pipelines.len(), 1, "{command}");
        read.pipelines[0].commands[0].effect(command, Some(folder))
    }

    #[test]
    fn a_command_is_known_to_pass_to_look_or_it_matters() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        std::fs::create_dir(folder.join("web")).unwrap();
        std::fs::write(folder.join("a.txt"), "a\n").unwrap();
        for command in [
            "echo $HOME ${X} $? 'cost: $5'",
            "ls -la web a.txt",
            "cat a.txt",
            "head -n 20 a.txt",
            "head -20 a.txt",
            "tail -5 a.txt",
            "tail -n +3 a.txt",
            "wc -l a.txt 2>/dev/null",
            "sort -u a.txt",
            "sort -k2,2n a.txt 2>&1",
            "sed -n '1,20p' a.txt",
            "sed -n '/a/,/b/p;$p' a.txt",
            "sed 's/a\\/b/c/g; s|x|y|' a.txt",
            "sed -E 's/\\x1b\\[[0-9;]*m//g'",
            "git status --short",
            "git log --oneline -5",
            "git diff HEAD~1 -- a.txt",
            "git rev-parse --abbrev-ref HEAD",
            "git branch --show-current",
            "find . -name '*.ts' -not -path './web/*'",
            "find web a.txt",
            "node --version",
            "node -v",
            "python3 -V",
            "go version",
            "printf '%s 100%%\\n' done",
            "printf done",
            "date +%s",
            "date",
            "pwd",
            "set -euo pipefail",
            "set -x",
            "cd web",
            "cd ./web/..",
            "LC_ALL=C sort a.txt",
            "sleep 0.5",
        ] {
            assert_eq!(
                effect(command, folder),
                Effect::Passes(Vec::new()),
                "{command}"
            );
        }
        for command in [
            "ls nothing",
            "ls *.ts",
            "cat nothing",
            "cat ~/a.txt",
            "head -n 20 nothing",
            "sort nothing",
            "sed -n 1p nothing",
            "sed -n '1p' $FILE",
            "which node",
            "type node",
            "command -v node",
            "test -f a.txt",
            "[ -d web ]",
            "[[ -n $X ]]",
            "grep -q a a.txt",
            "rg a",
            "diff a.txt a.txt",
            "git diff --quiet",
            "git diff --exit-code",
            "git diff main",
            "git rev-parse --verify HEAD",
            "git describe",
            "find nothing -name x",
            "printf '%d\\n' $X",
            "awk '{ print $1 }' a.txt",
            "awk -F: '{ print $1 }' a.txt",
            "jq .name a.txt",
            "false",
        ] {
            assert_eq!(effect(command, folder), Effect::MayFail, "{command}");
        }
        for command in [
            "cat a.txt > b.txt",
            "ls web 2> b.txt",
            "ls web &> b.txt",
            "cat < a.txt",
            "cat <(touch b.txt)",
            "echo $(touch b.txt)",
            "echo `touch b.txt`",
            "echo ${X:=1}",
            "echo ${X:?}",
            "echo $((X=1))",
            "sort -o a.txt a.txt",
            "sort -uo a.txt a.txt",
            "sort --output=a.txt a.txt",
            "uniq a.txt b.txt",
            "tail -f a.txt",
            "tail --follow a.txt",
            "sed -i s/a/b/ a.txt",
            "sed -ni p a.txt",
            "sed 's/a/b/w b.txt' a.txt",
            "sed 's/a/touch b.txt/e' a.txt",
            "sed 'w b.txt' a.txt",
            "sed 'e touch b.txt' a.txt",
            "sed -f script a.txt",
            "awk -i inplace '{ print }' a.txt",
            "awk '{ print > \"b.txt\" }' a.txt",
            "awk 'BEGIN { system(\"touch b.txt\") }'",
            "awk -f script a.txt",
            "find . -delete",
            "find . -exec touch b.txt ;",
            "find . -fprint b.txt",
            "find . -fls b.txt",
            "rg --pre ./gen.sh a",
            "git diff --output=b.txt",
            "git checkout other",
            "git branch new",
            "git -C web status",
            "git stash",
            "./gen.sh --version",
            "./gen.sh -v",
            "pytest -v",
            "make -v all",
            "date -s tomorrow",
            "printf -v X 1",
            "set -a",
            "set -n",
            "set -C",
            "set -- a b",
            "cd nothing",
            "cd",
            "cd -",
            "cd ~",
            "cd nothing/..",
            "tee b.txt",
            "exit",
            "export X=1",
            "source env.sh",
            "X=1",
            "touch b.txt",
            "npm ci",
        ] {
            assert_eq!(effect(command, folder), Effect::Matters, "{command}");
        }
        let set = Effect::Passes(vec![("CI".to_string(), "true".to_string())]);
        assert_eq!(effect("export CI=true", folder), set);
    }
}
