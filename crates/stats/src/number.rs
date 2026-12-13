//! What a person is shown: a figure, what it counts, and what was not
//! there to count.
//!
//! Three rules hold for every figure, and the tests of this package and
//! the black-box tests of the program hold each to them.
//!
//! 1. **A count is what the files hold.** It has no interval: nothing is
//!    estimated.
//! 2. **A share is of units that are taken not to influence each other,**
//!    and comes with the exact interval of [`crate::interval`]. The units
//!    are sessions or tasks, but for two shares, of operations and of
//!    requests for approval, which say in their own text that those may
//!    well hang together. A count of calls or of runs is never given as a
//!    share, because the calls of one session hang together.
//! 3. **What is not known is never counted as nought.** A unit whose
//!    answer is not known is told apart, and the interval is the one that
//!    holds whatever its answer was: the lower end as if no such unit
//!    were a hit, the upper end as if every one were.

use crate::interval::{MILLION, Sure, at_least_per_million, at_most_per_million, ranks_around};
use platform_core::json::Json;

/// A share: `hits` of the `counted` units whose answer is known, beside
/// `not_known` units whose answer is not. The interval is for the share
/// of all of them, and holds it at least 95 times in 100.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    pub hits: u32,
    pub counted: u32,
    pub not_known: u32,
    pub at_least_per_million: u32,
    pub at_most_per_million: u32,
}

impl Share {
    /// `None` if there are more hits than units counted, or more units
    /// than this arithmetic takes.
    pub fn of(hits: u32, counted: u32, not_known: u32) -> Option<Share> {
        Share::taken(hits, counted, not_known, Sure::NinetyFive)
    }

    fn taken(hits: u32, counted: u32, not_known: u32, sure: Sure) -> Option<Share> {
        if hits > counted {
            return None;
        }
        let units = counted.checked_add(not_known)?;
        Some(Share {
            hits,
            counted,
            not_known,
            at_least_per_million: at_least_per_million(hits, units, sure),
            at_most_per_million: at_most_per_million(hits.checked_add(not_known)?, units, sure),
        })
    }

    pub fn to_json(&self) -> Json {
        Json::object([
            ("hits", whole(u64::from(self.hits))),
            ("of", whole(u64::from(self.counted))),
            ("not_known", whole(u64::from(self.not_known))),
            (
                "at_least_per_million",
                whole(u64::from(self.at_least_per_million)),
            ),
            (
                "at_most_per_million",
                whole(u64::from(self.at_most_per_million)),
            ),
        ])
    }
}

/// The value that `per_cent` in a hundred values stay at or under: the
/// one among the values known, and the two values between which the true
/// one lies at least 95 times in 100, whatever shape the values have.
///
/// An end that is `None` is not known: there are too few values to bound
/// it, or too many of them are not known.
///
/// Two things can be missing, and they are told apart. A value that is
/// `not_known` was not seen at all: it may be smaller than every value
/// seen, or larger. And up to `may_be_more` of the values seen may in
/// truth be larger than they look, because what would have added to them
/// is not in the files: they count as seen for the lower end, and as
/// larger than every value for the upper end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Percentile {
    pub per_cent: u32,
    pub values: u32,
    pub not_known: u32,
    pub may_be_more: u32,
    pub among_the_known: Option<u64>,
    pub at_least: Option<u64>,
    pub at_most: Option<u64>,
}

impl Percentile {
    /// `known` in any order. `None` if there are more values than this
    /// arithmetic takes.
    pub fn of(
        per_cent: u32,
        known: &[u64],
        not_known: u32,
        may_be_more: u32,
    ) -> Option<Percentile> {
        let mut sorted = known.to_vec();
        sorted.sort_unstable();
        let values = u32::try_from(sorted.len()).ok()?;
        let all = values.checked_add(not_known)?;
        let at_rank = |rank: u32| -> Option<u64> {
            let place = usize::try_from(rank.checked_sub(1)?).ok()?;
            sorted.get(place).copied()
        };

        // The smallest value with `per_cent` in a hundred of the known at
        // or under it.
        let rank_among_the_known = u64::from(values)
            .saturating_mul(u64::from(per_cent))
            .div_ceil(100)
            .max(1);
        let among_the_known = u32::try_from(rank_among_the_known).ok().and_then(at_rank);

        let (lower, upper) = ranks_around(all, per_cent, Sure::NinetyFive);
        // For the lower end the values not known are taken as the
        // smallest of all, for the upper end as the largest.
        let at_least = lower.and_then(|rank| at_rank(rank.checked_sub(not_known)?));
        // As many of the known as may be more are taken as the largest
        // too, so the value that bounds the true one lies that much higher.
        let may_be_more = may_be_more.min(values);
        let at_most = upper.and_then(|rank| at_rank(rank.checked_add(may_be_more)?));
        Some(Percentile {
            per_cent,
            values,
            not_known,
            may_be_more,
            among_the_known,
            at_least,
            at_most,
        })
    }

