//! What stands before a check on its line, for a check that is to run before the line does.
//!
//! That is right only when nothing before it changes what the check finds, and when the line is
//! sure to come to it: what is sent is paid for, also when nobody asks for the result. Any
//! command may do anything, so this knows the few of which both are certain, and no others.

use std::ops::Range;
use std::path::Path;

use super::{literal, Command, Kind, Lead, Piece, Pipeline, Reader, Redirect, Then};
use crate::checkouts::{checkout_of, main_checkout};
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
        // Where the shell cannot open a file for the check, it does not run it.
        let has_room = first.commands[0].can_write(line, folders[piece.first].as_deref());
        let sure = self.comes_to(first)
            && has_room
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
        let mut reads_well = true;
        for (_, redirect) in &self.redirects {
            match redirect {
                Redirect::Out { target, .. } | Redirect::Both { target }
                    if &line[target.clone()] != "/dev/null" =>
                {
                    return Effect::Matters;
                }
                Redirect::In {
                    nothing: false,
                    target,
                } => reads_well &= is_a_file(folder, &line[target.clone()]),
                Redirect::Other => return Effect::Matters,
                _ => {}
            }
        }
        if !self.words_of(line).iter().all(|word| is_mere_text(word)) {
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
        match effect_of(name, given, folder) {
            Effect::Matters => Effect::Matters,
            _ if self.may_end_a_line(line) => Effect::Matters,
            _ if self.has_a_bare_sign(line) || !reads_well => Effect::MayFail,
            effect => effect,
        }
    }

    /// Whether a zsh may take a word of it for an error: a pattern that finds nothing, or a `=x`,
    /// which is the place of a program there.
    fn has_a_bare_sign(&self, line: &str) -> bool {
        let words = self.plain_words(line);
        let Some((&name, given)) = words.split_first() else {
            return false;
        };
        name != "[[" && given.iter().any(|word| is_a_bare_sign(word))
    }

    /// Whether a zsh may end the whole line at it, as it does when such a word is given to a
    /// command of its own.
    pub(super) fn may_end_a_line(&self, line: &str) -> bool {
        IN_THE_SHELL.contains(&self.name(line)) && self.has_a_bare_sign(line)
    }

    /// Whether the shell can open the files that this command writes to, inside a sandbox that
    /// lets it write to the checkout of `folder` and to the folder for temporary files.
    fn can_write(&self, line: &str, folder: Option<&Path>) -> bool {
        let top = folder.map(|folder| checkout_of(folder).unwrap_or(folder));
        self.can_open(line, folder, &|file| {
            file.starts_with("/tmp") || top.is_some_and(|top| file.starts_with(top))
        })
    }

    /// Whether there is a folder now for each file that this command writes to, and `is_allowed`
    /// holds for it.
    pub(super) fn can_open(
        &self,
        line: &str,
        folder: Option<&Path>,
        is_allowed: &dyn Fn(&Path) -> bool,
    ) -> bool {
        let opens = |target: &Range<usize>| {
            let word = &line[target.clone()];
            let place = folder.zip(literal(word));
            let file = place.and_then(|(from, name)| super::gone_to(from, &name, &|_| true));
            word == "/dev/null"
                || file.is_some_and(|file| {
                    let has_a_place = file.parent().is_some_and(Path::is_dir);
                    is_allowed(&file) && !file.is_dir() && has_a_place
                })
        };
        self.redirects.iter().all(|(_, redirect)| match redirect {
            Redirect::Out { target, .. } | Redirect::Both { target } => opens(target),
            _ => true,
        })
    }
}

/// Commands that a shell runs itself.
const IN_THE_SHELL: &[&str] = &[
    ":", "[", "cd", "command", "echo", "export", "false", "printf", "pwd", "set", "test", "true",
    "type", "which",
];

/// What a command that reads files wants to be there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wants {
    Files,
    /// A folder will do as well.
    Any,
}

