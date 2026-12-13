//! How far a count can be trusted: the exact interval.
//!
//! Every interval here rests on one sum, the chance of so many hits among
//! so many units that each hit with the same chance and do not influence
//! each other. Nothing is approximated by a bell curve, so an interval
//! holds for three units as it does for three thousand, and for a share
//! of nought, where a curve would give an interval with no width at all.
//!
//! **What an interval promises.** Were the same count made again and again
//! on new units of the same kind, the interval would hold the true share
//! at least 95 times in 100: at least, not about. With few units, or a
//! share near nought or near all, it holds it more often than that. It
//! promises nothing if the units influence each other.
//!
//! **Rounding goes outwards.** A bound is given in parts per million. A
//! lower bound is rounded down and an upper bound up, and the sum is
//! held to a little less than it may be, so that the last digits of a
//! float can make an interval wider and never narrower.
//!
//! **Up to a million units.** The sum is worked out term by term, and its
//! error grows with the number of terms. Up to [`MOST_UNITS`] the margin
//! below covers it many times over. Beyond, an interval is not worked out
//! and is from nought to all: it says nothing rather than too much. No
//! file the platform reads holds that many sessions, tasks or operations.

/// A share of everything, in parts per million.
pub const MILLION: u32 = 1_000_000;

/// The most units, or values, an interval is worked out for.
pub const MOST_UNITS: u32 = 1_000_000;

/// How often an interval holds the truth, at the least.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sure {
    /// 95 times in 100: what a person is shown.
    NinetyFive,
    /// 97.5 times in 100: what each of two intervals is taken at, so that
    /// both hold together 95 times in 100.
    NinetySevenAndAHalf,
}

impl Sure {
    /// How often one end of the interval may be wrong: half of what is
    /// left, since an interval has two ends.
    fn miss_at_one_end(self) -> f64 {
        match self {
            Sure::NinetyFive => 0.025,
            Sure::NinetySevenAndAHalf => 0.0125,
        }
    }
}

/// What a sum of chances over `units` units is held to: a little less
/// than the miss it may reach. The error of the sum, measured against
/// arithmetic of sixty digits, is about one part in a thousand million at
/// a hundred thousand units and five parts in a hundred million at a
/// million (decision 0038). The margin is twenty times that or more, so a
/// bound is never the wrong side of the true one.
fn held_to(units: u32) -> f64 {
    1.0 - 1e-9 - f64::from(units) * 1e-12
}

/// The chance of `from` to `to` hits, both included, among `units` units
/// that each hit with chance `chance`.
///
/// The terms are worked out in logarithms, each from the one before, so
/// that a small one is not lost as nought on the way to a large one.
fn chance_of_between(from: u32, to: u32, units: u32, chance: f64) -> f64 {
    let to = to.min(units);
    if from > to {
        return 0.0;
    }
    if chance <= 0.0 {
        return if from == 0 { 1.0 } else { 0.0 };
    }
    if chance >= 1.0 {
        return if to == units { 1.0 } else { 0.0 };
    }
    let all = f64::from(units);
    let odds = (chance / (1.0 - chance)).ln();
    // The logarithm of the chance of no hit at all.
    let mut term = all * (-chance).ln_1p();
    let mut sum = 0.0_f64;
    for hits in 0..=to {
        if hits >= from {
            sum += term.exp();
        }
        let so_far = f64::from(hits);
        term += ((all - so_far) / (so_far + 1.0)).ln() + odds;
    }
    sum.min(1.0)
}

/// The chance of `fewest` hits or more.
fn chance_of_at_least(fewest: u32, units: u32, chance: f64) -> f64 {
    chance_of_between(fewest, units, units, chance)
}

/// The chance of `most` hits or fewer.
fn chance_of_at_most(most: u32, units: u32, chance: f64) -> f64 {
    chance_of_between(0, most, units, chance)
}

/// A share in parts per million, as a chance.
fn as_chance(per_million: u32) -> f64 {
    f64::from(per_million) / f64::from(MILLION)
}

