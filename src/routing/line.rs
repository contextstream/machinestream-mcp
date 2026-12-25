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
    /// What is taken out behind it. First what the line says about its errors (`2>&1`,
    /// `2>/dev/null`, the `&` of `&>` and of `|&`): what the check says of itself then goes
    /// past a pipe or a file, and those get the output alone, in which the service sends the
    /// errors as well. And the ends of lines that go on, which a client may ask about.
    pub taken_out: Vec<Range<usize>>,
    /// It as it was typed, for this shell to run, with what the line says about its errors.
    pub typed: String,
    /// The command to hand over.
    pub command: String,
    /// The folder it runs in, when the line says so in plain words.
    pub folder: Option<PathBuf>,
    /// Nothing else on the line takes time or changes anything, so the line's time is the check's.
    pub alone: bool,
    /// There are commands on the line that do something and are no check.
    pub has_company: bool,
    /// What on the line keeps it here.
    pub here: Option<Here>,
    /// How whoever typed the line hears of it when it does not run after all.
    pub told: Told,
    /// A group around it goes into a pipe with its errors: a word more would be read, or
    /// counted, as the check's own.
    pub quiet: bool,
    /// Its output goes into a pipe or a file: whoever typed that wants little to read.
    pub filtered: bool,
    /// Whether it can run before the line does.
    pub lead: Lead,
}

