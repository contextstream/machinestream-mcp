//! Whether a check always comes out the same: one command, run again and again on the same files.
//!
//! A test that fails now and then sends people and agents after a cause that is in none of their
//! changes, and one more run does not tell either. Here the files do not change between the runs.
//! So when some pass and some fail, it is the check that differs, and it is told how often.

use std::sync::Arc;
use std::time::{Duration, Instant};

use mcp_client::frames::Stop;
use serde_json::{json, Value};

use crate::billing::Billing;
use crate::check::{self, CheckResult, CheckSpec, RunOptions};
use crate::engine::Engine;
use crate::format::{self, seconds_text};
use crate::how_it_fails::{failing_part, Signs};
use crate::runlog::RunStore;
use crate::status::one_line;

/// The most runs of one call.
pub const MOST: u64 = 50;
/// The failed tests that are named, before only their number is told.
const NAMED: usize = 10;

/// A command and how its runs came out.
#[derive(Debug, Clone)]
pub struct Report {
    /// So many were asked for.
    pub times: u64,
    /// In their order, all of them on the same files. Only the first that failed has its output.
    pub runs: Vec<CheckResult>,
    /// What failed, the most frequent one first.
    pub failures: Vec<Failed>,
    /// Why there are fewer runs than were asked for.
    pub ended: Option<String>,
    pub took: Duration,
    /// A billed run that cannot be included in the sample.
    excluded: Option<Box<CheckResult>>,
}

/// Something that failed in some of the runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    /// The name of the test, or the first line that says what it was.
    pub name: String,
    pub runs: usize,
    /// The first of them.
    pub run_id: String,
}

/// Run `spec` so many `times`, one after another. `hears` gets a line for each. `Err`: the service
/// did not run it, as the result says.
pub async fn run(
    engine: &Arc<Engine>,
    store: &RunStore,
    spec: &CheckSpec,
    options: RunOptions,
    times: u64,
    hears: &(dyn Fn(String) + Sync),
    stop: Stop,
) -> Result<Report, Box<CheckResult>> {
    let started = Instant::now();
    // An earlier result says nothing new, and this machine is another one.
    let options = RunOptions {
        fresh: true,
        local_fallback: false,
        ..options
    };
    let mut runs: Vec<CheckResult> = Vec::new();
    let mut failures: Vec<Failed> = Vec::new();
    let mut ended = None;
    let mut excluded = None;
    while (runs.len() as u64) < times && !stop.is_set() {
        let waits = || hears(check::IT_WAITS.to_string());
        let run = check::run_in_a_row(engine, store, spec, &options, &stop, &waits);
        let mut result = run.await;
        if !result.ran {
            if runs.is_empty() {
                return Err(Box::new(result));
            }
            if stop.is_set() {
                break;
            }
            let why = result.reason.as_deref().unwrap_or("no reason was given");
            ended = Some(format!("the next one was not run ({why})"));
            break;
        }
        if result.cached
            || result.tree.is_none()
            || runs.first().is_some_and(|first| first.tree != result.tree)
        {
            ended = Some(
                if result.cached {
                    "the service returned a cached result"
                } else if result.tree.is_none() {
                    "the service did not identify the files"
                } else {
                    "the files changed meanwhile"
                }
                .to_string(),
            );
            result.output = String::new();
            excluded = Some(Box::new(result));
            break;
        }
        let failed = failed_in(&result);
        hears(line_of(runs.len() + 1, times, &result, &failed));
        let is_the_first = failures.is_empty() && !failed.is_empty();
        for name in failed {
            match failures.iter_mut().find(|known| known.name == name) {
                Some(known) => known.runs += 1,
                None => failures.push(Failed {
                    name,
                    runs: 1,
                    run_id: result.run_id.clone(),
                }),
            }
        }
        if !is_the_first {
            result.output = String::new();
        }
        runs.push(result);
    }
    if stop.is_set() && (runs.len() as u64) < times {
        ended = Some("it was interrupted".to_string());
    }
    failures.sort_by_key(|failed| std::cmp::Reverse(failed.runs));
    Ok(Report {
        times,
        runs,
        failures,
        ended,
        took: started.elapsed(),
        excluded,
    })
}

/// What failed in a run: the names of the tests, or the first line that says what it was.
fn failed_in(result: &CheckResult) -> Vec<String> {
    if result.passed() != Some(false) {
        return Vec::new();
    }
    if let Some(limit) = result.was_stopped() {
        return vec![format!("stopped by its time limit of {limit} s")];
    }
    let signs = Signs::of(&result.output);
    let names: Vec<String> = signs.tests().map(str::to_string).collect();
    if !names.is_empty() {
        return names;
    }
    let exit = result.exit_code.unwrap_or(1);
    vec![signs.told().unwrap_or_else(|| format!("exit {exit}"))]
}