/// The lower end: the largest share, in parts per million and rounded
/// down, under which `hits` or more among `units` would still be seen
/// less often than the miss allowed at one end. With no hit it is nought.
pub fn at_least_per_million(hits: u32, units: u32, sure: Sure) -> u32 {
    if hits == 0 || units == 0 || units > MOST_UNITS {
        return 0;
    }
    let miss = sure.miss_at_one_end() * held_to(units);
    // Too many hits to see by chance under `low`; not so under `high`.
    let (mut low, mut high) = (0_u32, MILLION);
    while high.saturating_sub(low) > 1 {
        let middle = low.midpoint(high);
        if chance_of_at_least(hits, units, as_chance(middle)) <= miss {
            low = middle;
        } else {
            high = middle;
        }
    }
    low
}

/// The upper end: the smallest share, in parts per million and rounded
/// up, under which `hits` or fewer among `units` would be seen less often
/// than the miss allowed at one end. With every unit a hit, or with no
/// unit, it is all.
pub fn at_most_per_million(hits: u32, units: u32, sure: Sure) -> u32 {
    if hits >= units || units > MOST_UNITS {
        return MILLION;
    }
    let miss = sure.miss_at_one_end() * held_to(units);
    // Not too few hits to see by chance under `low`; too few under `high`.
    let (mut low, mut high) = (0_u32, MILLION);
    while high.saturating_sub(low) > 1 {
        let middle = low.midpoint(high);
        if chance_of_at_most(hits, units, as_chance(middle)) <= miss {
            high = middle;
        } else {
            low = middle;
        }
    }
    high
}

