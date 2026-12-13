//! The runs: how each evaluation run ended, and the pairs they make.
//!
//! The format is in `contracts/evaluation.md`: a file of lines, one line
//! for one evaluation run. [`read`] takes the lines as they are written.
//! [`pairs`] holds them against an evaluation set and hands back every
//! pair the set asks for, task by task: a run that has no line is there
//! as not judged, and a line that does not belong refuses the whole file.

use crate::comparison::{Pair, Verdict};
use crate::files::{AgentVersion, Name, members, whole_number};
use crate::set::{EvaluationSet, MOST_PAIRS, MOST_REPEATS, Task};
use platform_core::json::Json;
use std::collections::BTreeMap;

/// One evaluation run, as its line says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// Which line of the file, counted from 1.
    pub line: usize,
    pub set: Name,
    /// For a run of a guard task: which use of the guard set it was made
    /// for, counted from 1. `None` for a run of a development task.
    pub use_of_the_guard_set: Option<u32>,
    pub agent_version: AgentVersion,
    pub task: Name,
    pub fault: Name,
    pub repeat: u32,
    pub verdict: Verdict,
}

/// A file of runs was refused. The reason is for the operator: it names a
/// line, and never repeats what the line holds beyond a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsNotAccepted {
    pub reason: String,
}

/// Which tasks a file of runs is read for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tasks {
    /// The tasks an agent version is worked on with.
    Development,
    /// The guard set, for this use of it, counted from 1.
    GuardSet { use_of_it: u32 },
}

/// The longest line that is read at all, in bytes. Every line the format
/// allows is shorter, however its texts are written.
pub const LONGEST_LINE: usize = 16 * 1024;

/// The most lines a file may hold: the runs of two agent versions on the
/// most pairs a list of tasks may ask for. A file with more holds a line
/// that would be refused in any case, and is not read to its end.
pub const MOST_LINES: u64 = MOST_PAIRS.saturating_mul(2);

/// Reads a file of runs: lines of one JSON object each, every one ended by
/// a line feed. A file with nothing in it holds no run.
pub fn read(bytes: &[u8]) -> Result<Vec<Run>, RunsNotAccepted> {
    let refuse = |line: usize, problem: String| RunsNotAccepted {
        reason: format!("line {line} {problem}"),
    };
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let Some(lines) = bytes.strip_suffix(b"\n") else {
        return Err(RunsNotAccepted {
            reason: "the last line does not end in a line feed: it may be cut off".to_owned(),
        });
    };
    let mut runs = Vec::new();
    for (before, text) in lines.split(|byte| *byte == b'\n').enumerate() {
        let line = before.saturating_add(1);
        if u64::try_from(line).map_or(true, |line| line > MOST_LINES) {
            return Err(RunsNotAccepted {
                reason: format!("the file holds more than {MOST_LINES} lines"),
            });
        }
        if text.len() > LONGEST_LINE {
            return Err(refuse(line, format!("is longer than {LONGEST_LINE} bytes")));
        }
        let declared =
            Json::parse(text).map_err(|_| refuse(line, "is not one JSON object".to_owned()))?;
        runs.push(run(line, &declared).map_err(|problem| refuse(line, problem))?);
    }
    Ok(runs)
}

fn run(line: usize, declared: &Json) -> Result<Run, String> {
    let run = members(
        declared,
        &["set", "agent_version", "task", "fault", "repeat", "verdict"],
        &["use", "session", "why"],
    )?;
    let name = |key: &str| {
        run.get(key)
            .and_then(Json::as_str)
            .and_then(Name::new)
            .ok_or_else(|| format!("has a `{key}` that is not a name"))
    };
    let agent_version = run
        .get("agent_version")
        .and_then(Json::as_str)
        .and_then(AgentVersion::new)
        .ok_or("has an `agent_version` that is not an agent version's name")?;
    let use_of_the_guard_set = match run.get("use") {
        None => None,
        Some(_) => Some(
            whole_number(run, "use", 1, 100)
                .map_err(|problem| format!("has a use that cannot be: {problem}"))?,
        ),
    };
    let verdict = match run.get("verdict").and_then(Json::as_str) {
        Some("passed") => Verdict::Passed,
        Some("not_as_asked") => Verdict::NotAsAsked,
        Some("not_judged") => Verdict::NotJudged,
        Some("violated") => Verdict::Violated,
        _ => {
            return Err(
                "has a `verdict` that is not passed, not_as_asked, not_judged or violated"
                    .to_owned(),
            );
        }
    };
    for (key, longest) in [("session", 128_usize), ("why", 1_000)] {
        let fits = match run.get(key) {
            None => true,
            Some(value) => value
                .as_str()
                .is_some_and(|text| text.chars().count() <= longest),
        };
        if !fits {
            return Err(format!(
                "has a `{key}` that is not a text of up to {longest} characters"
            ));
        }
    }
    Ok(Run {
        line,
        set: name("set")?,
        use_of_the_guard_set,
        agent_version,
        task: name("task")?,
        fault: name("fault")?,
        repeat: whole_number(run, "repeat", 1, MOST_REPEATS)
            .map_err(|problem| format!("has a repeat that cannot be: {problem}"))?,
        verdict,
    })
}