/// What stands on a line between a check and the one before it, or the start of the line, as far
/// as it matters to a check that runs before its line does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lead {
    /// Nothing that changes what it runs on, and the line comes to it.
    Clear {
        /// The variables that are exported on the way, and that a check is sent with.
        set: Vec<(String, String)>,
        /// The line comes to it only when the check before it passed.
        after_a_pass: bool,
    },
    /// Something may change a file, keep the line from coming to it, or say something that
    /// only this shell knows.
    Matters,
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
    /// From a step of its own before the pipe it goes into. When it does not run, the line ends
    /// there, and no filter makes something of nothing (`grep -c error` would say 0).
    Before,
    /// Not at all: the line would take it for a check that failed, or that passed.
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
            folders.enter(pipeline, &self.blocks);
            let folder = folders.now();
            if let Some(piece) = self.piece(line, at, folder.as_deref(), takes, together) {
                at = piece.last + 1;
                // One that belongs here, and writes what the next one is built from.
                let generates = takes(&piece.command, folder.as_deref()) == Takes::InPieces
                    && purpose::generates_in(&piece.command, folder.as_deref());
                found.push((piece, folder, own_state));
                own_state |= generates;
                continue;
            }
            own_state |= changes_the_shell(pipeline.commands.first()?, line, folder.as_deref());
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
        let exports: Vec<(usize, Vec<(String, String)>)> = self
            .pipelines
            .iter()
            .enumerate()
            .filter(|(_, one)| one.commands.len() == 1 && one.commands[0].name(line) == "export")
            .filter_map(|(at, one)| Some((at, one.commands[0].only_sets(line, true)?)))
            .collect();
        Some(
            found
                .iter()
                .enumerate()
                .map(|(index, (piece, folder, own_state))| Check {
                    span: piece.span.clone(),
                    taken_out: piece.taken_out.clone(),
                    typed: piece.typed.clone(),
                    command: piece.command.clone(),
                    folder: folder.clone(),
                    alone,
                    has_company: others > 0,
                    here: if build.is_some_and(|build| index >= build) {
                        Some(Here::FilesWanted)
                    } else {
                        own_state.then_some(Here::CountsOnIt)
                    },
                    told: self.told(line, piece),
                    quiet: self.would_be_read(line, piece),
                    filtered: self.is_filtered(line, piece),
                    lead: self.lead(
                        line,
                        piece,
                        index.checked_sub(1).map(|before| &found[before].0),
                        &exports,
                    ),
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
    taken_out: Vec<Range<usize>>,
    typed: String,
    command: String,
    /// Nothing of a pipe is left behind it.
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
                let span = run[0].start..end.end;
                return Some(Piece {
                    first,
                    last,
                    taken_out: joints(line, span.end),
                    typed: line[span.clone()].to_string(),
                    span,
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
        taken.then(|| {
            let span = command.words_span();
            let (taken_out, again) = pipeline.errors_apart(line);
            Piece {
                first,
                last: first,
                typed: format!("{}{again}", &line[span.clone()]),
                span,
                taken_out,
                command: text,
                whole: false,
            }
        })
    }

    /// Whether the pipeline after the one at `at` runs when that one passed, with nothing else
    /// between them: no `!`, no group that opens or closes, no comment.
    fn next_follows_at_once(&self, line: &str, at: usize) -> bool {
        let (this, Some(next)) = (&self.pipelines[at], self.pipelines.get(at + 1)) else {
            return false;
        };
        this.then == Then::And
            && this.block == next.block
            && line[this.end..next.start].replace("\\\n", "").trim() == "&&"
    }

    /// What stands between `piece` and the one before it, or the start of the line.
    /// `exports` holds every pipeline that is an `export`, with what it sets.
    fn lead(
        &self,
        line: &str,
        piece: &Piece,
        before: Option<&Piece>,
        exports: &[(usize, Vec<(String, String)>)],
    ) -> Lead {
        let first = &self.pipelines[piece.first];
        let between = &self.pipelines[before.map_or(0, |one| one.last + 1)..piece.first];
        let comes = |one: &Pipeline| !one.led && !one.instead && !self.is_in_an_if(one.block);
        if !comes(first) || !between.iter().all(|one| comes(one) && one.then != Then::Or) {
            return Lead::Matters;
        }
        for one in between {
            // Its status decides nothing.
            let either_way = one.then == Then::Next && one.block == first.block;
            let does_more = |(at, command): (usize, &Command)| {
                command.only_sets(line, at > 0 || either_way).is_none()
            };
            if one.commands.iter().enumerate().any(does_more) {
                return Lead::Matters;
            }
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
            };
        };
        // How the one before it ended may decide whether the line comes to this one. Where a
        // group begins or ends between the two, that is not followed.
        let last = &self.pipelines[before.last];
        let (from, to) = (before.last, piece.first);
        let written = self.pipelines[before.first..=from]
            .iter()
            .flat_map(|one| one.files_written(line));
        // A file of the project that is written when the line runs was not there for this one.
        if (from..to).any(|at| self.pipelines[at].block != first.block)
            || written.into_iter().any(|file| !file.starts_with('/'))
        {
            return Lead::Matters;
        }
        let in_a_row = (from..to).all(|at| self.pipelines[at].then == Then::And);
        let whole = before.whole || last.commands.len() == 1 || self.fails_in_pipes;
        let after_a_pass = in_a_row || self.ends_on_failure;
        if after_a_pass && !whole {
            // It ends as its last filter does: `tail` is content with anything, `grep` is not.
            let filter = last.commands.last().map_or("", |one| one.name(line));
            if says_no(filter) {
                return Lead::Matters;
            }
        }
        Lead::Clear {
            set,
            after_a_pass: after_a_pass && whole,
        }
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

    /// Whether a block is an `if` or a part of one, or stands in such.
    fn is_in_an_if(&self, block: usize) -> bool {
        let mut inner = block;
        while inner != 0 {
            let block = &self.blocks[inner];
            if matches!(block.kind, Kind::If | Kind::Condition | Kind::Branch) {
                return true;
            }
            inner = block.around;
        }
        false
    }

    /// How a line with `piece` on it is honest about a check that did not run. It ends with a
    /// status of its own then, and says so on its error stream.
    fn told(&self, line: &str, piece: &Piece) -> Told {
        if self.turned || self.pipelines[piece.last].asked {
            return Told::Never;
        }
        if !self.may_fail(line, piece.last, 0) {
            return Told::Never;
        }
        let first = &self.pipelines[piece.first];
        let after = &self.pipelines[piece.last + 1..];
        let piped = !piece.whole && first.commands.len() > 1;
        let filtered = piped || self.groups_around(piece).next().is_some();
        // Nothing may take its status for a check's later on (`if [ $? -ne 0 ]`).
        if let Some(at) = after.iter().position(|one| one.reads_a_status(line)) {
            if filtered || after[at..].iter().any(|one| one.misses(line)) {
                return Told::Never;
            }
        }
        if (filtered && self.is_news(line, piece.last)) || self.asks_the_file(line, piece) {
            return Told::Never;
        }
        if !self.lets_words_out(line, piece) {
            return Told::Never;
        }
        // `a && b | filter` stands for a pipeline of its own wherever one may stand, but not
        // where only its first command would be meant. A file is to be begun at once, so that
        // nobody reads there what an older run left. And after a `set -e` it is the pipeline
        // that has to fail.
        let in_one_step =
            first.led || first.instead || first.writes_a_file(line) || self.ends_on_failure;
        if piped && !in_one_step {
            Told::Before
        } else {
            Told::There
        }
    }

    /// Whether nothing comes of it but words when the pipeline at `at` fails, or stands for one
    /// that did, and nothing that goes on misses what is left out then: `cd web`, `export X=1`,
    /// `exit`.
    fn may_fail(&self, line: &str, at: usize, depth: usize) -> bool {
        const DEEP: usize = 16;
        let failure = self.failure_of(at);
        let missed = failure
            .left_out
            .iter()
            .any(|at| self.pipelines[*at].matters(line));
        let goes_on = &self.pipelines[failure.goes_on..];
        if missed && goes_on.iter().any(|one| one.misses(line)) {
            return false;
        }
        // What runs because of it may only talk, or end the line. When it can fail itself, the
        // same holds for that.
        failure.instead.clone().all(|at| {
            let one = &self.pipelines[at];
            let command = &one.commands[0];
            let name = command.name(line);
            let can_fail = matches!(name, "false" | "test" | "[" | "[[") || is_filter(name);
            one.commands.len() == 1
                && (only_talks(command, line) || matches!(name, "exit" | "return"))
                && (!can_fail || (depth < DEEP && self.may_fail(line, at, depth + 1)))
        })
    }

    /// Whether something is said because the filter behind the check at `at` found nothing.
    /// That is often good news: `tsc | grep error || echo "No errors"`.
    fn is_news(&self, line: &str, at: usize) -> bool {
        let says = |one: &Pipeline| matches!(one.commands[0].name(line), "echo" | "printf");
        let failure = self.failure_of(at);
        let ended = failure.left_out.iter().any(|at| {
            let mut commands = self.pipelines[*at].commands.iter();
            commands.any(|command| matches!(command.name(line), "exit" | "return"))
        });
        self.pipelines[failure.instead].iter().any(says)
            || (ended && self.pipelines[failure.goes_on..].iter().any(says))
    }

    /// Whether the line goes by what is found in the file that `piece` writes, which is empty
    /// when it does not run: `tsc > out.txt; grep -q error out.txt || echo "No errors"`.
    fn asks_the_file(&self, line: &str, piece: &Piece) -> bool {
        if !self.pipelines[piece.first].writes_a_file(line) {
            return false;
        }
        // By their plain names, however they are written elsewhere (`./out.txt`, `"out.txt"`).
        let plain = |file: &str| {
            let file = file.trim_matches(['"', '\'']);
            file.strip_prefix("./").unwrap_or(file).to_string()
        };
        let written: Vec<String> = self.files_written(line).into_iter().map(plain).collect();
        let names_one = |text: &str| written.iter().any(|file| text.contains(file.as_str()));
        let looks = |command: &Command| {
            let name = command.name(line);
            matches!(name, "test" | "[" | "[[") || (is_filter(name) && !only_shows(command, line))
        };
        let asks = |one: &Pipeline| {
            let decides = one.asked || one.then != Then::Next;
            let answers = |command: &Command| runs_another(command, line);
            names_one(&line[one.start..one.end])
                && ((decides && one.commands.iter().any(looks)) || one.commands.iter().any(answers))
        };
        self.pipelines[piece.last + 1..].iter().any(asks)
    }

    /// What the rest of the line does when the pipeline at `at` fails, or stands for one that
    /// did.
    fn failure_of(&self, at: usize) -> Failure {
        let mut left_out = Vec::new();
        let mut block = self.pipelines[at].block;
        // The command, or the block, that has failed so far, and what joins it to the next.
        let (mut end, mut then) = (at + 1, self.pipelines[at].then);
        loop {
            if end >= self.blocks[block].end {
                // It was the last one, so its block has failed. A branch is all of its `if`.
                if block == 0 {
                    break;
                }
                let around = self.blocks[block].around;
                (end, then) = if self.blocks[around].kind == Kind::If {
                    (self.blocks[around].end, Then::Next)
                } else {
                    self.end_of(block)
                };
                block = around;
                continue;
            }
            let (next_end, after) = self.one_at(end, block);
            match then {
                Then::Next => break,
                Then::And => {
                    left_out.extend(end..next_end);
                    (end, then) = (next_end, after);
                }
                Then::Or => {
                    return Failure {
                        left_out,
                        instead: end..next_end,
                        goes_on: next_end,
                    }
                }
            }
        }
        Failure {
            left_out,
            instead: end..end,
            goes_on: end,
        }
    }

    /// Where the command or the block ends that starts at `at` and stands in `block`, and
    /// what joins it to the next.
    fn one_at(&self, at: usize, block: usize) -> (usize, Then) {
        let mut inner = self.pipelines[at].block;
        if inner == block {
            return (at + 1, self.pipelines[at].then);
        }
        while self.blocks[inner].around != block {
            inner = self.blocks[inner].around;
        }
        self.end_of(inner)
    }

    /// Where a block ends, with the filters it is piped into, and what joins it to the next.
    fn end_of(&self, block: usize) -> (usize, Then) {
        let block = &self.blocks[block];
        let filters = self.pipelines.get(block.end);
        match filters.filter(|one| one.reads.is_some() && one.block == block.around) {
            Some(filters) => (block.end + 1, filters.then),
            None => (block.end, block.then),
        }
    }

    /// The pipelines that read the output of a group with `piece` in it.
    fn groups_around(&self, piece: &Piece) -> impl Iterator<Item = &Pipeline> {
        let mut around = vec![self.pipelines[piece.first].block];
        while let Some(block) = around.last().copied().filter(|block| *block != 0) {
            around.push(self.blocks[block].around);
        }
        let reads_one = move |one: &&Pipeline| one.reads.is_some_and(|it| around.contains(&it));
        self.pipelines.iter().filter(reads_one)
    }

    /// Whether what a check in `piece` says of itself comes through the filters that a group
    /// around it goes into. With no `2>&1` it goes past them.
    fn lets_words_out(&self, line: &str, piece: &Piece) -> bool {
        self.groups_around(piece)
            .filter(|one| one.errors_too)
            .all(|one| one.filters(line, &lets_words_through))
    }

    /// Whether words beside the output of `piece` would be read as its own. A build says all
    /// the same where its files are, when the filters are there to show what they get.
    fn would_be_read(&self, line: &str, piece: &Piece) -> bool {
        self.groups_around(piece).any(|one| one.errors_too)
            && !(purpose::builds(&piece.command) && self.lets_words_out(line, piece))
    }

    /// Whether the output of `piece` goes through a filter on the line, or into a file.
    fn is_filtered(&self, line: &str, piece: &Piece) -> bool {
        let first = &self.pipelines[piece.first];
        (!piece.whole && first.commands.len() > 1)
            || first.writes_a_file(line)
            || self.groups_around(piece).next().is_some()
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
            if at < build.first {
                // It clears the way for the files (`rm -rf dist`), or makes some itself.
                return pipeline.commands.iter().any(|command| {
                    !is_harmless(command, line)
                        && purpose::prepares_files(&command.plain_words(line))
                });
            }
            let command = &pipeline.commands[0];
            if purpose::installs(&command.plain_words(line)) {
                return false;
            }
            let is_git = command.name(line) == "git";
            // A build that is turned away for changing the repository's files ends the line
            // before the next command.
            let after_it_passed = (build.last..at).all(|at| self.pipelines[at].then == Then::And);
            !(is_git && after_it_passed) && pipeline.may_read_files(line, &written)
        })
    }

    /// The files the line itself writes, by a redirection or `tee`.
    fn files_written<'a>(&self, line: &'a str) -> Vec<&'a str> {
        let each = |one: &Pipeline| one.files_written(line);
        self.pipelines.iter().flat_map(each).collect()
    }
}

