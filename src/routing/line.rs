//! Reading a shell line for the checks in it.
//!
//! Nothing is run or expanded here. The reader finds the commands of a line, and [`checks`]
//! says which of them can be handed over so that the line does what it did: the same output,
//! the same exit status, the same commands around them. Whatever it does not follow to the
//! end (an unclosed quote, a loop, a function, something put in the background), it says
//! nothing about, and the line stays as typed.

use std::ops::Range;
use std::path::{Path, PathBuf};

use super::purpose;

/// A longer line is not read.
const MAX_LINE: usize = 64 * 1024;

/// How many checks in a row are taken together at most.
const MOST_IN_A_ROW: usize = 12;

/// A check of a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// Where it stands in the line.
    pub span: Range<usize>,
    /// The command to hand over.
    pub command: String,
    /// The folder it runs in, when the line says so in plain words.
    pub folder: Option<PathBuf>,
    /// Nothing else on the line takes time or changes anything, so the line's time is the check's.
    pub alone: bool,
    /// What on the line keeps it here.
    pub here: Option<Here>,
    /// How whoever typed the line hears of it when it does not run after all.
    pub told: Told,
    /// What reads its output would count or sort a word more, so nothing is said beside it.
    pub quiet: bool,
}

/// What a line says that keeps a check of it on this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Here {
    /// It makes files that something else on the line may want, or it comes after one that does.
    FilesWanted,
    /// Before it comes something that only this machine, or this shell, knows about.
    CountsOnIt,
}

/// How whoever typed a line learns that a check on it did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// From the check itself: nothing on the line is in the way of its words.
    There,
    /// From a step of its own before it, because a filter would drop its words.
    Before,
    /// Not at all: the line would take it for a check that failed.
    Never,
}

/// What the service says about a command typed in a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    No,
    Yes,
    /// It takes it, but something in it belongs on this machine: several commands go in pieces.
    InPieces,
}

/// The checks of `line`, in order, that can be handed over so that the line does what it did.
/// `takes` says what the service takes. `None`: this reader does not follow the line.
pub fn checks(
    line: &str,
    cwd: &Path,
    takes: &dyn Fn(&str, Option<&Path>) -> Takes,
) -> Option<Vec<Check>> {
    if line.len() > MAX_LINE {
        return None;
    }
    let read = Reader::read(line).filter(|read| !read.pipelines.is_empty())?;
    let found = read.checks(line, cwd, takes, true)?;
    let files_wanted = |check: &Check| check.here == Some(Here::FilesWanted);
    // Then what stands in a row with the build goes without it.
    if found.iter().any(files_wanted) {
        return read.checks(line, cwd, takes, false);
    }
    Some(found)
}

impl Reader {
    /// [`checks`], with those that follow one another at once taken together or not.
    fn checks(
        &self,
        line: &str,
        cwd: &Path,
        takes: &dyn Fn(&str, Option<&Path>) -> Takes,
        together: bool,
    ) -> Option<Vec<Check>> {
        let mut folders = Folders::new(cwd);
        let mut own_state = false;
        // Each piece, with its folder, and whether it counts on something before it.
        let mut found: Vec<(Piece, Option<PathBuf>, bool)> = Vec::new();
        let mut others = 0;
        let mut at = 0;
        while let Some(pipeline) = self.pipelines.get(at) {
            folders.enter(pipeline, &self.parents);
            let folder = folders.now();
            if let Some(piece) = self.piece(line, at, folder.as_deref(), takes, together) {
                at = piece.last + 1;
                found.push((piece, folder, own_state));
                continue;
            }
            own_state |= changes_the_shell(pipeline.commands.first()?, line);
            folders.follow(pipeline, line);
            let harmless = |command: &Command| is_harmless(command, line);
            others += usize::from(!pipeline.commands.iter().all(harmless));
            at += 1;
        }
        let alone = others == 0 && found.len() == 1;
        // What a build writes stays where it ran. One whose files are wanted here is for this
        // machine, and so is everything after it.
        let in_a_piece = |at: usize| {
            found
                .iter()
                .any(|(piece, ..)| (piece.first..=piece.last).contains(&at))
        };
        let build = found
            .iter()
            .position(|(piece, folder, _)| purpose::makes_files(&piece.command, folder.as_deref()))
            .filter(|build| self.wants_files(line, &found[*build].0, &in_a_piece));
        Some(
            found
                .iter()
                .enumerate()
                .map(|(index, (piece, folder, own_state))| Check {
                    span: piece.span.clone(),
                    command: piece.command.clone(),
                    folder: folder.clone(),
                    alone,
                    here: if build.is_some_and(|build| index >= build) {
                        Some(Here::FilesWanted)
                    } else {
                        own_state.then_some(Here::CountsOnIt)
                    },
                    told: self.told(line, piece),
                    quiet: self.is_quiet_after(line, piece),
                })
                .collect(),
        )
    }
}

/// A part of the line that is handed over as one command: a check, or several that follow one
/// another at once.
#[derive(Debug)]
struct Piece {
    /// Its first and its last pipeline.
    first: usize,
    last: usize,
    span: Range<usize>,
    command: String,
    /// Nothing of a pipe is left behind it: the words beside its output go straight out.
    whole: bool,
}

