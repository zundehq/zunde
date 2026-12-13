//! The two pieces of arithmetic a comparison rests on.
//!
//! [`stake_after_bets`] is what the release gate decides by, whichever
//! question it is asked: what has a stake become that was bet, task after
//! task, against a candidate that should not be promoted?
//!
//! **It rounds against the candidate.** The stake is worked out in floats,
//! and a float keeps some sixteen digits. Every step that can lose a digit
//! is nudged downwards, so what comes out is never more than the true
//! stake. Rounding can turn a yes into a no, at the very edge, and never a
//! no into a yes.
//!
//! [`students_t_point`] is the usual multiplier for an interval around the
//! average of a few numbers. An interval made with it holds about as often
//! as it says, not exactly. It is what a person is shown, and the gate
//! decides nothing by it. `docs/decisions/0035` says what rests on which.

/// One task as the release gate counts it: of its `pairs` pairs, the
/// candidate is `ahead` in so many and `behind` in so many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskCount {
    pub ahead: u32,
    pub behind: u32,
    pub pairs: u32,
}

/// What a stake of one has become after it was bet, on every task in turn,
/// against a candidate that is worse by the margin.
///
/// A task's lead is `ahead` less `behind`, divided by `pairs`. It runs
/// from minus one, where the candidate is behind in every pair, to one.
/// The margin is in thousandths, and a margin of nought bets against a
/// candidate that is no better.
///
/// On each task the stake is multiplied by `1 + bet * (lead + margin)`:
/// it grows where the task's lead lies above minus the margin and
/// shrinks where it lies below. If the candidate is worse by the margin or
/// more, on average over the tasks, that is a game it cannot expect to win:
/// the stake that is left averages one at the most, whatever the tasks
/// are, as long as they do not influence each other. A stake that averages
/// at most one, and is never below nought, comes out at twenty or more at
/// most one time in twenty. That is all the release gate needs
/// (`docs/decisions/0035` has the reason in full).
///
/// How much to bet is fixed here, before anything is seen. The largest bet
/// that can never lose more than the stake is `1 / (1 - margin)`. A
/// quarter of the stake goes on that bet, and a quarter each on a half, a
/// quarter and an eighth of it (`ONE_IN`): a large bet does well where
/// nearly every task comes out even, a small one where the tasks lie far
/// apart. What is handed back is the four added together.
///
/// It is never more than the true stake: every quotient, product and sum
/// that may have been rounded is moved one float down. Far from the sizes
/// a decision turns on it can be a good deal less. A stake too large for a
/// float comes back as a float of about a quarter of the largest or more,
/// never as infinity. A stake below two to the power minus 512 comes back
/// as nought.
///
/// `None` for a margin of a thousand thousandths or more, for a task with
/// no pairs, and for a task that is ahead and behind in more pairs than it
/// has.
pub fn stake_after_bets(tasks: &[TaskCount], margin_per_thousand: u32) -> Option<f64> {
    if margin_per_thousand >= 1000 {
        return None;
    }
    for task in tasks {
        if task.pairs == 0 || task.ahead.checked_add(task.behind)? > task.pairs {
            return None;
        }
    }
    let mut stake = 0.0_f64;
    for one_in in ONE_IN {
        // A quarter of a float is that float exactly: `one_bet` hands
        // back nothing so small that halving it twice would lose a digit.
        let part = STAKE_ON_EACH * one_bet(tasks, margin_per_thousand, one_in);
        stake = (stake + part).next_down().max(0.0);
    }
    Some(stake)
}

/// The sizes of the four bets: the largest bet, divided by each of these.
const ONE_IN: [u32; 4] = [1, 2, 4, 8];

/// What part of the stake goes on each of the bets.
const STAKE_ON_EACH: f64 = 0.25;

