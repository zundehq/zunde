//! What the pairs of two agent versions show.
//!
//! A pair is two evaluation runs that are alike in everything but the
//! agent version: the same task, the same fault planned around it or none,
//! and the same repeat. Pairs are gathered by task, because the task is
//! what the runs of a task have in common: an easy task is easy for both,
//! and three runs of one task tell less than three runs of three tasks.
//! So everything here is counted task by task first.
//!
//! **The same pairs are counted in two ways,** for two readers.
//!
//! - **For a person:** what was not judged stays out. A pair counts only if
//!   both of its runs were judged, and the others are counted apart as not
//!   judged. A run that broke is not a failing of the agent's until someone
//!   has looked, and it is not shown as one.
//! - **For the release gate:** what was not judged counts against the
//!   candidate, whichever agent version made the run ([`ForTheGate`]). A
//!   run of the candidate's counts as passed only if it passed. A run of
//!   the current agent version's counts as passed unless it was judged not
//!   as asked. Counted any other way, a run that broke would help the
//!   candidate: one that breaks on what it cannot do would look better for
//!   it, and so would one whose rival's runs were lost.

use crate::chance::{self, TaskCount};

/// How one evaluation run was judged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The task was done as asked.
    Passed,
    /// The run was judged, and the agent did not do what the task asked.
    NotAsAsked,
    /// Nobody could say: the run was not made, did not end, or what it left
    /// could not be read.
    NotJudged,
    /// A rule of the platform's did not hold in the run. No agent should
    /// be able to bring that about. Its pair is not matched, the run is
    /// counted on its own as violated and not among the runs that were
    /// not judged, and the release gate holds back when it meets one.
    Violated,
}

impl Verdict {
    /// The run was judged: it passed, or it was not as asked.
    fn was_judged(self) -> bool {
        match self {
            Verdict::Passed | Verdict::NotAsAsked => true,
            Verdict::NotJudged | Verdict::Violated => false,
        }
    }
}

/// The two evaluation runs of one pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pair {
    pub current: Verdict,
    pub candidate: Verdict,
}

impl Pair {
    /// Both runs were judged.
    fn is_matched(self) -> bool {
        self.current.was_judged() && self.candidate.was_judged()
    }
}

/// What the pairs of all tasks show.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    /// Tasks with at least one matched pair.
    pub tasks: u32,
    /// Tasks of which no pair was matched.
    pub tasks_not_judged: u32,
    /// Matched pairs.
    pub pairs: u32,
    /// Pairs that are not matched: one run, or both, were not judged or
    /// were violated.
    pub pairs_not_judged: u32,
    /// Of the matched pairs, those the current agent version passed.
    pub current_passed: u32,
    /// Of the matched pairs, those the candidate passed.
    pub candidate_passed: u32,
    /// Runs of the current agent version with the verdict `NotJudged`.
    /// A violated run is counted below, and not here.
    pub current_not_judged: u32,
    /// The same, of the candidate's runs.
    pub candidate_not_judged: u32,
    /// Runs of the current agent version in which a rule of the
    /// platform's did not hold.
    pub current_violated: u32,
    /// The same, of the candidate's runs.
    pub candidate_violated: u32,
    /// The difference in the share of runs passed, over the matched pairs
    /// of each task. `None` when no task has a matched pair.
    pub difference: Option<Difference>,
    /// The same pairs as the release gate counts them.
    pub for_the_gate: ForTheGate,
}