impl Reader {
    /// The longest piece that starts with the pipeline at `first`.
    fn piece(
        &self,
        line: &str,
        first: usize,
        folder: Option<&Path>,
        takes: &dyn Fn(&str, Option<&Path>) -> Takes,
        together: bool,
    ) -> Option<Piece> {
        // Checks in a row run in one place, where each finds the files of the one before.
        let mut last = first;
        // A `!` or a `time` in front is about the first of them alone, and so is an `||`:
        // of `x || a && b` the last one runs after an `x` that passed too.
        let about_the_first = self.pipelines[first].led || self.pipelines[first].instead;
        while together
            && !about_the_first
            && last - first < MOST_IN_A_ROW
            && self.pipelines[last].is_plain()
            && self.next_follows_at_once(line, last)
        {
            last += 1;
        }
        // The last thing on the line may take its `tail` along: the status is the check's own.
        let ends_the_line =
            |at: usize| at + 1 == self.pipelines.len() && !self.pipelines[at].asked && !self.turned;
        for last in (first..=last).rev() {
            let run = &self.pipelines[first..=last];
            let end = &self.pipelines[last];
            let moves = |pipeline: &Pipeline| pipeline.moves(line);
            let whole = if end.is_plain() {
                first < last
            } else {
                ends_the_line(last)
            };
            if !whole || run.iter().any(moves) {
                continue;
            }
            let texts: Vec<String> = run.iter().map(|pipeline| pipeline.text(line)).collect();
            let command = texts.join(" && ");
            if takes(&command, folder) == Takes::Yes {
                return Some(Piece {
                    first,
                    last,
                    span: run[0].start..end.end,
                    command,
                    whole: true,
                });
            }
        }
        let pipeline = &self.pipelines[first];
        let command = pipeline.commands.first()?;
        let text = command.text(line);
        let taken = command.words_come_first()
            && takes(&text, folder) != Takes::No
            && !pipeline.moves(line)
            && pipeline.output_can_be_one(line);
        taken.then(|| Piece {
            first,
            last: first,
            span: command.words_span(),
            command: text,
            whole: false,
        })
    }

    /// Whether the pipeline after the one at `at` runs when that one passed, with nothing else
    /// between them: no `!`, no group that opens or closes, no comment.
    fn next_follows_at_once(&self, line: &str, at: usize) -> bool {
        let (this, Some(next)) = (&self.pipelines[at], self.pipelines.get(at + 1)) else {
            return false;
        };
        this.then == Then::And
            && this.group == next.group
            && line[this.end..next.start].replace("\\\n", "").trim() == "&&"
    }

    /// How a line with `piece` on it is honest about a check that did not run. It ends with a
    /// status of its own then, and says so on its error stream.
    fn told(&self, line: &str, piece: &Piece) -> Told {
        if self.turned || self.pipelines[piece.last].asked {
            return Told::Never;
        }
        let mut at = piece.last;
        while self.pipelines[at].then == Then::And && at + 1 < self.pipelines.len() {
            at += 1;
        }
        // Nothing goes on without what was left out because it "failed", in another folder
        // for example (`check && cd web; …`).
        let matters = |one: &Pipeline| {
            let harmless = |command: &Command| is_harmless(command, line);
            one.moves(line) || !one.commands.iter().all(harmless)
        };
        let left_out = &self.pipelines[piece.last + 1..=at];
        if left_out.iter().any(matters) && self.pipelines[at + 1..].iter().any(matters) {
            return Told::Never;
        }
        // What runs because it "failed" may only talk.
        if self.pipelines[at].then == Then::Or {
            let this = &self.pipelines[at];
            let only_talks = |next: &Pipeline| {
                let [command] = next.commands.as_slice() else {
                    return false;
                };
                let talks = matches!(
                    command.name(line),
                    "echo" | "printf" | "true" | ":" | "exit" | "date" | "pwd"
                );
                talks
                    && !runs_another(command, line)
                    && !command.writes_a_file(line)
                    && next.group == this.group
            };
            if this.or_opens || !self.pipelines.get(at + 1).is_some_and(only_talks) {
                return Told::Never;
            }
        }
        let passes = |pipeline: &Pipeline| pipeline.filters(line, &lets_words_through);
        let mut groups = self.pipelines.iter().filter(|one| one.reads_group);
        if !groups.all(passes) {
            return Told::Never;
        }
        if piece.whole || self.words_come_out(line, piece) {
            return Told::There;
        }
        // `a && b | filter` stands for a pipeline of its own wherever one may stand, but not
        // where only its first command would be meant.
        if self.pipelines[piece.first].led || self.pipelines[piece.first].instead {
            Told::Never
        } else {
            Told::Before
        }
    }

    /// Whether the words a piece says beside its output reach whoever typed the line. With
    /// its errors thrown away it says them where its output goes.
    fn words_come_out(&self, line: &str, piece: &Piece) -> bool {
        let pipeline = &self.pipelines[piece.first];
        match pipeline.commands[0].output(line) {
            Some((Goes::Nowhere, Goes::Nowhere)) | None => false,
            Some((Goes::Out, Goes::Out | Goes::Nowhere)) => {
                pipeline.filters(line, &lets_words_through)
            }
            Some(_) => true,
        }
    }

    /// Whether something reads the output of `piece`, with its errors, that is not made for a
    /// person: a word more would be counted, or land in the middle.
    fn is_quiet_after(&self, line: &str, piece: &Piece) -> bool {
        let shows = |pipeline: &Pipeline| pipeline.filters(line, &only_shows);
        let first = &self.pipelines[piece.first];
        let merged = || matches!(first.commands[0].output(line), Some((Goes::Out, Goes::Out)));
        self.pipelines
            .iter()
            .any(|one| one.reads_group && !shows(one))
            || (!piece.whole && !shows(first) && merged())
    }

