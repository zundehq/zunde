# The journal of deployments, version 1

The file in which the program `agent` writes down each deploy and each roll back of a project's agent: `.agent/deployments.jsonl` in the project. The current agent version, the one `agent run` starts sessions of, is read from it. The reasons are in [decision 0041](../docs/decisions/0041-the-command-agent.md). [An example](deployments/example-deployments.jsonl).

Only `agent` writes it, and only its owner's account may: `agent` refuses a journal, or a `.agent/` folder, that is a link or that another account can write to, and a project whose folder, or a folder above it, another account can change. A project with no journal has nothing deployed; only a deploy makes one, and listing the versions or a roll back writes nothing. `.agent/` is the developer's own, on this machine, and is not meant to be shared with a project's files.

## A line

One JSON object for each line, in canonical form: members sorted by name, no spaces, each line ended by a line feed. A line is at most 16 KiB, and the file at most 16 MiB.

| Member | Value |
|---|---|
| `deployments_version` | `1` |
| `what` | `deployed` or `rolled_back` |
| `at` | When, in UTC: `2026-12-09T08:13:45Z` |
| `from` | The version that was current before, or `null` for the first deploy |
| `to` | The version that is current after |
| `allowed_by` | Why it was allowed, below |
| `after` | The `hash` of the line before. Not on the first line |
| `hash` | The SHA-256 of the line in canonical form without `hash`, in 64 hexadecimal digits |

A version is written `{"version": NAME, "sha256": HASH}`: its name, which is an agent's name, `-` and the first twelve digits of the hash, and the whole hash it is drawn from ([contracts/agent-definition.md](agent-definition.md#the-agent-version)).

| `allowed_by` | When |
|---|---|
| `"first"` | The first deploy: nothing was current for a candidate to be compared with |
| `{"gate": {"set": NAME, "journal_sha256": HASH, "journal_head": "LINES:HASH", "use": N}}` | The release gate promoted `to` over `from` in use `N`, from 1, of the guard set `NAME`, which is written as an evaluation set's name is. The guard set's journal, as it was read, had that SHA-256 and that head |
| `{"without_the_gate": REASON}` | The developer deployed without the gate. The reason is a sentence of 1 to 500 characters on one line, with a letter or a digit in it, and no character that is not seen as it is: no control character, no other line or paragraph break, and no format character that is printed as nothing or turns the direction of the text |
| `"roll_back"` | A roll back, which never needs the gate |

## What is checked

The whole journal is read before anything is deployed, rolled back or run, and refused if any line

- is not written as above, or does not fit its own `hash`;
- does not name the `hash` of the line before it as its `after`, or has an `after`, of any value, on the first line;
- says something that could not have happened after the lines before it. What is deployed is a stack: a deploy puts `to` on top, and a roll back takes the top one off. A deploy's `from` must be the top, and of the same agent; the first deploy alone is `"first"`; a deploy is not of the version that is current already; a roll back's `from` must be the top and its `to` the one below it; and `allowed_by` must fit `what`.

A journal that is refused stays refused: nothing is deployed or rolled back until a person has looked.

The copy of each version deployed is kept in `.agent/versions/NAME/`, its `agent.json` and its file of instructions as they were. A copy is written whole beside its place before it is given its name, and is used only while it still has the whole hash in the journal.

## What it does not show

There is no secret in a hash. Whoever can write to `.agent/` can change a line and work every hash after it out again, or write a new journal from its first line, or put back an older copy of the file, or take the journal away, after which nothing is deployed and the next deploy needs nothing. The journal shows a mistake, and a file that was changed by hand; it does not stand against someone who acts as the developer's own account.