/// What a stake of one becomes when the same bet is made on every task and
/// the winnings ride: the largest bet divided by `one_in`.
///
/// **Each task's factor is one division of two whole numbers.** With `m`
/// for the margin in thousandths, the factor
/// `1 + bet * (lead + margin)` is
///
/// ```text
/// one_in * pairs * (1000 - m)  +  1000 * (ahead - behind)  +  pairs * m
/// ---------------------------------------------------------------------
///                   one_in * pairs * (1000 - m)
/// ```
///
/// Both are whole numbers below two to the power 53, which a float holds
/// exactly, and the upper one is never below nought. So a task in which
/// the candidate is behind in every pair gives the largest bet a factor of
/// exactly nought, and nothing is lost to rounding before the division.
///
/// **The product is kept in two parts,** because the product of many
/// factors can leave the range of a float either way: a float, kept
/// between [`SMALL`] and [`LARGE`], and a count of how often it was
/// brought back there by multiplying with one of the two. Multiplying by a
/// power of two changes no digit.
///
/// What is handed back is never more than the true product. It is nought,
/// or at least [`SMALL`], or the largest float. A true product below
/// [`SMALL`] comes back as nought.
fn one_bet(tasks: &[TaskCount], margin_per_thousand: u32, one_in: u32) -> f64 {
    let margin = f64::from(margin_per_thousand);
    let mut stake = 1.0_f64;
    let mut scaled_down: i32 = 0;
    for task in tasks {
        let pairs = f64::from(task.pairs);
        let below = f64::from(one_in) * pairs * (1000.0 - margin);
        let above =
            below + 1000.0 * (f64::from(task.ahead) - f64::from(task.behind)) + pairs * margin;
        if above <= 0.0 {
            // Lost outright on the largest bet: nothing is left of it,
            // whatever came before and whatever comes after.
            return 0.0;
        }
        if above == below {
            // Exactly at the margin: the stake is as it was.
            continue;
        }
        stake = (stake * (above / below).next_down()).next_down();
        // A count that no longer fits its type ends the bet at nought,
        // which is never more than the true product. It would take more
        // tasks than there can be.
        if stake >= LARGE {
            stake *= SMALL;
            let Some(once_more) = scaled_down.checked_add(1) else {
                return 0.0;
            };
            scaled_down = once_more;
        } else if stake < SMALL {
            stake *= LARGE;
            let Some(once_less) = scaled_down.checked_sub(1) else {
                return 0.0;
            };
            scaled_down = once_less;
        }
    }
    if scaled_down < 0 {
        // Scaled up once, and at least one: put back, it is at least
        // `SMALL`. Anything else is less than `SMALL`, which is as good as
        // nought, and nought is not more than it.
        return if scaled_down == -1 && stake >= 1.0 {
            stake * SMALL
        } else {
            0.0
        };
    }
    // Put the scale back, a step at a time. Each step changes no digit
    // until the float runs out, and then the true product is beyond the
    // largest float.
    for _ in 0..scaled_down {
        stake *= LARGE;
        if stake.is_infinite() {
            return f64::MAX;
        }
    }
    stake
}

/// Two to the power 512, and one over it, written by their bits so that
/// each is exactly a power of two. Their product is one, and the square of
/// the first is just beyond the largest float.
const LARGE: f64 = f64::from_bits(0x5FF0_0000_0000_0000);
const SMALL: f64 = f64::from_bits(0x1FF0_0000_0000_0000);

/// The point that a Student's t with `freedom` degrees of freedom stays
/// below with the chance `chance`, for a chance from one half up to, but
/// not reaching, one.
///
/// It is found by halving: `within` says how much of the distribution
/// lies between a point and its mirror image, and the stretch that must
/// hold the answer is halved until its two ends are as good as one.
///
/// `None` for no degrees of freedom, or a chance outside that range.
pub fn students_t_point(freedom: u32, chance: f64) -> Option<f64> {
    if freedom == 0 || !(0.5..1.0).contains(&chance) {
        return None;
    }
    let below = |point: f64| 0.5 + within(freedom, point) / 2.0;

    let mut far = 1.0_f64;
    while below(far) < chance {
        far *= 2.0;
        if !far.is_finite() {
            return None;
        }
    }
    let mut near = 0.0_f64;
    for _ in 0..HALVINGS {
        let middle = near + (far - near) / 2.0;
        if below(middle) < chance {
            near = middle;
        } else {
            far = middle;
        }
    }
    Some(near + (far - near) / 2.0)
}

/// How often the stretch is halved: enough to leave less than a
/// millionth of a millionth of where it began.
const HALVINGS: u32 = 60;