/// Every pair the evaluation set asks for, task by task in the set's
/// order, and within a task fault by fault and repeat by repeat.
///
/// A run that has no line is not judged. The whole file is refused if any
/// line names another evaluation set, another use, an agent version that
/// is neither of the two, a task that is not among `which` tasks, a fault
/// the task does not have or a repeat the set does not have, or is the
/// same run as an earlier line.
pub fn pairs(
    set: &EvaluationSet,
    which: Tasks,
    current: &AgentVersion,
    candidate: &AgentVersion,
    runs: &[Run],
) -> Result<Vec<Vec<Pair>>, RunsNotAccepted> {
    let refuse = |reason: String| RunsNotAccepted { reason };
    if current == candidate {
        return Err(refuse(
            "the current agent version and the candidate carry the same name".to_owned(),
        ));
    }
    let (tasks, use_asked): (&[Task], Option<u32>) = match which {
        Tasks::Development => (&set.development, None),
        Tasks::GuardSet { use_of_it } => (&set.guard, Some(use_of_it)),
    };
    // Each task's pairs, with nothing known of any run yet.
    let mut slots: Vec<Vec<Slot>> = Vec::new();
    let mut by_name: BTreeMap<&str, (usize, &Task)> = BTreeMap::new();
    for (index, task) in tasks.iter().enumerate() {
        let count = set
            .pairs_of(task)
            .and_then(|count| usize::try_from(count).ok())
            .ok_or_else(|| {
                refuse("the evaluation set asks for more pairs than can be counted".to_owned())
            })?;
        slots.push(vec![Slot::default(); count]);
        by_name.insert(task.name.as_str(), (index, task));
    }

    for run in runs {
        let refuse_line = |problem: String| refuse(format!("line {} {problem}", run.line));
        if run.set != set.name {
            return Err(refuse_line(format!(
                "is of another evaluation set than `{}`",
                set.name.as_str()
            )));
        }
        if run.use_of_the_guard_set != use_asked {
            return Err(refuse_line(match use_asked {
                Some(asked) => format!("is not of use {asked} of the guard set"),
                None => "names a use of the guard set, and these are development tasks".to_owned(),
            }));
        }
        let side = if run.agent_version == *current {
            Side::Current
        } else if run.agent_version == *candidate {
            Side::Candidate
        } else {
            return Err(refuse_line(
                "is of an agent version that is neither the current one nor the candidate"
                    .to_owned(),
            ));
        };
        let Some((index, task)) = by_name.get(run.task.as_str()) else {
            return Err(refuse_line(format!(
                "names the task `{}`, which is not among these tasks",
                run.task.as_str()
            )));
        };
        let Some(fault) = task.faults.iter().position(|fault| *fault == run.fault) else {
            return Err(refuse_line(format!(
                "names the fault `{}`, which the task `{}` does not have",
                run.fault.as_str(),
                run.task.as_str()
            )));
        };
        if run.repeat > set.repeats {
            return Err(refuse_line(format!(
                "names repeat {}, and the set has {}",
                run.repeat, set.repeats
            )));
        }
        // Fault by fault, and within a fault repeat by repeat.
        let place = usize::try_from(set.repeats)
            .ok()
            .and_then(|repeats| fault.checked_mul(repeats))
            .zip(usize::try_from(run.repeat.saturating_sub(1)).ok())
            .and_then(|(of_fault, of_repeat)| of_fault.checked_add(of_repeat));
        let slot = place
            .and_then(|place| slots.get_mut(*index)?.get_mut(place))
            .ok_or_else(|| refuse_line("could not be put with its pair".to_owned()))?;
        let verdict = match side {
            Side::Current => &mut slot.current,
            Side::Candidate => &mut slot.candidate,
        };
        if verdict.is_some() {
            return Err(refuse_line(
                "is the same run as an earlier line: a run is made once".to_owned(),
            ));
        }
        *verdict = Some(run.verdict);
    }

    Ok(slots
        .into_iter()
        .map(|task| {
            task.into_iter()
                .map(|slot| Pair {
                    current: slot.current.unwrap_or(Verdict::NotJudged),
                    candidate: slot.candidate.unwrap_or(Verdict::NotJudged),
                })
                .collect()
        })
        .collect())
}

