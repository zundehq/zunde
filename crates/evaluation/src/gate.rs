//! The release gate: whether a candidate is promoted.
//!
//! The gate is asked one of two questions about a candidate and the
//! current agent version, and answers `promote` or `hold_back`. Anything it
//! cannot tell is `hold_back`. It goes by the pairs as
//! [`ForTheGate`](crate::comparison::ForTheGate) counts them: what was not
//! judged counts against the candidate.
//!
//! **What it promises:** a candidate that should not be promoted is
//! promoted at most as often as the error rate says, whatever the tasks
//! are, however much they differ, and however the runs of one task hang
//! together.
//!
//! - Asked `better`, that is a candidate whose share of passed runs, taken
//!   task by task and averaged over the tasks, is no higher than the
//!   current agent version's.
//! - Asked `no_worse`, it is one whose share lies below the current agent
//!   version's by the margin or more.
//!
//! In both, a run that was not judged counts as what it would have been
//! judged. The promise holds whatever was not judged, and why: task by
//! task, the gate's count is never above the count on those verdicts.
//!
//! **Both questions are decided by the gate's one rule,** the stake of
//! [`chance::stake_after_bets`]: `better` is `no_worse` with no margin.
//!
//! `docs/decisions/0035` gives the reason, and what the promise needs of
//! whoever made the runs: tasks that do not influence each other, tasks
//! and pairs fixed before any run was made, and true verdicts.

use crate::chance;
use crate::comparison::{Comparison, Pair, compare};

/// What the gate is asked about a candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// Is the candidate shown to pass more than the current agent version?
    /// For a change that is meant to improve the agent.
    Better,
    /// Is the candidate shown to pass no less, give or take the margin?
    /// For an upgrade of the model or the harness, which need not improve
    /// anything and must not make things worse.
    NoWorse,
}

/// The numbers a gate decides by. They belong to a guard set, and are fixed
/// before any run on it is judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// How often a candidate that should not be promoted may be, over all
    /// the uses of the guard set together: in thousandths.
    pub error_rate_per_thousand: u32,
    /// For how many candidates the guard set may be used. Each use gets
    /// an equal share of the error rate.
    pub uses: u32,
    /// The fewest tasks with a matched pair that a decision may rest on.
    pub fewest_tasks: u32,
    /// The largest share of pairs that may be not judged: in thousandths.
    pub most_not_judged_per_thousand: u32,
    /// For `no_worse`, in thousandths: a candidate whose share of passed
    /// runs lies below the current agent version's by this much or more
    /// should not be promoted. One that lies below by less may be. The
    /// share is taken task by task and averaged over the tasks, every task
    /// weighing the same.
    pub margin_per_thousand: u32,
}

/// Why a set of numbers cannot be a gate's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSettings {
    /// The error rate must be at least one thousandth and less than a half.
    ErrorRate,
    /// A guard set has at least one use, and at most a hundred.
    Uses,
    /// A decision rests on at least two tasks.
    FewestTasks,
    /// A share is at most a thousand thousandths.
    Share,
    /// A margin is less than the whole. With the whole for a margin, no
    /// candidate could be worse by more, and nothing would be held back.
    Margin,
}

impl Settings {
    /// Says whether these numbers can be a gate's settings.
    pub fn check(&self) -> Result<(), NotSettings> {
        if !(1..500).contains(&self.error_rate_per_thousand) {
            return Err(NotSettings::ErrorRate);
        }
        if !(1..=100).contains(&self.uses) {
            return Err(NotSettings::Uses);
        }
        if self.fewest_tasks < 2 {
            return Err(NotSettings::FewestTasks);
        }
        if self.most_not_judged_per_thousand > 1000 {
            return Err(NotSettings::Share);
        }
        if self.margin_per_thousand >= 1000 {
            return Err(NotSettings::Margin);
        }
        Ok(())
    }

    /// The stake a candidate is promoted at: one over the error rate of
    /// one use, which is twenty for one in twenty.
    ///
    /// The error rate of one use is the whole rate, shared out equally
    /// over the uses. Sharing it out is what lets the rate hold over all
    /// the uses together, however each candidate was chosen after the
    /// answers before it: the chances of the single uses add up to no more
    /// than the whole.
    ///
    /// It is one division of two whole numbers, moved one float up: like
    /// the stake itself, it is rounded against the candidate. `None` for
    /// settings that do not pass [`Settings::check`].
    fn stake_to_reach(&self) -> Option<f64> {
        self.check().ok()?;
        let thousandths_of_all_uses = 1000.0 * f64::from(self.uses);
        Some((thousandths_of_all_uses / f64::from(self.error_rate_per_thousand)).next_up())
    }
}

impl Question {
    /// The question as the evaluation files write it.
    pub fn word(self) -> &'static str {
        match self {
            Question::Better => "better",
            Question::NoWorse => "no_worse",
        }
    }

    pub fn from_word(word: &str) -> Option<Question> {
        [Question::Better, Question::NoWorse]
            .into_iter()
            .find(|question| question.word() == word)
    }
}

/// What the gate says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Promote,
    HoldBack(Why),
}

/// Why a candidate is held back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The settings are not ones a gate can decide by.
    NoSettings,
    /// A task was given with no pairs. Every task of the evaluation has
    /// its pairs, made or not, and one without says that something is not
    /// there that should be.
    TaskWithoutPairs,
    /// There are more pairs than can be counted.
    TooManyPairs,
    /// A rule of the platform's did not hold in one of the runs, whichever
    /// agent version made it. Such runs are nothing to decide by.
    RunViolated,
    /// Fewer tasks have a matched pair than the settings ask for.
    TooFewTasks,
    /// More of the pairs are not judged than the settings allow.
    TooMuchNotJudged,
    /// Asked `better`: what was seen could too easily come from a
    /// candidate that is no better.
    NotShownBetter,
    /// Asked `no_worse`: what was seen could too easily come from a
    /// candidate that is worse by the margin.
    NotShownNoWorse,
}

impl Why {
    /// Every reason there is.
    pub const ALL: [Why; 8] = [
        Why::NoSettings,
        Why::TaskWithoutPairs,
        Why::TooManyPairs,
        Why::RunViolated,
        Why::TooFewTasks,
        Why::TooMuchNotJudged,
        Why::NotShownBetter,
        Why::NotShownNoWorse,
    ];