/// The chance that a Student's t with `freedom` degrees of freedom lies
/// between `-point` and `point`, for a `point` of nought or more.
///
/// These are the two finite sums of Abramowitz and Stegun's handbook,
/// 26.7.3 for an odd number of degrees and 26.7.4 for an even one. With
/// `a` for the angle whose tangent is `point / sqrt(freedom)`:
///
/// - even: `sin a * (1 + 1/2 cos^2 a + (1*3)/(2*4) cos^4 a + ...)`, up to
///   the power `freedom - 2`;
/// - odd: `2/pi * (a + sin a * (cos a + 2/3 cos^3 a + (2*4)/(3*5) cos^5 a
///   + ...))`, up to the power `freedom - 2`; with one degree, `2/pi * a`.
///
/// Each term is the one before it times `k / (k + 1) * cos^2 a`, where `k`
/// goes up in twos: from 1 for an even number of degrees, from 2 for an
/// odd one.
fn within(freedom: u32, point: f64) -> f64 {
    let angle = (point / f64::from(freedom).sqrt()).atan();
    let (sine, cosine) = angle.sin_cos();
    let odd = freedom % 2 == 1;
    if freedom == 1 {
        return 2.0 / std::f64::consts::PI * angle;
    }

    let mut term = if odd { cosine } else { 1.0 };
    let mut sum = term;
    let mut k: u32 = if odd { 2 } else { 1 };
    while k.saturating_add(1) <= freedom.saturating_sub(2) {
        term *= f64::from(k) / (f64::from(k) + 1.0) * cosine * cosine;
        sum += term;
        k = k.saturating_add(2);
    }

    if odd {
        2.0 / std::f64::consts::PI * (angle + sine * sum)
    } else {
        sine * sum
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LARGE, ONE_IN, SMALL, STAKE_ON_EACH, TaskCount, one_bet, stake_after_bets, students_t_point,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn close(left: f64, right: f64, within: f64) -> bool {
        (left - right).abs() <= within
    }

    /// One float in so many: the two are the same number but for rounding.
    fn same_but_for_rounding(left: f64, right: f64) -> bool {
        (left - right).abs() <= left.abs().max(right.abs()) * 1e-9
    }

    /// A task with so many pairs ahead and behind, of `pairs`.
    const fn task(ahead: u32, behind: u32, pairs: u32) -> TaskCount {
        TaskCount {
            ahead,
            behind,
            pairs,
        }
    }

    const WON: TaskCount = task(1, 0, 1);
    const EVEN: TaskCount = task(0, 0, 1);
    const LOST: TaskCount = task(0, 1, 1);

    fn stake(tasks: &[TaskCount], margin_per_thousand: u32) -> Result<f64, &'static str> {
        stake_after_bets(tasks, margin_per_thousand).ok_or("nothing can be said of these tasks")
    }

    #[test]
    fn the_whole_stake_is_bet_and_the_scale_is_a_power_of_two() {
        let bets = f64::from(u32::try_from(ONE_IN.len()).unwrap_or(0));
        assert_eq!(STAKE_ON_EACH * bets, 1.0);
        assert_eq!(ONE_IN, [1, 2, 4, 8]);
        assert_eq!(LARGE, 2.0_f64.powi(512));
        assert_eq!(SMALL, 2.0_f64.powi(-512));
        assert_eq!(LARGE * SMALL, 1.0);
        assert!((LARGE * LARGE).is_infinite());
    }

    #[test]
    fn with_no_task_the_stake_is_as_it_was() -> TestResult {
        for margin in [0, 100, 999] {
            let left = stake(&[], margin)?;
            assert!(left <= 1.0 && close(left, 1.0, 1e-12), "{left}");
        }
        Ok(())
    }

    #[test]
    fn one_task_changes_the_stake_as_the_four_bets_say() -> TestResult {
        // A margin of two tenths: the largest bet is 1 / 0.8 = 1.25. A
        // task that came out at a lead of one half multiplies the four
        // bets by 1 + bet * 0.7:
        //   1.875, 1.4375, 1.21875 and 1.109375.
        // A quarter of each is 1.41015625.
        let left = stake(&[task(1, 0, 2)], 200)?;
        assert!(
            left <= 1.410_156_25 && close(left, 1.410_156_25, 1e-12),
            "{left}"
        );
        // The same lead from other numbers is the same task.
        assert_eq!(stake(&[task(3, 1, 4)], 200)?, left);
        // With no margin the largest bet is one, and a task won outright
        // doubles it: a quarter of 2, 1.5, 1.25 and 1.125.
        let left = stake(&[WON], 0)?;
        assert!(left <= 1.468_75 && close(left, 1.468_75, 1e-12), "{left}");
        Ok(())
    }

    #[test]
    fn a_task_lost_outright_leaves_nothing_of_the_largest_bet() -> TestResult {
        // A margin of one tenth. Of the half bet a half is left, of the
        // quarter bet three quarters, of the eighth seven eighths.
        assert_eq!(one_bet(&[LOST], 100, 1), 0.0);
        let left = stake(&[LOST], 100)?;
        assert!(left <= 0.531_25 && close(left, 0.531_25, 1e-12), "{left}");
        // And nothing brings it back: not a thousand tasks won before it,
        // nor after it.
        let won = vec![WON; 1_000];
        assert_eq!(one_bet(&[won.clone(), vec![LOST]].concat(), 100, 1), 0.0);
        assert_eq!(one_bet(&[vec![LOST], won].concat(), 100, 1), 0.0);
        Ok(())
    }

    #[test]
    fn wins_before_losses_and_losses_before_wins_leave_the_same_stake() -> TestResult {
        // Nine hundred tasks won outright take the largest bet past what a
        // float can hold. Eleven hundred lost outright then leave nothing
        // of it, and of the whole stake about 1.5 in a thousand million:
        // the average lead is minus one tenth, exactly the margin.
        let wins_first = [vec![WON; 900], vec![LOST; 1_100]].concat();
        let losses_first = [vec![LOST; 1_100], vec![WON; 900]].concat();
        let (one, other) = (stake(&wins_first, 100)?, stake(&losses_first, 100)?);
        assert!(same_but_for_rounding(one, other), "{one} and {other}");
        assert!(1.4e-9 < one && one < 1.6e-9, "{one}");

        // A thousand won outright, and a hundred that came out at -0.95.
        let wins_first = [vec![WON; 1_000], vec![task(0, 19, 20); 100]].concat();
        let losses_first = [vec![task(0, 19, 20); 100], vec![WON; 1_000]].concat();
        let (one, other) = (stake(&wins_first, 100)?, stake(&losses_first, 100)?);
        assert!(same_but_for_rounding(one, other), "{one} and {other}");
        // The wins alone are past what a float can hold, and what is left
        // after the losses is not: 4.55 with 220 noughts.
        assert!(4.5e220 < one && one < 4.6e220, "{one}");
        Ok(())
    }

    #[test]
    fn the_order_of_the_tasks_changes_the_stake_by_no_more_than_rounding() -> TestResult {
        // Three hundred tasks of every kind, in two orders.
        let mut tasks = Vec::new();
        for turn in 0..60_u32 {
            tasks.push(task(turn % 4, 0, 4));
            tasks.push(task(0, turn % 3, 5));
            tasks.push(task(2, 1, 3));
            tasks.push(EVEN);
            tasks.push(task(turn % 2, 1, 2));
        }
        let mut turned = tasks.clone();
        turned.reverse();
        for margin in [0, 50, 100, 500] {
            let (one, other) = (stake(&tasks, margin)?, stake(&turned, margin)?);
            assert!(same_but_for_rounding(one, other), "{one} and {other}");
        }
        Ok(())
    }

    #[test]
    fn a_higher_lead_never_leaves_a_smaller_stake() -> TestResult {
        // One task of four pairs among others, at every lead it can have
        // from the lowest to the highest.
        let others = [task(1, 0, 3), EVEN, task(0, 1, 2), WON];
        let rising = [
            (0, 4),
            (0, 3),
            (0, 2),
            (0, 1),
            (0, 0),
            (1, 0),
            (2, 0),
            (3, 0),
            (4, 0),
        ];
        for margin in [0, 100, 500, 999] {
            let mut before = 0.0_f64;
            for (ahead, behind) in rising {
                let tasks = [others.as_slice(), &[task(ahead, behind, 4)]].concat();
                let left = stake(&tasks, margin)?;
                assert!(left >= before, "{ahead} ahead, {behind} behind: {left}");
                before = left;
            }
        }
        // The same lead reached two ways is the same stake.
        let one = stake(&[others.as_slice(), &[task(2, 1, 4)]].concat(), 100)?;
        let other = stake(&[others.as_slice(), &[task(1, 0, 4)]].concat(), 100)?;
        assert_eq!(one, other);
        Ok(())
    }

    #[test]
    fn a_candidate_exactly_at_the_margin_wins_nothing_whatever_it_bets() -> TestResult {
        // A thousand tasks of ten pairs, each one pair behind: every
        // lead is minus one tenth, the margin. Every factor is exactly
        // one, and the stake is as it was.
        let left = stake(&vec![task(0, 1, 10); 1_000], 100)?;
        assert!(left <= 1.0 && close(left, 1.0, 1e-12), "{left}");
        // With no margin, the same of tasks that came out even.
        let left = stake(&vec![EVEN; 1_000], 0)?;
        assert!(left <= 1.0 && close(left, 1.0, 1e-12), "{left}");
        Ok(())
    }

    #[test]
    fn a_stake_too_large_or_too_small_for_a_float_is_still_on_the_right_side() -> TestResult {
        // Three thousand tasks won outright: more than a float can hold.
        // What comes back is large, and it is a number.
        let left = stake(&vec![WON; 3_000], 100)?;
        assert!(left.is_finite() && left > 1e300, "{left}");
        // Three thousand lost outright: the true stake is about 2.6 with
        // 174 noughts before it. A float could hold that. This code hands
        // back nought for anything below two to the power minus 512,
        // which is never more than the true stake.
        assert_eq!(stake(&vec![LOST; 3_000], 100)?, 0.0);
        // A product that left the float's range downwards and came back.
        let back = [vec![task(0, 9, 10); 4_000], vec![WON; 4_000]].concat();
        let turned = [vec![WON; 4_000], vec![task(0, 9, 10); 4_000]].concat();
        let (one, other) = (stake(&back, 100)?, stake(&turned, 100)?);
        assert!(same_but_for_rounding(one, other), "{one} and {other}");
        assert!(one.is_finite() && one > 0.0, "{one}");
        Ok(())
    }

    #[test]
    fn nothing_is_said_of_a_margin_or_a_task_that_cannot_be() {
        assert_eq!(stake_after_bets(&[WON], 1000), None);
        assert_eq!(stake_after_bets(&[WON], u32::MAX), None);
        assert!(stake_after_bets(&[WON, LOST], 999).is_some());
        // A task with no pairs, and tasks ahead or behind in more pairs
        // than they have.
        assert_eq!(stake_after_bets(&[task(0, 0, 0)], 100), None);
        assert_eq!(stake_after_bets(&[task(2, 0, 1)], 100), None);
        assert_eq!(stake_after_bets(&[task(1, 1, 1)], 100), None);
        assert_eq!(stake_after_bets(&[task(u32::MAX, 1, u32::MAX)], 100), None);
        // The largest task there can be is counted.
        assert!(stake_after_bets(&[task(u32::MAX, 0, u32::MAX)], 999).is_some());
        assert!(stake_after_bets(&[task(0, u32::MAX, u32::MAX)], 0).is_some());
    }

    #[test]
    fn the_points_agree_with_a_printed_table() {
        // Two-sided 95 per cent, which is the chance 0.975.
        for (freedom, point) in [
            (1_u32, 12.706),
            (2, 4.303),
            (3, 3.182),
            (5, 2.571),
            (10, 2.228),
            (20, 2.086),
            (30, 2.042),
            (60, 2.000),
            (120, 1.980),
        ] {
            let found = students_t_point(freedom, 0.975).unwrap_or(0.0);
            assert!(
                close(found, point, 0.0006),
                "{freedom} degrees: {found}, not {point}"
            );
        }
        // One-sided 95 per cent, and 99.
        for (freedom, chance, point) in [
            (1_u32, 0.95, 6.314),
            (4, 0.95, 2.132),
            (10, 0.95, 1.812),
            (30, 0.95, 1.697),
            (9, 0.99, 2.821),
            (40, 0.99, 2.423),
        ] {
            let found = students_t_point(freedom, chance).unwrap_or(0.0);
            assert!(
                close(found, point, 0.0006),
                "{freedom} degrees at {chance}: {found}, not {point}"
            );
        }
    }

    #[test]
    fn one_and_two_degrees_agree_with_their_closed_forms() {
        // With two degrees, the share below `t` is 1/2 + t / (2 sqrt(2 + t^2)):
        // 0.975 is reached at sqrt(2 * 0.95^2 / (1 - 0.95^2)).
        let two = students_t_point(2, 0.975).unwrap_or(0.0);
        let exact = (2.0_f64 * 0.95 * 0.95 / (1.0 - 0.95 * 0.95)).sqrt();
        assert!(close(two, exact, 1e-9), "{two}, not {exact}");
        // With one degree it is 1/2 + atan(t) / pi: 0.75 is reached at 1.
        let one = students_t_point(1, 0.75).unwrap_or(0.0);
        assert!(close(one, 1.0, 1e-9), "{one}");
    }

    #[test]
    fn with_many_degrees_the_point_is_the_normal_curves() {
        let found = students_t_point(100_000, 0.975).unwrap_or(0.0);
        assert!(close(found, 1.960, 0.0006), "{found}");
    }

    #[test]
    fn the_middle_is_nought_and_nothing_is_said_outside_the_range() {
        let middle = students_t_point(7, 0.5).unwrap_or(1.0);
        assert!(close(middle, 0.0, 1e-9), "{middle}");
        assert_eq!(students_t_point(0, 0.975), None);
        assert_eq!(students_t_point(7, 1.0), None);
        assert_eq!(students_t_point(7, 0.4), None);
        assert_eq!(students_t_point(7, f64::NAN), None);
    }
}
