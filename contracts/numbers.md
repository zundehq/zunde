# The numbers: what `dashboard numbers` prints

**Format version 1.** This is what the program `dashboard` prints when it is asked for the numbers, and what its page shows in another form. [Decision 0038](../docs/decisions/0038-what-a-number-is.md) says what a number is and why; [decision 0039](../docs/decisions/0039-the-dashboard.md) says what the program is.

The output is lines of JSON, each ended by a line feed, in plain ASCII: a character outside it is written as a `\u` escape. Every number in it is a whole number.

## The first line

```
{"families":7,"intervals_hold_at_least_per_cent":95,"numbers_version":1}
```

| Member | Meaning |
|---|---|
| `numbers_version` | The version of this format |
| `intervals_hold_at_least_per_cent` | How often every interval below holds the truth, at the least |
| `families` | How many lines follow |

## One line for each family

In this order: `the_export`, if an export was named, which is what the others were counted from and not one of the six; then `reliability`, `experiments`, `effects`, `security`, `cost_and_time` and `human_review`. **All six are always there.** A family whose file was not named has no numbers and says so in `lacks`.

| Member | Meaning |
|---|---|
| `family` | Its name |
| `numbers` | Its numbers, each as below |
| `lacks` | Sentences: what the files did not hold, so that the numbers are of less than there was |
| `not_shown` | What a reader might look for and is not given: each with `what` and `why` |

## A number

| Member | Meaning |
|---|---|
| `number` | Its name. A family can hold a name more than once, for different things |
| `about` | What it is about where that is so: an agent version, a fault, `50 in 100`. Otherwise empty |
| `what` | A sentence that says what it counts |
| `kind` | `count`, `counts`, `share`, `percentile`, `difference` or `word` |
| `figure` | By its kind, as below |

| Kind | `figure` |
|---|---|
| `count` | A whole number: so many, as the files hold them |
| `counts` | A list, in the order it is to be read, each with `of`, a name of the formats, and `count` |
| `word` | Text the files hold, such as `promote` |
| `share` | `hits` of the `of` units whose answer is known, and `not_known` units beside them. `at_least_per_million` and `at_most_per_million` are the interval for the share of all of them |
| `percentile` | The value that `per_cent` in a hundred stay at or under. `values` are known and `not_known` are not; up to `may_be_more` of the known may in truth be larger. `among_the_known` is that value among the known, and `at_least` and `at_most` are the interval. Each of the three is `null` where it is not known |
| `difference` | Of `tasks` tasks, the candidate is `ahead` on so many, `behind` on so many and `even` on so many, and `not_known` are not known. `at_least_per_million` and `at_most_per_million` are the interval for the share ahead less the share behind, from a million below nought to a million above |

**What `null` and `not_known` mean.** A `null` is never nought, and a unit that is `not_known` is in neither `hits` nor the rest of `of`. It is a unit the files tell of whose answer they do not settle, or one they may show nothing of at all: one for each place left out, or event not written, that could have been its only one. An interval already holds whatever the units that are not known were. A share of no units at all has `of` 0 and the interval from 0 to 1,000,000: it says nothing.

**What a reader may rely on.** The names of the families, and the meaning of each kind's members. Numbers are added to a family, and a `what` is reworded, without a new version; a reader finds a number by `number` and `about`, not by its place.

## An example

Two shares, as `security` gives them for an export that shows 40 sessions and leaves three places out:

```
{"about":"","figure":{"at_least_per_million":25931,"at_most_per_million":386309,"hits":4,"not_known":6,"of":37},"kind":"share","number":"sessions_flagged","what":"The share of sessions that were handed untrusted content, and so were flagged."}
{"about":"","figure":{"at_least_per_million":153289,"at_most_per_million":1000000,"hits":12,"not_known":31,"of":12},"kind":"share","number":"sessions_with_a_denied_call","what":"The share of sessions with at least one tool call denied."}
```

Four sessions show a flag. Thirty-three show none and are taken at their word. Three show none and are not known, one for each place left out, since a flag is stored in one step with what it tells of and can be missing only where a place is. Three more are not known because each place left out may have held the making of a session the export shows nothing else of. The lower end is the one that holds for 4 sessions in 43, the upper end the one that holds for 10.

Twelve sessions show a denied call, and the other 28 are all not known, with the three the export may show nothing of. The end of a tool call is written on its own, and a place left out may have been the event that said how many such events were not written, so no number bounds what is missing. The upper end is therefore all of them. An export without places left out, that begins after the last start of the gateway, would have given an answer for each session ([decision 0038](../docs/decisions/0038-what-a-number-is.md)).