    /// The reason as the evaluation files write it.
    pub fn word(self) -> &'static str {
        match self {
            Why::NoSettings => "no_settings",
            Why::TaskWithoutPairs => "task_without_pairs",
            Why::TooManyPairs => "too_many_pairs",
            Why::RunViolated => "run_violated",
            Why::TooFewTasks => "too_few_tasks",
            Why::TooMuchNotJudged => "too_much_not_judged",
            Why::NotShownBetter => "not_shown_better",
            Why::NotShownNoWorse => "not_shown_no_worse",
        }
    }

    pub fn from_word(word: &str) -> Option<Why> {
        Why::ALL.into_iter().find(|why| why.word() == word)
    }
}

/// What the gate said, and what it saw.
#[derive(Debug, Clone, PartialEq)]
pub struct Decided {
    pub decision: Decision,
    /// The pairs as counted, for a person and for the gate. `None` only
    /// when there were more than can be counted.
    pub seen: Option<Comparison>,
}

/// Decides. `tasks` holds every task of the evaluation, and for each task
/// every pair the evaluation asks of it: a run that was never made is
/// there as not judged.
///
/// The gate counts the pairs itself. It takes no count from its caller.
/// What it cannot count is a task or a pair that it was never given: the
/// caller answers for giving it all of them.
pub fn decide(question: Question, settings: &Settings, tasks: &[Vec<Pair>]) -> Decided {
    let Some(seen) = compare(tasks) else {
        return Decided {
            decision: Decision::HoldBack(Why::TooManyPairs),
            seen: None,
        };
    };
    let decision = if tasks.iter().any(Vec::is_empty) {
        Decision::HoldBack(Why::TaskWithoutPairs)
    } else if seen.current_violated > 0 || seen.candidate_violated > 0 {
        Decision::HoldBack(Why::RunViolated)
    } else {
        decide_on(question, settings, &seen)
    };
    Decided {
        decision,
        seen: Some(seen),
    }
}

fn decide_on(question: Question, settings: &Settings, seen: &Comparison) -> Decision {
    let Some(to_reach) = settings.stake_to_reach() else {
        return Decision::HoldBack(Why::NoSettings);
    };
    if seen.tasks < settings.fewest_tasks {
        return Decision::HoldBack(Why::TooFewTasks);
    }
    if too_much_is_not_judged(settings, seen) {
        return Decision::HoldBack(Why::TooMuchNotJudged);
    }
    // Better is no worse with no margin: the bets are against a candidate
    // that passes no more than the current agent version does.
    let (margin_per_thousand, not_shown) = match question {
        Question::Better => (0, Why::NotShownBetter),
        Question::NoWorse => (settings.margin_per_thousand, Why::NotShownNoWorse),
    };
    match chance::stake_after_bets(seen.for_the_gate.counts(), margin_per_thousand) {
        Some(stake) if stake >= to_reach => Decision::Promote,
        Some(_) | None => Decision::HoldBack(not_shown),
    }
}

/// Whether the pairs not judged are more than the allowed share of all
/// pairs. Counted in whole numbers, so that the edge is exact.
fn too_much_is_not_judged(settings: &Settings, seen: &Comparison) -> bool {
    let not_judged = u64::from(seen.pairs_not_judged);
    let all = u64::from(seen.pairs).saturating_add(not_judged);
    not_judged.saturating_mul(1000)
        > all.saturating_mul(u64::from(settings.most_not_judged_per_thousand))
}

#[cfg(test)]
mod tests {
    use super::{Decision, NotSettings, Question, Settings, Why, decide};
    use crate::comparison::{Pair, Verdict, compare};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const P: Verdict = Verdict::Passed;
    const N: Verdict = Verdict::NotAsAsked;
    const M: Verdict = Verdict::NotJudged;

    const SETTINGS: Settings = Settings {
        error_rate_per_thousand: 50,
        uses: 1,
        fewest_tasks: 5,
        most_not_judged_per_thousand: 100,
        margin_per_thousand: 100,
    };

    const BOTH: [Question; 2] = [Question::Better, Question::NoWorse];

    /// So many tasks of the one pair, written current first.
    fn of(count: usize, current: Verdict, candidate: Verdict) -> Vec<Vec<Pair>> {
        vec![vec![Pair { current, candidate }]; count]
    }

    /// `tasks` tasks of one pair each, of which the candidate passed
    /// `ahead` alone and the current agent version `behind` alone; the
    /// rest both passed.
    fn one_pair_each(tasks: usize, ahead: usize, behind: usize) -> Vec<Vec<Pair>> {
        let even = tasks.saturating_sub(ahead).saturating_sub(behind);
        [of(ahead, N, P), of(behind, P, N), of(even, P, P)].concat()
    }

    fn said(question: Question, settings: &Settings, tasks: &[Vec<Pair>]) -> Decision {
        decide(question, settings, tasks).decision
    }

    #[test]
    fn settings_are_checked() {
        assert_eq!(SETTINGS.check(), Ok(()));
        let with = |change: fn(&mut Settings)| {
            let mut settings = SETTINGS;
            change(&mut settings);
            settings.check()
        };
        assert_eq!(
            with(|s| s.error_rate_per_thousand = 0),
            Err(NotSettings::ErrorRate)
        );
        assert_eq!(
            with(|s| s.error_rate_per_thousand = 500),
            Err(NotSettings::ErrorRate)
        );
        assert_eq!(with(|s| s.error_rate_per_thousand = 499), Ok(()));
        assert_eq!(with(|s| s.uses = 0), Err(NotSettings::Uses));
        assert_eq!(with(|s| s.uses = 101), Err(NotSettings::Uses));
        assert_eq!(with(|s| s.fewest_tasks = 1), Err(NotSettings::FewestTasks));
        assert_eq!(
            with(|s| s.most_not_judged_per_thousand = 1001),
            Err(NotSettings::Share)
        );
        assert_eq!(with(|s| s.most_not_judged_per_thousand = 1000), Ok(()));
        assert_eq!(
            with(|s| s.margin_per_thousand = 1000),
            Err(NotSettings::Margin)
        );
        assert_eq!(with(|s| s.margin_per_thousand = 999), Ok(()));
        assert_eq!(with(|s| s.margin_per_thousand = 0), Ok(()));
    }