/// Commands that show what is in files, or in a pipe: the letters of the options that every
/// version of them knows, and what they want to be there. With others they may fail.
const READERS: &[(&str, &str, Wants)] = &[
    ("cat", "bensuv", Wants::Files),
    ("du", "achkms0123456789d", Wants::Any),
    ("file", "b", Wants::Any),
    ("head", "cn0123456789", Wants::Files),
    ("ls", "1AFRSaghilnoprt", Wants::Any),
    ("sort", "bdfghiknrtuVM0123456789.,:", Wants::Files),
    ("tail", "cnr0123456789", Wants::Files),
    ("uniq", "cdiufs0123456789", Wants::Files),
    ("wc", "clmw", Wants::Files),
];

/// Options of git that only choose what is shown, up to their `=`.
const GIT_SHOWS: &[&str] = &[
    "--",
    "--abbrev-ref",
    "--all",
    "--branch",
    "--cached",
    "--color",
    "--decorate",
    "--format",
    "--graph",
    "--max-count",
    "--name-only",
    "--name-status",
    "--no-color",
    "--no-merges",
    "--no-renames",
    "--numstat",
    "--oneline",
    "--patch",
    "--porcelain",
    "--pretty",
    "--short",
    "--shortstat",
    "--show-toplevel",
    "--since",
    "--staged",
    "--stat",
    "--summary",
    "--untracked-files",
    "-b",
    "-n",
    "-p",
    "-s",
    "-sb",
    "-u",
];

/// Tests of `find` that need nothing to be there.
const FIND_TESTS: &[&str] = &[
    "!",
    "(",
    ")",
    "-a",
    "-empty",
    "-iname",
    "-ipath",
    "-maxdepth",
    "-mindepth",
    "-mtime",
    "-name",
    "-not",
    "-o",
    "-path",
    "-print",
    "-print0",
    "-prune",
    "-size",
    "-type",
    "\\!",
    "\\(",
    "\\)",
];