/// The ranks, counted from 1 in the values sorted upwards, between which
/// the value lies that `per_cent` in a hundred values of this kind stay at
/// or under. `None` at an end means there are too few values to bound it
/// there: the true value may lie beyond every value seen.
///
/// It holds for values of any shape, at least as often as `sure` says, as
/// long as they do not influence each other.
pub fn ranks_around(values: u32, per_cent: u32, sure: Sure) -> (Option<u32>, Option<u32>) {
    if values == 0 || values > MOST_UNITS || per_cent == 0 || per_cent >= 100 {
        return (None, None);
    }
    let chance = f64::from(per_cent) / 100.0;
    let miss = sure.miss_at_one_end() * held_to(values);

    // The lower rank is too high if fewer values than it lie at or under
    // the true one. It is the largest rank for which that is rare enough.
    let rare_below = |rank: u32| chance_of_at_most(rank.saturating_sub(1), values, chance) <= miss;
    let lower = rare_below(1).then(|| {
        let (mut fits, mut does_not) = (1_u32, values.saturating_add(1));
        while does_not.saturating_sub(fits) > 1 {
            let middle = fits.midpoint(does_not);
            if rare_below(middle) {
                fits = middle;
            } else {
                does_not = middle;
            }
        }
        fits
    });

    // The upper rank is too low if that many values or more lie under the
    // true one. It is the smallest rank for which that is rare enough.
    let rare_above = |rank: u32| chance_of_at_least(rank, values, chance) <= miss;
    let upper = rare_above(values).then(|| {
        let (mut does_not, mut fits) = (0_u32, values);
        while fits.saturating_sub(does_not) > 1 {
            let middle = does_not.midpoint(fits);
            if rare_above(middle) {
                fits = middle;
            } else {
                does_not = middle;
            }
        }
        fits
    });
    (lower, upper)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The intervals of a few counts, worked out with exact fractions by a
    /// script outside this repository and rounded outwards by hand.
    #[test]
    fn the_bounds_are_those_worked_out_with_exact_fractions() {
        for (hits, units, low, high) in EXACT {
            assert_eq!(
                at_least_per_million(hits, units, Sure::NinetyFive),
                low,
                "{hits} of {units}"
            );
            assert_eq!(
                at_most_per_million(hits, units, Sure::NinetyFive),
                high,
                "{hits} of {units}"
            );
        }
    }

    const EXACT: [(u32, u32, u32, u32); 8] = [
        (0, 10, 0, 308_498),
        (3, 10, 66_739, 652_453),
        (0, 100, 0, 36_217),
        (50, 100, 398_321, 601_679),
        (30, 30, 884_296, 1_000_000),
        (0, 300, 0, 12_221),
        (299, 300, 981_568, 999_916),
        (7, 20, 153_909, 592_189),
    ];

    #[test]
    fn nothing_counted_says_nothing() {
        assert_eq!(at_least_per_million(0, 0, Sure::NinetyFive), 0);
        assert_eq!(at_most_per_million(0, 0, Sure::NinetyFive), MILLION);
    }

    #[test]
    fn an_interval_taken_surer_is_wider() {
        for (hits, units) in [(0, 10), (3, 10), (50, 100), (999, 1_000), (40, 40)] {
            assert!(
                at_least_per_million(hits, units, Sure::NinetySevenAndAHalf)
                    <= at_least_per_million(hits, units, Sure::NinetyFive)
            );
            assert!(
                at_most_per_million(hits, units, Sure::NinetySevenAndAHalf)
                    >= at_most_per_million(hits, units, Sure::NinetyFive)
            );
        }
    }

    #[test]
    fn more_hits_never_lower_a_bound() {
        for units in [1, 2, 7, 30, 200] {
            let mut before = (0, 0);
            for hits in 0..=units {
                let now = (
                    at_least_per_million(hits, units, Sure::NinetyFive),
                    at_most_per_million(hits, units, Sure::NinetyFive),
                );
                assert!(now.0 >= before.0 && now.1 >= before.1, "{hits} of {units}");
                assert!(now.0 <= now.1);
                before = now;
            }
        }
    }

    /// The chance of exactly `hits` among `units`, worked out another way
    /// than the code under test: the number of ways, as a product, times
    /// the powers. A term too small for a float comes out as nought, and
    /// none of those weighs anything here.
    fn chance_of_exactly(hits: u32, units: u32, chance: f64) -> f64 {
        let mut ways = 1.0_f64;
        for step in 1..=hits {
            ways =
                ways * f64::from(units.saturating_sub(hits).saturating_add(step)) / f64::from(step);
        }
        let as_power = |count: u32| i32::try_from(count).unwrap_or(i32::MAX);
        ways * chance.powi(as_power(hits))
            * (1.0 - chance).powi(as_power(units.saturating_sub(hits)))
    }

    /// The same chance, summed from `from` to `to`.
    fn chance_of_from_to(from: u32, to: u32, units: u32, chance: f64) -> f64 {
        (from..=to.min(units))
            .map(|hits| chance_of_exactly(hits, units, chance))
            .sum()
    }

    /// How often the interval holds a true share, summed over every count
    /// that can come out: no sample is drawn, so this is the chance itself.
    fn holds_the_truth(units: u32, truth_per_million: u32) -> f64 {
        let truth = as_chance(truth_per_million);
        let mut chance = 0.0;
        for hits in 0..=units {
            let low = at_least_per_million(hits, units, Sure::NinetyFive);
            let high = at_most_per_million(hits, units, Sure::NinetyFive);
            if low <= truth_per_million && truth_per_million <= high {
                chance += chance_of_exactly(hits, units, truth);
            }
        }
        chance
    }

    #[test]
    fn the_two_ways_of_working_out_a_chance_agree() {
        for units in [1, 5, 40, 317] {
            for truth in [0.001, 0.3, 0.5, 0.97] {
                for to in [0, units / 3, units] {
                    let one = chance_of_between(0, to, units, truth);
                    let other = chance_of_from_to(0, to, units, truth);
                    assert!(
                        (one - other).abs() < 1e-12,
                        "{units} {truth} {to}: {one} {other}"
                    );
                }
            }
        }
    }

    /// With every unit a hit, the lower end is the share whose power
    /// `units` is the miss, and with none the upper end is all less that:
    /// bounds that need no sum, worked out here with sixty digits by a
    /// script outside this repository and rounded outwards.
    #[test]
    fn with_many_units_a_bound_is_still_never_the_wrong_side() {
        let closed = [
            (10_u32, 691_502_u32, 308_498_u32),
            (1_000, 996_317, 3_683),
            (99_999, 999_963, 37),
            (100_000, 999_963, 37),
            (1_000_000, 999_996, 4),
        ];
        for (units, low, high) in closed {
            let found_low = at_least_per_million(units, units, Sure::NinetyFive);
            let found_high = at_most_per_million(0, units, Sure::NinetyFive);
            // Never inside, and outside by a part at the most.
            assert!(
                found_low <= low && low.saturating_sub(found_low) <= 1,
                "{units}: {found_low}"
            );
            assert!(
                found_high >= high && found_high.saturating_sub(high) <= 1,
                "{units}: {found_high}"
            );
        }
        // Beyond the most units, nothing is said.
        let beyond = MOST_UNITS.saturating_add(1);
        assert_eq!(at_least_per_million(beyond, beyond, Sure::NinetyFive), 0);
        assert_eq!(at_most_per_million(0, beyond, Sure::NinetyFive), MILLION);
        assert_eq!(ranks_around(beyond, 50, Sure::NinetyFive), (None, None));
    }

    /// The claim of this module, for every true share on a grid and for
    /// few units and many: at least 95 times in 100.
    #[test]
    fn the_interval_holds_the_truth_at_least_95_times_in_100() {
        let mut lowest = 1.0_f64;
        for units in [1, 2, 5, 13, 40, 100, 317] {
            for step in 0..=200 {
                let truth = step * 5_000;
                let chance = holds_the_truth(units, truth);
                assert!(chance >= 0.95, "{units} units, truth {truth}: {chance}");
                lowest = lowest.min(chance);
            }
        }
        // And it is not far above it where there is much to count: the
        // interval is not so wide that it would hold anything.
        assert!(lowest < 0.96, "{lowest}");
        assert!(holds_the_truth(317, 500_000) < 0.97);
    }

    #[test]
    fn the_ranks_are_those_worked_out_by_hand() {
        // Ten values bound the middle one between the second and the ninth.
        assert_eq!(ranks_around(10, 50, Sure::NinetyFive), (Some(2), Some(9)));
        // Ten values cannot bound the ninetieth in a hundred from above:
        // all ten lie under it once in three times.
        assert_eq!(ranks_around(10, 90, Sure::NinetyFive), (Some(7), None));
        assert_eq!(ranks_around(36, 90, Sure::NinetyFive), (Some(29), Some(36)));
        assert_eq!(
            ranks_around(1_000, 50, Sure::NinetyFive),
            (Some(469), Some(532))
        );
        assert_eq!(ranks_around(0, 50, Sure::NinetyFive), (None, None));
        assert_eq!(ranks_around(5, 0, Sure::NinetyFive), (None, None));
        assert_eq!(ranks_around(5, 100, Sure::NinetyFive), (None, None));
    }

    /// The ranks hold the true value at least 95 times in 100: the true
    /// value lies under the lower rank's value when fewer than that many
    /// values are at or under it, and over the upper rank's when that many
    /// or more are under it.
    #[test]
    fn the_ranks_hold_the_true_value_at_least_95_times_in_100() {
        for values in [3, 10, 36, 37, 100, 500] {
            for per_cent in [10, 50, 90, 99] {
                let chance = f64::from(per_cent) / 100.0;
                let (lower, upper) = ranks_around(values, per_cent, Sure::NinetyFive);
                let below = lower.map_or(0.0, |rank| {
                    chance_of_from_to(0, rank.saturating_sub(1), values, chance)
                });
                let above =
                    upper.map_or(0.0, |rank| chance_of_from_to(rank, values, values, chance));
                assert!(
                    below <= 0.025 && above <= 0.025,
                    "{values} {per_cent}: {below} {above}"
                );
                assert!(1.0 - below - above >= 0.95);
            }
        }
    }
}
