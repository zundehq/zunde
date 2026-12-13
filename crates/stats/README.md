# stats

## What it is

The part that turns what the platform wrote down into numbers a person can trust as far as they go: what was counted, of how many, how far the count can be trusted, and what was not there to count. It is a library: it counts, and does no input or output of its own. The program [`dashboard`](../dashboard/README.md) reads the files and shows what this package counted. The same files always give the same numbers.

| File | What it does |
|---|---|
| `src/number.rs` | What a number is: a count, counts by a name, a share, a percentile, a difference or a word, and the three rules every one keeps. **Start here** |
| `src/interval.rs` | The arithmetic under them: the exact interval for a share, and the ranks that bound a percentile |
| `src/from_record.rs` | Effects, security, cost and time, and human review, counted from what `gateway rebuild` tells of an export |
| `src/from_evaluation.rs` | Reliability and experiments, counted from evaluation runs and the journal |
| `src/simulated.rs` | Tests only: every interval on made-up data whose truth is known, with data taken away in the most misleading way |

What it must get right:

- **A count is what the files hold,** and has no interval.
- **A share is of sessions or of tasks,** never of calls or runs, because those hang together. Where a share or a percentile is of operations, attempts or requests, its own text says that they may.
- **An interval holds the truth at least 95 times in 100,** for three units as for three thousand. It is the exact one, and it is rounded outwards.
- **What is not known is never counted as nought.** It is told apart, and the interval is the one that holds whatever it was. An event missing from an export leaves one session not known, and a place left out one more that the export may show nothing of; a run that was not judged, or in which a rule did not hold, leaves its task not known unless another run settles it.
- **The guard set's runs are not looked at.** Only the journal is; the program refuses a file of runs that holds one.

[Decision 0038](../../docs/decisions/0038-what-a-number-is.md) gives the reasons, the six families and what is not shown.

Limits: an interval promises nothing if the units influence each other or are no fair sample; each holds on its own, so of forty on a page two can be expected to miss; a number is of the export handed over, as it stands where it ends; tokens are not money.

## What it may import

`core`, for its JSON values and, in tests, the record's own rebuilding; and `evaluation`, for a run's verdict, a pair, an evaluation set and a journal. It does no input or output.

## Which invariants it owns

- **23.** A number says what it was counted from, and what the files do not settle is shown as not known, never as nought: each share with the exact interval for whatever those units were.

It is in [docs/invariants.md](../../docs/invariants.md), and what it does not say is in [docs/invariants-reference.md](../../docs/invariants-reference.md). That an interval holds at least 95 times in 100 is not a numbered invariant: it is a measured claim, and decision 0038 says what it rests on.

## How to test it

```
cargo test -p platform-stats
```

The tests are beside the code in each file, 46 of them, in about ten seconds. Those in `interval.rs` weigh every count that can come out, with chances worked out a second way, and hold some bounds to ones worked out outside the repository. Those in `simulated.rs` draw made-up data whose truth they know, 2,000 times for each world, and take away what would mislead most. Those in `from_record.rs` build real exports with the record's own code and take places out of them.

The numbers are attacked from outside, through the program, by `inv_23_what_is_not_known_is_never_nought.rs` in [tests/invariants/](../../tests/invariants/README.md). `./check` runs both sets.