    /// Whether something on the line may want the files that `build` makes. `in_a_piece` says
    /// which pipelines are checks: those go where the build goes.
    fn wants_files(&self, line: &str, build: &Piece, in_a_piece: &dyn Fn(usize) -> bool) -> bool {
        let others = self
            .pipelines
            .iter()
            .enumerate()
            .filter(|(at, _)| !in_a_piece(*at));
        let written = self.files_written(line);
        others.into_iter().any(|(at, pipeline)| {
            let command = &pipeline.commands[0];
            let words = command.plain_words(line);
            if purpose::installs(&words) {
                return false;
            }
            let is_git = command.name(line) == "git";
            if at < build.first {
                // It clears the way for the files (`rm -rf dist`), or makes some itself.
                let harmless = |command: &Command| is_harmless(command, line);
                return !is_git && !pipeline.commands.iter().all(harmless);
            }
            // A build that is turned away for changing the repository's files ends the line
            // before the next command.
            let after_it_passed = (build.last..at).all(|at| self.pipelines[at].then == Then::And);
            !(is_git && after_it_passed) && pipeline.may_read_files(line, &written)
        })
    }

    /// The files the line itself writes, by a redirection or `tee`.
    fn files_written<'a>(&self, line: &'a str) -> Vec<&'a str> {
        let commands = || self.pipelines.iter().flat_map(|one| &one.commands);
        let redirected = commands()
            .flat_map(|command| &command.redirects)
            .filter_map(|(_, redirect)| match redirect {
                Redirect::Out { target, .. } | Redirect::Both { target } => {
                    Some(&line[target.clone()])
                }
                _ => None,
            });
        let teed = commands()
            .filter(|command| command.name(line) == "tee")
            .flat_map(|command| command.words_of(line).into_iter().skip(1));
        redirected.chain(teed).collect()
    }
}