/// How one run came out, while the others are still to come.
fn line_of(number: usize, times: u64, result: &CheckResult, failed: &[String]) -> String {
    let word = match result.passed() {
        Some(true) => "passes",
        _ => "fails ",
    };
    let took = result.seconds.map(seconds_text).unwrap_or_default();
    let what = match failed {
        [] => String::new(),
        [one] => format!("  {}", one_line(one, 100)),
        [one, more @ ..] => format!("  {} and {} more", one_line(one, 100), more.len()),
    };
    format!("{word}  {number} of {times}, {took}{what}")
}

impl Report {
    fn passes(&self) -> usize {
        let passed = |run: &&CheckResult| run.passed() == Some(true);
        self.runs.iter().filter(passed).count()
    }

    /// Whether it came out in one way only.
    pub fn is_steady(&self) -> bool {
        self.passes() == 0 || self.passes() == self.runs.len()
    }

    pub fn first_failure(&self) -> Option<&CheckResult> {
        self.runs.iter().find(|run| run.passed() == Some(false))
    }

    /// The run that stands for all of them: the first that failed, or the last one.
    pub fn stands_for_it(&self) -> Option<&CheckResult> {
        self.first_failure()
            .or(self.runs.last())
            .or(self.excluded.as_deref())
    }

    /// An incomplete sample cannot establish that all requested runs passed.
    pub fn exit_code(&self) -> i32 {
        match self.first_failure() {
            Some(run) => run.exit_code.unwrap_or(1),
            None if self.ended.is_some() => crate::cli::EXIT_NOT_RUN,
            None => 0,
        }
    }

    pub fn truncated(&self, max: Option<usize>) -> bool {
        self.first_failure().is_some_and(|run| {
            failing_part(&run.output, max.unwrap_or(format::DEFAULT_MAX_OUTPUT_LINES)).truncated
        })
    }

    /// What all of them cost.
    pub fn billing(&self) -> Billing {
        let each = || {
            self.runs
                .iter()
                .map(|run| &run.billing)
                .chain(self.excluded.iter().map(|run| &run.billing))
        };
        let first = each().next().cloned();
        Billing {
            credits_estimated: each().map(|billing| billing.credits_estimated).sum(),
            billable_seconds: each().map(|billing| billing.billable_seconds).sum(),
            ..first.unwrap_or_else(|| Billing::free("not_run_remotely"))
        }
    }

    /// The answer in words. `next`: what an agent does with it.
    pub fn text(&self, max_output_lines: Option<usize>, for_an_agent: bool) -> String {
        let (all, passes) = (self.runs.len(), self.passes());
        let of = self.stands_for_it().and_then(|run| run.at.as_ref());
        let of = of.map_or_else(
            || "exactly the same files".to_string(),
            |at| format!("commit {}", at.text()),
        );
        let runs = |count: usize| match count {
            1 => "1 run".to_string(),
            count => format!("{count} runs"),
        };
        let failed = self.first_failure();
        let mut lines = vec![match (passes, failed) {
            (_, None) if all == 0 => "Incomplete. No fresh result could be counted.".to_string(),
            (_, None) if self.ended.is_some() => format!(
                "Incomplete. {passes} of {} requested runs passed on {of}.",
                self.times
            ),
            (_, None) => format!("Passed in all {} on {of}.", runs(all)),
            (0, Some(run)) => format!(
                "Failed in all {} on {of} (exit {}).",
                runs(all),
                run.exit_code.unwrap_or(1)
            ),
            _ => format!(
                "Passed in {passes} of {} on {of}, so it does not always come out the same.",
                runs(all)
            ),
        }];
        lines.extend(self.took_text());
        if let Some(why) = &self.ended {
            lines.push(format!(
                "{} were asked for, but {why}.",
                runs(self.times as usize)
            ));
        }
        if all == 0 {
            if let Some(cost) = self.billing().credits_estimated.filter(|cost| *cost > 0) {
                lines.push(format!("Estimated cost: {cost} Context Credits."));
            }
        }
        if let Some(run) = failed {
            lines.push(String::new());
            lines.push("What failed, and in how many runs:".to_string());
            let named = self.failures.iter().take(NAMED);
            lines.extend(named.map(|one| {
                let name = one_line(&one.name, 200);
                format!("  {}  {name} (first in run {})", one.runs, one.run_id)
            }));
            let more = self.failures.len().saturating_sub(NAMED);
            if more > 0 {
                lines.push(format!("  and {more} more"));
            }
            let most = max_output_lines.unwrap_or(format::DEFAULT_MAX_OUTPUT_LINES);
            let shown = failing_part(&run.output, most);
            let kept = run.log_path.as_deref().map(|path| {
                let count = format::lines_text(run.output_lines as usize);
                format!(" The whole output ({count}): {path}")
            });
            let kept = kept.unwrap_or_default();
            lines.push(String::new());
            lines.push(match shown.shown {
                0 => format!("The first run that failed is {}.{kept}", run.run_id),
                _ => format!("From the first run that failed, {}.{kept}", run.run_id),
            });
            lines.extend(Some(shown.text).filter(|text| !text.is_empty()));
        }
        lines.push(String::new());
        lines.push(self.next(for_an_agent));
        lines.join("\n")
    }