/// [`Command::effect`] for a command without redirections, by its words.
fn effect_of(name: &str, given: &[&str], folder: Option<&Path>) -> Effect {
    use Effect::{Matters, MayFail};
    let passes = || Effect::Passes(Vec::new());
    let sure = |yes: bool| if yes { passes() } else { MayFail };
    let is_long = |word: &str| word.starts_with("--") && word.len() > 2;
    let is_short = |word: &str| word.starts_with('-') && word.len() > 1 && !is_long(word);
    // A `-` stands for the pipe.
    let operands = || {
        given
            .iter()
            .filter(|word| !is_short(word) && !is_long(word))
    };
    let has_long = given.iter().any(|word| is_long(word));
    let has_letter = |letter: char| {
        let mut short = given.iter().filter(|word| is_short(word));
        short.any(|word| word.contains(letter))
    };
    let starts = |start: &str| given.iter().any(|word| word.starts_with(start));
    if let Some((_, letters, wants)) = READERS.iter().find(|(known, ..)| *known == name) {
        let known = |word: &str| word[1..].chars().all(|c| letters.contains(c));
        let is_known = given
            .iter()
            .filter(|word| is_short(word))
            .all(|word| known(word));
        let does_more = match name {
            // Of these another option may write a file, start a program, or never end.
            "sort" | "tail" | "file" => has_long || !is_known,
            // The second file is written.
            "uniq" => operands().filter(|word| !is_number(word)).count() > 1,
            _ => false,
        };
        let is_so = |word: &&str| match wants {
            Wants::Files => is_a_file(folder, word),
            Wants::Any => is_there(folder, word),
        };
        return match does_more {
            true => Matters,
            false => {
                sure(is_known && !has_long && operands().all(|word| is_number(word) || is_so(word)))
            }
        };
    }
    match name {
        "echo" | "true" | ":" | "pwd" => passes(),
        "env" if given.is_empty() => passes(),
        "test" | "[" | "[[" => sure(is_true(given, folder)),
        "basename" | "cmp" | "column" | "cut" | "df" | "diff" | "dirname" | "false" | "fold"
        | "id" | "jq" | "nl" | "nproc" | "printenv" | "ps" | "readlink" | "realpath" | "seq"
        | "stat" | "tr" | "type" | "uname" | "uptime" | "which" | "whoami" => MayFail,
        "tree" if !has_letter('o') && !has_long => MayFail,
        // Anything else sets the clock.
        "date"
            if given
                .iter()
                .all(|word| unquoted(word).starts_with('+') || *word == "-u") =>
        {
            passes()
        }
        "printf" if starts("-v") => Matters,
        "printf" => sure(given.first().is_some_and(|format| {
            let rest = format.replace("%%", "").replace("%s", "");
            !rest.contains('%') && !unquoted(format).starts_with('-')
        })),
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
        "rg" if starts("--pre") || starts("--hostname") => Matters,
        "grep" | "egrep" | "fgrep" | "rg" => MayFail,
        "sed" => match files_shown(given) {
            Some(files) => sure(files.iter().all(|word| is_a_file(folder, word))),
            None => Matters,
        },
        "awk" => {
            // `>=` compares, and `||` is an or. Alone the two lead out of it.
            let does_more = |word: &&str| {
                let word = word.replace(">=", "").replace("||", "");
                [">", "|", "system", "getline", "@"]
                    .iter()
                    .any(|sign| word.contains(sign))
            };
            let mut options = given.iter().filter(|word| is_short(word) || is_long(word));
            match given.iter().any(does_more) || !options.all(|word| word.starts_with("-F")) {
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
            let mut tests = given.iter().filter(|word| is_a_test(word));
            sure(
                places.all(|word| is_there(folder, word))
                    && tests.all(|one| FIND_TESTS.contains(one)),
            )
        }
        "git" => match given {
            ["--no-pager" | "-P", sub, given @ ..] | [sub, given @ ..] => {
                effect_of_git(sub, given, folder)
            }
            [] => MayFail,
        },
        // A script of the project may take the word for something else.
        _ if name.contains('/') => Matters,
        // Whoever asks does not know whether it is there.
        _ => match given {
            ["--version"] => MayFail,
            ["-v"] if matches!(name, "node" | "npm" | "pnpm" | "yarn" | "bun" | "ruby") => MayFail,
            ["-V"] if matches!(name, "python" | "python3" | "cargo" | "rustc") => MayFail,
            ["version"] if name == "go" => MayFail,
            _ => Matters,
        },
    }
}

/// [`effect_of`] for the parts of git that only show what is there.
fn effect_of_git(sub: &str, given: &[&str], folder: Option<&Path>) -> Effect {
    let passes = || Effect::Passes(Vec::new());
    let writes = |word: &&str| word.starts_with("--output") || word.starts_with("--ext-diff");
    if given.iter().any(writes) {
        return Effect::Matters;
    }
    let is_known = |word: &str| {
        let option = word.split('=').next().unwrap_or(word);
        GIT_SHOWS.contains(&option) || is_number(option.trim_start_matches('-'))
    };
    let is_sure = given.iter().all(|word| match word.starts_with('-') {
        true => is_known(word),
        false => *word == "HEAD" || is_number(word) || is_there(folder, word),
    });
    let is_sure = match sub {
        "status" | "ls-files" => is_sure,
        "diff" if !given.contains(&"HEAD") => is_sure,
        // Before the first commit they have nothing to show.
        "diff" | "log" | "show" | "shortlog" | "rev-parse" => is_sure && has_a_commit(folder),
        // With a name these make something.
        "branch" => match given {
            [] | ["--show-current" | "-a" | "-r" | "-v" | "-vv"] | ["--list", ..] => true,
            _ => return Effect::Matters,
        },
        "remote" | "stash" | "tag" => match (sub, given) {
            ("remote", [] | ["-v"]) | ("stash", ["list"]) => true,
            ("tag", [] | ["-l" | "--list", ..]) => true,
            _ => return Effect::Matters,
        },
        "config" if matches!(given.first(), Some(&("--get" | "--list" | "-l"))) => false,
        "blame" | "describe" | "grep" | "merge-base" => false,
        _ => return Effect::Matters,
    };
    match is_sure {
        true => passes(),
        false => Effect::MayFail,
    }
}

/// Whether the checkout of `folder` has a commit, as its log of them tells.
fn has_a_commit(folder: Option<&Path>) -> bool {
    let log =
        |top: &Path| std::fs::metadata(top.join(".git/logs/HEAD")).is_ok_and(|log| log.len() > 0);
    let top = folder.and_then(checkout_of);
    top.is_some_and(|top| log(top) || main_checkout(top).is_some_and(|main| log(&main)))
}

/// Whether a test of a file (`-f package.json`, `! -d dist`) holds now. False also when this
/// cannot tell.
fn is_true(given: &[&str], folder: Option<&Path>) -> bool {
    let given = match given.split_last() {
        Some((&("]" | "]]"), rest)) => rest,
        _ => given,
    };
    let (wanted, given) = match given {
        ["!", rest @ ..] => (false, rest),
        _ => (true, given),
    };
    let [test, word] = given else { return false };
    let Some((folder, name)) = folder.zip(literal(word)) else {
        return false;
    };
    let place = folder.join(name);
    let is_so = match *test {
        "-e" => place.exists(),
        "-f" => place.is_file(),
        "-d" => place.is_dir(),
        "-s" => std::fs::metadata(&place).is_ok_and(|file| file.len() > 0),
        _ => return false,
    };
    is_so == wanted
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
    // `${X}`, `${?}`, `${PIPESTATUS[0]}`, `${X:-none}`.
    let is_plain = |inner: &str| {
        let (inner, other) = inner.split_once(":-").unwrap_or((inner, ""));
        let (name, place) = match inner.strip_suffix(']').and_then(|it| it.split_once('[')) {
            Some((name, place)) => (name, place),
            None => (inner, ""),
        };
        (is_a_name(name) || matches!(name, "?" | "#" | "!" | "@" | "*"))
            && (is_number(place) || matches!(place, "" | "@" | "*"))
            && other
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "_./-, ".contains(c))
    };
    word.split('$')
        .skip(1)
        .all(|rest| match rest.strip_prefix('{') {
            Some(inner) => inner
                .split_once('}')
                .is_some_and(|(inner, _)| is_plain(inner)),
            None => !rest.starts_with(['(', '[']),
        })
}