/// The programs a line runs, without their folders and without what only stands around a
/// command (`cd`, `echo`, `tail`). `None`: this reader does not follow the line.
pub fn programs(line: &str) -> Option<Vec<&str>> {
    if line.len() > MAX_LINE {
        return None;
    }
    let read = Reader::read(line)?;
    let mut names: Vec<&str> = read
        .pipelines
        .iter()
        .flat_map(|pipeline| &pipeline.commands)
        .filter(|command| !is_harmless(command, line))
        .map(|command| {
            let name = command.name(line);
            name.rsplit('/').next().unwrap_or(name)
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    Some(names)
}

/// Where a variable is set in `text`: in front of a command, or with `export`. Nothing, when
/// this reader does not follow the text.
pub fn variables(text: &str) -> Vec<Range<usize>> {
    let read = (text.len() <= MAX_LINE)
        .then(|| Reader::read(text))
        .flatten();
    let sets = |word: &&Range<usize>| {
        let word = &text[(*word).clone()];
        is_assignment(word) || matches!(word, "env" | "export")
    };
    read.iter()
        .flat_map(|read| &read.pipelines)
        .flat_map(|pipeline| &pipeline.commands)
        .flat_map(|command| command.words.iter().take_while(sets))
        .filter(|word| is_assignment(&text[(*word).clone()]))
        .cloned()
        .collect()
}

/// The commands of `text`, each as its words. Text this reader does not follow is cut at its
/// blanks and taken for one command.
pub fn commands(text: &str) -> Vec<Vec<&str>> {
    match Reader::read(text) {
        Some(read) => read
            .pipelines
            .iter()
            .flat_map(|pipeline| &pipeline.commands)
            .map(|command| command.words_of(text))
            .filter(|words| !words.is_empty())
            .collect(),
        None => vec![text.split_whitespace().collect()],
    }
}

/// `line` with each check replaced by what `hand_over` makes of it.
pub fn replaced(line: &str, checks: &[Check], hand_over: &dyn Fn(&Check) -> String) -> String {
    let mut out = String::with_capacity(line.len() + 96 * checks.len());
    let mut at = 0;
    for check in checks {
        out.push_str(&line[at..check.span.start]);
        out.push_str(&hand_over(check));
        at = check.span.end;
    }
    out.push_str(&line[at..]);
    out
}

/// Commands that neither take time nor touch anything: what stands around a check without
/// having a part in it.
fn is_harmless(command: &Command, line: &str) -> bool {
    let name = command.name(line);
    let known = only_says(name) || matches!(name, "test" | "[" | "[[") || is_filter(name);
    known && !runs_another(command, line)
}

/// Commands that say something, end the line or go somewhere, and look at no file.
fn only_says(name: &str) -> bool {
    matches!(
        name,
        "" | "cd"
            | "echo"
            | "printf"
            | "true"
            | "false"
            | ":"
            | "exit"
            | "return"
            | "date"
            | "pwd"
            | "set"
            | "export"
    )
}

/// Whether one of its words is what another command says.
fn runs_another(command: &Command, line: &str) -> bool {
    command
        .words
        .iter()
        .any(|word| line[word.clone()].contains("$(") || line[word.clone()].contains('`'))
}

/// Commands that read text and write text: they make of a check's output what they made of it
/// before, also when its errors come with it.
fn is_filter(name: &str) -> bool {
    const FILTERS: &[&str] = &[
        "tail", "head", "grep", "egrep", "fgrep", "rg", "cat", "tee", "less", "more", "sed", "awk",
        "sort", "uniq", "cut", "tr", "wc", "fold", "nl", "column",
    ];
    FILTERS.contains(&name)
}

/// Whether a filter hands a line of text on, whatever it says, when it is the only one or the
/// last one.
fn lets_words_through(command: &Command, line: &str) -> bool {
    let words = command.words_of(line);
    let keeps_lines = only_shows(command, line)
        || matches!(
            command.name(line),
            "sort" | "uniq" | "nl" | "column" | "fold"
        );
    // `tail -n +5` leaves out the first lines, `tail -c 20` most of a line.
    let cuts = |word: &&str| word.contains('+') || word.starts_with("-c") || *word == "--bytes";
    keeps_lines && !words.iter().skip(1).any(cuts)
}

/// Whether a filter is there to show the output to somebody.
fn only_shows(command: &Command, line: &str) -> bool {
    matches!(
        command.name(line),
        "tail" | "head" | "cat" | "tee" | "less" | "more"
    )
}

/// Whether a command does something that a check after it may count on and that only this
/// shell, or this machine, knows: a variable it exports, a script it reads, a service it
/// starts, code it generates.
fn changes_the_shell(command: &Command, line: &str) -> bool {
    match command.name(line) {
        _ if purpose::generates(&command.plain_words(line)) => true,
        "source" | "." | "eval" | "exec" | "unset" | "declare" | "typeset" | "readonly"
        | "alias" | "unalias" | "shopt" | "ulimit" | "umask" => true,
        "docker" | "docker-compose" | "podman" | "systemctl" | "service" | "brew" | "supabase"
        | "pg_ctl" => true,
        // Where programs are found is seen by the check itself.
        "export" => command
            .words
            .iter()
            .skip(1)
            .any(|word| !line[word.clone()].starts_with("PATH=")),
        // `set -a` exports what is set after it; the other options are the shell's own business.
        "set" => command.words.iter().skip(1).any(|word| {
            let word = &line[word.clone()];
            word == "allexport"
                || word.starts_with('-') && !word.starts_with("--") && word.contains('a')
        }),
        _ => false,
    }
}

/// The folder a line is in as it goes along.
struct Folders {
    /// One for each open subshell, the innermost last, with the group it belongs to.
    stack: Vec<(usize, Option<PathBuf>)>,
}

impl Folders {
    fn new(cwd: &Path) -> Self {
        Self {
            stack: vec![(0, Some(cwd.to_path_buf()))],
        }
    }

    /// Go to the subshell of `pipeline` (0 is the line itself). It starts in the folder of the
    /// one around it, and leaving it forgets its own.
    fn enter(&mut self, pipeline: &Pipeline, parents: &[usize]) {
        // From the line itself down to the group.
        let mut path = vec![pipeline.group];
        let mut inner = pipeline.group;
        while inner != 0 {
            inner = parents[inner];
            path.push(inner);
        }
        path.reverse();
        let same = self
            .stack
            .iter()
            .zip(&path)
            .take_while(|((open, _), wanted)| open == *wanted)
            .count();
        self.stack.truncate(same);
        for group in &path[same..] {
            let here = self.now();
            self.stack.push((*group, here));
        }
        // A `{ …; }` in front of a pipe has a shell of its own: where it went is undone, and
        // where the line was before is not known any more.
        if let Some((_, folder)) = self.stack.last_mut().filter(|_| pipeline.reads_block) {
            *folder = None;
        }
    }

    fn now(&self) -> Option<PathBuf> {
        self.stack.last().and_then(|(_, folder)| folder.clone())
    }

    /// Follow the `cd` of a pipeline.
    fn follow(&mut self, pipeline: &Pipeline, line: &str) {
        let Some((_, folder)) = self.stack.last_mut() else {
            return;
        };
        if !pipeline.moves(line) {
            return;
        }
        *folder = match folder.as_deref() {
            Some(from) if pipeline.then != Then::Or => pipeline.folder_entered(line, from),
            _ => None,
        };
    }
}

/// What joins a pipeline to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Then {
    And,
    Or,
    /// `;`, a newline, or the end of a group.
    Next,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Redirect {
    /// `n>file`, `n>>file`.
    Out { fd: u8, target: Range<usize> },
    /// `&>file`, `>&file`.
    Both { target: Range<usize> },
    /// `n>&m`.
    Copy { fd: u8, from: u8 },
    /// `<file`; whether that file is `/dev/null`.
    In { nothing: bool },
    /// Anything else (`<<`, `<<<`, `<>`, a closed descriptor).
    Other,
}

#[derive(Debug, Clone, Default)]
struct Command {
    words: Vec<Range<usize>>,
    redirects: Vec<(Range<usize>, Redirect)>,
}

#[derive(Debug, Clone)]
struct Pipeline {
    commands: Vec<Command>,
    /// Whether the errors of the first command go into its pipe (`|&`).
    errors_too: bool,
    /// It reads what a whole group wrote: its first command is empty and stands for the group.
    reads_group: bool,
    /// That group is a `{ …; }` or an `if`, and not a subshell.
    reads_block: bool,
    /// A `!` or a `time` stands in front of it.
    led: bool,
    /// It runs only when what stands before it failed (`||`), a command or a whole group.
    instead: bool,
    /// It stands in the condition of an `if`.
    asked: bool,
    /// What runs when it fails is a group, or an `if`.
    or_opens: bool,
    start: usize,
    end: usize,
    then: Then,
    /// The subshell it stands in: they are numbered as they open, 0 is the line itself.
    group: usize,
}

impl Command {
    fn is_empty(&self) -> bool {
        self.words.is_empty() && self.redirects.is_empty()
    }

    fn start(&self) -> Option<usize> {
        let words = self.words.first().map(|word| word.start);
        let redirects = self.redirects.first().map(|(span, _)| span.start);
        words.into_iter().chain(redirects).min()
    }

    fn end(&self) -> Option<usize> {
        let words = self.words.last().map(|word| word.end);
        let redirects = self.redirects.last().map(|(span, _)| span.end);
        words.into_iter().chain(redirects).max()
    }

    fn words_span(&self) -> Range<usize> {
        match (self.words.first(), self.words.last()) {
            (Some(first), Some(last)) => first.start..last.end,
            _ => 0..0,
        }
    }

    /// Its redirections stand behind its words, so the words can be replaced in one piece, by
    /// anything a redirection may follow.
    fn words_come_first(&self) -> bool {
        let end = self.words_span().end;
        !self.words.is_empty() && self.redirects.iter().all(|(span, _)| span.start >= end)
    }

    /// Whether it writes a file: `tee`, or a redirection of its output.
    fn writes_a_file(&self, line: &str) -> bool {
        self.name(line) == "tee"
            || self.redirects.iter().any(|(_, redirect)| match redirect {
                Redirect::Out { fd: 1, target } | Redirect::Both { target } => {
                    &line[target.clone()] != "/dev/null"
                }
                _ => false,
            })
    }

    fn words_of<'a>(&self, line: &'a str) -> Vec<&'a str> {
        self.words.iter().map(|word| &line[word.clone()]).collect()
    }

    /// Its words from the program on.
    fn plain_words<'a>(&self, line: &'a str) -> Vec<&'a str> {
        let mut words = self.words_of(line);
        words.drain(..words.iter().take_while(|word| is_assignment(word)).count());
        words
    }

    /// The command's words with one blank between them.
    fn text(&self, line: &str) -> String {
        self.words_of(line).join(" ")
    }

    /// The program: the first word after any `NAME=value`.
    fn name<'a>(&self, line: &'a str) -> &'a str {
        self.words
            .iter()
            .map(|word| &line[word.clone()])
            .find(|word| !is_assignment(word))
            .unwrap_or("")
    }

    /// Where its output and its errors go at the end of its redirections.
    fn output(&self, line: &str) -> Option<(Goes, Goes)> {
        let (mut out, mut err) = (Goes::Out, Goes::Err);
        for (_, redirect) in &self.redirects {
            let file = |target: &Range<usize>| match &line[target.clone()] {
                "/dev/null" => Goes::Nowhere,
                name => Goes::File(name.to_string()),
            };
            match redirect {
                Redirect::Out { fd: 1, target } => out = file(target),
                Redirect::Out { fd: 2, target } => err = file(target),
                Redirect::Both { target } => {
                    out = file(target);
                    err = out.clone();
                }
                Redirect::Copy { fd: 2, from: 1 } => err = out.clone(),
                Redirect::Copy { fd: 1, from: 2 } => out = err.clone(),
                Redirect::In { nothing: true } => {}
                _ => return None,
            }
        }
        Some((out, err))
    }
}