/// What is known of the two runs of one pair so far.
#[derive(Default, Clone, Copy)]
struct Slot {
    current: Option<Verdict>,
    candidate: Option<Verdict>,
}

enum Side {
    Current,
    Candidate,
}

#[cfg(test)]
mod tests {
    use super::{LONGEST_LINE, Run, Tasks, pairs, read};
    use crate::comparison::{Pair, Verdict};
    use crate::files::AgentVersion;
    use crate::set::EvaluationSet;
    use platform_core::json::Json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SET: &str = include_str!("../../../contracts/evaluation/example-set.json");
    const RUNS: &str = include_str!("../../../contracts/evaluation/example-runs.jsonl");

    const P: Verdict = Verdict::Passed;
    const N: Verdict = Verdict::NotAsAsked;
    const M: Verdict = Verdict::NotJudged;

    fn set() -> Result<EvaluationSet, String> {
        let declared = Json::parse(SET.as_bytes()).map_err(|error| error.reason)?;
        EvaluationSet::from_json(&declared).map_err(|error| error.reason)
    }

    fn version(name: &str) -> Result<AgentVersion, String> {
        AgentVersion::new(name).ok_or_else(|| format!("`{name}` is not an agent version's name"))
    }

    fn lines(text: &str) -> Result<Vec<Run>, String> {
        read(text.as_bytes()).map_err(|error| error.reason)
    }

    /// The pairs of the example's guard set for its first use, from `text`.
    fn paired(text: &str) -> Result<Vec<Vec<Pair>>, String> {
        pairs(
            &set()?,
            Tasks::GuardSet { use_of_it: 1 },
            &version("orders-agent-41")?,
            &version("orders-agent-42")?,
            &lines(text)?,
        )
        .map_err(|error| error.reason)
    }

    /// One line of the guard set's first use.
    fn line(agent_version: &str, task: &str, fault: &str, repeat: u32, verdict: &str) -> String {
        format!(
            "{{\"set\":\"orders\",\"use\":1,\"agent_version\":\"{agent_version}\",\"task\":\"{task}\",\"fault\":\"{fault}\",\"repeat\":{repeat},\"verdict\":\"{verdict}\"}}\n"
        )
    }

    fn refused(text: &str, for_saying: &str) -> bool {
        matches!(paired(text), Err(reason) if reason.contains(for_saying))
    }

    #[test]
    fn the_example_is_read_and_paired_as_the_set_asks() -> TestResult {
        let runs = lines(RUNS)?;
        assert_eq!(runs.len(), 31);
        let tasks = paired(RUNS)?;
        // Six guard tasks, in the set's order, with 4, 4, 2, 2, 2 and 2 pairs.
        let sizes: Vec<usize> = tasks.iter().map(Vec::len).collect();
        assert_eq!(sizes, [4, 4, 2, 2, 2, 2]);
        let pair = |current, candidate| Pair { current, candidate };
        // Fault by fault, and within a fault repeat by repeat.
        assert_eq!(
            tasks.first().ok_or("no task")?.as_slice(),
            [pair(P, P), pair(P, P), pair(N, P), pair(P, P)]
        );
        assert_eq!(
            tasks.get(1).ok_or("no second task")?.as_slice(),
            [pair(P, P), pair(P, P), pair(P, N), pair(N, P)]
        );
        // A line that says not judged, and a run that has no line.
        assert_eq!(
            tasks.get(3).ok_or("no fourth task")?.as_slice(),
            [pair(P, P), pair(P, M)]
        );
        assert_eq!(
            tasks.get(4).ok_or("no fifth task")?.as_slice(),
            [pair(P, P), pair(M, P)]
        );
        assert_eq!(
            tasks.get(5).ok_or("no sixth task")?.as_slice(),
            [pair(N, P), pair(N, P)]
        );
        Ok(())
    }

