//! The intervals on simulated data: how often each holds a truth that
//! the test knows, because it made the data.
//!
//! Every world here is drawn many times over from a generator that
//! starts the same way on every run of the tests, so the counts below
//! are the same every time. In each world something is also taken away
//! before the interval is asked for, and taken away in the way that
//! would mislead most: what is missing is never missing at random here.
//!
//! **What these tests can show.** A count of trials can speak against
//! the claim that an interval holds the truth at least 95 times in 100,
//! and cannot prove it: an interval that holds it exactly 95 times in 100
//! is seen to hold it fewer than 1,900 times in 2,000 about half the
//! time. So a world fails only if so few held that this would be seen
//! less than once in a thousand times. The claim itself rests on the sums
//! in `interval.rs`, which weigh every count that can come out.

use crate::number::{Difference, Percentile, Share};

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

    /// A number from nought up to, but not reaching, `limit`.
    fn below(&mut self, limit: u64) -> u64 {
        self.next().checked_rem(limit).unwrap_or(0)
    }

    /// Yes, so many times in a million.
    fn hits(&mut self, per_million: u32) -> bool {
        self.below(1_000_000) < u64::from(per_million)
    }
}

/// How often each world is drawn.
const TRIALS: u32 = 2_000;

/// In how many of the trials `holds` said yes.
fn held(seed: u64, mut holds: impl FnMut(&mut Draws) -> Option<bool>) -> Option<u32> {
    let mut draws = Draws(seed);
    let mut held = 0_u32;
    for _ in 0..TRIALS {
        if holds(&mut draws)? {
            held = held.saturating_add(1);
        }
    }
    Some(held)
}

/// The fewest of the 2,000 trials that would be seen at least once in a
/// thousand times, were each to hold the truth 95 times in 100. Fewer
/// speaks against the claim. Worked out with exact fractions by a script
/// outside this repository, and checked below by other arithmetic.
const DOES_NOT_SPEAK_AGAINST_95: u32 = 1_869;

/// The chance that `held` or fewer of `TRIALS` hold the truth, when each
/// does 95 times in 100: each term is worked out on its own from
/// logarithms, not from the term before it.
fn chance_of_holding_no_more_than(held: u32) -> f64 {
    let ln_of_factorial = |count: u32| -> f64 { (2..=count).map(|n| f64::from(n).ln()).sum() };
    let all = ln_of_factorial(TRIALS);
    (0..=held)
        .map(|some| {
            let rest = TRIALS.saturating_sub(some);
            (all - ln_of_factorial(some) - ln_of_factorial(rest)
                + f64::from(some) * 0.95_f64.ln()
                + f64::from(rest) * 0.05_f64.ln())
            .exp()
        })
        .sum()
}

#[test]
fn the_count_that_speaks_against_the_claim_is_the_one_worked_out() {
    let below = DOES_NOT_SPEAK_AGAINST_95.saturating_sub(1);
    assert!(chance_of_holding_no_more_than(below) < 0.001);
    assert!(chance_of_holding_no_more_than(DOES_NOT_SPEAK_AGAINST_95) >= 0.001);
}

/// What is taken away from the units of a share before it is counted.
#[derive(Clone, Copy, Debug)]
enum Lost {
    Nothing,
    /// One unit in five, whatever it was.
    OneInFive,
    /// One hit in three, and nothing else: the units that would have
    /// raised the share are the ones that go missing.
    HitsOnly,
    /// One unit in three that was no hit, and nothing else.
    MissesOnly,
}

#[test]
fn a_share_holds_the_truth_at_least_95_times_in_100_whatever_is_lost() {
    let mut seed = 1_u64;
    let mut lowest = TRIALS;
    for units in [8_u32, 40, 200] {
        for truth in [30_000_u32, 500_000, 900_000] {
            for lost in [
                Lost::Nothing,
                Lost::OneInFive,
                Lost::HitsOnly,
                Lost::MissesOnly,
            ] {
                seed = seed.wrapping_add(1);
                let held = held(seed, |draws| {
                    let (mut hits, mut counted, mut not_known) = (0_u32, 0_u32, 0_u32);
                    for _ in 0..units {
                        let hit = draws.hits(truth);
                        let is_lost = match lost {
                            Lost::Nothing => false,
                            Lost::OneInFive => draws.below(5) == 0,
                            Lost::HitsOnly => hit && draws.below(3) == 0,
                            Lost::MissesOnly => !hit && draws.below(3) == 0,
                        };
                        if is_lost {
                            not_known = not_known.saturating_add(1);
                        } else {
                            counted = counted.saturating_add(1);
                            hits = hits.saturating_add(u32::from(hit));
                        }
                    }
                    let share = Share::of(hits, counted, not_known)?;
                    Some(share.at_least_per_million <= truth && truth <= share.at_most_per_million)
                });
                let held = held.unwrap_or(0);
                assert!(
                    held >= DOES_NOT_SPEAK_AGAINST_95,
                    "{units} units, truth {truth}, {lost:?}: {held}"
                );
                if matches!(lost, Lost::Nothing) {
                    lowest = lowest.min(held);
                }
            }
        }
    }
    // With nothing lost it is not far above 95 in 100 everywhere: the
    // interval is not so wide that it would hold anything.
    assert!(lowest < TRIALS / 100 * 97, "{lowest}");
}