/// Where a stream of a command goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Goes {
    Out,
    Err,
    Nowhere,
    File(String),
}

impl Pipeline {
    /// The pipeline with one blank between its parts.
    fn text(&self, line: &str) -> String {
        let mut out = String::new();
        for (index, command) in self.commands.iter().enumerate() {
            if index > 0 {
                out.push_str(if index == 1 && self.errors_too {
                    " |& "
                } else {
                    " | "
                });
            }
            let mut parts: Vec<Range<usize>> = command.words.clone();
            parts.extend(command.redirects.iter().map(|(span, _)| span.clone()));
            parts.sort_by_key(|part| part.start);
            let parts: Vec<&str> = parts.into_iter().map(|part| &line[part]).collect();
            out.push_str(&parts.join(" "));
        }
        out
    }

    /// One command, with no pipe and no redirection.
    fn is_plain(&self) -> bool {
        self.commands.len() == 1 && self.commands[0].redirects.is_empty() && !self.reads_group
    }

    /// Whether it may leave the shell in another folder.
    fn moves(&self, line: &str) -> bool {
        self.commands
            .iter()
            .any(|command| matches!(command.name(line), "cd" | "pushd" | "popd"))
    }

    /// Whether every command after the first pipe is one that `which` holds for.
    fn filters(&self, line: &str, which: &dyn Fn(&Command, &str) -> bool) -> bool {
        self.commands[1..]
            .iter()
            .all(|command| which(command, line))
    }

    /// Whether it makes no difference that the first command's output and errors come as one
    /// stream, which is how the service sends them, with a line at the end that says how it
    /// went.
    fn output_can_be_one(&self, line: &str) -> bool {
        let Some((out, err)) = self.commands[0].output(line) else {
            return false;
        };
        if !self.filters(line, &|command, line| is_filter(command.name(line))) {
            return false;
        }
        // Somebody reads it later, and it may be a program.
        let kept = self.commands[1..]
            .iter()
            .any(|command| command.writes_a_file(line));
        let data = writes_data(&self.commands[0].text(line));
        match (out, err) {
            // A file for another program to read has no room for a word more.
            (Goes::File(out), Goes::File(err)) => out == err && !data,
            (out, err) if out == err => !(kept && data),
            (Goes::Out, Goes::Err | Goes::Nowhere) => !kept && (self.commands.len() == 1 || !data),
            _ => false,
        }
    }

    /// Whether it may look at files of the project other than `written`, which are the ones
    /// the line writes itself.
    fn may_read_files(&self, line: &str, written: &[&str]) -> bool {
        let command = &self.commands[0];
        let reads = match command.name(line) {
            name if only_says(name) => false,
            "test" | "[" | "[[" => command.words_of(line).iter().any(|word| {
                // `-f`, `-d`, `-e` and the like, and not `-eq` and the like.
                word.len() == 2 && word.starts_with('-') && !matches!(*word, "-n" | "-z")
            }),
            // It reads the group before it, or the file it is told to.
            name if is_filter(name) => !command
                .words_of(line)
                .iter()
                .any(|word| written.contains(word)),
            _ => true,
        };
        let others = |command: &Command| !is_filter(command.name(line));
        reads || runs_another(command, line) || self.commands[1..].iter().any(others)
    }

    /// The folder it goes to from `from`, when it is a plain `cd <folder>`.
    fn folder_entered(&self, line: &str, from: &Path) -> Option<PathBuf> {
        let [command] = self.commands.as_slice() else {
            return None;
        };
        match command.words_of(line).as_slice() {
            ["cd", folder] => Some(from.join(literal(folder)?)),
            _ => None,
        }
    }
}

