//! Two families of numbers from the evaluation files: reliability and
//! experiments.
//!
//! They are counted from the runs of two agent versions on the
//! development tasks of an evaluation set, paired as
//! `platform_evaluation::runs::pairs` pairs them, and from the journal of
//! the guard set's uses (`contracts/evaluation.md`).
//!
//! **A share here is a share of tasks.** The runs of one task hang
//! together, since an easy task is easy every time, so a run is never
//! the unit: runs are given as plain counts.
//!
//! **A run that was not judged is not known,** and neither is a run in
//! which a rule of the platform's did not hold: that says nothing of the
//! agent. Neither is a pass or a failing. So a task is said to have passed
//! in every run only if every run of it was judged and passed, and said
//! not to have only if a run of it was judged not as asked. Otherwise it
//! is not known, and the interval is the wider for it. The runs by
//! verdict count each kind apart.
//!
//! **The guard set is not looked at.** Its runs are for the release gate,
//! and every look at them is a use the journal must hold. Of the guard
//! set, only what the journal says is shown.

use crate::number::{Difference, Family, Figure, NotShown, Number, Share};
use platform_evaluation::comparison::{Pair, Verdict};
use platform_evaluation::files::AgentVersion;
use platform_evaluation::gate::Decision;
use platform_evaluation::journal::Journal;
use platform_evaluation::set::EvaluationSet;
use std::collections::{BTreeMap, BTreeSet};

/// The evaluation runs of two agent versions on the development tasks.
pub struct Evaluation<'a> {
    pub set: &'a EvaluationSet,
    pub current: &'a AgentVersion,
    pub candidate: &'a AgentVersion,
    /// For each development task of the set, in the set's order, every
    /// pair the set asks of it, as `platform_evaluation::runs::pairs`
    /// gives them: fault by fault, and within a fault repeat by repeat.
    pub tasks: &'a [Vec<Pair>],
}

/// One of the two agent versions.
#[derive(Clone, Copy)]
enum Side {
    Current,
    Candidate,
}

impl Side {
    fn of(self, pair: &Pair) -> Verdict {
        match self {
            Side::Current => pair.current,
            Side::Candidate => pair.candidate,
        }
    }
}

/// Whether one run passed, if anyone could say. A run in which a rule
/// of the platform's did not hold could have gone either way for the
/// agent.
fn passed(verdict: Verdict) -> Option<bool> {
    match verdict {
        Verdict::Passed => Some(true),
        Verdict::NotAsAsked => Some(false),
        Verdict::NotJudged | Verdict::Violated => None,
    }
}

/// Whether every run passed: yes only if there is a run and each was
/// judged and passed, no as soon as one was judged not as asked.
fn passed_every_run(runs: &[Verdict]) -> Option<bool> {
    if runs.iter().any(|run| passed(*run) == Some(false)) {
        Some(false)
    } else if !runs.is_empty() && runs.iter().all(|run| passed(*run) == Some(true)) {
        Some(true)
    } else {
        None
    }
}

/// Whether at least one run passed: no only if there is a run and each
/// was judged not as asked.
fn passed_a_run(runs: &[Verdict]) -> Option<bool> {
    if runs.iter().any(|run| passed(*run) == Some(true)) {
        Some(true)
    } else if !runs.is_empty() && runs.iter().all(|run| passed(*run) == Some(false)) {
        Some(false)
    } else {
        None
    }
}

/// The share of tasks for which something holds, where each task says
/// that it does, that it does not, or nothing.
fn share_of_tasks(tasks: impl Iterator<Item = Option<bool>>) -> Option<Share> {
    let (mut hits, mut counted, mut not_known) = (0_u32, 0_u32, 0_u32);
    for task in tasks {
        match task {
            Some(true) => {
                hits = hits.checked_add(1)?;
                counted = counted.checked_add(1)?;
            }
            Some(false) => counted = counted.checked_add(1)?,
            None => not_known = not_known.checked_add(1)?,
        }
    }
    Share::of(hits, counted, not_known)
}