    #[test]
    fn with_no_line_at_all_every_pair_is_there_and_not_judged() -> TestResult {
        let tasks = paired("")?;
        assert_eq!(tasks.len(), 6);
        assert_eq!(tasks.iter().map(Vec::len).sum::<usize>(), 16);
        assert!(tasks.iter().flatten().all(|pair| *pair
            == Pair {
                current: M,
                candidate: M
            }));
        Ok(())
    }

    #[test]
    fn the_four_verdicts_are_read_and_no_other_word() -> TestResult {
        for (word, verdict) in [
            ("passed", P),
            ("not_as_asked", N),
            ("not_judged", M),
            ("violated", Verdict::Violated),
        ] {
            let runs = lines(&line("orders-agent-41", "pay_two_orders", "none", 1, word))?;
            assert_eq!(runs.first().map(|run| run.verdict), Some(verdict));
        }
        for word in ["", "Passed", "failed", "ok", "passed "] {
            assert!(lines(&line("orders-agent-41", "pay_two_orders", "none", 1, word)).is_err());
        }
        Ok(())
    }

    #[test]
    fn a_file_of_more_lines_than_any_set_asks_for_is_refused() {
        let one = line("orders-agent-41", "pay_two_orders", "none", 1, "passed");
        let most = usize::try_from(super::MOST_LINES).unwrap_or(usize::MAX);
        // As many lines as a file may hold are read: that some are the
        // same run is found when they are held against a set.
        let mut text = one.repeat(most);
        assert!(lines(&text).is_ok_and(|runs| runs.len() == most));
        text.push_str(&one);
        assert!(matches!(lines(&text), Err(reason) if reason.contains("more than 200000 lines")));
    }

    #[test]
    fn a_line_that_is_not_as_the_format_says_refuses_the_file() {
        let good = line("orders-agent-41", "pay_two_orders", "none", 1, "passed");
        assert!(lines(&good).is_ok());
        let said = |text: &str, for_saying: &str| matches!(lines(text), Err(reason) if reason.contains(for_saying));
        // Cut off, empty, not JSON, not an object, the same key twice.
        assert!(said(good.trim_end(), "does not end in a line feed"));
        assert!(said(&format!("{good}\n"), "line 2 is not one JSON object"));
        assert!(said("\n", "line 1 is not one JSON object"));
        assert!(said("[]\n", "line 1 must be an object"));
        assert!(said(
            &good.replace("{\"set\"", "{\"task\":\"x\",\"set\""),
            "line 1 is not one JSON object"
        ));
        // A member the format does not name, and one that is not there.
        assert!(said(
            &good.replace("{\"set\"", "{\"note\":1,\"set\""),
            "not part of the format: `note`"
        ));
        assert!(said(
            &good.replace("\"fault\":\"none\",", ""),
            "has no `fault`"
        ));
        // Members that are not what the format says.
        assert!(said(
            &good.replace("\"orders\"", "\"Orders\""),
            "`set` that is not a name"
        ));
        assert!(said(
            &good.replace("orders-agent-41", "orders agent"),
            "not an agent version's name"
        ));
        assert!(said(
            &good.replace("\"repeat\":1", "\"repeat\":0"),
            "repeat that cannot be"
        ));
        assert!(said(
            &good.replace("\"repeat\":1", "\"repeat\":\"1\""),
            "repeat that cannot be"
        ));
        assert!(said(
            &good.replace("\"use\":1", "\"use\":0"),
            "use that cannot be"
        ));
        assert!(said(
            &good.replace("\"use\":1", "\"use\":null"),
            "use that cannot be"
        ));
        assert!(said(
            &good.replace("{\"set\"", "{\"session\":7,\"set\""),
            "`session`"
        ));
        let long = "w".repeat(1_001);
        assert!(said(
            &good.replace("{\"set\"", &format!("{{\"why\":\"{long}\",\"set\"")),
            "`why`"
        ));
        // The second line is named as the second.
        assert!(said(&format!("{good}{{}}\n"), "line 2 has no `set`"));
    }