/// Whether a command is asked for output a program reads, by its words.
fn writes_data(command: &str) -> bool {
    ["json", "xml", "sarif", "junit", "csv", "html"]
        .iter()
        .any(|format| command.contains(format))
}

/// A word the shell takes as it is, without its quotes. `None` when it would make something
/// else of it.
fn literal(word: &str) -> Option<String> {
    let inner = |quote: char| {
        word.strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
            .filter(|inner| !inner.contains(quote))
    };
    if let Some(inner) = inner('\'') {
        return Some(inner.to_string());
    }
    let text = inner('"').unwrap_or(word);
    let plain = !text.is_empty()
        && !text.starts_with(['-', '~'])
        && !text.contains(['$', '`', '\\', '"', '\'', '*', '?', '[', '{', '!']);
    plain.then(|| text.to_string())
}

/// Whether a word sets a variable for the command after it.
pub fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The commands of a line.
struct Reader {
    pipelines: Vec<Pipeline>,
    /// For each subshell, the one around it.
    parents: Vec<usize>,
    /// Somewhere on the line a status is turned round (`!`), or a group's failure sets
    /// something off (`(…) || …`).
    turned: bool,
}

/// A piece of the line.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Word(Range<usize>),
    Redirect(Range<usize>, Redirect),
    Pipe { errors_too: bool },
    Then(Then),
    Open,
    Close,
}

impl Reader {
    fn read(line: &str) -> Option<Self> {
        let mut reading = Reading::default();
        for token in Scanner::new(line).tokens()? {
            reading.take(token, line)?;
        }
        reading.end_pipeline(Then::Next)?;
        let only_filters = |pipeline: &Pipeline| {
            pipeline.filters(line, &|command, line| is_filter(command.name(line)))
        };
        let followed = reading.open.is_empty()
            && reading
                .pipelines
                .iter()
                .all(|pipeline| !pipeline.reads_group || only_filters(pipeline));
        followed.then_some(Self {
            pipelines: reading.pipelines,
            parents: reading.parents,
            turned: reading.turned,
        })
    }
}

/// A line as far as it is read.
struct Reading {
    pipelines: Vec<Pipeline>,
    parents: Vec<usize>,
    /// The subshells that are open, the innermost last.
    open: Vec<usize>,
    /// The pipeline being read: the commands before the last pipe, and the present one.
    commands: Vec<Command>,
    command: Command,
    errors_too: bool,
    reads_group: bool,
    reads_block: bool,
    /// Just after `)`, `}` or `fi`: what comes now belongs to the whole group.
    closed: bool,
    /// It was `}` or `fi`.
    closed_block: bool,
    /// For each open `if`, whether its condition is being read.
    asking: Vec<bool>,
    led: bool,
    instead: bool,
    turned: bool,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            pipelines: Vec::new(),
            parents: vec![0],
            open: Vec::new(),
            commands: Vec::new(),
            command: Command::default(),
            errors_too: false,
            reads_group: false,
            reads_block: false,
            closed: false,
            closed_block: false,
            asking: Vec::new(),
            led: false,
            instead: false,
            turned: false,
        }
    }
}

impl Reading {
    /// Read one more token. `None`: this is a line the reader does not follow.
    fn take(&mut self, token: Token, line: &str) -> Option<()> {
        match token {
            Token::Word(span) => {
                let word = &line[span.clone()];
                let first = self.command.is_empty() && self.commands.is_empty();
                match word {
                    "fi" | "}" if self.closed || first => {
                        if word == "fi" {
                            self.asking.pop()?;
                        }
                        (self.closed, self.closed_block) = (true, true);
                    }
                    "then" | "else" | "elif" if self.closed || first => {
                        *self.asking.last_mut()? = word == "elif";
                        self.closed = false;
                    }
                    _ if self.closed => return None,
                    "if" | "{" if first => {
                        self.opens();
                        if word == "if" {
                            self.asking.push(true);
                        }
                    }
                    "!" | "time" if first => {
                        self.led = true;
                        self.turned |= word == "!";
                    }
                    // A loop runs a check again on purpose. The rest is not followed, and
                    // neither is a group that reads from a pipe.
                    "for" | "while" | "until" | "do" | "done" | "select" | "case" | "esac"
                    | "function" | "coproc" | "if" | "{" | "!" | "time"
                        if self.command.is_empty() =>
                    {
                        return None
                    }
                    _ => self.command.words.push(span),
                }
            }
            // The group's own: its errors may join its output, and nothing else.
            Token::Redirect(_, Redirect::Copy { fd: 2, from: 1 }) if self.closed => {}
            Token::Redirect(..) if self.closed => return None,
            Token::Redirect(span, redirect) => self.command.redirects.push((span, redirect)),
            Token::Pipe { errors_too } => {
                if self.closed {
                    self.closed = false;
                    self.reads_group = true;
                    self.reads_block = self.closed_block;
                } else if self.command.is_empty() {
                    return None;
                }
                if self.commands.is_empty() {
                    self.errors_too = errors_too;
                }
                let command = std::mem::take(&mut self.command);
                self.commands.push(command);
            }
            Token::Then(then) => {
                let ended = self.end_pipeline(then)?;
                if !ended && then != Then::Next && !self.closed {
                    return None;
                }
                self.turned |= self.closed && then == Then::Or;
                self.instead = then == Then::Or;
                self.closed = false;
            }
            Token::Open => {
                // After a word it opens a function's body, after a group nothing at all.
                if self.closed || !self.command.is_empty() || !self.commands.is_empty() {
                    return None;
                }
                self.opens();
                self.parents.push(self.group());
                self.open.push(self.parents.len() - 1);
            }
            Token::Close => {
                self.end_pipeline(Then::Next)?;
                self.open.pop()?;
                (self.closed, self.closed_block) = (true, false);
            }
        }
        Some(())
    }