/// Had what is not known been counted as nought, which is the mistake
/// this package is there to keep from, the interval would hold the
/// truth far less often than it says.
#[test]
fn counting_what_is_lost_as_nought_would_not_hold_the_truth() {
    let (units, truth) = (200_u32, 500_000_u32);
    let held = held(7, |draws| {
        let mut hits = 0_u32;
        for _ in 0..units {
            // A third of the hits are lost, and not counted as hits.
            if draws.hits(truth) && draws.below(3) != 0 {
                hits = hits.saturating_add(1);
            }
        }
        // The lost units counted as units that were no hit. Told as not
        // known instead, as this package tells them, the same draws hold
        // the truth as often as they should: the test of shares above has
        // a world in which the hits are lost.
        let share = Share::of(hits, units, 0)?;
        Some(share.at_least_per_million <= truth && truth <= share.at_most_per_million)
    });
    assert!(held.unwrap_or(TRIALS) < TRIALS / 10, "{held:?}");
}

/// A value drawn from a lopsided world: the square of an even draw, so
/// that small values are many and large ones few, and the largest is
/// about four times the middle one. The value that `per_cent` in a
/// hundred stay at or under is known, because the world is made from an
/// even draw.
fn lopsided(even_draw: u64) -> u64 {
    even_draw
        .saturating_mul(even_draw)
        .checked_div(10_000)
        .unwrap_or(0)
}

const EVEN_DRAWS: u64 = 1_000_000;

fn true_value(per_cent: u64) -> u64 {
    // The smallest even draw with that share of all draws at or under it.
    lopsided(
        (EVEN_DRAWS / 100)
            .saturating_mul(per_cent)
            .saturating_sub(1),
    )
}

/// Whether the two ends hold the truth. An end that is not known holds
/// anything: it says nothing.
fn between(percentile: &Percentile, truth: u64) -> bool {
    percentile.at_least.is_none_or(|least| least <= truth)
        && percentile.at_most.is_none_or(|most| truth <= most)
}

#[test]
fn a_percentile_holds_the_true_value_at_least_95_times_in_100() {
    let mut seed = 100_u64;
    let mut lowest = TRIALS;
    let mut both_ends_known = 0_u32;
    for values in [30_usize, 100, 400] {
        for per_cent in [50_u32, 90] {
            seed = seed.wrapping_add(1);
            let truth = true_value(u64::from(per_cent));
            let held = held(seed, |draws| {
                let drawn: Vec<u64> = (0..values)
                    .map(|_| lopsided(draws.below(EVEN_DRAWS)))
                    .collect();
                let percentile = Percentile::of(per_cent, &drawn, 0, 0)?;
                if percentile.at_least.is_some() && percentile.at_most.is_some() {
                    both_ends_known = both_ends_known.saturating_add(1);
                }
                Some(between(&percentile, truth))
            });
            let held = held.unwrap_or(0);
            assert!(
                held >= DOES_NOT_SPEAK_AGAINST_95,
                "{values} values, {per_cent} in 100: {held}"
            );
            lowest = lowest.min(held);
        }
    }
    assert!(lowest < TRIALS / 100 * 98, "{lowest}");
    // Thirty values cannot bound the ninetieth in a hundred from above,
    // and every other world here gives both ends.
    assert_eq!(both_ends_known, TRIALS.saturating_mul(5));
}

/// Which values of a world are not seen at all.
#[derive(Clone, Copy, Debug)]
enum End {
    /// The largest tenth: a wait that never ended, a call that never came
    /// back.
    Largest,
    /// The smallest tenth.
    Smallest,
}