/// Reliability: on how many tasks an agent version does what is asked,
/// and on how many it does so every time.
pub fn reliability(evaluation: &Evaluation) -> Family {
    let mut numbers = Vec::new();
    let versions = [
        (Side::Current, evaluation.current),
        (Side::Candidate, evaluation.candidate),
    ];
    let repeats = usize::try_from(evaluation.set.repeats).unwrap_or(usize::MAX);

    for (side, version) in versions {
        let runs_of =
            |pairs: &[Pair]| -> Vec<Verdict> { pairs.iter().map(|pair| side.of(pair)).collect() };
        let every_run = share_of_tasks(
            evaluation
                .tasks
                .iter()
                .map(|pairs| passed_every_run(&runs_of(pairs))),
        );
        let a_run = share_of_tasks(
            evaluation
                .tasks
                .iter()
                .map(|pairs| passed_a_run(&runs_of(pairs))),
        );
        if let Some(share) = every_run {
            numbers.push(
                Number::new(
                    "tasks_passed_in_every_run",
                    "The share of development tasks that the agent version passed in every run of them, with every fault planned around them. A task with a run that was not judged, or in which a rule of the platform's did not hold, and none judged not as asked, is not known.",
                    Figure::Share(share),
                )
                .about(version.as_str()),
            );
        }
        if let Some(share) = a_run {
            numbers.push(
                Number::new(
                    "tasks_passed_in_a_run",
                    "The share of development tasks that the agent version passed in at least one run of them. A task with no run passed, and a run that was not judged or in which a rule of the platform's did not hold, is not known.",
                    Figure::Share(share),
                )
                .about(version.as_str()),
            );
        }

        // The runs with one fault planned around them, of the tasks that
        // have that fault. A task's pairs come fault by fault. Each task is
        // looked at once, whatever the number of faults.
        let mut by_fault: BTreeMap<&str, Vec<Option<bool>>> = BTreeMap::new();
        for (task, pairs) in evaluation.set.development.iter().zip(evaluation.tasks) {
            let mut seen = BTreeSet::new();
            for (place, fault) in task.faults.iter().enumerate() {
                if !seen.insert(fault.as_str()) {
                    continue;
                }
                let runs = place
                    .checked_mul(repeats)
                    .and_then(|from| pairs.get(from..from.checked_add(repeats)?))
                    .unwrap_or(&[]);
                by_fault
                    .entry(fault.as_str())
                    .or_default()
                    .push(passed_every_run(&runs_of(runs)));
            }
        }
        for (fault, with_the_fault) in &by_fault {
            if let Some(share) = share_of_tasks(with_the_fault.iter().copied()) {
                numbers.push(
                    Number::new(
                        "tasks_passed_in_every_run_with_the_fault",
                        "Of the development tasks that have this fault planned around them, the share that the agent version passed in every run made with it. A task with such a run that was not judged, or in which a rule of the platform's did not hold, and none judged not as asked, is not known. `none` is the name for no fault.",
                        Figure::Share(share),
                    )
                    .about(&format!("{}, fault {fault}", version.as_str())),
                );
            }
        }

        let mut by_verdict = [0_u64; 4];
        for verdict in evaluation.tasks.iter().flatten().map(|pair| side.of(pair)) {
            let place = match verdict {
                Verdict::Passed => 0,
                Verdict::NotAsAsked => 1,
                Verdict::NotJudged => 2,
                Verdict::Violated => 3,
            };
            if let Some(count) = by_verdict.get_mut(place) {
                *count = count.saturating_add(1);
            }
        }
        let names = ["passed", "not_as_asked", "not_judged", "violated"];
        numbers.push(
            Number::new(
                "runs_by_verdict",
                "The agent version's evaluation runs on the development tasks by how they were judged. A run the set asks for that has no line is not judged. Runs are a count and no share: the runs of one task hang together.",
                Figure::Counts(names.iter().map(|name| (*name).to_owned()).zip(by_verdict).collect()),
            )
            .about(version.as_str()),
        );
    }

    Family {
        name: "reliability",
        numbers,
        lacks: Vec::new(),
        not_shown: vec![NotShown {
            what: "Success by the number of steps a run took.",
            why: "An evaluation run's line holds its verdict and no count of steps.".to_owned(),
        }],
    }
}

/// How the candidate did on one task beside the current agent version.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lead {
    Ahead,
    Behind,
    Even,
    NotKnown,
}