    #[test]
    fn settings_that_do_not_check_hold_everything_back() {
        // Forty tasks, all in the candidate's favour: promoted under good
        // settings, whichever way it is asked.
        let plain = one_pair_each(40, 40, 0);
        for question in BOTH {
            assert_eq!(said(question, &SETTINGS, &plain), Decision::Promote);
        }
        let changes: [fn(&mut Settings); 6] = [
            // An error rate of the whole would promote anything.
            |s| s.error_rate_per_thousand = 1000,
            |s| s.error_rate_per_thousand = 0,
            |s| s.uses = 0,
            |s| s.fewest_tasks = 0,
            |s| s.most_not_judged_per_thousand = 1001,
            |s| s.margin_per_thousand = 1000,
        ];
        for change in changes {
            let mut settings = SETTINGS;
            change(&mut settings);
            assert_eq!(settings.stake_to_reach(), None);
            for question in BOTH {
                assert_eq!(
                    said(question, &settings, &plain),
                    Decision::HoldBack(Why::NoSettings),
                    "{settings:?}"
                );
            }
        }
    }

    #[test]
    fn the_error_rate_is_shared_out_over_the_uses() -> TestResult {
        let mut settings = SETTINGS;
        // One in twenty: a stake of twenty, and never a hair less.
        let to_reach = settings
            .stake_to_reach()
            .ok_or("the settings do not check")?;
        assert!(to_reach > 20.0 && to_reach < 20.000_000_1, "{to_reach}");

        // Over five uses, each has one in a hundred: a stake of a hundred.
        settings.uses = 5;
        let to_reach = settings
            .stake_to_reach()
            .ok_or("the settings do not check")?;
        assert!(to_reach > 100.0 && to_reach < 100.000_000_1, "{to_reach}");
        Ok(())
    }

    #[test]
    fn the_gate_hands_back_what_it_counted() -> TestResult {
        let decided = decide(Question::Better, &SETTINGS, &one_pair_each(6, 5, 1));
        let seen = decided.seen.ok_or("nothing was counted")?;
        assert_eq!((seen.tasks, seen.pairs, seen.candidate_passed), (6, 6, 5));
        let gate = &seen.for_the_gate;
        assert_eq!((gate.tasks_ahead, gate.tasks_behind), (5, 1));
        Ok(())
    }

    #[test]
    fn better_takes_six_tasks_ahead_and_none_behind() {
        // With no margin the largest bet is the whole stake, and a task
        // won outright doubles it. Six of them leave a quarter each of
        // 64, 11.39, 3.81 and 2.03, which is 20.31: past twenty. Five
        // leave 11.11.
        assert_eq!(
            said(Question::Better, &SETTINGS, &one_pair_each(5, 5, 0)),
            Decision::HoldBack(Why::NotShownBetter)
        );
        let six = one_pair_each(6, 6, 0);
        assert_eq!(said(Question::Better, &SETTINGS, &six), Decision::Promote);
        // The edge is where the arithmetic puts it. A stake of 20.31 is
        // one over 0.04924: an error rate of 50 thousandths is reached,
        // and one of 49 is not.
        let stricter = Settings {
            error_rate_per_thousand: 49,
            ..SETTINGS
        };
        assert_eq!(
            said(Question::Better, &stricter, &six),
            Decision::HoldBack(Why::NotShownBetter)
        );
        // Tasks that came out even change nothing, however many.
        let six_of_many = one_pair_each(2_006, 6, 0);
        assert_eq!(
            said(Question::Better, &SETTINGS, &six_of_many),
            Decision::Promote
        );
    }

    #[test]
    fn one_task_behind_costs_the_candidate_its_largest_bet() {
        // A task in which the candidate is behind in every pair leaves
        // nothing of the largest bet. Twelve tasks ahead do not make up
        // for one behind; thirteen do.
        assert_eq!(
            said(Question::Better, &SETTINGS, &one_pair_each(13, 12, 1)),
            Decision::HoldBack(Why::NotShownBetter)
        );
        assert_eq!(
            said(Question::Better, &SETTINGS, &one_pair_each(14, 13, 1)),
            Decision::Promote
        );
    }

    #[test]
    fn even_and_behind_are_never_better() {
        for (ahead, behind) in [(0, 0), (3, 3), (0, 9), (2, 7)] {
            assert_eq!(
                said(
                    Question::Better,
                    &SETTINGS,
                    &one_pair_each(20, ahead, behind)
                ),
                Decision::HoldBack(Why::NotShownBetter),
                "{ahead} ahead, {behind} behind"
            );
        }
        // Even is never enough, on however many tasks.
        assert_eq!(
            said(Question::Better, &SETTINGS, &one_pair_each(2_000, 0, 0)),
            Decision::HoldBack(Why::NotShownBetter)
        );
    }

    #[test]
    fn too_few_tasks_hold_back_whatever_they_show() {
        let all_ahead = one_pair_each(4, 4, 0);
        for question in BOTH {
            assert_eq!(
                said(question, &SETTINGS, &all_ahead),
                Decision::HoldBack(Why::TooFewTasks)
            );
        }
    }

    #[test]
    fn a_task_with_no_matched_pair_is_not_one_a_decision_rests_on() {
        // Five tasks are asked for. Four have a matched pair, and the
        // candidate passed them alone. Of the fifth only the candidate's
        // run was judged.
        let tasks = [of(4, N, P), of(1, M, P)].concat();
        let loose = Settings {
            most_not_judged_per_thousand: 500,
            ..SETTINGS
        };
        assert_eq!(
            said(Question::Better, &loose, &tasks),
            Decision::HoldBack(Why::TooFewTasks)
        );
    }

    #[test]
    fn a_task_given_without_pairs_holds_everything_back() {
        // Forty tasks that came out even show no worse, and six ahead
        // show better.
        let even = one_pair_each(40, 0, 0);
        let ahead = one_pair_each(6, 6, 0);
        assert_eq!(said(Question::NoWorse, &SETTINGS, &even), Decision::Promote);
        assert_eq!(said(Question::Better, &SETTINGS, &ahead), Decision::Promote);
        // The same with one task more, of which nothing was given: not a
        // pair that was not judged, but no pair at all. That is not a
        // count the gate may go by, wherever the task stands.
        for (question, tasks) in [(Question::NoWorse, even), (Question::Better, ahead)] {
            let first = [vec![Vec::new()], tasks.clone()].concat();
            let last = [tasks, vec![Vec::new()]].concat();
            for with_one_empty in [first, last] {
                assert_eq!(
                    said(question, &SETTINGS, &with_one_empty),
                    Decision::HoldBack(Why::TaskWithoutPairs)
                );
            }
        }
        // No task at all is too few tasks.
        for question in BOTH {
            assert_eq!(
                said(question, &SETTINGS, &[]),
                Decision::HoldBack(Why::TooFewTasks)
            );
        }
    }

