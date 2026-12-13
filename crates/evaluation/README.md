# evaluation

## What it is

The part that says whether one agent version does better than another, and how sure anyone can be of it: a library that decides, and a program, `evaluate`, that an operator runs. It runs no agent and judges no run. It is given the verdicts of evaluation runs that were made and judged elsewhere, and the same files always give the same answer.

| File | What it does |
|---|---|
| `src/comparison.rs` | Takes the pairs of two agent versions, task by task, and counts them twice: for a person, and for the release gate. **Start here** |
| `src/gate.rs` | The release gate: its settings, its two questions, and `promote` or `hold_back` |
| `src/chance.rs` | The arithmetic under both: the stake the gate decides by, and Student's t for the interval a person is shown |
| `src/set.rs`, `src/runs.rs` | Read an evaluation set and a file of runs, and put every run with its pair. `src/files.rs` holds what the two share |
| `src/journal.rs` | The journal of a guard set's uses: a chain of lines, each with its own hash, that keeps a guard set to the uses its settings give it |
| `src/main.rs` | The program `evaluate`. The only file that reads, writes or prints |

The three files it works with are written down in [contracts/evaluation.md](../../contracts/evaluation.md).

What it must get right:

- **Runs are compared in pairs, and counted by task.** Three runs of one task are not three tasks.
- **A run that was not judged counts against the candidate at the gate,** whichever agent version made it. So does a run with no line.
- **A candidate that should not be promoted is promoted at most as often as the error rate says.** The gate's one rule decides both questions. The arithmetic rounds against the candidate.
- **Whatever the gate cannot tell is `hold_back`,** and so is any run in which a rule of the platform's did not hold.
- **A file of runs is taken whole or not at all.** One line that does not belong refuses it.
- **A guard set is used for no more candidates than its settings say, and each use is decided once.** A journal that was changed by a careless hand is refused by every command.
- **Only a promotion ends with 0.** `evaluate decide` ends with 2 for `hold_back`, with 1 for anything refused, and with 3 when the journal was added to, or may have been, and the answer was not given.
- **Nothing is waited for.** A pipe or a device in the place of a file is refused, and so is a journal that another command holds.

Limits: the gate believes the verdicts it is given; nothing stops runs that are not written down, or a second journal for one guard set; and the gate's rule is cautious, so a small guard set seldom shows a candidate to be better.

## What it may import

`core`, for its JSON reader and its hexadecimal, and `sha2`, the library `core` already uses for SHA-256. The library's modules do no input or output: only `src/main.rs` does.

## What it guarantees

- The release gate promotes a candidate only on the runs of a use that was begun for it, taken whole.
- A guard set is used for no more candidates than its settings say, each use is decided once, and a journal that was changed is refused unless its hashes were worked out again.

The error rate is not one of these guarantees: it is a measured claim.

## How to test it

```
cargo test -p platform-evaluation
```

88 tests. Fourteen try the release gate, or the interval a person is shown, on made-up agent versions, from 500 to 4,000 times each, with verdicts drawn by a generator that starts the same way every time. The rest hold the arithmetic to worked examples, and read the three example files in `contracts/evaluation/`.

To use the program, which is built as `target/debug/evaluate`, on files such as the examples in `contracts/evaluation/`; the contract gives the steps of a use in order:

```
evaluate compare SET RUNS CURRENT CANDIDATE     the development tasks, as often as anyone likes
evaluate open-journal SET JOURNAL               once for a guard set
evaluate begin-use SET JOURNAL better|no_worse CURRENT CANDIDATE
evaluate decide SET JOURNAL RUNS [--record-head PLACE:HASH]
evaluate check-journal SET JOURNAL [--continues LINES:HASH]
```

Each prints one JSON object, and [the contract](../../contracts/evaluation.md) says what the four exit codes mean. Every command that adds a line to the journal prints its new head; kept somewhere else, it later shows a journal that was cut back or written anew.