    pub fn to_json(&self) -> Json {
        Json::object([
            ("per_cent", whole(u64::from(self.per_cent))),
            ("values", whole(u64::from(self.values))),
            ("not_known", whole(u64::from(self.not_known))),
            ("may_be_more", whole(u64::from(self.may_be_more))),
            (
                "among_the_known",
                self.among_the_known.map_or(Json::Null, whole),
            ),
            ("at_least", self.at_least.map_or(Json::Null, whole)),
            ("at_most", self.at_most.map_or(Json::Null, whole)),
        ])
    }
}

/// How two agent versions differ on the same tasks: the share of tasks on
/// which the candidate is ahead, less the share on which it is behind, in
/// parts per million, from a million behind to a million ahead.
///
/// The interval is built from two exact ones, for the share ahead and the
/// share behind, each taken at 97.5 in 100 so that both hold together at
/// least 95 times in 100. A task that is not known may be either, so it
/// widens both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub tasks: u32,
    pub ahead: u32,
    pub behind: u32,
    pub even: u32,
    pub not_known: u32,
    pub at_least_per_million: i64,
    pub at_most_per_million: i64,
}

impl Difference {
    /// `None` if there are more tasks than this arithmetic takes.
    pub fn of(ahead: u32, behind: u32, even: u32, not_known: u32) -> Option<Difference> {
        let known = ahead.checked_add(behind)?.checked_add(even)?;
        let sure = Sure::NinetySevenAndAHalf;
        let is_ahead = Share::taken(ahead, known, not_known, sure)?;
        let is_behind = Share::taken(behind, known, not_known, sure)?;
        Some(Difference {
            tasks: known.checked_add(not_known)?,
            ahead,
            behind,
            even,
            not_known,
            at_least_per_million: i64::from(is_ahead.at_least_per_million)
                .checked_sub(i64::from(is_behind.at_most_per_million))?,
            at_most_per_million: i64::from(is_ahead.at_most_per_million)
                .checked_sub(i64::from(is_behind.at_least_per_million))?,
        })
    }

    pub fn to_json(&self) -> Json {
        Json::object([
            ("tasks", whole(u64::from(self.tasks))),
            ("ahead", whole(u64::from(self.ahead))),
            ("behind", whole(u64::from(self.behind))),
            ("even", whole(u64::from(self.even))),
            ("not_known", whole(u64::from(self.not_known))),
            (
                "at_least_per_million",
                Json::Integer(self.at_least_per_million),
            ),
            (
                "at_most_per_million",
                Json::Integer(self.at_most_per_million),
            ),
        ])
    }
}

/// One figure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Figure {
    /// So many, as the files hold them.
    Count(u64),
    /// So many of each kind. The names come from the files or from the
    /// formats, in the order they are to be read.
    Counts(Vec<(String, u64)>),
    Share(Share),
    Percentile(Percentile),
    Difference(Difference),
    /// A word the files hold, such as a release gate's answer.
    Word(String),
}

impl Figure {
    /// The name of the kind, as the output of the program gives it.
    pub fn kind(&self) -> &'static str {
        match self {
            Figure::Count(_) => "count",
            Figure::Counts(_) => "counts",
            Figure::Share(_) => "share",
            Figure::Percentile(_) => "percentile",
            Figure::Difference(_) => "difference",
            Figure::Word(_) => "word",
        }
    }

    fn to_json(&self) -> Json {
        match self {
            Figure::Count(count) => whole(*count),
            Figure::Counts(counts) => Json::Array(
                counts
                    .iter()
                    .map(|(of, count)| {
                        Json::object([("of", Json::string(of)), ("count", whole(*count))])
                    })
                    .collect(),
            ),
            Figure::Share(share) => share.to_json(),
            Figure::Percentile(percentile) => percentile.to_json(),
            Figure::Difference(difference) => difference.to_json(),
            Figure::Word(word) => Json::string(word),
        }
    }
}

/// One figure with its name, and what it is of where a family holds the
/// same figure for more than one thing: an agent version, a fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Number {
    pub name: &'static str,
    pub about: String,
    /// What the figure counts, for a person to read.
    pub what: &'static str,
    pub figure: Figure,
}

impl Number {
    pub fn new(name: &'static str, what: &'static str, figure: Figure) -> Number {
        Number {
            name,
            about: String::new(),
            what,
            figure,
        }
    }