/// The candidate is ahead on a task if it passed more of the task's runs
/// than the current agent version did, pair by pair. A pair with a run
/// that was not judged, or in which a rule of the platform's did not
/// hold, could have gone either way, so the task's lead is known only if
/// those pairs could not change it.
fn lead(pairs: &[Pair]) -> Lead {
    // The least and the most the candidate can be ahead by, over the pairs.
    let (mut least, mut most) = (0_i64, 0_i64);
    for pair in pairs {
        let (current, candidate) = (passed(pair.current), passed(pair.candidate));
        let low = |run: Option<bool>| i64::from(run == Some(true));
        let high = |run: Option<bool>| i64::from(run != Some(false));
        least = least.saturating_add(low(candidate).saturating_sub(high(current)));
        most = most.saturating_add(high(candidate).saturating_sub(low(current)));
    }
    if pairs.is_empty() {
        Lead::NotKnown
    } else if least > 0 {
        Lead::Ahead
    } else if most < 0 {
        Lead::Behind
    } else if least == 0 && most == 0 {
        Lead::Even
    } else {
        Lead::NotKnown
    }
}

/// Experiments: how two agent versions differ on the same tasks, and what
/// the release gate has answered.
pub fn experiments(evaluation: Option<&Evaluation>, journal: Option<&Journal>) -> Family {
    let mut numbers = Vec::new();
    if let Some(evaluation) = evaluation {
        let about = format!(
            "{} against {}",
            evaluation.candidate.as_str(),
            evaluation.current.as_str()
        );
        let leads: Vec<Lead> = evaluation.tasks.iter().map(|pairs| lead(pairs)).collect();
        let count = |which: Lead| {
            u32::try_from(leads.iter().filter(|lead| **lead == which).count()).unwrap_or(u32::MAX)
        };
        let (ahead, behind, even, not_known) = (
            count(Lead::Ahead),
            count(Lead::Behind),
            count(Lead::Even),
            count(Lead::NotKnown),
        );
        if let Some(difference) = Difference::of(ahead, behind, even, not_known) {
            numbers.push(
                Number::new(
                    "tasks_ahead_less_tasks_behind",
                    "The share of development tasks on which the candidate passed more runs than the current agent version, less the share on which it passed fewer. The two made the same runs: the same task, fault and repeat. A task is not known if runs that were not judged, or in which a rule of the platform's did not hold, could change which of the two is ahead on it.",
                    Figure::Difference(difference),
                )
                .about(&about),
            );
        }
        let (mut both_judged, mut not_both) = (0_u64, 0_u64);
        for pair in evaluation.tasks.iter().flatten() {
            if passed(pair.current).is_some() && passed(pair.candidate).is_some() {
                both_judged = both_judged.saturating_add(1);
            } else {
                not_both = not_both.saturating_add(1);
            }
        }
        numbers.push(
            Number::new(
                "pairs_by_what_was_judged",
                "Pairs of runs, one of each agent version, alike in task, fault and repeat.",
                Figure::Counts(vec![
                    ("both_runs_judged".to_owned(), both_judged),
                    ("a_run_not_judged".to_owned(), not_both),
                ]),
            )
            .about(&about),
        );
    }

    if let Some(journal) = journal {
        let uses = journal.uses();
        let mut decisions = vec![
            ("promote".to_owned(), 0_u64),
            ("hold_back".to_owned(), 0),
            ("not_decided".to_owned(), 0),
        ];
        let mut reasons = std::collections::BTreeMap::<&'static str, u64>::new();
        for one in uses {
            let place = match one.decided {
                Some(Decision::Promote) => 0,
                Some(Decision::HoldBack(why)) => {
                    let count = reasons.entry(why.word()).or_insert(0);
                    *count = count.saturating_add(1);
                    1
                }
                None => 2,
            };
            if let Some((_, count)) = decisions.get_mut(place) {
                *count = count.saturating_add(1);
            }
        }
        numbers.push(Number::new(
            "uses_of_the_guard_set",
            "How often the guard set has been used: each use puts one candidate before the release gate, once.",
            Figure::Count(u64::try_from(uses.len()).unwrap_or(u64::MAX)),
        ));
        numbers.push(Number::new(
            "uses_by_decision",
            "The uses of the guard set by what the release gate answered.",
            Figure::Counts(decisions),
        ));
        numbers.push(Number::new(
            "held_back_by_reason",
            "The uses in which the candidate was held back, by the reason.",
            Figure::Counts(
                reasons
                    .into_iter()
                    .map(|(why, count)| (why.to_owned(), count))
                    .collect(),
            ),
        ));
        if let Some(last) = uses.last() {
            let answer = match last.decided {
                Some(Decision::Promote) => "promote".to_owned(),
                Some(Decision::HoldBack(why)) => format!("hold_back: {}", why.word()),
                None => "not_decided".to_owned(),
            };
            numbers.push(
                Number::new(
                    "the_last_use",
                    "What the release gate answered in the last use of the guard set.",
                    Figure::Word(answer),
                )
                .about(&format!(
                    "{} against {}, asked {}",
                    last.candidate.as_str(),
                    last.current.as_str(),
                    last.question.word()
                )),
            );
        }
    }

    let mut lacks = Vec::new();
    if evaluation.is_none() {
        lacks.push("No evaluation runs were handed over, so nothing is said of how two agent versions differ.".to_owned());
    }
    if journal.is_none() {
        lacks.push(
            "No journal was handed over, so nothing is said of the guard set's uses.".to_owned(),
        );
    }
    Family {
        name: "experiments",
        numbers,
        lacks,
        not_shown: vec![
            NotShown {
                what: "How the candidate did on the guard set.",
                why: "Its runs are for the release gate, and looking at them is a use of the guard set. Only the gate's answer is shown, from the journal.".to_owned(),
            },
            NotShown {
                what: "The difference in the share of runs passed.",
                why: "`evaluate compare` gives it, with an interval that holds about 95 times in 100 and not at least.".to_owned(),
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Verdict::{NotAsAsked, NotJudged, Passed, Violated};

    #[test]
    fn a_task_passed_every_run_only_if_each_was_judged_and_passed() {
        assert_eq!(passed_every_run(&[Passed, Passed]), Some(true));
        assert_eq!(passed_every_run(&[Passed, NotAsAsked]), Some(false));
        // One failing settles it, whatever was not judged.
        assert_eq!(passed_every_run(&[NotJudged, NotAsAsked]), Some(false));
        // Without one, a run not judged leaves it open.
        assert_eq!(passed_every_run(&[Passed, NotJudged]), None);
        assert_eq!(passed_every_run(&[Passed, Violated]), None);
        // No run at all is not a task passed.
        assert_eq!(passed_every_run(&[]), None);
    }

    #[test]
    fn a_task_passed_a_run_as_soon_as_one_passed() {
        assert_eq!(passed_a_run(&[NotAsAsked, Passed]), Some(true));
        assert_eq!(passed_a_run(&[NotJudged, Passed]), Some(true));
        assert_eq!(passed_a_run(&[NotAsAsked, NotAsAsked]), Some(false));
        assert_eq!(passed_a_run(&[NotAsAsked, NotJudged]), None);
        assert_eq!(passed_a_run(&[]), None);
    }

    fn pair(current: Verdict, candidate: Verdict) -> Pair {
        Pair { current, candidate }
    }

    #[test]
    fn the_lead_on_a_task_is_known_only_if_what_was_not_judged_cannot_change_it() {
        assert!(lead(&[pair(NotAsAsked, Passed), pair(Passed, Passed)]) == Lead::Ahead);
        assert!(lead(&[pair(Passed, NotAsAsked)]) == Lead::Behind);
        assert!(lead(&[pair(Passed, Passed), pair(NotAsAsked, NotAsAsked)]) == Lead::Even);
        assert!(lead(&[pair(Passed, NotAsAsked), pair(NotAsAsked, Passed)]) == Lead::Even);
        // Ahead by two, and one pair open: it stays ahead whatever that
        // pair was.
        assert!(
            lead(&[
                pair(NotAsAsked, Passed),
                pair(NotAsAsked, Passed),
                pair(NotJudged, NotJudged)
            ]) == Lead::Ahead
        );
        // Ahead by one, and one pair open: it could be even.
        assert!(lead(&[pair(NotAsAsked, Passed), pair(NotJudged, NotJudged)]) == Lead::NotKnown);
        // A pair whose judged run leaves only one way to go: the current
        // agent version passed, so the candidate can be even or behind,
        // and the pair before put it ahead by one.
        assert!(lead(&[pair(NotAsAsked, Passed), pair(Passed, NotJudged)]) == Lead::NotKnown);
        // The candidate passed and the other run is open: ahead or even,
        // never behind, and with one pair ahead it is ahead.
        assert!(lead(&[pair(NotAsAsked, Passed), pair(NotJudged, Passed)]) == Lead::Ahead);
        assert!(lead(&[pair(Violated, Passed)]) == Lead::NotKnown);
        assert!(lead(&[]) == Lead::NotKnown);
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A set of four development tasks, two runs of each with each fault.
    /// The first task has a second fault planned around it.
    const SET: &str = r#"{
        "evaluation_set_version": 1,
        "name": "orders",
        "repeats": 2,
        "development": [
            { "task": "pay", "faults": ["none", "reply_dropped"] },
            { "task": "refund", "faults": ["none"] },
            { "task": "look_up", "faults": ["none"] },
            { "task": "cancel", "faults": ["none"] }
        ],
        "guard": [
            { "task": "pay_two", "faults": ["none"] },
            { "task": "refund_two", "faults": ["none"] }
        ],
        "gate": {
            "error_rate_per_thousand": 50,
            "uses": 2,
            "fewest_tasks": 2,
            "most_not_judged_per_thousand": 200,
            "margin_per_thousand": 100
        }
    }"#;

    fn run(version: &str, task: &str, fault: &str, repeat: u32, verdict: &str) -> String {
        format!(
            r#"{{"set":"orders","agent_version":"{version}","task":"{task}","fault":"{fault}","repeat":{repeat},"verdict":"{verdict}"}}"#
        ) + "\n"
    }

    /// The runs of two agent versions. `v1` passes `pay` with no fault
    /// and fails it once when a reply is dropped, passes `refund`, fails
    /// `look_up`, and has one run of `cancel` that was never made. `v2`
    /// passes everything it ran, and one of its runs was not judged.
    fn runs() -> String {
        let mut lines = String::new();
        for repeat in [1, 2] {
            lines += &run("v1", "pay", "none", repeat, "passed");
            lines += &run("v2", "pay", "none", repeat, "passed");
            lines += &run("v2", "pay", "reply_dropped", repeat, "passed");
            lines += &run("v1", "refund", "none", repeat, "passed");
            lines += &run("v2", "refund", "none", repeat, "passed");
            lines += &run("v1", "look_up", "none", repeat, "not_as_asked");
            lines += &run("v2", "look_up", "none", repeat, "passed");
        }
        lines += &run("v1", "pay", "reply_dropped", 1, "passed");
        lines += &run("v1", "pay", "reply_dropped", 2, "not_as_asked");
        lines += &run("v1", "cancel", "none", 1, "passed");
        lines += &run("v2", "cancel", "none", 1, "passed");
        lines += &run("v2", "cancel", "none", 2, "not_judged");
        lines
    }

    fn version(name: &str) -> Result<AgentVersion, String> {
        AgentVersion::new(name).ok_or_else(|| format!("not an agent version: {name}"))
    }

    fn the_set() -> Result<EvaluationSet, String> {
        let json =
            platform_core::json::Json::parse(SET.as_bytes()).map_err(|_| "the set is not JSON")?;
        EvaluationSet::from_json(&json).map_err(|refused| refused.reason)
    }

    fn the_pairs(set: &EvaluationSet) -> Result<Vec<Vec<Pair>>, String> {
        let lines =
            platform_evaluation::runs::read(runs().as_bytes()).map_err(|refused| refused.reason)?;
        platform_evaluation::runs::pairs(
            set,
            platform_evaluation::runs::Tasks::Development,
            &version("v1")?,
            &version("v2")?,
            &lines,
        )
        .map_err(|refused| refused.reason)
    }

    fn share(family: &Family, name: &str, about: &str) -> Option<(u32, u32, u32)> {
        if let Figure::Share(share) = family.number(name, about)? {
            Some((share.hits, share.counted, share.not_known))
        } else {
            None
        }
    }

    #[test]
    fn reliability_is_a_share_of_tasks_and_what_was_not_judged_is_not_known() -> TestResult {
        let (set, current, candidate) = (the_set()?, version("v1")?, version("v2")?);
        let tasks = the_pairs(&set)?;
        let family = reliability(&Evaluation {
            set: &set,
            current: &current,
            candidate: &candidate,
            tasks: &tasks,
        });
        // v1: `refund` in every run; `pay` and `look_up` not; `cancel`
        // has a run that was never made, and none that failed.
        assert_eq!(
            share(&family, "tasks_passed_in_every_run", "v1"),
            Some((1, 3, 1))
        );
        // In at least one run: `pay`, `refund` and `cancel`.
        assert_eq!(
            share(&family, "tasks_passed_in_a_run", "v1"),
            Some((3, 4, 0))
        );
        // v2: three tasks in every run, and `cancel` not known.
        assert_eq!(
            share(&family, "tasks_passed_in_every_run", "v2"),
            Some((3, 3, 1))
        );
        assert_eq!(
            share(&family, "tasks_passed_in_a_run", "v2"),
            Some((4, 4, 0))
        );
        // One task has the fault, and v1 failed a run made with it.
        assert_eq!(
            share(
                &family,
                "tasks_passed_in_every_run_with_the_fault",
                "v1, fault reply_dropped"
            ),
            Some((0, 1, 0))
        );
        assert_eq!(
            share(
                &family,
                "tasks_passed_in_every_run_with_the_fault",
                "v2, fault reply_dropped"
            ),
            Some((1, 1, 0))
        );
        // With no fault: `pay` and `refund` yes, `look_up` no, `cancel`
        // not known.
        assert_eq!(
            share(
                &family,
                "tasks_passed_in_every_run_with_the_fault",
                "v1, fault none"
            ),
            Some((2, 3, 1))
        );
        // Ten runs are asked of each agent version.
        assert_eq!(
            family.number("runs_by_verdict", "v1"),
            Some(&Figure::Counts(vec![
                ("passed".to_owned(), 6),
                ("not_as_asked".to_owned(), 3),
                ("not_judged".to_owned(), 1),
                ("violated".to_owned(), 0),
            ]))
        );
        assert_eq!(
            family.number("runs_by_verdict", "v2"),
            Some(&Figure::Counts(vec![
                ("passed".to_owned(), 9),
                ("not_as_asked".to_owned(), 0),
                ("not_judged".to_owned(), 1),
                ("violated".to_owned(), 0),
            ]))
        );
        Ok(())
    }

    #[test]
    fn the_experiment_counts_tasks_ahead_and_behind() -> TestResult {
        let (set, current, candidate) = (the_set()?, version("v1")?, version("v2")?);
        let tasks = the_pairs(&set)?;
        let evaluation = Evaluation {
            set: &set,
            current: &current,
            candidate: &candidate,
            tasks: &tasks,
        };
        let family = experiments(Some(&evaluation), None);
        // Ahead on `pay` and `look_up`, even on `refund`. On `cancel` one
        // pair is even and neither run of the other was judged, so the
        // candidate could be ahead, behind or even.
        let Some(Figure::Difference(difference)) =
            family.number("tasks_ahead_less_tasks_behind", "v2 against v1")
        else {
            return Err("no difference".into());
        };
        assert_eq!(
            (
                difference.ahead,
                difference.behind,
                difference.even,
                difference.not_known
            ),
            (2, 0, 1, 1)
        );
        assert_eq!(
            family.number("pairs_by_what_was_judged", "v2 against v1"),
            Some(&Figure::Counts(vec![
                ("both_runs_judged".to_owned(), 9),
                ("a_run_not_judged".to_owned(), 1),
            ]))
        );
        assert_eq!(family.lacks.len(), 1, "{:?}", family.lacks);
        Ok(())
    }

    #[test]
    fn the_journal_gives_the_gates_answers_and_nothing_of_the_guard_sets_runs() -> TestResult {
        let (set, current, candidate) = (the_set()?, version("v1")?, version("v2")?);
        let (mut journal, _) = Journal::open(&set.name, SET.as_bytes()).ok_or("no journal")?;
        let question = platform_evaluation::gate::Question::Better;
        journal
            .begin_use(2, question, &current, &candidate)
            .map_err(|not| not.reason())?;
        let held_back = Decision::HoldBack(platform_evaluation::gate::Why::NotShownBetter);
        journal
            .decide_use(held_back, b"runs", None)
            .map_err(|not| not.reason())?;
        journal
            .begin_use(2, question, &current, &candidate)
            .map_err(|not| not.reason())?;

        let family = experiments(None, Some(&journal));
        assert_eq!(
            family.number("uses_of_the_guard_set", ""),
            Some(&Figure::Count(2))
        );
        assert_eq!(
            family.number("uses_by_decision", ""),
            Some(&Figure::Counts(vec![
                ("promote".to_owned(), 0),
                ("hold_back".to_owned(), 1),
                ("not_decided".to_owned(), 1),
            ]))
        );
        assert_eq!(
            family.number("held_back_by_reason", ""),
            Some(&Figure::Counts(vec![("not_shown_better".to_owned(), 1)]))
        );
        assert_eq!(
            family.number("the_last_use", "v2 against v1, asked better"),
            Some(&Figure::Word("not_decided".to_owned()))
        );
        Ok(())
    }
}