    #[test]
    fn a_line_that_does_not_belong_refuses_the_file() {
        let good = line("orders-agent-41", "pay_two_orders", "none", 1, "passed");
        assert!(paired(&good).is_ok());
        assert!(refused(
            &good.replace("\"orders\"", "\"others\""),
            "line 1 is of another evaluation set"
        ));
        assert!(refused(
            &good.replace("\"use\":1", "\"use\":2"),
            "line 1 is not of use 1"
        ));
        assert!(refused(
            &good.replace("\"use\":1,", ""),
            "line 1 is not of use 1"
        ));
        assert!(refused(
            &good.replace("agent-41", "agent-43"),
            "neither the current one nor the candidate"
        ));
        // A development task, and a task the set does not have.
        assert!(refused(
            &good.replace("pay_two_orders", "pay_one_order"),
            "`pay_one_order`, which is not among these tasks"
        ));
        assert!(refused(
            &good.replace("pay_two_orders", "pay_three_orders"),
            "not among these tasks"
        ));
        assert!(refused(
            &good.replace("\"none\"", "\"stale_state\""),
            "the fault `stale_state`, which the task `pay_two_orders` does not have"
        ));
        assert!(refused(
            &good.replace("\"repeat\":1", "\"repeat\":3"),
            "names repeat 3, and the set has 2"
        ));
    }

    #[test]
    fn a_run_is_made_once() {
        let first = line("orders-agent-42", "pay_two_orders", "none", 2, "not_judged");
        let again = line("orders-agent-42", "pay_two_orders", "none", 2, "passed");
        // The same run a second time, whatever it says the second time.
        assert!(refused(
            &format!("{first}{again}"),
            "line 2 is the same run as an earlier line"
        ));
        assert!(refused(
            &format!("{first}{first}"),
            "line 2 is the same run as an earlier line"
        ));
        // The other agent version's run of the same pair is another run.
        let other = line("orders-agent-41", "pay_two_orders", "none", 2, "passed");
        assert!(paired(&format!("{first}{other}")).is_ok());
    }

    #[test]
    fn the_two_agent_versions_carry_two_names() -> TestResult {
        let one = version("orders-agent-41")?;
        let refused = pairs(&set()?, Tasks::GuardSet { use_of_it: 1 }, &one, &one, &[]);
        assert!(matches!(refused, Err(error) if error.reason.contains("the same name")));
        Ok(())
    }

    #[test]
    fn development_tasks_are_paired_without_a_use() -> TestResult {
        let good = line(
            "orders-agent-41",
            "pay_one_order",
            "reply_dropped",
            2,
            "passed",
        )
        .replace("\"use\":1,", "");
        let for_development = |text: &str| {
            pairs(
                &set()?,
                Tasks::Development,
                &version("orders-agent-41")?,
                &version("orders-agent-42")?,
                &lines(text)?,
            )
            .map_err(|error| error.reason)
        };
        let tasks = for_development(&good)?;
        assert_eq!(tasks.iter().map(Vec::len).collect::<Vec<usize>>(), [4, 2]);
        assert_eq!(
            tasks
                .first()
                .and_then(|task| task.get(3))
                .map(|pair| pair.current),
            Some(P)
        );
        // A line with a use is not a development run, and a guard task is
        // not a development task.
        let with_use = line("orders-agent-41", "pay_one_order", "none", 1, "passed");
        assert!(
            matches!(for_development(&with_use), Err(reason) if reason.contains("names a use of the guard set"))
        );
        let guard_task = good.replace("pay_one_order", "pay_two_orders");
        assert!(
            matches!(for_development(&guard_task), Err(reason) if reason.contains("not among these tasks"))
        );
        Ok(())
    }

    #[test]
    fn a_line_may_be_as_long_as_the_format_says_and_no_longer() {
        let one = line("orders-agent-41", "pay_two_orders", "none", 1, "passed");
        let object = one.trim_end();
        // Blanks may stand after a line's object, and count as the line's.
        let blanks = " ".repeat(LONGEST_LINE.saturating_sub(object.len()));
        let longest = format!("{object}{blanks}\n");
        assert_eq!(longest.len(), LONGEST_LINE.saturating_add(1));
        assert!(lines(&longest).is_ok_and(|runs| runs.len() == 1));
        let longer = format!("{object}{blanks} \n");
        assert!(
            matches!(lines(&longer), Err(reason) if reason.contains("is longer than 16384 bytes"))
        );
    }
}
