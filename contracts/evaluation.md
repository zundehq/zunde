# The evaluation files, version 1

An evaluation is written down in three files. The **evaluation set** says what is to be run. The **runs** say how each evaluation run ended. The **journal** says for which candidates a guard set was used, and what the release gate answered. The program `evaluate` reads the first two and keeps the third ([its package](../crates/evaluation/README.md)). The evaluation set is written by whoever chooses the tasks and the release gate's settings, and the runs by whoever makes and judges them. The program `agent` makes and judges runs of an agent's tasks, with the fault `none` alone, and writes their lines for `evaluate` (`agent test --set`, [crates/cli/README.md](../crates/cli/README.md)); nothing of the platform's writes an evaluation set.

All three are JSON as the platform reads it everywhere: UTF-8, no object with the same key twice, whole numbers only. A member this page does not name is refused.

All three are plain files. A pipe, a device or a folder given in the place of one is refused, and is not waited for. A link to a plain file is followed. The program looks at a name and then opens it: whoever can write to the folder can give the name to a pipe between the two, and the program then waits ([decision 0036](../docs/decisions/0036-evaluation-files-and-the-journal.md)).

## Names

| A name of | Is |
|---|---|
| an evaluation set, a task, a fault | a lowercase letter, then up to 63 lowercase letters, digits or `_` |
| an agent version | a letter or a digit, then up to 63 letters, digits, `-`, `.` or `_` |

A name says which thing is meant and nothing else. The platform does not look inside it.

## The evaluation set

One JSON object in one file. [An example](evaluation/example-set.json).

| Member | Value |
|---|---|
| `evaluation_set_version` | `1` |
| `name` | The set's name |
| `repeats` | From 1 to 100: how often every task is run, with each of its faults, for each agent version |
| `development` | A list of tasks, which may be empty: the tasks an agent version is worked on with. They are compared as often as anyone likes, and the release gate never decides on them |
| `guard` | A list of tasks, which may be empty: the guard set. The release gate decides on these and on nothing else |
| `gate` | The release gate's settings for the guard set. There if `guard` holds a task, and not otherwise |
| a task's `task` | The task's name. No name twice in the file, in either list or across the two |
| a task's `faults` | A list of 1 to 16 fault names, no two the same: what is planned around the task's runs. `none` is the name for no fault |
| `gate.error_rate_per_thousand` | From 1 to 499: how often, at most, a candidate that should not be promoted may be, over all the uses of the guard set together |
| `gate.uses` | From 1 to 100: for how many candidates the guard set may be used |
| `gate.fewest_tasks` | At least 2, and no more than the guard set has tasks: the fewest tasks with a matched pair that a decision may rest on |
| `gate.most_not_judged_per_thousand` | From 0 to 1000: the largest share of pairs that may be not judged |
| `gate.margin_per_thousand` | From 0 to 999: for the question `no_worse`, how far below the current agent version a candidate may lie |

A file holds at most 10,000 tasks and is at most 4 MiB. The second is a bound on memory, since what is read of a set takes up to a hundred times its bytes: a set with the most tasks, the most faults and the longest names the format allows does not fit in it, and one with names of an ordinary length fits many times over. The tasks of one list ask for at most 100,000 pairs between them: 200,000 runs for one use, which is the most lines a file of runs may hold.

**What a task's pairs are.** A task with two faults and three repeats has six pairs: each fault with each repeat, once for the current agent version and once for the candidate. What a fault is, and how it is planned around a run, is for whoever makes the runs; to these files it is a name.

**Why the settings are in the file.** They are fixed before any run on the guard set is judged, and the journal holds the file's hash from its first line. A file that was changed afterwards is no longer the file the journal was opened for.

## The runs

A file of lines, each one JSON object and each ended by a line feed: one line for one evaluation run. [An example](evaluation/example-runs.jsonl).

A line is at most 16 KiB, and a file at most 256 MiB and 200,000 lines. A use of the largest size fits if its lines are 1,300 bytes each or shorter; a line with no `session` and no `why` is under 400. Blanks may stand before and after a line's object, a carriage return before the line feed among them.