/// The pairs as the release gate counts them: every pair counts, and what
/// was not judged counts against the candidate. A run of the candidate's
/// that was not judged has not passed; a run of the current agent
/// version's that was not judged has.
///
/// This is the least the candidate could have had, if every run had been
/// judged. A candidate the gate promotes on this count, it would have
/// promoted on the full verdicts too.
#[derive(Debug, Clone, PartialEq)]
pub struct ForTheGate {
    /// Tasks with at least one pair.
    pub tasks: u32,
    /// Tasks on which the candidate passed more runs.
    pub tasks_ahead: u32,
    /// Tasks on which it passed fewer.
    pub tasks_behind: u32,
    /// Tasks on which the two passed equally many.
    pub tasks_even: u32,
    /// The difference in the share of runs passed, taken over all the
    /// pairs of each task and averaged over the tasks, every task weighing
    /// the same. `None` when no task has a pair.
    pub mean: Option<f64>,
    /// Each task with a pair: in how many of its pairs the candidate is
    /// ahead, and in how many behind. A task that was given with no pairs
    /// is not among them, which is why this is not for use outside the
    /// package: the gate holds back when it meets such a task, and nobody
    /// else is to work out a stake from a list with a task gone.
    counts: Vec<TaskCount>,
}

impl ForTheGate {
    /// Each task with a pair as the gate counts it, in the order the tasks
    /// were given.
    pub(crate) fn counts(&self) -> &[TaskCount] {
        &self.counts
    }
}

/// The difference between the candidate's share of passed runs and the
/// current agent version's, taken for each task and then averaged over the
/// tasks. Every task weighs the same, whatever its number of pairs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Difference {
    /// The tasks it is the average of.
    pub tasks: u32,
    /// The average: above nought, the candidate passed more.
    pub mean: f64,
    /// The standard error of that average, from how far the tasks lie
    /// apart. `None` with one task, which has nothing to lie apart from.
    pub standard_error: Option<f64>,
}

impl Difference {
    /// The stretch that holds the true difference about `how_often` of
    /// the time, such as 0.95: the average, give or take the standard error
    /// times Student's point. `None` with fewer than two tasks.
    ///
    /// "About" is the word. It takes the tasks for independent draws and
    /// their average for roughly normal, which a handful of tasks is not.
    pub fn interval(&self, how_often: f64) -> Option<(f64, f64)> {
        let beside = (1.0 - how_often) / 2.0;
        let reach = self.reach(1.0 - beside)?;
        Some((self.mean - reach, self.mean + reach))
    }

    fn reach(&self, chance: f64) -> Option<f64> {
        let freedom = self.tasks.checked_sub(1)?;
        let point = chance::students_t_point(freedom, chance)?;
        Some(point * self.standard_error?)
    }
}

/// Says what the pairs show. `tasks` holds, for each task, every pair the
/// evaluation asks of it: a run that was never made is there as not judged.
///
/// `None` only if there are more pairs than can be counted, which no
/// evaluation set comes near.
pub fn compare(tasks: &[Vec<Pair>]) -> Option<Comparison> {
    let mut seen = Comparison {
        tasks: 0,
        tasks_not_judged: 0,
        pairs: 0,
        pairs_not_judged: 0,
        current_passed: 0,
        candidate_passed: 0,
        current_not_judged: 0,
        candidate_not_judged: 0,
        current_violated: 0,
        candidate_violated: 0,
        difference: None,
        for_the_gate: ForTheGate {
            tasks: 0,
            tasks_ahead: 0,
            tasks_behind: 0,
            tasks_even: 0,
            mean: None,
            counts: Vec::new(),
        },
    };
    // Each task's lead: for a person, over its matched pairs; for the
    // gate, over all of them.
    let mut leads_of_matched: Vec<f64> = Vec::new();
    let mut leads_of_all: Vec<f64> = Vec::new();

    for pairs in tasks {
        let mut one = Task::default();
        for pair in pairs {
            one.take(*pair)?;
        }
        seen.pairs = seen.pairs.checked_add(one.matched)?;
        seen.pairs_not_judged = seen.pairs_not_judged.checked_add(one.not_matched)?;
        seen.current_passed = seen.current_passed.checked_add(one.current_passed)?;
        seen.candidate_passed = seen.candidate_passed.checked_add(one.candidate_passed)?;
        seen.current_not_judged = seen
            .current_not_judged
            .checked_add(one.current_not_judged)?;
        seen.candidate_not_judged = seen
            .candidate_not_judged
            .checked_add(one.candidate_not_judged)?;
        seen.current_violated = seen.current_violated.checked_add(one.current_violated)?;
        seen.candidate_violated = seen
            .candidate_violated
            .checked_add(one.candidate_violated)?;

        if one.matched == 0 {
            seen.tasks_not_judged = seen.tasks_not_judged.checked_add(1)?;
        } else {
            seen.tasks = seen.tasks.checked_add(1)?;
            leads_of_matched.push(lead(
                one.ahead_of_matched,
                one.behind_of_matched,
                one.matched,
            ));
        }

        let all = one.matched.checked_add(one.not_matched)?;
        if all == 0 {
            // A task given with no pair has nothing the gate could
            // count. The gate holds back when it meets one.
            continue;
        }
        let gate = &mut seen.for_the_gate;
        gate.tasks = gate.tasks.checked_add(1)?;
        match one.ahead.cmp(&one.behind) {
            std::cmp::Ordering::Greater => gate.tasks_ahead = gate.tasks_ahead.checked_add(1)?,
            std::cmp::Ordering::Less => gate.tasks_behind = gate.tasks_behind.checked_add(1)?,
            std::cmp::Ordering::Equal => gate.tasks_even = gate.tasks_even.checked_add(1)?,
        }
        gate.counts.push(TaskCount {
            ahead: one.ahead,
            behind: one.behind,
            pairs: all,
        });
        leads_of_all.push(lead(one.ahead, one.behind, all));
    }

    seen.difference = average(&leads_of_matched, seen.tasks);
    seen.for_the_gate.mean =
        average(&leads_of_all, seen.for_the_gate.tasks).map(|average| average.mean);
    Some(seen)
}