    #[test]
    fn a_run_in_which_a_rule_did_not_hold_holds_everything_back() {
        const V: Verdict = Verdict::Violated;
        // Forty tasks in the candidate's favour, and one more with one
        // such run, of either agent version, whatever the other run was.
        for (current, candidate) in [(V, P), (P, V), (N, V), (V, N), (V, V), (V, M), (M, V)] {
            let tasks = [of(40, N, P), of(1, current, candidate)].concat();
            for question in BOTH {
                assert_eq!(
                    said(question, &ANY_SHARE_NOT_JUDGED, &tasks),
                    Decision::HoldBack(Why::RunViolated),
                    "{current:?}, {candidate:?}"
                );
            }
        }
        // Without it, the forty are promoted.
        let tasks = [of(40, N, P), of(1, P, P)].concat();
        for question in BOTH {
            assert_eq!(
                said(question, &ANY_SHARE_NOT_JUDGED, &tasks),
                Decision::Promote
            );
        }
    }

    #[test]
    fn every_reason_and_both_questions_have_a_word_of_their_own() {
        for why in Why::ALL {
            assert_eq!(Why::from_word(why.word()), Some(why));
        }
        let mut words: Vec<&str> = Why::ALL.iter().map(|why| why.word()).collect();
        words.sort_unstable();
        words.dedup();
        assert_eq!(words.len(), Why::ALL.len());
        assert_eq!(Why::from_word("promote"), None);
        for question in BOTH {
            assert_eq!(Question::from_word(question.word()), Some(question));
        }
        assert_eq!(Question::from_word("Better"), None);
    }

    #[test]
    fn too_much_not_judged_holds_back_whatever_the_rest_shows() {
        // Ten tasks in the candidate's favour, and one more task whose
        // pairs are not judged: one pair in ten may be.
        let with_not_judged = |pairs: usize| {
            let mut tasks = of(10, N, P);
            tasks.push(vec![
                Pair {
                    current: N,
                    candidate: M
                };
                pairs
            ]);
            tasks
        };
        // One of eleven pairs is 91 thousandths: allowed.
        assert_eq!(
            said(Question::Better, &SETTINGS, &with_not_judged(1)),
            Decision::Promote
        );
        // Two of twelve is 167 thousandths: not allowed.
        for question in BOTH {
            assert_eq!(
                said(question, &SETTINGS, &with_not_judged(2)),
                Decision::HoldBack(Why::TooMuchNotJudged)
            );
        }
        // The edge is exact: one of ten is allowed, and a share of nought
        // allows none.
        let edge = [of(9, N, P), of(1, M, P)].concat();
        assert_eq!(said(Question::Better, &SETTINGS, &edge), Decision::Promote);
        let none_allowed = Settings {
            most_not_judged_per_thousand: 0,
            ..SETTINGS
        };
        assert_eq!(
            said(Question::Better, &none_allowed, &edge),
            Decision::HoldBack(Why::TooMuchNotJudged)
        );
    }

    /// Settings under which any share of the pairs may be not judged, so
    /// that what is tried is the count, and not the largest share allowed.
    const ANY_SHARE_NOT_JUDGED: Settings = Settings {
        most_not_judged_per_thousand: 1000,
        ..SETTINGS
    };