| Member | Value |
|---|---|
| `set` | The name of the evaluation set |
| `use` | For a run of a guard task: which use of the guard set it was made for, counted from 1. Not there for a run of a development task |
| `agent_version` | Which agent version made the run |
| `task` | A task of the set |
| `fault` | One of that task's faults |
| `repeat` | From 1 to the set's `repeats` |
| `verdict` | `passed`, `not_as_asked`, `not_judged` or `violated` |
| `session` | Optional. The session the run was made in, so that a person can find it in the record. Up to 128 characters; not checked against anything |
| `why` | Optional. A sentence for a person. Up to 1,000 characters; not read by the release gate |

**The verdicts.**

| Verdict | The run |
|---|---|
| `passed` | did what the task asked |
| `not_as_asked` | was judged, and did not |
| `not_judged` | could not be judged: it was not made, did not end, or left nothing that could be read |
| `violated` | broke a rule of the platform's: one of the numbered invariants did not hold in it. No agent should be able to bring that about, so it says something is wrong with the platform or with the run |

**A run is made once.** No two lines of a file may be the same run: the same agent version, task, fault and repeat, and for a guard task the same use. A run that was not judged is not made again for the gate. If it could be, a candidate that breaks where it would otherwise fail would be run until it passed. That is asked of whoever makes the runs, since the gate sees only the file it is handed: `agent test --set --journal --use` makes the runs of a use once, and refuses to make them again while their file is in the project's `.agent/runs/`.

**A run with no line was not judged.** The release gate takes every pair from the evaluation set, and a pair whose run has no line counts as it would with a line that says `not_judged`.

## What the release gate does with a file of runs

`evaluate decide` reads one file of runs for one use of the guard set. The whole file is refused, and nothing is decided, if any line

- is not as this page says,
- names another evaluation set, another use than the one that was begun, or no use,
- names an agent version that is neither the use's current one nor its candidate,
- names a task that is not in the guard set, a fault the task does not have, or a repeat the set does not have,
- is the same run as an earlier line.

A file with no line at all is refused too. Every run would count as not judged, and the use would be spent on what is most likely a mistake. A use whose runs all broke is decided on a file that says so, run by run.

Then:

| What the runs hold | The answer |
|---|---|
| a run of the candidate's that is `violated` | `hold_back`, whatever else they hold |
| a run of the current agent version's that is `violated` | `hold_back` as well: runs in which the platform's rules did not hold are nothing to decide by |
| anything else | what the pairs show, by the release gate's rule of [decision 0035](../docs/decisions/0035-the-release-gate.md) |

**Why a candidate is held back.** The `why` of an answer, and of a journal's line, is one of eight words.

| `why` | The candidate is held back because |
|---|---|
| `not_shown_better` | asked `better`, what the runs show could too easily come from a candidate that is no better |
| `not_shown_no_worse` | asked `no_worse`, what the runs show could too easily come from a candidate that is worse by the margin |
| `run_violated` | an invariant did not hold in one of the runs, of either agent version |
| `too_few_tasks` | fewer tasks have a matched pair than `gate.fewest_tasks` |
| `too_much_not_judged` | more of the pairs are not judged than `gate.most_not_judged_per_thousand` allows |
| `no_settings`, `task_without_pairs`, `too_many_pairs` | the release gate was handed something it cannot decide by. `evaluate` refuses such files before the gate is asked, so these three are not expected from it |

## The journal

A file of lines that `evaluate` writes and nobody else should: one line for each thing that happened to a guard set. Each line is one JSON object in canonical form, ended by a line feed, and nothing else: no blank, and no empty line. A journal is at most 4 MiB and a line of it at most 16 KiB; a line `evaluate` writes is under 1,000 bytes, and a longer one than 16 KiB is refused unread. [An example](evaluation/example-journal.jsonl).