    fn group(&self) -> usize {
        self.open.last().copied().unwrap_or(0)
    }

    /// A group starts here, or an `if`.
    fn opens(&mut self) {
        if let Some(last) = self.pipelines.last_mut() {
            last.or_opens |= last.then == Then::Or;
        }
        // Then it is the group that runs instead, with everything in it.
        self.instead = false;
    }

    /// End the pipeline being read. `Some(false)` when there is none, `None` when its last
    /// pipe leads nowhere.
    fn end_pipeline(&mut self, then: Then) -> Option<bool> {
        if self.command.is_empty() {
            return self.commands.is_empty().then_some(false);
        }
        let mut commands = std::mem::take(&mut self.commands);
        commands.push(std::mem::take(&mut self.command));
        self.pipelines.push(Pipeline {
            start: commands.iter().find_map(Command::start)?,
            end: commands.last()?.end()?,
            errors_too: std::mem::take(&mut self.errors_too),
            reads_group: std::mem::take(&mut self.reads_group),
            reads_block: std::mem::take(&mut self.reads_block),
            led: std::mem::take(&mut self.led),
            instead: std::mem::take(&mut self.instead),
            asked: self.asking.contains(&true),
            or_opens: false,
            commands,
            then,
            group: self.group(),
        });
        Some(true)
    }
}

/// Cuts a line into [`Token`]s.
struct Scanner<'a> {
    line: &'a str,
    bytes: &'a [u8],
    at: usize,
    tokens: Vec<Token>,
    /// The here-documents opened on the line being read: the word that ends one, and whether
    /// its tabs are taken off (`<<-`).
    pending: Vec<(String, bool)>,
}

impl<'a> Scanner<'a> {
    fn new(line: &'a str) -> Self {
        Self {
            line,
            bytes: line.as_bytes(),
            at: 0,
            tokens: Vec::new(),
            pending: Vec::new(),
        }
    }

    fn peek(&self, ahead: usize) -> Option<u8> {
        self.bytes.get(self.at + ahead).copied()
    }

    fn starts_with(&self, text: &str) -> bool {
        self.bytes[self.at..].starts_with(text.as_bytes())
    }

    fn tokens(mut self) -> Option<Vec<Token>> {
        while let Some(byte) = self.peek(0) {
            match byte {
                b' ' | b'\t' | b'\r' => self.at += 1,
                b'\\' if self.peek(1) == Some(b'\n') => self.at += 2,
                b'\n' => {
                    self.at += 1;
                    self.tokens.push(Token::Then(Then::Next));
                    self.here_documents()?;
                }
                b'#' => {
                    while self.peek(0).is_some_and(|byte| byte != b'\n') {
                        self.at += 1;
                    }
                }
                b';' => {
                    if self.peek(1) == Some(b';') {
                        return None;
                    }
                    self.at += 1;
                    self.tokens.push(Token::Then(Then::Next));
                }
                b'&' => self.ampersand()?,
                b'|' => {
                    let token = match self.peek(1) {
                        Some(b'|') => Token::Then(Then::Or),
                        Some(b'&') => Token::Pipe { errors_too: true },
                        _ => {
                            self.at += 1;
                            self.tokens.push(Token::Pipe { errors_too: false });
                            continue;
                        }
                    };
                    self.at += 2;
                    self.tokens.push(token);
                }
                // `((` is arithmetic.
                b'(' if self.peek(1) == Some(b'(') => return None,
                b'(' => {
                    self.at += 1;
                    self.tokens.push(Token::Open);
                }
                b')' => {
                    self.at += 1;
                    self.tokens.push(Token::Close);
                }
                b'<' | b'>' if self.peek(1) != Some(b'(') => {
                    let start = self.at;
                    let fd = if byte == b'<' { 0 } else { 1 };
                    self.redirect(start, fd)?;
                }
                b'0'..=b'9' => {
                    let digits = self.bytes[self.at..]
                        .iter()
                        .take_while(|byte| byte.is_ascii_digit())
                        .count();
                    let redirects = matches!(self.peek(digits), Some(b'<' | b'>'))
                        && self.peek(digits + 1) != Some(b'(');
                    if redirects {
                        let start = self.at;
                        let fd = self.line[start..start + digits].parse().ok()?;
                        self.at += digits;
                        self.redirect(start, fd)?;
                    } else {
                        self.word()?;
                    }
                }
                _ => self.word()?,
            }
        }
        self.pending.is_empty().then_some(self.tokens)
    }

    /// `&&`, `&>file`, or a job put in the background, which this reader does not follow: what
    /// comes after it may be waiting for it.
    fn ampersand(&mut self) -> Option<()> {
        match self.peek(1) {
            Some(b'&') => {
                self.at += 2;
                self.tokens.push(Token::Then(Then::And));
                Some(())
            }
            Some(b'>') => {
                let start = self.at;
                self.at += 2;
                if self.peek(0) == Some(b'>') {
                    self.at += 1;
                }
                let target = self.target()?;
                self.tokens
                    .push(Token::Redirect(start..self.at, Redirect::Both { target }));
                Some(())
            }
            _ => None,
        }
    }

    fn word(&mut self) -> Option<()> {
        let start = self.at;
        self.skip_word()?;
        if self.at == start {
            return None;
        }
        self.tokens.push(Token::Word(start..self.at));
        Some(())
    }

    /// The word after a redirection's sign.
    fn target(&mut self) -> Option<Range<usize>> {
        while matches!(self.peek(0), Some(b' ' | b'\t')) {
            self.at += 1;
        }
        let start = self.at;
        self.skip_word()?;
        (self.at > start).then_some(start..self.at)
    }