    fn took_text(&self) -> Option<String> {
        let seconds: Vec<f64> = self.runs.iter().filter_map(|run| run.seconds).collect();
        let least = seconds.iter().copied().reduce(f64::min)?;
        let most = seconds.iter().copied().reduce(f64::max)?;
        let each = match (seconds_text(least), seconds_text(most)) {
            (least, most) if least == most => least,
            (least, most) => format!("{least} to {most}"),
        };
        let all = seconds_text(seconds.iter().sum());
        let cost = self.billing().credits_estimated;
        let cost = cost.filter(|credits| *credits > 0);
        let cost = cost.map(|credits| format!(" Estimated cost: {credits} Context Credits."));
        Some(format!(
            "Each took {each}, all of them {all}.{}",
            cost.unwrap_or_default()
        ))
    }

    fn next(&self, for_an_agent: bool) -> String {
        let again = match for_an_agent {
            true => "the same call",
            false => "the same command",
        };
        match (self.is_steady(), self.first_failure().is_some()) {
            (_, false) if self.ended.is_some() => "Run the check again to finish the sample.".to_string(),
            (_, false) => "No failure was observed. A check that seldom fails may take more runs to show it.".to_string(),
            (true, true) => {
                "Every observed run failed. Inspect the failures and run the check again.".to_string()
            }
            (false, true) => format!(
                "The files were the same, so look for what differs from run to run: time, order, chance, a port, what another test leaves behind. After a repair, {again} shows whether it holds."
            ),
        }
    }

    pub fn structured(&self) -> Value {
        let runs = self.runs.iter().map(|run| {
            json!({"run_id": run.run_id, "exit_code": run.exit_code, "passed": run.passed(), "seconds": run.seconds})
        });
        let failures = self.failures.iter();
        let failures = failures
            .map(|one| json!({"name": one.name, "runs": one.runs, "first_run_id": one.run_id}));
        json!({
            "times": self.times,
            "passed": self.passes(),
            "failed": self.runs.len() - self.passes(),
            "always_the_same": self.ended.is_none().then(|| self.is_steady()),
            "failures": failures.collect::<Vec<_>>(),
            "ended_early": self.ended,
            "wall_seconds": self.took.as_secs_f64(),
            "credits_estimated": self.billing().credits_estimated,
            "runs": runs.collect::<Vec<_>>(),
        })
    }
}

pub fn schema() -> Value {
    json!({"anyOf": [{"type": "null"}, {"type": "object", "properties": {
        "times": {"type": "integer", "description": "So many runs were asked for."},
        "passed": {"type": "integer"},
        "failed": {"type": "integer"},
        "always_the_same": {"type": ["boolean", "null"], "description": "Whether all requested runs passed or all failed. Null for an incomplete sample."},
        "failures": {"type": "array", "description": "What failed, the most frequent first, and in how many runs.", "items": {"type": "object", "properties": {
            "name": {"type": "string"}, "runs": {"type": "integer"}, "first_run_id": {"type": "string"}}}},
        "ended_early": {"anyOf": [{"type": "string"}, {"type": "null"}], "description": "Why there are fewer runs than were asked for."},
        "wall_seconds": {"type": "number"},
        "credits_estimated": {"anyOf": [{"type": "integer"}, {"type": "null"}]},
        "runs": {"type": "array", "items": {"type": "object"}}
    }}], "description": "With `times`: how the runs came out. The other fields are those of the first that failed, or of the last one."})
}