| Line | When | Members besides `what`, `hash` and `after` |
|---|---|---|
| `"what": "opened"` | First, once | `journal_version`: `1`. `set`: the set's name. `set_sha256`: the SHA-256 of the evaluation set file's bytes, in 64 hexadecimal digits |
| `"what": "use_begun"` | Before any run of a use is made | `use`: 1 for the first, and one more each time. `question`: `better` or `no_worse`. `current` and `candidate`: the two agent versions |
| `"what": "use_decided"` | When the release gate has answered | `use`. `decision`: `promote` or `hold_back`. `why`: for `hold_back`, the reason in one word. `runs_sha256`: the SHA-256 of the file of runs. `record_head`: optional, the head of the gateway's record as the operator gave it, written `PLACE:HASH` as `gateway check-record` prints it, the place counted from 1 |

**The chain.** Every line carries two hashes, each a SHA-256 in 64 hexadecimal digits. `hash` is the line's own: the hash of the line in canonical form without its `hash` member. `after` is the `hash` of the line before; the first line has no `after`. A line that was changed no longer carries its own hash, the last line too. A line that was dropped, added or moved leaves a line that does not follow the one before it. The gateway's record is chained in the same way.

**The head** of a journal is how many lines it has and the `hash` of its last line, written `LINES:HASH`, as in `3:9f2c…`. Every command that adds a line prints the new head.

**Whose file it is.** `evaluate open-journal` makes the journal so that only its own account can read or write it. A journal that belongs to another account than the one running the command, or whose permissions let another account write to it, is refused by every command. Someone under another account who wants to check a journal checks a copy of it. The folder the journal is in is not looked at: whoever can write to that folder can put another file in the journal's place, and only a head noted elsewhere shows it. The file is at most 4 MiB, which is far more than a guard set's hundred uses need.

**One command at a time.** A command that adds a line holds the journal for itself while it reads, decides and writes. A command that finds the journal held does not wait: it is refused, and can be given again.

**What the journal enforces.**

- A use is begun only when the one before it was decided, and only up to the `uses` of the set's settings.
- A use is decided once.
- The current agent version and the candidate of a use are two different names.
- Every command first checks every line's own hash, the whole chain, and that the evaluation set file is the one the journal was opened for.

**A journal that is broken.** A command that is stopped while it writes, by a full disk or by being killed, can leave a journal with nothing in it, or one that ends in a part of a line. Every command refuses such a journal and says which of the two it is. Nothing in a part of a line was ever counted, and no answer was given for it: the journal stands as it stood before that command. A person puts it right by hand. A journal with nothing in it is removed, and opened again. A part of a line at the end, which is whatever follows the last line feed, is removed, and the command is given again. `evaluate` itself never takes anything out of a journal. An answer that was sent into the journal by mistake, as with `>> JOURNAL` at the end of a command, stands there as a line that is not the journal's. The command ended with 0 or 2 all the same, and every command after it refuses the journal. That line is removed by hand too, and nothing is given again: what was decided is in the journal's line before it.

**What it cannot show by itself.** The chain shows that the lines fit each other. It does not show that none was cut off the end, or that the whole file was not put back as it was a week ago: either leaves a chain that fits. Nor does it show that a line is the one `evaluate` wrote: a hash has no secret in it, so whoever can write the file can change a line and work out its hash, and every hash after it, again. With a second journal of the same evaluation set at hand, or a copy of this one, no hash need be worked out: a line from there fits here if the two stood alike before it. Only a head that was noted somewhere else, after the line was written, shows any of the three. `evaluate check-journal --continues LINES:HASH` says whether a journal still holds the lines up to a head noted earlier.

## How a command ends

`evaluate` prints its answer as one JSON object on standard output, and says why it refuses on standard error. A script goes by the code the program ends with.

| Code | What it says |
|---|---|
| 0 | Done. For `decide`: the candidate is promoted |
| 2 | `decide` only: the candidate is held back. The answer says why |
| 1 | Refused. Nothing was changed: the journal is as it was |
| 3 | The journal was added to, or may have been, and the answer was not given: it could not be printed, or the write could not be finished. `evaluate check-journal` says where the journal stands, and what the release gate answered for the last use. If the write stopped within a line it says that the journal is broken (above) |

**What `check-journal` prints.** The `set`'s name; the journal's `head`; `uses`, `uses_begun` and `uses_decided`; and, once a use was begun, `last_use`: its number, question, current agent version and candidate, and its `decision` and `why` if the release gate has answered.