/// Whether a word holds a pattern without quotes, or is something behind a `=`.
fn is_a_bare_sign(word: &str) -> bool {
    let mut quote = None;
    let mut chars = word.chars();
    if word.starts_with('=') && word.len() > 1 {
        return true;
    }
    while let Some(c) = chars.next() {
        match (quote, c) {
            (None, '\'' | '"') => quote = Some(c),
            (Some(open), _) if open == c => quote = None,
            (None | Some('"'), '\\') => drop(chars.next()),
            // `$?` is no pattern, and neither is what stands in `${…}`.
            (None, '$') => {
                let rest = chars.as_str();
                let skip = match rest.strip_prefix('{') {
                    Some(inner) => inner.find('}').map_or(0, |at| at + 2),
                    None => usize::from(rest.starts_with(['?', '*'])),
                };
                chars = rest[skip..].chars();
            }
            (None, '*' | '?' | '[') => return true,
            _ => {}
        }
    }
    false
}

fn unquoted(word: &str) -> &str {
    word.trim_matches(['\'', '"'])
}

fn is_number(word: &str) -> bool {
    let digits = word.trim_start_matches('+');
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

/// Whether a word names something that is there, as the shell would look for it in `folder`.
fn is_there(folder: Option<&Path>, word: &str) -> bool {
    let place = folder.zip(literal(word));
    place.is_some_and(|(folder, name)| folder.join(name).exists())
}

/// [`is_there`], and it is a file. A `-` is the pipe.
fn is_a_file(folder: Option<&Path>, word: &str) -> bool {
    let place = folder.zip(literal(word));
    word == "-" || place.is_some_and(|(folder, name)| folder.join(name).is_file())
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

/// The files that a `sed` shows, when it only shows. `None`: it may do more. GNU takes an option
/// also behind the script (`sed 's/a/b/' -i file`).
fn files_shown<'a>(given: &[&'a str]) -> Option<Vec<&'a str>> {
    let mut words = given.iter().copied();
    let mut has_a_script = false;
    let mut files = Vec::new();
    while let Some(word) = words.next() {
        match word {
            "-n" | "-E" | "-r" | "-u" | "-nE" | "-En" | "-nr" | "-rn" => {}
            "-e" => {
                has_a_script = words.next().is_some_and(only_shows);
                has_a_script.then_some(())?;
            }
            _ if word.starts_with('-') => return None,
            _ if !has_a_script => {
                has_a_script = only_shows(word);
                has_a_script.then_some(())?;
            }
            file => files.push(file),
        }
    }
    has_a_script.then_some(files)
}