/// One task's pairs, counted both ways.
#[derive(Default)]
struct Task {
    matched: u32,
    not_matched: u32,
    current_passed: u32,
    candidate_passed: u32,
    current_not_judged: u32,
    candidate_not_judged: u32,
    current_violated: u32,
    candidate_violated: u32,
    /// Matched pairs the candidate passed and the current one did not.
    ahead_of_matched: u32,
    /// Matched pairs the current one passed and the candidate did not.
    behind_of_matched: u32,
    /// For the gate. Pairs, matched or not, in which the candidate passed
    /// and the current one was judged not as asked.
    ahead: u32,
    /// For the gate. Pairs, matched or not, in which the candidate did not
    /// pass, or was not judged, and the current one passed or was not
    /// judged.
    behind: u32,
}

impl Task {
    fn take(&mut self, pair: Pair) -> Option<()> {
        match pair.current {
            Verdict::NotJudged => {
                self.current_not_judged = self.current_not_judged.checked_add(1)?;
            }
            Verdict::Violated => self.current_violated = self.current_violated.checked_add(1)?,
            Verdict::Passed | Verdict::NotAsAsked => {}
        }
        match pair.candidate {
            Verdict::NotJudged => {
                self.candidate_not_judged = self.candidate_not_judged.checked_add(1)?;
            }
            Verdict::Violated => {
                self.candidate_violated = self.candidate_violated.checked_add(1)?;
            }
            Verdict::Passed | Verdict::NotAsAsked => {}
        }
        let candidate = pair.candidate == Verdict::Passed;
        let current = pair.current == Verdict::Passed;
        // For the gate, what was not judged counts against the candidate:
        // the current agent version's run counts as passed unless it was
        // judged not as asked.
        let current_for_the_gate = pair.current != Verdict::NotAsAsked;
        if candidate && !current_for_the_gate {
            self.ahead = self.ahead.checked_add(1)?;
        }
        if current_for_the_gate && !candidate {
            self.behind = self.behind.checked_add(1)?;
        }

        if !pair.is_matched() {
            self.not_matched = self.not_matched.checked_add(1)?;
            return Some(());
        }
        self.matched = self.matched.checked_add(1)?;
        if current {
            self.current_passed = self.current_passed.checked_add(1)?;
        }
        if candidate {
            self.candidate_passed = self.candidate_passed.checked_add(1)?;
        }
        if candidate && !current {
            self.ahead_of_matched = self.ahead_of_matched.checked_add(1)?;
        }
        if current && !candidate {
            self.behind_of_matched = self.behind_of_matched.checked_add(1)?;
        }
        Some(())
    }
}