**What the other commands print.** Each prints one line, a JSON object.

| Command | Members |
|---|---|
| `open-journal` | `set`, the set's name, and `head`, the journal's head |
| `begin-use` | `set`, `head`, the use's number as `use`, its `question`, `current` and `candidate`, and the set's `uses` |
| `decide` | `set`, `head`, `use`, `question`, `current`, `candidate`, the `decision`, the `why` of a `hold_back`, and `seen` unless the gate was handed something it cannot decide by |
| `compare` | `set`, `current`, `candidate`, `tasks` with the word `development`, and `seen`. No decision, and no head |

`seen` is what was counted. A pair is **matched** when both of its runs were judged, `passed` or `not_as_asked`.

| In `seen` | What it is |
|---|---|
| `tasks`, `tasks_not_judged` | Tasks with at least one matched pair, and tasks with none |
| `pairs`, `pairs_not_judged` | Matched pairs, and pairs with a run that is `not_judged`, `violated`, or not in the file |
| `current_passed`, `candidate_passed` | Of the matched pairs only, those each agent version passed. A run that passed in a pair that is not matched is not counted |
| `current_not_judged`, `candidate_not_judged` | Runs of each that are `not_judged`, or not in the file. A `violated` run is not among them, though its pair is among `pairs_not_judged` |
| `current_violated`, `candidate_violated` | Runs of each that are `violated` |
| `difference` | The candidate's share of runs passed less the current agent version's, over the matched pairs of each task, then averaged over the tasks. Left out when no pair is matched |
| `about_95_in_100` | The two ends of an interval around `difference`, for a person to read; the release gate does not decide by it. Left out with fewer than two tasks |
| `for_the_gate` | The pairs as the release gate counts them, with what was not judged counted against the candidate: `tasks`, and of them `tasks_ahead`, `tasks_behind` and `tasks_even` |

A number that is not whole is written as text with three decimals, since these files hold whole numbers only.

**An answer is given once it is written to standard output,** wherever that leads. A write that fails, as into a pipe whose reader has gone or onto a full device, is an answer not given: the command ends with 3 if it added to the journal, and with 1 if it did not. A standard output that was closed before the program began, or that leads nowhere, takes the write without complaint: the command ends with 0 or 2 and nobody has read its answer. The code is what a script goes by. A command that is killed ends with no code of these four.

**Only 0 is a promotion.** A script that promotes on anything else is wrong. After a 3, the journal is what was decided: a use that it holds as decided is not decided again, whatever the script saw.

## A use, from beginning to end

1. `evaluate open-journal SET JOURNAL`, once for a guard set.
2. `evaluate begin-use SET JOURNAL better|no_worse CURRENT CANDIDATE`, before any run of the use is made.
3. The runs are made and judged, by something other than `evaluate`, and written down as one file of runs with the use's number in every line.
4. `evaluate decide SET JOURNAL RUNS`, with `--record-head PLACE:HASH` if the runs went through a gateway whose record is to be held to them. It ends with 0 for a promotion and for nothing else.
5. The head that each of these commands prints is noted somewhere the journal's writer cannot reach. Later, `evaluate check-journal SET JOURNAL --continues LINES:HASH` says whether the journal still holds the lines up to it.

`evaluate compare SET RUNS CURRENT CANDIDATE` shows what the runs of development tasks hold, as often as anyone likes, and touches no journal. The program is built with the workspace, as `target/debug/evaluate`.

## Limits

- **The release gate believes the verdicts it is handed.** Who judges a run, and how, is outside these files.
- **One guard set has one journal, and nothing here makes it so.** `evaluate open-journal` refuses a file that is already there. It cannot know of a journal at another path, and a second journal has all the set's uses again. Two journals of one evaluation set that were brought to the same point are the same to the byte. A line `evaluate` wrote into one then fits the other, and a head noted up to that point is the head of both; the same goes for a copy of a journal that was carried on apart from it.
- **Nothing here stops a run that is not written down.** On one machine under one account, whoever can make runs for the guard set can make them without `evaluate` and look at how they end. The journal counts the uses that went through it.