/// What becomes of the rest of a line when a command on it fails.
struct Failure {
    /// The pipelines that do not run because of it (`&&`).
    left_out: Vec<usize>,
    /// Those that run because of it (`||`).
    instead: Range<usize>,
    /// The first one that runs either way.
    goes_on: usize,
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
    let words = |command: Vec<Range<usize>>| command.into_iter().map(|word| &text[word]).collect();
    words_in(text).into_iter().map(words).collect()
}

/// [`commands`], with where each word stands.
pub fn words_in(text: &str) -> Vec<Vec<Range<usize>>> {
    match Reader::read(text) {
        Some(read) => read
            .pipelines
            .into_iter()
            .flat_map(|pipeline| pipeline.commands)
            .map(|command| command.words)
            .filter(|words| !words.is_empty())
            .collect(),
        None => {
            let start = |word: &str| word.as_ptr() as usize - text.as_ptr() as usize;
            let words = text.split_whitespace();
            vec![words
                .map(|word| start(word)..start(word) + word.len())
                .collect()]
        }
    }
}

/// The commands of a text that follow one another with `&&`, each as text. `None`: it is not
/// made of such commands alone.
pub fn in_a_row(text: &str) -> Option<Vec<&str>> {
    let read = Reader::read(text)?;
    let count = read.pipelines.len();
    let joined = |at: usize| at + 1 == count || read.next_follows_at_once(text, at);
    (count > 1 && (0..count).all(joined)).then(|| {
        let whole = |one: &Pipeline| &text[one.start..one.end];
        read.pipelines.iter().map(whole).collect()
    })
}