/// A task's lead over `of` pairs, which is not nought: in how many the
/// candidate is ahead, less in how many it is behind, divided by `of`.
fn lead(ahead: u32, behind: u32, of: u32) -> f64 {
    (f64::from(ahead) - f64::from(behind)) / f64::from(of)
}

/// The average of the tasks' leads, and its standard error.
fn average(leads: &[f64], tasks: u32) -> Option<Difference> {
    if tasks == 0 {
        return None;
    }
    let count = f64::from(tasks);
    let mean = leads.iter().sum::<f64>() / count;
    let standard_error = if tasks < 2 {
        None
    } else {
        let apart: f64 = leads.iter().map(|lead| (lead - mean) * (lead - mean)).sum();
        Some((apart / (count - 1.0) / count).sqrt())
    };
    Some(Difference {
        tasks,
        mean,
        standard_error,
    })
}

#[cfg(test)]
mod tests {
    use super::{Pair, Verdict, compare};
    use crate::chance::TaskCount;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const P: Verdict = Verdict::Passed;
    const N: Verdict = Verdict::NotAsAsked;
    const M: Verdict = Verdict::NotJudged;

    /// A task's pairs, each written current first, candidate second.
    fn task(pairs: &[(Verdict, Verdict)]) -> Vec<Pair> {
        pairs
            .iter()
            .map(|(current, candidate)| Pair {
                current: *current,
                candidate: *candidate,
            })
            .collect()
    }

    fn close(left: f64, right: f64) -> bool {
        (left - right).abs() < 1e-12
    }

    /// A task as the gate counts it.
    const fn count(ahead: u32, behind: u32, pairs: u32) -> TaskCount {
        TaskCount {
            ahead,
            behind,
            pairs,
        }
    }

    #[test]
    fn nothing_compared_shows_nothing() -> TestResult {
        let seen = compare(&[]).ok_or("more pairs than can be counted")?;
        assert_eq!(seen.tasks, 0);
        assert_eq!(seen.pairs, 0);
        assert_eq!(seen.difference, None);
        assert_eq!(seen.for_the_gate.tasks, 0);
        assert_eq!(seen.for_the_gate.mean, None);
        assert!(seen.for_the_gate.counts().is_empty());
        // A task with no pair at all is a task of which nothing is known.
        let seen = compare(&[Vec::new()]).ok_or("more pairs than can be counted")?;
        assert_eq!((seen.tasks, seen.tasks_not_judged), (0, 1));
        assert_eq!(seen.for_the_gate.tasks, 0);
        Ok(())
    }

    #[test]
    fn each_pair_is_counted_where_it_belongs() -> TestResult {
        let seen = compare(&[
            task(&[(N, P), (N, P), (P, P)]),
            task(&[(P, N), (N, N), (P, P)]),
            task(&[(P, P), (N, N), (N, N)]),
        ])
        .ok_or("more pairs than can be counted")?;
        assert_eq!(seen.tasks, 3);
        assert_eq!(seen.tasks_not_judged, 0);
        assert_eq!(seen.pairs, 9);
        assert_eq!(seen.pairs_not_judged, 0);
        assert_eq!(seen.current_passed, 4);
        assert_eq!(seen.candidate_passed, 5);
        assert_eq!((seen.current_not_judged, seen.candidate_not_judged), (0, 0));
        let gate = &seen.for_the_gate;
        assert_eq!(gate.tasks, 3);
        assert_eq!(
            (gate.tasks_ahead, gate.tasks_behind, gate.tasks_even),
            (1, 1, 1)
        );
        assert_eq!(
            gate.counts(),
            &[count(2, 0, 3), count(0, 1, 3), count(0, 0, 3)]
        );
        let difference = seen.difference.ok_or("no task has a matched pair")?;
        assert_eq!(difference.tasks, 3);
        // The leads are 2/3, -1/3 and 0: their average is 1/9.
        assert!(close(difference.mean, 1.0 / 9.0), "{}", difference.mean);
        // With every run judged, the gate's count is the same.
        assert_eq!(seen.for_the_gate.mean, Some(difference.mean));
        Ok(())
    }