/// Whether a script of `sed` hands lines on, or leaves some out, or changes words in them, and
/// does nothing else: others write files, and one runs commands.
fn only_shows(script: &str) -> bool {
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
            '0'..='9' | ',' | '$' | ';' | ' ' | '!' | '+' | '~' | 'p' | 'd' => true,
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
        let read = Reader::read(command).unwrap_or_else(|| panic!("{command}"));
        assert_eq!(read.pipelines.len(), 1, "{command}");
        read.pipelines[0].commands[0].effect(command, Some(folder))
    }

    /// A repository with a commit, a folder and a file.
    fn checkout() -> tempfile::TempDir {
        let place = tempfile::tempdir().unwrap();
        let top = place.path();
        std::fs::create_dir(top.join("web")).unwrap();
        std::fs::write(top.join("a.txt"), "a\n").unwrap();
        crate::checkouts::pretend_one(top);
        std::fs::create_dir_all(top.join(".git/logs")).unwrap();
        std::fs::write(top.join(".git/logs/HEAD"), "0 1 start\n").unwrap();
        place
    }

    #[test]
    fn a_command_is_known_to_pass_to_look_or_it_matters() {
        let place = checkout();
        let folder = place.path();
        for command in [
            "echo $HOME ${X} $? 'cost: $5'",
            "echo \"exit: ${PIPESTATUS[0]} ${?} ${X:-none}\"",
            "echo '=== tests? [all] ==='",
            "echo \"done? *\" a=b",
            "ls -la web a.txt",
            "ls",
            "cat a.txt",
            "cat -n a.txt",
            "wc -l < a.txt",
            "head -n 20 a.txt",
            "head -20 a.txt",
            "tail -5 a.txt",
            "tail -n +3 a.txt",
            "wc -l a.txt 2>/dev/null",
            "sort -u a.txt",
            "sort -k2,2n a.txt 2>&1",
            "uniq -c a.txt",
            "sed -n '1,20p' a.txt",
            "sed -n -e '1,5p' a.txt",
            "sed -n '/a/,/b/p;$p' a.txt",
            "sed -n '/x/,+20p' a.txt",
            "sed 's/a\\/b/c/g; s|x|y|' a.txt",
            "sed -E 's/\\x1b\\[[0-9;]*m//g'",
            "git status --short",
            "git log --oneline -5",
            "git log --oneline -n 5",
            "git --no-pager diff --stat",
            "git diff HEAD --stat -- a.txt",
            "git rev-parse --abbrev-ref HEAD",
            "git branch --show-current",
            "git branch --list 'x*'",
            "git remote -v",
            "git stash list",
            "find . -name '*.ts' -not -path './web/*'",
            "find web a.txt -type f",
            "printf '%s 100%%\\n' done",
            "printf done",
            "date +%s",
            "date '+%H:%M'",
            "date",
            "pwd",
            "env",
            "set -euo pipefail",
            "set -x",
            "cd web",
            "cd ./web/..",
            "LC_ALL=C sort a.txt",
            "[ -f a.txt ]",
            "test -d web",
            "[ ! -d dist ]",
            "[[ -s a.txt ]]",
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
            "cat web",
            "cat ~/a.txt",
            "cat -Z a.txt",
            "cat --bad a.txt",
            "wc -l < nothing",
            "head -n 20 nothing",
            "sed -n 1p nothing",
            "sed -n 1p web",
            "sed -n '1p' $FILE",
            "which node",
            "type node",
            "command -v node",
            "node --version",
            "node -v",
            "python3 -V",
            "go version",
            "no-such-tool --version",
            "nproc",
            "test -f nothing",
            "[ -f web ]",
            "[ ! -f a.txt ]",
            "[ \"$X\" = \"\" ]",
            "[[ -n $X ]]",
            "[[ $X == y* ]]",
            "grep -q a a.txt",
            "grep a *.txt",
            "rg a",
            "diff a.txt a.txt",
            "git diff --quiet",
            "git diff --exit-code",
            "git diff main",
            "git diff HEAD~1 --stat",
            "git log --bad-option",
            "git rev-parse --verify HEAD",
            "git describe",
            "git grep x",
            "git config --get user.name",
            "find nothing -name x",
            "find . -name *.ts",
            "find . -newer none",
            "printf '%d\\n' $X",
            "printf '--- tests ---\\n'",
            "awk '{ print $1 }' a.txt",
            "awk -F: '{ print $1 }' a.txt",
            "awk 'NR>=10 && NR<=40 || NR==1' a.txt",
            "cut -c1-20 a.txt",
            "tree -L 2",
            "jq .name a.txt",
            "false",
        ] {
            assert_eq!(effect(command, folder), Effect::MayFail, "{command}");
        }
        for command in [
            "cat a.txt > b.txt",
            "ls web 2> b.txt",
            "ls web &> b.txt",
            "cat <(touch b.txt)",
            "echo $(touch b.txt)",
            "echo `touch b.txt`",
            "echo ${X:=1}",
            "echo ${X:?}",
            "echo ${X:-$(touch b.txt)}",
            "echo $((X=1))",
            // In a zsh these end the line.
            "echo ===",
            "echo did it work?",
            "echo [done]",
            "[ \"$X\" == \"\" ]",
            "sort -o a.txt a.txt",
            "sort -uo a.txt a.txt",
            "sort --output=a.txt a.txt",
            "sort --out=a.txt a.txt",
            "sort -c a.txt",
            "uniq a.txt b.txt",
            "uniq - b.txt",
            "tail -f a.txt",
            "tail --follow a.txt",
            "tree -o b.txt",
            "sleep 4",
            "sed -i s/a/b/ a.txt",
            "sed -ni p a.txt",
            "sed 's/a/b/' -i a.txt",
            "sed 's/a/b/' a.txt -i",
            "sed 's/a/b/' a.txt -i.bak",
            "sed 's/a/b/' --in-place a.txt",
            "sed 's/a/b/w b.txt' a.txt",
            "sed 's/a/touch b.txt/e' a.txt",
            "sed 'w b.txt' a.txt",
            "sed 'e touch b.txt' a.txt",
            "sed -f script a.txt",
            "sed -n",
            "awk -i inplace '{ print }' a.txt",
            "awk '{ print > \"b.txt\" }' a.txt",
            "awk '{ print | \"sh\" }' a.txt",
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
            "git tag v1",
            "git remote add x y",
            "git stash",
            "git config user.name x",
            "git -C web status",
            "env X=1 ./gen.sh",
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
        // Without a commit there is no log to show.
        std::fs::write(folder.join(".git/logs/HEAD"), "").unwrap();
        assert_eq!(effect("git log", folder), Effect::MayFail);
        assert_eq!(effect("git status", folder), Effect::Passes(Vec::new()));
    }

    /// Where the shell cannot open the file for its output, a command does not run.
    #[test]
    fn a_check_writes_only_where_the_shell_can() {
        let place = checkout();
        let can_write = |command: &str| {
            let read = Reader::read(command).unwrap();
            read.pipelines[0].commands[0].can_write(command, Some(place.path()))
        };
        for command in [
            "npm test",
            "npm test > test.log 2>&1",
            "npm test &> web/test.log",
            "npm test > /tmp/test.log",
            "npm test 2>/dev/null",
        ] {
            assert!(can_write(command), "{command}");
        }
        for command in [
            "npm test > logs/test.log",
            "npm test > ~/test.log",
            "npm test > /var/log/test.log",
            "npm test > web",
            "npm test > $LOG",
            "npm test 2> logs/errors.log",
        ] {
            assert!(!can_write(command), "{command}");
        }
    }
}