    #[test]
    fn a_candidate_that_breaks_where_the_current_one_passes_is_behind() -> TestResult {
        // Forty tasks. On twenty-four both pass. On sixteen the current
        // agent version passes and the candidate's run is not judged.
        let tasks = [of(24, P, P), of(16, P, M)].concat();
        let decided = decide(Question::Better, &ANY_SHARE_NOT_JUDGED, &tasks);
        let seen = decided.seen.ok_or("nothing was counted")?;
        // To a person, the candidate passed everything it was judged on.
        assert_eq!(
            (seen.pairs, seen.current_passed, seen.candidate_passed),
            (24, 24, 24)
        );
        // To the gate it is behind on sixteen tasks.
        assert_eq!(seen.for_the_gate.tasks_behind, 16);
        assert_eq!(decided.decision, Decision::HoldBack(Why::NotShownBetter));
        assert_eq!(
            said(Question::NoWorse, &ANY_SHARE_NOT_JUDGED, &tasks),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
        Ok(())
    }

    #[test]
    fn a_current_agent_version_that_breaks_gives_the_candidate_nothing() -> TestResult {
        // Sixty tasks. On fifty-four both pass. On six the candidate
        // passes and the current agent version's run is not judged.
        // Nothing that was judged shows any difference. Six tasks ahead
        // would show better, and these six are not ahead.
        let tasks = [of(54, P, P), of(6, M, P)].concat();
        let decided = decide(Question::Better, &SETTINGS, &tasks);
        let seen = decided.seen.ok_or("nothing was counted")?;
        assert_eq!(seen.for_the_gate.tasks_ahead, 0);
        assert_eq!(decided.decision, Decision::HoldBack(Why::NotShownBetter));
        let judged = [of(54, P, P), of(6, N, P)].concat();
        assert_eq!(
            said(Question::Better, &SETTINGS, &judged),
            Decision::Promote
        );

        // A hundred tasks. On eighty both pass, on ten the candidate does
        // not pass, and on ten the current agent version's run is not
        // judged. Had those ten runs passed, as its ninety others did,
        // the candidate would be behind by ten points: the margin.
        let tasks = [of(80, P, P), of(10, P, N), of(10, M, P)].concat();
        let decided = decide(Question::NoWorse, &SETTINGS, &tasks);
        let seen = decided.seen.ok_or("nothing was counted")?;
        assert_eq!(seen.for_the_gate.mean, Some(-0.1));
        assert_eq!(decided.decision, Decision::HoldBack(Why::NotShownNoWorse));
        Ok(())
    }

    #[test]
    fn no_worse_takes_enough_tasks_for_its_margin() {
        // Tasks that all came out even, a margin of ten points, one in
        // twenty: the four bets have multiplied the stake by twenty at
        // forty tasks (20.27), and not at thirty-nine (18.44).
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(39, 0, 0)),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(40, 0, 0)),
            Decision::Promote
        );
        // A smaller error rate takes more of them. One in a hundred, which
        // is one in twenty shared out over five uses, is reached at
        // fifty-seven tasks (108.6) and not at fifty-six (98.1).
        let five_uses = Settings {
            uses: 5,
            ..SETTINGS
        };
        assert_eq!(
            said(Question::NoWorse, &five_uses, &one_pair_each(56, 0, 0)),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
        assert_eq!(
            said(Question::NoWorse, &five_uses, &one_pair_each(57, 0, 0)),
            Decision::Promote
        );
    }

    #[test]
    fn no_worse_weighs_a_task_behind_against_the_tasks_that_were_even() {
        // One task in which the candidate is behind in every pair takes
        // the whole of the largest bet. With it, ninety even tasks are not
        // enough; ninety-one are.
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(91, 0, 1)),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(92, 0, 1)),
            Decision::Promote
        );
        // Three behind of forty: the average is -0.075, which lies above
        // minus the margin, and forty tasks are not enough to show it.
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(40, 0, 3)),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
        // Four hundred tasks, twelve behind and twelve ahead.
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(400, 12, 12)),
            Decision::Promote
        );
        // A candidate that is plainly ahead is no worse either.
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(40, 12, 0)),
            Decision::Promote
        );
        // And one that is behind by the margin on four hundred tasks is
        // not shown to be no worse, nor by more on four thousand.
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(400, 0, 40)),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
        assert_eq!(
            said(Question::NoWorse, &SETTINGS, &one_pair_each(4_000, 0, 480)),
            Decision::HoldBack(Why::NotShownNoWorse)
        );
    }

    #[test]
    fn wins_do_not_carry_a_candidate_past_what_it_lost_whatever_the_order() {
        // Nine hundred tasks the candidate passed alone and eleven hundred
        // it failed alone: on average it is behind by a tenth, exactly the
        // margin. The wins alone take the stake past what a float can
        // hold, and the losses must still bring it down, in either order.
        let wins_first = [of(900, N, P), of(1_100, P, N)].concat();
        let losses_first = [of(1_100, P, N), of(900, N, P)].concat();
        for tasks in [wins_first, losses_first] {
            assert_eq!(
                said(Question::NoWorse, &SETTINGS, &tasks),
                Decision::HoldBack(Why::NotShownNoWorse)
            );
            assert_eq!(
                said(Question::Better, &SETTINGS, &tasks),
                Decision::HoldBack(Why::NotShownBetter)
            );
        }
    }

    #[test]
    fn with_no_margin_no_worse_is_the_same_question_as_better() {
        let no_margin = Settings {
            margin_per_thousand: 0,
            ..SETTINGS
        };
        let lists = [
            one_pair_each(2_000, 0, 0),
            one_pair_each(40, 12, 0),
            one_pair_each(5, 5, 0),
            one_pair_each(6, 6, 0),
            one_pair_each(13, 12, 1),
            one_pair_each(14, 13, 1),
            one_pair_each(40, 3, 9),
        ];
        for tasks in lists {
            let better = said(Question::Better, &SETTINGS, &tasks);
            let no_worse = said(Question::NoWorse, &no_margin, &tasks);
            assert_eq!(
                better == Decision::Promote,
                no_worse == Decision::Promote,
                "{better:?} and {no_worse:?}"
            );
        }
    }

    // ------------------------------------------------------------------
    // The gate on made-up agent versions, many times over. The numbers
    // drawn are the same on every run of the tests.

    /// Repeatable draws: the generator known as SplitMix64.
    struct Draws(u64);

    impl Draws {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut mixed = self.0;
            mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            mixed ^ (mixed >> 31)
        }

        /// A number from nought up to, but not reaching, one.
        fn share(&mut self) -> f64 {
            let top = u32::try_from(self.next() >> 32).unwrap_or(0);
            f64::from(top) / 4_294_967_296.0
        }
    }

    /// A made-up world: how hard its tasks are, and how often a run is
    /// lost, which leaves it not judged whatever it would have been.
    #[derive(Clone, Copy)]
    struct World {
        /// Each task has its own chance of being passed, from here
        from: f64,
        /// to here.
        to: f64,
        /// One run in so many of the current agent version's is lost.
        /// `None`: none is.
        current_lost_one_in: Option<u64>,
        /// The same for the candidate's runs.
        candidate_lost_one_in: Option<u64>,
    }

    /// Tasks that are passed from 30 to 60 times in a hundred.
    const MIXED: World = World {
        from: 0.30,
        to: 0.60,
        current_lost_one_in: None,
        candidate_lost_one_in: None,
    };

    /// Tasks that are passed from 80 to 90 times in a hundred: the world
    /// of an agent in use, whose model or harness is to be upgraded.
    const STEADY: World = World {
        from: 0.80,
        to: 0.90,
        ..MIXED
    };

    /// How a made-up candidate differs from the current agent version.
    #[derive(Clone, Copy)]
    struct Candidate {
        /// Added to its chance of passing, on every task. In the mixed
        /// world, from -0.10 to +0.30 leaves every chance between nought
        /// and one. In the steady world, from -0.10 to nought does: no
        /// test shifts a candidate upwards there.
        shift: f64,
        /// The chance that a run it did not pass is given as not judged.
        hides: f64,
    }

    const ALIKE: Candidate = Candidate {
        shift: 0.0,
        hides: 0.0,
    };

    /// One made-up use of a guard set of `tasks` tasks, with three runs of
    /// every task for each agent version. Each has, for each task, a good,
    /// an ordinary or a bad day, which moves all its runs of that task
    /// together by a tenth or not at all: the runs of one task are not
    /// independent.
    ///
    /// The same draws are made whatever the world and the candidate are,
    /// so two calls from the same start differ only in what they are told
    /// to differ in.
    fn made_up(
        draws: &mut Draws,
        world: World,
        tasks: u32,
        candidate: Candidate,
    ) -> Vec<Vec<Pair>> {
        let mut all = Vec::new();
        for _ in 0..tasks {
            let chance = world.from + (world.to - world.from) * draws.share();
            let mut day = || match draws.next() % 3 {
                0 => -0.1,
                1 => 0.0,
                _ => 0.1,
            };
            let current_chance = chance + day();
            let candidate_chance = chance + day() + candidate.shift;
            let mut pairs = Vec::new();
            for _ in 0..3 {
                let mut run = |chance: f64, lost_one_in: Option<u64>, hides: f64| {
                    let (lost, passes, hidden) = (draws.next(), draws.share(), draws.share());
                    if lost_one_in.is_some_and(|so_many| lost.is_multiple_of(so_many)) {
                        Verdict::NotJudged
                    } else if passes < chance {
                        Verdict::Passed
                    } else if hidden < hides {
                        Verdict::NotJudged
                    } else {
                        Verdict::NotAsAsked
                    }
                };
                pairs.push(Pair {
                    current: run(current_chance, world.current_lost_one_in, 0.0),
                    candidate: run(
                        candidate_chance,
                        world.candidate_lost_one_in,
                        candidate.hides,
                    ),
                });
            }
            all.push(pairs);
        }
        all
    }

    /// What one of the made-up tries below is made of.
    #[derive(Clone, Copy)]
    struct Tries {
        start: u64,
        times: u32,
        tasks: u32,
        world: World,
    }

    /// For each of the tries in turn, whether it promoted the candidate.
    fn answers(
        tries: Tries,
        question: Question,
        settings: &Settings,
        candidate: Candidate,
    ) -> Vec<bool> {
        let mut draws = Draws(tries.start);
        (0..tries.times)
            .map(|_| {
                let pairs = made_up(&mut draws, tries.world, tries.tasks, candidate);
                said(question, settings, &pairs) == Decision::Promote
            })
            .collect()
    }

    /// How many of the tries promoted the candidate.
    fn promotions(
        tries: Tries,
        question: Question,
        settings: &Settings,
        candidate: Candidate,
    ) -> u32 {
        yeses(&answers(tries, question, settings, candidate))
    }

    fn yeses(answers: &[bool]) -> u32 {
        let count = answers.iter().filter(|promoted| **promoted).count();
        u32::try_from(count).unwrap_or(u32::MAX)
    }

    /// Whether every try that says yes in `these` says yes in `those` too.
    fn no_yes_is_new(these: &[bool], those: &[bool]) -> bool {
        these.len() == those.len() && these.iter().zip(those).all(|(this, that)| !*this || *that)
    }

    const LOOSE: Settings = Settings {
        error_rate_per_thousand: 50,
        uses: 1,
        fewest_tasks: 10,
        most_not_judged_per_thousand: 200,
        margin_per_thousand: 100,
    };

    /// The loose settings, with any share of the pairs allowed to be not
    /// judged: what is tried is then the count, and not the largest share
    /// allowed.
    const LOOSE_AND_ANY_SHARE_NOT_JUDGED: Settings = Settings {
        most_not_judged_per_thousand: 1000,
        ..LOOSE
    };

    /// A world in which one run in thirty is lost, whoever made it.
    fn with_losses(world: World) -> World {
        World {
            current_lost_one_in: Some(30),
            candidate_lost_one_in: Some(30),
            ..world
        }
    }

    #[test]
    fn a_candidate_that_behaves_alike_is_promoted_as_better_no_more_often_than_the_error_rate() {
        let tries = Tries {
            start: 1,
            times: 4_000,
            tasks: 40,
            world: MIXED,
        };
        let all_judged = answers(tries, Question::Better, &LOOSE, ALIKE);
        let promoted = yeses(&all_judged);
        // One in twenty at most, which is the promise. It comes out far
        // below, at 12 of 4,000: the gate's rule holds for every candidate
        // that is no better, and this one is the mildest of them.
        assert!(promoted <= tries.times / 20, "{promoted} promoted");
        // Some are promoted: a gate that never said yes would pass the
        // line above too.
        assert!(promoted > 0, "none promoted");

        // The same tries, with one run in thirty lost, whoever made it.
        // What is lost counts against the candidate, so no try that held
        // it back before promotes it now.
        let lossy = Tries {
            world: with_losses(MIXED),
            ..tries
        };
        let with_losses = answers(lossy, Question::Better, &LOOSE, ALIKE);
        assert!(no_yes_is_new(&with_losses, &all_judged));
    }

    #[test]
    fn over_all_the_uses_of_a_guard_set_the_error_rate_still_holds() {
        // Five uses of one guard set, asked `no_worse`. Each use is for a
        // candidate that is worse by exactly the margin, in a case that
        // comes nearer the error rate than most: the current agent version
        // passes every run and the candidate nine in ten. What counts is a
        // guard set on which any of the five was promoted: someone who
        // puts candidate after candidate to it until one gets through.
        let five_uses = Settings { uses: 5, ..LOOSE };
        let sets = 2_000_u32;
        // Fifty-seven tasks that all come out even are just enough at one
        // in a hundred, which is a use's part of one in twenty.
        let promoted = sets_with_a_promotion(2, sets, 57, &five_uses);
        assert!(promoted <= sets / 20, "{promoted} of {sets} guard sets");
        // And some candidate does get through: a gate that never says yes
        // would pass the line above too.
        assert!(promoted > 0, "none of {sets} guard sets");

        // It is the sharing-out that holds it. Forty tasks are enough for
        // one use at one in twenty. Give each of five uses that whole
        // error rate, and a candidate gets through on more guard sets than
        // one in twenty. With the error rate shared out, on no more.
        let each_the_whole = sets_with_a_promotion(2, sets, 40, &LOOSE);
        assert!(
            each_the_whole > sets / 20,
            "{each_the_whole} of {sets} guard sets"
        );
        let shared_out = sets_with_a_promotion(2, sets, 40, &five_uses);
        assert!(shared_out <= sets / 20, "{shared_out} of {sets} guard sets");
    }

    /// On how many of `sets` guard sets of `tasks` tasks any of five
    /// candidates was promoted as no worse, each worse by exactly the
    /// margin as [`even_or_behind`] makes them.
    fn sets_with_a_promotion(start: u64, sets: u32, tasks: usize, settings: &Settings) -> u32 {
        let mut draws = Draws(start);
        let mut with_a_promotion = 0_u32;
        for _ in 0..sets {
            let mut any = false;
            for _ in 0..5 {
                let pairs = even_or_behind(&mut draws, tasks);
                any |= said(Question::NoWorse, settings, &pairs) == Decision::Promote;
            }
            with_a_promotion = with_a_promotion.saturating_add(u32::from(any));
        }
        with_a_promotion
    }

    /// One pair for each of `tasks` tasks: the current agent version
    /// passes every run, the candidate nine in ten. Every task comes out
    /// even or behind, and the candidate is worse by a tenth.
    fn even_or_behind(draws: &mut Draws, tasks: usize) -> Vec<Vec<Pair>> {
        (0..tasks)
            .map(|_| {
                let candidate = if draws.share() < 0.9 { P } else { N };
                vec![Pair {
                    current: P,
                    candidate,
                }]
            })
            .collect()
    }

    #[test]
    fn a_candidate_that_hides_the_runs_it_did_not_pass_gains_nothing() {
        // 35 in a hundred of the runs the candidate does not pass are
        // given as not judged. To the gate those runs have not passed,
        // which they had not: every try gives the same answer with the
        // hiding and without.
        let asked = [
            (Question::Better, 120, MIXED, 0.15),
            (Question::NoWorse, 240, STEADY, 0.0),
        ];
        for (question, tasks, world, shift) in asked {
            let tries = Tries {
                start: 3,
                times: 1_000,
                tasks,
                world,
            };
            let open = Candidate { shift, hides: 0.0 };
            let hides = Candidate { shift, hides: 0.35 };
            let hidden = answers(tries, question, &LOOSE_AND_ANY_SHARE_NOT_JUDGED, hides);
            let open = answers(tries, question, &LOOSE_AND_ANY_SHARE_NOT_JUDGED, open);
            assert_eq!(hidden, open, "{question:?}");
            // Both answers were given, so both were tried.
            let promoted = yeses(&open);
            assert!(
                promoted > 0 && promoted < tries.times,
                "{question:?}: {promoted} promoted"
            );
        }
    }

    #[test]
    fn a_current_agent_version_whose_runs_are_lost_does_not_make_the_candidate_better() {
        // The candidate passes 10 points more often. One run in ten of the
        // current agent version's is lost, and none of the candidate's. A
        // lost run counts as passed there, so no try promotes the
        // candidate that did not promote it with nothing lost, and fewer
        // do.
        let tries = Tries {
            start: 4,
            times: 2_000,
            tasks: 120,
            world: MIXED,
        };
        let lossy = Tries {
            world: World {
                current_lost_one_in: Some(10),
                ..MIXED
            },
            ..tries
        };
        let better = Candidate {
            shift: 0.10,
            hides: 0.0,
        };
        let with_losses = answers(
            lossy,
            Question::Better,
            &LOOSE_AND_ANY_SHARE_NOT_JUDGED,
            better,
        );
        let all_judged = answers(
            tries,
            Question::Better,
            &LOOSE_AND_ANY_SHARE_NOT_JUDGED,
            better,
        );
        assert!(no_yes_is_new(&with_losses, &all_judged));
        assert!(yeses(&with_losses) < yeses(&all_judged));
        // A candidate that behaves alike is not made better by it either.
        let with_losses = promotions(
            lossy,
            Question::Better,
            &LOOSE_AND_ANY_SHARE_NOT_JUDGED,
            ALIKE,
        );
        assert!(with_losses <= tries.times / 20, "{with_losses} promoted");
    }

    #[test]
    fn a_worse_candidate_is_not_promoted_as_better() {
        // Worse by 10 points on every task.
        let tries = Tries {
            start: 5,
            times: 2_000,
            tasks: 40,
            world: MIXED,
        };
        let worse = Candidate {
            shift: -0.10,
            hides: 0.0,
        };
        let promoted = promotions(tries, Question::Better, &LOOSE, worse);
        assert_eq!(promoted, 0);
    }

    #[test]
    fn a_plainly_better_candidate_is_promoted_most_of_the_time() {
        // Better by 25 points on every task.
        let tries = Tries {
            start: 6,
            times: 500,
            tasks: 40,
            world: MIXED,
        };
        let better = Candidate {
            shift: 0.25,
            hides: 0.0,
        };
        let promoted = promotions(tries, Question::Better, &LOOSE, better);
        assert!(promoted > tries.times / 10 * 7, "{promoted} promoted");
        // On twice the tasks, nearly always.
        let twice = Tries { tasks: 80, ..tries };
        let promoted = promotions(twice, Question::Better, &LOOSE, better);
        assert!(promoted > tries.times / 20 * 19, "{promoted} promoted");
    }

    #[test]
    fn a_somewhat_better_candidate_is_mostly_held_back_by_a_small_guard_set() {
        // Better by 15 points on every task. On 40 tasks of three runs
        // the gate says no more often than yes: a guard set has to be
        // large enough for the difference it is to find.
        let tries = Tries {
            start: 7,
            times: 500,
            tasks: 40,
            world: MIXED,
        };
        let somewhat = Candidate {
            shift: 0.15,
            hides: 0.0,
        };
        let promoted = promotions(tries, Question::Better, &LOOSE, somewhat);
        assert!(
            promoted > tries.times / 10 && promoted < tries.times / 2,
            "{promoted} promoted"
        );
        // On three times the tasks it says yes most of the time, and on
        // six times the tasks nearly always.
        let larger = Tries {
            tasks: 120,
            ..tries
        };
        let promoted = promotions(larger, Question::Better, &LOOSE, somewhat);
        assert!(promoted > tries.times / 4 * 3, "{promoted} promoted");
        let largest = Tries {
            tasks: 240,
            ..tries
        };
        let promoted = promotions(largest, Question::Better, &LOOSE, somewhat);
        assert!(promoted > tries.times / 20 * 19, "{promoted} promoted");
    }

    #[test]
    fn a_slightly_better_candidate_takes_some_hundreds_of_tasks() {
        // Better by 10 points on every task: shown less than half the
        // time on 120 tasks, mostly on 240, nearly always on 480.
        let tries = Tries {
            start: 7,
            times: 500,
            tasks: 120,
            world: MIXED,
        };
        let slightly = Candidate {
            shift: 0.10,
            hides: 0.0,
        };
        let promoted = promotions(tries, Question::Better, &LOOSE, slightly);
        assert!(promoted < tries.times / 2, "{promoted} promoted");
        let larger = Tries {
            tasks: 240,
            ..tries
        };
        let promoted = promotions(larger, Question::Better, &LOOSE, slightly);
        assert!(promoted > tries.times / 4 * 3, "{promoted} promoted");
        let largest = Tries {
            tasks: 480,
            ..tries
        };
        let promoted = promotions(largest, Question::Better, &LOOSE, slightly);
        assert!(promoted > tries.times / 20 * 19, "{promoted} promoted");
    }

    #[test]
    fn a_candidate_that_passes_as_often_is_not_better_however_its_runs_hang_together() {
        // Both agent versions pass one run in ten of every task, so
        // neither is better. The current one's ten runs of a task all come
        // out the same; the candidate's come out one by one. Most tasks
        // then show the candidate a little ahead, and one in ten shows it
        // far behind. In about a third of the tries no task is behind at
        // all, and ten small leads are then enough for a way of deciding
        // that takes a candidate that behaves alike for the only one that
        // is no better (decision 0035 has the one that was dropped). They
        // are not enough for the stake: ten small leads do not multiply
        // it by twenty.
        let times = 2_000;
        let promoted = hang_differently(8, times, 10, 10, 0.10);
        assert!(promoted <= times / 20, "{promoted} of {times} promoted");
        let promoted = hang_differently(8, times, 40, 3, 0.10);
        assert!(promoted <= times / 20, "{promoted} of {times} promoted");
        // Nor a candidate that passes a little less often.
        let promoted = hang_differently(8, times, 10, 10, 0.09);
        assert!(promoted <= times / 20, "{promoted} of {times} promoted");
    }

    /// How many of `times` tries promoted, as better, a candidate that
    /// passes its runs one by one with the chance `candidate`, over a
    /// current agent version whose runs of a task all pass, one time in
    /// ten, or all do not.
    fn hang_differently(start: u64, times: u32, tasks: u32, runs: u32, candidate: f64) -> u32 {
        let mut draws = Draws(start);
        let mut verdict = |chance: f64| if draws.share() < chance { P } else { N };
        let mut promoted = 0_u32;
        for _ in 0..times {
            let mut all = Vec::new();
            for _ in 0..tasks {
                let current = verdict(0.1);
                let pairs: Vec<Pair> = (0..runs)
                    .map(|_| Pair {
                        current,
                        candidate: verdict(candidate),
                    })
                    .collect();
                all.push(pairs);
            }
            if said(Question::Better, &LOOSE, &all) == Decision::Promote {
                promoted = promoted.saturating_add(1);
            }
        }
        promoted
    }

    #[test]
    fn a_candidate_worse_by_the_margin_passes_as_no_worse_no_more_often_than_the_error_rate() {
        // Worse by 10 points on every task of the steady world, which is
        // the margin.
        let tries = Tries {
            start: 9,
            times: 2_000,
            tasks: 120,
            world: STEADY,
        };
        let at_the_margin = Candidate {
            shift: -0.10,
            hides: 0.0,
        };
        let promoted = promotions(tries, Question::NoWorse, &LOOSE, at_the_margin);
        assert!(promoted <= tries.times / 20, "{promoted} promoted");

        // A case that comes nearer the error rate: the current agent
        // version passes every run, the candidate nine in ten, there is
        // one run a task, and there are forty tasks, which is the fewest
        // that show no worse when they all come out even.
        let mut draws = Draws(10);
        let times = 4_000_u32;
        let mut promoted = 0_u32;
        for _ in 0..times {
            let pairs = even_or_behind(&mut draws, 40);
            if said(Question::NoWorse, &LOOSE, &pairs) == Decision::Promote {
                promoted = promoted.saturating_add(1);
            }
        }
        assert!(promoted <= times / 20, "{promoted} of {times} promoted");
        // It does pass sometimes: a gate that never says yes would be
        // within any error rate.
        assert!(promoted > 0, "none of {times} promoted");
    }

    #[test]
    fn a_candidate_that_behaves_alike_passes_as_no_worse_most_of_the_time_on_enough_tasks() {
        let tries = Tries {
            start: 11,
            times: 500,
            tasks: 240,
            world: STEADY,
        };
        let promoted = promotions(tries, Question::NoWorse, &LOOSE, ALIKE);
        assert!(promoted > tries.times / 10 * 9, "{promoted} promoted");

        // On half the tasks, more often than not; on a quarter, less than
        // half the time.
        let half = Tries {
            tasks: 120,
            ..tries
        };
        let promoted = promotions(half, Question::NoWorse, &LOOSE, ALIKE);
        assert!(
            promoted > tries.times / 2 && promoted < tries.times / 10 * 9,
            "{promoted} promoted"
        );
        let small = Tries { tasks: 60, ..tries };
        let promoted = promotions(small, Question::NoWorse, &LOOSE, ALIKE);
        assert!(promoted < tries.times / 2, "{promoted} promoted");
    }

    #[test]
    fn runs_that_are_lost_cost_a_candidate_that_behaves_alike_its_yes() {
        // The same tries twice: with every run judged, and with one run
        // in thirty lost, whoever made it. Each lost run counts against
        // the candidate, and together they take a third of the margin.
        let tries = Tries {
            start: 12,
            times: 500,
            tasks: 240,
            world: STEADY,
        };
        let lossy = Tries {
            world: with_losses(STEADY),
            ..tries
        };
        let all_judged = answers(tries, Question::NoWorse, &LOOSE, ALIKE);
        let with_losses = answers(lossy, Question::NoWorse, &LOOSE, ALIKE);
        assert!(no_yes_is_new(&with_losses, &all_judged));
        assert!(yeses(&with_losses) < yeses(&all_judged));
    }

    #[test]
    fn the_interval_a_person_is_shown_holds_the_true_difference_about_as_often_as_it_says()
    -> TestResult {
        // One run in thirty is lost, whoever made it. Over the matched
        // pairs, which is what a person is shown, the true difference is
        // still the shift.
        let better = Candidate {
            shift: 0.05,
            hides: 0.0,
        };
        let mut draws = Draws(13);
        let times = 2_000_u32;
        let mut held = 0_u32;
        for _ in 0..times {
            let pairs = made_up(&mut draws, with_losses(MIXED), 40, better);
            if interval_holds(&pairs, 0.05)? {
                held = held.saturating_add(1);
            }
        }
        let share = f64::from(held) / f64::from(times);
        assert!(
            (0.93..=0.97).contains(&share),
            "held {held} of {times} times"
        );
        Ok(())
    }

    #[test]
    fn where_nearly_every_task_comes_out_even_the_interval_holds_less_often_than_it_says()
    -> TestResult {
        // A limit of the interval, shown. The current agent version passes
        // every run and the candidate nine in ten, with one run a task:
        // the true difference is minus a tenth. Tasks that are even or
        // behind are far from the bell shape the interval takes for
        // granted, and it is too narrow: a little on forty tasks, and
        // badly on ten.
        let mut draws = Draws(14);
        let times = 2_000_u32;
        for (tasks, at_least, at_most) in [(40_usize, 0.88, 0.93), (10, 0.55, 0.75)] {
            let mut held = 0_u32;
            for _ in 0..times {
                let pairs = even_or_behind(&mut draws, tasks);
                // Tasks that all came out even give an interval of no
                // width at nought, which does not hold minus a tenth.
                if interval_holds(&pairs, -0.1)? {
                    held = held.saturating_add(1);
                }
            }
            let share = f64::from(held) / f64::from(times);
            assert!(
                (at_least..=at_most).contains(&share),
                "{tasks} tasks: held {held} of {times} times"
            );
        }
        Ok(())
    }

    /// Whether the 95 per cent interval a person is shown for these pairs
    /// holds `truth`.
    fn interval_holds(pairs: &[Vec<Pair>], truth: f64) -> Result<bool, &'static str> {
        let seen = compare(pairs).ok_or("more pairs than can be counted")?;
        let difference = seen.difference.ok_or("no task has a matched pair")?;
        let (low, high) = difference.interval(0.95).ok_or("fewer than two tasks")?;
        Ok(low <= truth && truth <= high)
    }
}