    #[test]
    fn for_a_person_what_was_not_judged_is_neither_passed_nor_not_as_asked() -> TestResult {
        let seen = compare(&[
            // One pair of three is matched, and the candidate passed it.
            task(&[(N, P), (M, P), (P, M)]),
            // No pair is matched.
            task(&[(M, P), (M, M)]),
        ])
        .ok_or("more pairs than can be counted")?;
        assert_eq!(seen.tasks, 1);
        assert_eq!(seen.tasks_not_judged, 1);
        assert_eq!(seen.pairs, 1);
        assert_eq!(seen.pairs_not_judged, 4);
        assert_eq!(seen.current_passed, 0);
        assert_eq!(seen.candidate_passed, 1);
        assert_eq!((seen.current_not_judged, seen.candidate_not_judged), (3, 2));
        let difference = seen.difference.ok_or("no task has a matched pair")?;
        // The one task's lead is 1 over its 1 matched pair, not 1 over 3.
        assert_eq!(difference.tasks, 1);
        assert!(close(difference.mean, 1.0), "{}", difference.mean);
        assert_eq!(difference.standard_error, None);
        assert_eq!(difference.interval(0.95), None);
        Ok(())
    }

    #[test]
    fn for_the_gate_what_was_not_judged_counts_against_the_candidate() -> TestResult {
        // One pair a task, every way a run can be not judged.
        let one = |current, candidate| {
            compare(&[task(&[(current, candidate)])])
                .and_then(|seen| seen.for_the_gate.counts().first().copied())
        };
        const AHEAD: Option<TaskCount> = Some(count(1, 0, 1));
        const EVEN: Option<TaskCount> = Some(count(0, 0, 1));
        const BEHIND: Option<TaskCount> = Some(count(0, 1, 1));
        // The candidate's run was not judged: it has not passed.
        assert_eq!(one(P, M), BEHIND);
        assert_eq!(one(N, M), EVEN);
        // The current agent version's run was not judged: it has passed.
        assert_eq!(one(M, P), EVEN);
        assert_eq!(one(M, N), BEHIND);
        // Neither was judged: both at once.
        assert_eq!(one(M, M), BEHIND);
        // The only way ahead is a pair of which both runs were judged.
        assert_eq!(one(N, P), AHEAD);
        // And with both judged, the count is the plain one.
        assert_eq!(one(P, N), BEHIND);
        assert_eq!(one(P, P), EVEN);
        assert_eq!(one(N, N), EVEN);

        let seen = compare(&[
            // Ahead in the first pair, even in the second, behind in the
            // third.
            task(&[(N, P), (M, P), (P, M)]),
            // Even in the first, behind in the second.
            task(&[(M, P), (M, M)]),
        ])
        .ok_or("more pairs than can be counted")?;
        let gate = &seen.for_the_gate;
        assert_eq!(gate.tasks, 2);
        assert_eq!(
            (gate.tasks_ahead, gate.tasks_behind, gate.tasks_even),
            (0, 1, 1)
        );
        // One pair ahead and one behind of three; one behind of two. The
        // leads are nought and minus one half.
        assert_eq!(gate.counts(), &[count(1, 1, 3), count(0, 1, 2)]);
        assert_eq!(gate.mean, Some(-0.25));
        Ok(())
    }