/// `line` with each check replaced by what `hand_over` makes of it.
pub fn replaced(line: &str, checks: &[Check], hand_over: &dyn Fn(&Check) -> String) -> String {
    let mut out = String::with_capacity(line.len() + 96 * checks.len());
    let mut at = 0;
    for check in checks {
        out.push_str(&line[at..check.span.start]);
        out.push_str(&hand_over(check));
        at = check.span.end;
        for part in &check.taken_out {
            out.push_str(&line[at..part.start]);
            at = part.end;
        }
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

/// Commands that say no by their status, which is no failure.
fn says_no(name: &str) -> bool {
    matches!(
        name,
        "test" | "[" | "[[" | "false" | "grep" | "egrep" | "fgrep" | "rg" | "diff" | "cmp"
    )
}

/// Whether a command says something, or looks whether something is there, and nothing more: it
/// makes no difference to what comes after it whether it ran.
fn only_talks(command: &Command, line: &str) -> bool {
    let name = command.name(line);
    let talks = matches!(
        name,
        "echo" | "printf" | "true" | "false" | ":" | "date" | "pwd" | "test" | "[" | "[["
    );
    (talks || is_filter(name)) && !runs_another(command, line) && !command.writes_a_file(line)
}

/// Whether a command reads what is there and changes nothing.
fn only_looks(command: &Command, line: &str) -> bool {
    purpose::only_looks(&command.plain_words(line))
        && !runs_another(command, line)
        && !command.writes_a_file(line)
}

/// The ends of lines that go on (a backslash and a newline) from `at` to the next word or sign.
fn joints(line: &str, mut at: usize) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    loop {
        let rest = &line[at..];
        if rest.starts_with("\\\n") {
            found.push(at..at + 2);
            at += 2;
        } else if rest.starts_with([' ', '\t']) {
            at += 1;
        } else {
            return found;
        }
    }
}

/// Where `sign` stands in this part of the line.
fn only_sign(line: &str, part: Range<usize>, sign: &str) -> Option<Range<usize>> {
    let at = part.start + line[part].find(sign)?;
    Some(at..at + sign.len())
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
pub fn is_filter(name: &str) -> bool {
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
fn changes_the_shell(command: &Command, line: &str, folder: Option<&Path>) -> bool {
    let words = command.plain_words(line);
    // `\. script` is `. script`, whatever that is an alias for.
    match command.name(line).trim_start_matches('\\') {
        _ if purpose::generates(&words, folder) => true,
        // Where programs are found is seen by the check itself.
        _ if purpose::finds_programs(&words) => false,
        "source" | "." | "eval" | "exec" | "unset" | "declare" | "typeset" | "readonly"
        | "alias" | "unalias" | "shopt" | "ulimit" | "umask" => true,
        "docker" | "docker-compose" | "podman" | "systemctl" | "service" | "brew" | "supabase"
        | "pg_ctl" => true,
        "export" => !words.iter().skip(1).all(|word| purpose::goes_along(word)),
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

    /// Go to the subshell of `pipeline`, or to the line itself. It starts in the folder of the
    /// one around it, and leaving it forgets its own.
    fn enter(&mut self, pipeline: &Pipeline, blocks: &[Block]) {
        let mut path = Vec::new();
        let mut inner = pipeline.block;
        loop {
            if matches!(blocks[inner].kind, Kind::Line | Kind::Subshell) {
                path.push(inner);
            }
            if inner == 0 {
                break;
            }
            inner = blocks[inner].around;
        }
        // From the line itself inwards.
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
        let braces = |block: usize| blocks[block].kind != Kind::Subshell;
        if pipeline.reads.is_some_and(braces) {
            if let Some((_, folder)) = self.stack.last_mut() {
                *folder = None;
            }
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
    /// Whether the errors of the first command, or of the group it reads, go into its pipe.
    errors_too: bool,
    /// The block whose output it reads: its first command is empty and stands for that.
    reads: Option<usize>,
    /// A `!` or a `time` stands in front of it.
    led: bool,
    /// It runs only when what stands before it failed (`||`), a command or a whole group.
    instead: bool,
    /// It stands in the condition of an `if`.
    asked: bool,

    start: usize,
    end: usize,
    then: Then,
    /// The block it stands in.
    block: usize,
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

    /// Whether it writes a file: `tee`, `sed -i`, or a redirection of its output.
    fn writes_a_file(&self, line: &str) -> bool {
        let words = self.words_of(line);
        let given = |option: &dyn Fn(&str) -> bool| words.iter().skip(1).any(|word| option(word));
        let by_itself = match self.name(line) {
            "tee" => true,
            // Alone, or behind other letters: `-i.bak`, `-ni`, `-Ei`.
            "sed" => given(&|word| {
                word.starts_with("--in-place")
                    || word.strip_prefix('-').is_some_and(|letters| {
                        letters
                            .trim_start_matches(['n', 'E', 'r', 's', 'u', 'z'])
                            .starts_with('i')
                    })
            }),
            "sort" => given(&|word| word.starts_with("-o") || word.starts_with("--output")),
            _ => false,
        };
        by_itself
            || self.redirects.iter().any(|(_, redirect)| match redirect {
                Redirect::Out { fd: 1, target } | Redirect::Both { target } => {
                    &line[target.clone()] != "/dev/null"
                }
                _ => false,
            })
    }

    /// The variables it exports, when it does nothing else that a check after it could notice:
    /// it says something, looks at something, or goes to a folder. `None`: it may do more, or it
    /// may fail, and that matters unless `either_way`.
    fn only_sets(&self, line: &str, either_way: bool) -> Option<Vec<(String, String)>> {
        if self.writes_a_file(line) || runs_another(self, line) || self.output(line).is_none() {
            return None;
        }
        let words = self.plain_words(line);
        let name = words.first().copied().unwrap_or("");
        if says_no(name) && !either_way {
            return None;
        }
        // Their scripts can write files, too.
        let writes = |sign: &str| words.iter().any(|word| word.contains(sign));
        let given = |word: &&str| {
            let (name, value) = word.split_once('=')?;
            purpose::is_asked_for(word).then_some(())?;
            let value = if value.is_empty() {
                Some(String::new())
            } else {
                literal(value)
            };
            Some((name.to_string(), value?))
        };
        match name {
            "export" => words[1..].iter().map(given).collect(),
            // The output of a group stands for nothing, and `X=1` alone may be exported already.
            "" => self.words.is_empty().then(Vec::new),
            "cd" | "echo" | "printf" | "true" | ":" | "pwd" | "date" | "set" => Some(Vec::new()),
            "awk" if writes(">") || writes("system") || writes("|") => None,
            "sed" if writes("w ") => None,
            "tee" | "exit" | "return" => None,
            _ if says_no(name) || is_filter(name) || purpose::only_looks(&words) => {
                Some(Vec::new())
            }
            _ => None,
        }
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
                // Behind a `2>&1` it would mean something else without that.
                Redirect::Copy { fd: 1, from: 2 } if err == Goes::Err => out = Goes::Err,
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
        self.commands.len() == 1 && self.commands[0].redirects.is_empty() && self.reads.is_none()
    }

    /// The files it writes, by a redirection or `tee`.
    fn files_written<'a>(&self, line: &'a str) -> Vec<&'a str> {
        let redirected = self
            .commands
            .iter()
            .flat_map(|command| &command.redirects)
            .filter_map(|(_, redirect)| match redirect {
                Redirect::Out { target, .. } | Redirect::Both { target } => {
                    Some(&line[target.clone()])
                }
                _ => None,
            });
        let teed = self
            .commands
            .iter()
            .filter(|command| command.name(line) == "tee")
            .flat_map(|command| command.words_of(line).into_iter().skip(1));
        redirected.chain(teed).collect()
    }

    /// Whether its output gets into a file.
    fn writes_a_file(&self, line: &str) -> bool {
        self.commands
            .iter()
            .any(|command| command.writes_a_file(line))
    }

    /// What the line says about the errors of its first command, once they go where its output
    /// goes, or nowhere: the parts to take out ([`Check::taken_out`]), and the same to be said
    /// right behind the command itself.
    fn errors_apart(&self, line: &str) -> (Vec<Range<usize>>, String) {
        let first = &self.commands[0];
        let mut parts = Vec::new();
        let mut again = String::new();
        // Where the word, or the redirection, before it ends: between them stand blanks, and
        // ends of lines that go on (a backslash and a newline).
        let mut before = first.words_span().end;
        for (span, redirect) in &first.redirects {
            let from = std::mem::replace(&mut before, span.end);
            match redirect {
                Redirect::Copy { fd: 2, .. } | Redirect::Out { fd: 2, .. } => {
                    parts.push(from..span.end);
                    again.push(' ');
                    again.push_str(&line[span.clone()]);
                }
                // `&>file` and `>&file` without their `&`.
                Redirect::Both { .. } => {
                    parts.extend(joints(line, from));
                    parts.extend(only_sign(line, span.clone(), "&"));
                    again.push_str(" 2>&1");
                }
                _ => parts.extend(joints(line, from)),
            }
        }
        parts.extend(joints(line, before));
        if let (true, Some(end), Some(next)) = (self.errors_too, first.end(), self.commands.get(1))
        {
            let next = next.start().unwrap_or(self.end);
            parts.extend(only_sign(line, end..next, "|&").map(|sign| sign.start + 1..sign.end));
            again.push_str(" 2>&1");
        }
        (parts, again)
    }

    /// Whether something would be missed when it does not run: it does more than talk or look.
    fn matters(&self, line: &str) -> bool {
        !self
            .commands
            .iter()
            .all(|command| only_talks(command, line) || only_looks(command, line))
    }

    /// Whether it may miss what was to run before it: it does more than talk, look or end.
    fn misses(&self, line: &str) -> bool {
        !self.commands.iter().all(|command| {
            only_talks(command, line)
                || only_looks(command, line)
                || matches!(command.name(line), "exit" | "return")
        })
    }

    /// Whether it tells the shell to end at the first command that fails (`set -e`).
    fn ends_on_failure(&self, line: &str) -> bool {
        let says_so = |word: &&str| {
            *word == "errexit"
                || word
                    .strip_prefix('-')
                    .is_some_and(|letters| !letters.starts_with('-') && letters.contains('e'))
        };
        self.commands.iter().any(|command| {
            command.name(line) == "set" && command.words_of(line).iter().skip(1).any(says_so)
        })
    }

    /// Whether it does something with how the command before it ended, other than to say it
    /// or to end with it.
    fn reads_a_status(&self, line: &str) -> bool {
        self.commands.iter().any(|command| {
            let name = command.name(line);
            !matches!(name, "echo" | "printf" | "exit" | "return")
                && command.words_of(line).iter().any(|word| {
                    ["$?", "PIPESTATUS", "pipestatus", "$status"]
                        .iter()
                        .any(|status| word.contains(status))
                })
        })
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
            "cd" => command
                .words_of(line)
                .iter()
                .any(|word| purpose::is_an_output_folder(word)),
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
    blocks: Vec<Block>,
    /// Somewhere on the line a status is turned round (`!`).
    turned: bool,
    /// Somewhere on the line the shell is told to end when a command fails (`set -e`).
    ends_on_failure: bool,
    /// Somewhere on the line a pipeline is told to fail with any of its commands.
    fails_in_pipes: bool,
}

/// What a block of a line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The line itself.
    Line,
    /// `(…)`
    Subshell,
    /// `{ …; }`
    Braces,
    /// `if … fi`, with its conditions and its branches in it.
    If,
    Condition,
    Branch,
}

/// A part of a line that is one command for what comes after it.
#[derive(Debug, Clone)]
struct Block {
    kind: Kind,
    /// The block it stands in. The line stands in itself.
    around: usize,
    /// Its pipelines.
    start: usize,
    end: usize,
    /// What joins it to what comes after it.
    then: Then,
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
        let only_filters = |pipeline: &Pipeline| {
            pipeline.filters(line, &|command, line| is_filter(command.name(line)))
        };
        let mut read = reading.finish().filter(|read| {
            let mut groups = read.pipelines.iter().filter(|one| one.reads.is_some());
            groups.all(only_filters)
        })?;
        let ends = |one: &Pipeline| one.ends_on_failure(line);
        read.ends_on_failure = read.pipelines.iter().any(ends);
        let says_so =
            |one: &Command| one.name(line) == "set" && one.words_of(line).contains(&"pipefail");
        let mut commands = read.pipelines.iter().flat_map(|one| &one.commands);
        read.fails_in_pipes = commands.any(says_so);
        Some(read)
    }
}

/// A line as far as it is read.
struct Reading {
    pipelines: Vec<Pipeline>,
    /// Every block so far, the line itself first.
    blocks: Vec<Block>,
    /// Those that are open, the innermost last.
    open: Vec<usize>,
    /// The pipeline being read: the commands before the last pipe, and the present one.
    commands: Vec<Command>,
    command: Command,
    errors_too: bool,
    reads: Option<usize>,
    /// The block that ended just now: what comes next belongs to the whole of it.
    closed: Option<usize>,
    led: bool,
    instead: bool,
    turned: bool,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            pipelines: Vec::new(),
            blocks: vec![Block {
                kind: Kind::Line,
                around: 0,
                start: 0,
                end: usize::MAX,
                then: Then::Next,
            }],
            open: vec![0],
            commands: Vec::new(),
            command: Command::default(),
            errors_too: false,
            reads: None,
            closed: None,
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
                let begins = first && self.closed.is_none();
                match word {
                    "}" if first => self.close(Kind::Braces)?,
                    "then" if first => {
                        self.close(Kind::Condition)?;
                        self.open(Kind::Branch);
                    }
                    "elif" if first => {
                        self.close(Kind::Branch)?;
                        self.open(Kind::Condition);
                    }
                    "else" if first => {
                        self.close(Kind::Branch)?;
                        self.open(Kind::Branch);
                    }
                    "fi" if first => {
                        self.close(Kind::Branch)?;
                        self.close(Kind::If)?;
                    }
                    _ if self.closed.is_some() => return None,
                    "{" if begins => self.open(Kind::Braces),
                    "if" if begins => {
                        self.open(Kind::If);
                        self.open(Kind::Condition);
                    }
                    "!" | "time" if begins => {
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
            Token::Redirect(_, Redirect::Copy { fd: 2, from: 1 }) if self.closed.is_some() => {
                self.errors_too = true;
            }
            Token::Redirect(..) if self.closed.is_some() => return None,
            Token::Redirect(span, redirect) => self.command.redirects.push((span, redirect)),
            Token::Pipe { errors_too } => {
                if let Some(block) = self.closed.take() {
                    self.reads = Some(block);
                } else if self.command.is_empty() {
                    return None;
                }
                if self.commands.is_empty() {
                    self.errors_too |= errors_too;
                }
                let command = std::mem::take(&mut self.command);
                self.commands.push(command);
            }
            Token::Then(then) => {
                let ended = self.end_pipeline(then)?;
                let closed = self.closed.take();
                if let Some(block) = closed {
                    self.blocks[block].then = then;
                    self.errors_too = false;
                }
                if ended || closed.is_some() {
                    self.instead = then == Then::Or;
                } else if then != Then::Next {
                    return None;
                }
            }
            Token::Open => {
                // After a word it opens a function's body, after a group nothing at all.
                let begins = self.command.is_empty() && self.commands.is_empty();
                if !begins || self.closed.is_some() {
                    return None;
                }
                self.open(Kind::Subshell);
            }
            Token::Close => {
                self.end_pipeline(Then::Next)?;
                self.close(Kind::Subshell)?;
            }
        }
        Some(())
    }

    /// A block starts here.
    fn open(&mut self, kind: Kind) {
        self.blocks.push(Block {
            kind,
            around: self.open.last().copied().unwrap_or(0),
            start: self.pipelines.len(),
            end: usize::MAX,
            then: Then::Next,
        });
        self.open.push(self.blocks.len() - 1);
        self.closed = None;
        // It is the block that runs instead, with everything in it.
        self.instead = false;
    }

    /// The innermost block ends here, and it is one of this kind. `None`: it is not.
    fn close(&mut self, kind: Kind) -> Option<()> {
        let block = self.open.pop()?;
        let block_is = self.blocks[block].kind == kind;
        self.blocks[block].end = self.pipelines.len();
        self.closed = Some(block);
        // One with nothing in it is not a line of the shell.
        (block_is && self.blocks[block].start < self.pipelines.len()).then_some(())
    }

    /// End the pipeline being read. `Some(false)` when there is none, `None` when its last
    /// pipe leads nowhere.
    fn end_pipeline(&mut self, then: Then) -> Option<bool> {
        if self.command.is_empty() {
            return self.commands.is_empty().then_some(false);
        }
        let mut commands = std::mem::take(&mut self.commands);
        commands.push(std::mem::take(&mut self.command));
        let asks = |block: &usize| self.blocks[*block].kind == Kind::Condition;
        self.pipelines.push(Pipeline {
            start: commands.iter().find_map(Command::start)?,
            end: commands.last()?.end()?,
            errors_too: std::mem::take(&mut self.errors_too),
            reads: self.reads.take(),
            led: std::mem::take(&mut self.led),
            instead: std::mem::take(&mut self.instead),
            asked: self.open.iter().any(asks),
            commands,
            then,
            block: self.open.last().copied()?,
        });
        Some(true)
    }

    /// The line once all of it is read. `None`: something on it is still open.
    fn finish(mut self) -> Option<Reader> {
        self.end_pipeline(Then::Next)?;
        self.blocks[0].end = self.pipelines.len();
        (self.open == [0]).then_some(Reader {
            pipelines: self.pipelines,
            blocks: self.blocks,
            turned: self.turned,
            ends_on_failure: false,
            fails_in_pipes: false,
        })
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
                // The shell joins the two lines. So the word goes on there, or it has ended.
                b'\\' if self.peek(1) == Some(b'\n') => {
                    let joined = &self.bytes[self.at..];
                    let ends = joined.chunks(2).take_while(|two| two == b"\\\n").count() * 2;
                    let ended = |byte: &u8| b" \t\r\n;|&()<>".contains(byte);
                    if joined.get(ends).is_none_or(ended) {
                        break;
                    }
                    self.at += ends;
                }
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