    pub fn about(mut self, about: &str) -> Number {
        about.clone_into(&mut self.about);
        self
    }

    fn to_json(&self) -> Json {
        Json::object([
            ("number", Json::string(self.name)),
            ("about", Json::string(&self.about)),
            ("what", Json::string(self.what)),
            ("kind", Json::string(self.figure.kind())),
            ("figure", self.figure.to_json()),
        ])
    }
}

/// A figure a person might look for and is not shown, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotShown {
    pub what: &'static str,
    pub why: String,
}

/// One of the six families of numbers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Family {
    pub name: &'static str,
    pub numbers: Vec<Number>,
    /// What the files did not hold, so that the counts above are of less
    /// than there was. One sentence each.
    pub lacks: Vec<String>,
    pub not_shown: Vec<NotShown>,
}

impl Family {
    pub fn to_json(&self) -> Json {
        Json::object([
            ("family", Json::string(self.name)),
            (
                "numbers",
                Json::Array(self.numbers.iter().map(Number::to_json).collect()),
            ),
            (
                "lacks",
                Json::Array(self.lacks.iter().map(|lack| Json::string(lack)).collect()),
            ),
            (
                "not_shown",
                Json::Array(
                    self.not_shown
                        .iter()
                        .map(|one| {
                            Json::object([
                                ("what", Json::string(one.what)),
                                ("why", Json::string(&one.why)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }

    /// The number of that name, and about that thing, if the family has it.
    pub fn number(&self, name: &str, about: &str) -> Option<&Figure> {
        self.numbers
            .iter()
            .find(|number| number.name == name && number.about == about)
            .map(|number| &number.figure)
    }
}

/// How often every interval of this package holds the truth, at the least,
/// in a hundred.
pub const HOLDS_AT_LEAST_PER_CENT: u32 = 95;

/// A share of all there is.
pub const ALL: u32 = MILLION;

fn whole(number: u64) -> Json {
    Json::Integer(i64::try_from(number).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_with_nothing_missing_is_the_exact_interval() {
        let share = Share::of(3, 10, 0);
        assert_eq!(
            share,
            Some(Share {
                hits: 3,
                counted: 10,
                not_known: 0,
                at_least_per_million: 66_739,
                at_most_per_million: 652_453
            })
        );
        assert_eq!(Share::of(4, 3, 0), None);
        assert_eq!(Share::of(0, u32::MAX, 1), None);
    }

    #[test]
    fn what_is_not_known_widens_a_share_and_never_counts_as_nought() {
        let whole = Share::of(60, 100, 0);
        // Ten of the hundred are not known: the lower end is that of 60
        // in 100, the upper end that of 70 in 100.
        let with_ten_not_known = Share::of(60, 90, 10);
        let as_if_none_hit = Share::of(60, 100, 0);
        let as_if_all_hit = Share::of(70, 100, 0);
        let low = |share: &Option<Share>| share.as_ref().map(|share| share.at_least_per_million);
        let high = |share: &Option<Share>| share.as_ref().map(|share| share.at_most_per_million);
        assert_eq!(low(&with_ten_not_known), low(&as_if_none_hit));
        assert_eq!(high(&with_ten_not_known), high(&as_if_all_hit));
        assert!(high(&with_ten_not_known) > high(&whole));
        // Nothing known at all says nothing.
        assert_eq!(
            (low(&Share::of(0, 0, 7)), high(&Share::of(0, 0, 7))),
            (Some(0), Some(ALL))
        );
        assert_eq!(
            (low(&Share::of(0, 0, 0)), high(&Share::of(0, 0, 0))),
            (Some(0), Some(ALL))
        );
    }

    #[test]
    fn a_percentile_is_bounded_by_two_of_the_values_seen() {
        let values: Vec<u64> = (1..=100)
            .map(|value: u64| value.saturating_mul(10))
            .collect();
        let middle = Percentile::of(50, &values, 0, 0);
        assert_eq!(
            middle,
            Some(Percentile {
                per_cent: 50,
                values: 100,
                not_known: 0,
                may_be_more: 0,
                among_the_known: Some(500),
                at_least: Some(400),
                at_most: Some(610)
            })
        );
        // The order the values come in does not matter.
        let mut turned = values.clone();
        turned.reverse();
        assert_eq!(Percentile::of(50, &turned, 0, 0), middle);
    }

    #[test]
    fn too_few_values_leave_an_end_not_known() {
        let ten: Vec<u64> = (1..=10).collect();
        let high = Percentile::of(90, &ten, 0, 0);
        assert_eq!(high.as_ref().and_then(|p| p.among_the_known), Some(9));
        assert_eq!(high.as_ref().and_then(|p| p.at_least), Some(7));
        assert_eq!(high.as_ref().and_then(|p| p.at_most), None);
        let none = Percentile::of(50, &[], 0, 0);
        assert_eq!(
            none.as_ref()
                .map(|p| (p.among_the_known, p.at_least, p.at_most)),
            Some((None, None, None))
        );
    }

    #[test]
    fn values_not_known_widen_a_percentile_at_both_ends() {
        let values: Vec<u64> = (1..=90).collect();
        let whole = Percentile::of(50, &values, 0, 0);
        let lacking = Percentile::of(50, &values, 10, 0);
        // Among 100 values the ranks are 40 and 61. With ten not known
        // the lower end is the 30th of the known, the upper end the 61st.
        assert_eq!(lacking.as_ref().and_then(|p| p.at_least), Some(30));
        assert_eq!(lacking.as_ref().and_then(|p| p.at_most), Some(61));
        assert!(
            lacking.as_ref().and_then(|p| p.at_least) < whole.as_ref().and_then(|p| p.at_least)
        );
        assert!(lacking.as_ref().and_then(|p| p.at_most) > whole.as_ref().and_then(|p| p.at_most));
        // With most values not known, nothing bounds it.
        let mostly = Percentile::of(50, &[5, 6, 7], 60, 0);
        assert_eq!(
            mostly.as_ref().map(|p| (p.at_least, p.at_most)),
            Some((None, None))
        );
    }

    #[test]
    fn values_that_may_be_more_raise_the_upper_end_and_leave_the_lower() {
        let values: Vec<u64> = (1..=100).collect();
        let whole = Percentile::of(50, &values, 0, 0);
        let five_may_be_more = Percentile::of(50, &values, 0, 5);
        assert_eq!(
            whole.as_ref().map(|p| (p.at_least, p.at_most)),
            Some((Some(40), Some(61)))
        );
        assert_eq!(
            five_may_be_more.as_ref().map(|p| (p.at_least, p.at_most)),
            Some((Some(40), Some(66)))
        );
        // If so many may be more that no value seen bounds the true one,
        // the upper end is not known.
        let most_may_be_more = Percentile::of(50, &values, 0, 40);
        assert_eq!(
            most_may_be_more.as_ref().map(|p| (p.at_least, p.at_most)),
            Some((Some(40), None))
        );
        // No more of them can be more than there are.
        assert_eq!(
            Percentile::of(50, &values, 0, 4_000).map(|p| p.may_be_more),
            Some(100)
        );
    }

    #[test]
    fn a_difference_is_built_from_two_exact_intervals() {
        let difference = Difference::of(30, 10, 60, 0);
        let ahead_low = at_least_per_million(30, 100, Sure::NinetySevenAndAHalf);
        let ahead_high = at_most_per_million(30, 100, Sure::NinetySevenAndAHalf);
        let behind_low = at_least_per_million(10, 100, Sure::NinetySevenAndAHalf);
        let behind_high = at_most_per_million(10, 100, Sure::NinetySevenAndAHalf);
        assert_eq!(
            difference
                .as_ref()
                .map(|d| (d.at_least_per_million, d.at_most_per_million)),
            Some((
                i64::from(ahead_low).saturating_sub(i64::from(behind_high)),
                i64::from(ahead_high).saturating_sub(i64::from(behind_low))
            ))
        );
        // Turned round, it is the same interval with its sign changed.
        let turned = Difference::of(10, 30, 60, 0);
        assert_eq!(
            turned
                .as_ref()
                .map(|d| (d.at_least_per_million, d.at_most_per_million)),
            difference.as_ref().map(|d| (
                d.at_most_per_million.saturating_neg(),
                d.at_least_per_million.saturating_neg()
            ))
        );
        // No task at all: anything from all behind to all ahead.
        assert_eq!(
            Difference::of(0, 0, 0, 0).map(|d| (d.at_least_per_million, d.at_most_per_million)),
            Some((-1_000_000, 1_000_000))
        );
    }

    #[test]
    fn a_task_not_known_widens_a_difference_both_ways() {
        let whole = Difference::of(30, 10, 60, 0);
        let lacking = Difference::of(30, 10, 50, 10);
        assert_eq!(lacking.as_ref().map(|d| d.tasks), Some(100));
        assert!(
            lacking.as_ref().map(|d| d.at_least_per_million)
                < whole.as_ref().map(|d| d.at_least_per_million)
        );
        assert!(
            lacking.as_ref().map(|d| d.at_most_per_million)
                > whole.as_ref().map(|d| d.at_most_per_million)
        );
    }
}