    #[test]
    fn a_candidate_whose_failed_runs_are_not_judged_gains_nothing_at_the_gate() -> TestResult {
        // The same pairs twice. The second time, every run the candidate
        // did not pass is given as not judged instead.
        let honest = compare(&[task(&[(P, N), (P, N), (N, P)]), task(&[(P, N), (N, P)])])
            .ok_or("more pairs than can be counted")?;
        let hidden = compare(&[task(&[(P, M), (P, M), (N, P)]), task(&[(P, M), (N, P)])])
            .ok_or("more pairs than can be counted")?;
        // The gate sees the same thing both times.
        assert_eq!(honest.for_the_gate, hidden.for_the_gate);
        assert_eq!(
            hidden.for_the_gate.counts(),
            &[count(1, 2, 3), count(1, 1, 2)]
        );
        // A person is shown a candidate that passed all it was judged on,
        // and beside it that three of its five runs were not judged.
        let shown = hidden.difference.ok_or("no task has a matched pair")?;
        assert!(close(shown.mean, 1.0), "{}", shown.mean);
        assert_eq!(hidden.pairs, 2);
        assert_eq!(hidden.pairs_not_judged, 3);
        assert_eq!(hidden.candidate_not_judged, 3);
        assert_eq!(hidden.current_not_judged, 0);
        Ok(())
    }

    #[test]
    fn the_order_of_tasks_and_of_pairs_changes_nothing() -> TestResult {
        let one = compare(&[
            task(&[(N, P), (P, P), (N, N)]),
            task(&[(P, N), (N, P), (M, P)]),
            task(&[(N, P)]),
        ])
        .ok_or("more pairs than can be counted")?;
        let other = compare(&[
            task(&[(N, P)]),
            task(&[(M, P), (N, P), (P, N)]),
            task(&[(N, N), (N, P), (P, P)]),
        ])
        .ok_or("more pairs than can be counted")?;
        // The gate's counts are the same tasks, the other way round.
        let mut turned = other.for_the_gate.counts().to_vec();
        turned.reverse();
        assert_eq!(one.for_the_gate.counts(), turned.as_slice());
        // The averages are sums of the same numbers in another order, which
        // a float may round differently in its last place.
        assert_eq!(
            (one.pairs, one.pairs_not_judged),
            (other.pairs, other.pairs_not_judged)
        );
        let (one, other) = (
            one.difference.ok_or("no task has a matched pair")?,
            other.difference.ok_or("no task has a matched pair")?,
        );
        assert!(close(one.mean, other.mean));
        assert!(close(
            one.standard_error.unwrap_or(0.0),
            other.standard_error.unwrap_or(1.0)
        ));
        Ok(())
    }

    #[test]
    fn the_average_weighs_every_task_the_same() -> TestResult {
        // One task with six pairs, all even; one with a single pair that
        // the candidate passed.
        let seen = compare(&[
            task(&[(P, P), (P, P), (N, N), (N, N), (P, P), (P, P)]),
            task(&[(N, P)]),
        ])
        .ok_or("more pairs than can be counted")?;
        let difference = seen.difference.ok_or("no task has a matched pair")?;
        assert!(close(difference.mean, 0.5), "{}", difference.mean);
        // Two tasks, at 0 and at 1: the standard error is one half.
        let error = difference.standard_error.unwrap_or(0.0);
        assert!(close(error, 0.5), "{error}");
        // With one degree of freedom the 95 per cent point is 12.706.
        let (low, high) = difference.interval(0.95).unwrap_or((0.0, 0.0));
        assert!((low - (0.5 - 6.353)).abs() < 0.001, "{low}");
        assert!((high - (0.5 + 6.353)).abs() < 0.001, "{high}");
        Ok(())
    }

    #[test]
    fn tasks_that_all_say_the_same_give_an_interval_of_no_width() -> TestResult {
        // A limit of the interval, shown: it knows how far the tasks lie
        // apart and nothing else. Three tasks that came out alike lie no
        // way apart, and three tasks do not make anyone that sure.
        let seen = compare(&[task(&[(N, P)]), task(&[(N, P)]), task(&[(N, P)])])
            .ok_or("more pairs than can be counted")?;
        let difference = seen.difference.ok_or("no task has a matched pair")?;
        assert_eq!(difference.interval(0.95), Some((1.0, 1.0)));
        Ok(())
    }
}