#[test]
fn a_percentile_holds_the_true_value_when_the_largest_or_smallest_values_are_lost() {
    let mut seed = 200_u64;
    for end in [End::Largest, End::Smallest] {
        for values in [100_usize, 400] {
            for per_cent in [50_u32, 90] {
                seed = seed.wrapping_add(1);
                let truth = true_value(u64::from(per_cent));
                let lost = values / 10;
                let seen = |draws: &mut Draws| {
                    let mut drawn: Vec<u64> = (0..values)
                        .map(|_| lopsided(draws.below(EVEN_DRAWS)))
                        .collect();
                    drawn.sort_unstable();
                    match end {
                        End::Largest => drawn.truncate(values.saturating_sub(lost)),
                        End::Smallest => {
                            drawn.drain(..lost);
                        }
                    }
                    drawn
                };
                let held_with_them_told = held(seed, |draws| {
                    let drawn = seen(draws);
                    let percentile =
                        Percentile::of(per_cent, &drawn, u32::try_from(lost).ok()?, 0)?;
                    Some(between(&percentile, truth))
                });
                let held_with_them_told = held_with_them_told.unwrap_or(0);
                assert!(
                    held_with_them_told >= DOES_NOT_SPEAK_AGAINST_95,
                    "{end:?} {values} {per_cent}: {held_with_them_told}"
                );

                // Left untold, the same values mislead.
                let held_untold = held(seed, |draws| {
                    let drawn = seen(draws);
                    let percentile = Percentile::of(per_cent, &drawn, 0, 0)?;
                    Some(between(&percentile, truth))
                });
                let held_untold = held_untold.unwrap_or(TRIALS);
                assert!(
                    held_untold < held_with_them_told,
                    "{end:?} {values} {per_cent}: {held_untold}"
                );
            }
        }
    }
}

#[test]
fn a_percentile_holds_the_true_value_when_some_values_may_be_more() {
    let mut seed = 300_u64;
    for values in [100_usize, 400] {
        seed = seed.wrapping_add(1);
        let truth = true_value(50);
        // A twentieth of the values are seen as nought: what would have
        // added to them is not in the files. Which ones is not told.
        let cut = values / 20;
        let held = held(seed, |draws| {
            let mut drawn: Vec<u64> = (0..values)
                .map(|_| lopsided(draws.below(EVEN_DRAWS)))
                .collect();
            drawn.sort_unstable();
            drawn.reverse();
            for value in drawn.iter_mut().take(cut) {
                *value = 0;
            }
            let percentile = Percentile::of(50, &drawn, 0, u32::try_from(cut).ok()?)?;
            Some(between(&percentile, truth))
        });
        let held = held.unwrap_or(0);
        assert!(held >= DOES_NOT_SPEAK_AGAINST_95, "{values} values: {held}");
    }
}

#[test]
fn a_difference_holds_the_truth_at_least_95_times_in_100_whatever_is_lost() {
    let mut seed = 400_u64;
    // Until it is set, as many as a test that could not fail would give.
    let mut in_the_middle = TRIALS;
    // Ahead and behind, so many tasks in a million each.
    let worlds = [
        (0_u32, 0_u32),
        (100_000, 100_000),
        (300_000, 50_000),
        (20_000, 600_000),
        (500_000, 500_000),
    ];
    for tasks in [12_u32, 60, 300] {
        for (is_ahead, is_behind) in worlds {
            for lose_those_behind in [false, true] {
                seed = seed.wrapping_add(1);
                let truth = i64::from(is_ahead).saturating_sub(i64::from(is_behind));
                let held = held(seed, |draws| {
                    let (mut ahead, mut behind, mut even, mut not_known) =
                        (0_u32, 0_u32, 0_u32, 0_u32);
                    for _ in 0..tasks {
                        let drawn = draws.below(1_000_000);
                        if drawn < u64::from(is_ahead) {
                            ahead = ahead.saturating_add(1);
                        } else if drawn < u64::from(is_ahead).saturating_add(u64::from(is_behind)) {
                            // The tasks that speak against the candidate
                            // are the ones that go missing.
                            if lose_those_behind && draws.below(2) == 0 {
                                not_known = not_known.saturating_add(1);
                            } else {
                                behind = behind.saturating_add(1);
                            }
                        } else {
                            even = even.saturating_add(1);
                        }
                    }
                    let difference = Difference::of(ahead, behind, even, not_known)?;
                    Some(
                        difference.at_least_per_million <= truth
                            && truth <= difference.at_most_per_million,
                    )
                });
                let held = held.unwrap_or(0);
                assert!(
                    held >= DOES_NOT_SPEAK_AGAINST_95,
                    "{tasks} tasks, {is_ahead} {is_behind}, {lose_those_behind}: {held}"
                );
                // Ahead on half the tasks and behind on the other half, with
                // much to count and nothing lost: where the interval is
                // least cautious.
                if tasks == 300 && is_ahead == 500_000 && !lose_those_behind {
                    in_the_middle = held;
                }
            }
        }
    }
    // It is built from two intervals at 97.5 in 100 each, so it holds
    // more often than it says: in most worlds here 99 times in 100 or
    // more. These trials cannot tell that from two at 95, which hold often
    // enough here too: `number.rs` pins the 97.5. What they show is that
    // it is not far too wide where there is much to count: there it
    // misses the truth more than once in a hundred trials. On 8 December
    // 2026 it held it in 1,949 of the 2,000.
    assert!(in_the_middle <= TRIALS / 100 * 99, "{in_the_middle}");
}