    /// A redirection that starts at `start` and whose sign is at the present place.
    fn redirect(&mut self, start: usize, fd: u8) -> Option<()> {
        let redirect = if self.starts_with("<<<") {
            self.at += 3;
            self.target()?;
            Redirect::Other
        } else if self.starts_with("<<") {
            self.at += 2;
            let tabs = self.peek(0) == Some(b'-');
            self.at += usize::from(tabs);
            let word = self.target()?;
            // The word as the shell compares it: without its quotes.
            let end: String = self.line[word]
                .chars()
                .filter(|c| !matches!(c, '\'' | '"' | '\\'))
                .collect();
            if end.is_empty() {
                return None;
            }
            self.pending.push((end, tabs));
            Redirect::Other
        } else if self.starts_with("<&") || self.starts_with("<>") {
            self.at += 2;
            self.target()?;
            Redirect::Other
        } else if self.starts_with("<") {
            self.at += 1;
            let target = self.target()?;
            Redirect::In {
                nothing: fd == 0 && &self.line[target] == "/dev/null",
            }
        } else if self.starts_with(">&") {
            self.at += 2;
            let target = self.target()?;
            match &self.line[target.clone()] {
                "1" => Redirect::Copy { fd, from: 1 },
                "2" => Redirect::Copy { fd, from: 2 },
                name if name.starts_with(|c: char| c.is_ascii_digit() || c == '-') => {
                    Redirect::Other
                }
                _ if fd == 1 => Redirect::Both { target },
                _ => Redirect::Other,
            }
        } else {
            self.at += if self.starts_with(">>") || self.starts_with(">|") {
                2
            } else {
                1
            };
            Redirect::Out {
                fd,
                target: self.target()?,
            }
        };
        self.tokens.push(Token::Redirect(start..self.at, redirect));
        Some(())
    }

    /// Step over the bodies of the here-documents opened on the line that just ended.
    fn here_documents(&mut self) -> Option<()> {
        for (end, tabs) in std::mem::take(&mut self.pending) {
            loop {
                if self.at >= self.bytes.len() {
                    return None;
                }
                let rest = &self.line[self.at..];
                let length = rest.find('\n').unwrap_or(rest.len());
                let mut body = &rest[..length];
                if tabs {
                    body = body.trim_start_matches('\t');
                }
                self.at = (self.at + length + 1).min(self.bytes.len());
                if body == end {
                    break;
                }
            }
        }
        Some(())
    }

    /// Step over a word: quotes, substitutions and expansions are part of it, whatever they
    /// hold.
    fn skip_word(&mut self) -> Option<()> {
        while let Some(byte) = self.peek(0) {
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' | b';' | b'|' | b'&' | b'(' | b')' => break,
                b'<' | b'>' if self.peek(1) == Some(b'(') => {
                    self.at += 1;
                    self.skip_group(b'(', b')')?;
                }
                b'<' | b'>' => break,
                b'\'' => self.skip_single()?,
                b'"' => self.skip_double()?,
                b'`' => self.skip_backticks()?,
                b'\\' => {
                    // The next character, which may take more than one byte.
                    let next = self.line[self.at + 1..].chars().next()?;
                    self.at += 1 + next.len_utf8();
                }
                b'$' => self.skip_dollar()?,
                _ => self.at += 1,
            }
        }
        Some(())
    }

    /// `$(…)`, `${…}`, `$'…'`, or a plain `$`.
    fn skip_dollar(&mut self) -> Option<()> {
        self.at += 1;
        match self.peek(0) {
            Some(b'(') => self.skip_group(b'(', b')'),
            Some(b'{') => self.skip_group(b'{', b'}'),
            Some(b'\'') => {
                self.at += 1;
                loop {
                    match self.peek(0)? {
                        b'\\' => self.at += 2,
                        b'\'' => break,
                        _ => self.at += 1,
                    }
                }
                self.at += 1;
                Some(())
            }
            _ => Some(()),
        }
    }

    fn skip_single(&mut self) -> Option<()> {
        let length = self.line[self.at + 1..].find('\'')?;
        self.at += length + 2;
        Some(())
    }

    fn skip_double(&mut self) -> Option<()> {
        self.at += 1;
        loop {
            match self.peek(0)? {
                b'"' => break,
                b'\\' => self.at += 2,
                b'`' => self.skip_backticks()?,
                b'$' if matches!(self.peek(1), Some(b'(' | b'{')) => self.skip_dollar()?,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        Some(())
    }

    fn skip_backticks(&mut self) -> Option<()> {
        self.at += 1;
        loop {
            match self.peek(0)? {
                b'`' => break,
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        Some(())
    }

    /// Step over what stands between `open` (at the present place) and its `close`. Not
    /// followed: a `case` or a here-document inside, whose signs do not come in pairs.
    fn skip_group(&mut self, open: u8, close: u8) -> Option<()> {
        let mut depth = 0usize;
        loop {
            let byte = self.peek(0)?;
            match byte {
                b'\'' => self.skip_single()?,
                b'"' => self.skip_double()?,
                b'`' => self.skip_backticks()?,
                b'\\' => self.at += 2,
                b';' if self.peek(1) == Some(b';') => return None,
                b'<' if self.peek(1) == Some(b'<') && self.peek(2) != Some(b'<') => return None,
                b'#' if open == b'(' && matches!(self.bytes[self.at - 1], b' ' | b'\t' | b'\n') => {
                    return None
                }
                _ => {
                    self.at += 1;
                    if byte == open {
                        depth += 1;
                    } else if byte == close {
                        depth -= 1;
                        if depth == 0 {
                            return Some(());
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "line_tests.rs"]
mod tests;
