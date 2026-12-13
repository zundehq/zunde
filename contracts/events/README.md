# Events, version 1

An event is one record of something that happened. The gateway keeps every event in **the record**: a table in its store, beside the ledger, that is only ever added to. This page says what an event looks like, who may say which kind, and how the record is chained so that a change to it is detected.

Why it is built this way is in three decision records: [0024](../../docs/decisions/0024-the-record-lives-in-the-store.md) (where the record lives), [0025](../../docs/decisions/0025-event-format-version-1-and-its-four-sources.md) (the format and its sources) and [0026](../../docs/decisions/0026-a-run-rebuilt-from-an-export.md) (the export).

## Four sources, two standings

| `source` | `standing` | Who it is | How its events arrive |
|---|---|---|---|
| `gateway` | `observed` | The gateway itself | It writes them |
| `session_runner` | `observed` | The program on the host that runs a sealed session | Handed in at the operator door |
| `sandbox_runtime` | `observed` | The sandbox runtime, as read from its own log by the session runner, and only from a log the runner could believe ([below](#the-sandbox-runtimes-kinds)) | Handed in at the operator door |
| `sandbox_program` | `claimed` | Whatever ran inside the sandbox, by its own account | Printed by the program, read by the session runner, handed in at the operator door |

**Observed** means something outside the sandbox saw it. **Claimed** means a program inside a sandbox said it, and nothing checked it. A claimed event is never evidence that something happened: it is evidence that the program said so.

The gateway decides the source and the standing, never the text of an event. An event handed in at the operator door says its kind, its number, when it was seen and its own fields. The gateway adds `version`, `at`, `source`, `standing`, `tenant` and `session`, and refuses an event that tries to say any of those itself. The agent door takes no events at all.

## What every event has

| Member | Meaning |
|---|---|
| `version` | `1` |
| `event` | The kind, one of the twenty-three below |
| `source`, `standing` | As in the table above. The standing always goes with the source |
| `at` | When the gateway recorded the event, in milliseconds since 1970 |

An event of the gateway's own may also have `not_recorded_before`: how many of its own events it could not write since the last one it did write. It is left out when there were none.

An event that was handed in also has:

| Member | Meaning |
|---|---|
| `tenant`, `session` | The session it is about |
| `number` | The source's own count of its events for this session, from 1. It must go up. A jump is the number of that source's events that are not in the record |
| `seen_at` | When the source saw it, by the source's own account |

Each kind has a schema in this folder, `<kind>.schema.json`, and examples in `examples/<kind>.jsonl`. An event may hold no member its kind does not have. A schema gives the most a text may hold as `maxLength`, which counts characters. The format's own limits count bytes, which is the stricter count, and the code holds to bytes.

## The gateway's kinds

| `event` | Written when | Its own members |
|---|---|---|
| [`gateway_started`](gateway_started.schema.json) | The gateway has checked its ledger and its record and is about to open its doors | `ledger_entries` |
| [`session_made`](session_made.schema.json) | The operator made a session. Stored together with the session | `tenant`, `session`, `policy`, `expires_at` |
| [`session_ended`](session_ended.schema.json) | The operator ended a session before its time. Stored together with the ending | `tenant`, `session` |
| [`session_flagged`](session_flagged.schema.json) | A session is about to be handed untrusted content for the first time. Stored together with the flag, before the content leaves the gateway. A session has at most one | `tenant`, `session`, `tool`, `ledger_entries` |
| [`session_out_of_calls`](session_out_of_calls.schema.json) | A session has made as many tool calls as its policy lets it make in all. Stored together with the count of the call that reaches the cap. A session has one while its cap stays what it was | `tenant`, `session`, `calls` |
| [`tool_call_finished`](tool_call_finished.schema.json) | A tool call from a valid session has ended in its outcome | `tenant`, `session`, `outcome`, `reason`, `tool` and `operation` where there is one, `blocked` if the call was, and `answer_not_handed_over` if its answer was |
| [`requests_rejected`](requests_rejected.schema.json) | Requests at the agent door were no session's tool call, or requests at the model door were not sent on. Counted, and written once a second for each reason | `reason`, `count`, `since` |
| [`model_call_finished`](model_call_finished.schema.json) | A model call that the model door took room for has ended and is counted. Stored together with the count | `tenant`, `session`, `call`, `model`, `heard`, `status` if a reply began, `cut_off` if the reply was not passed back to its end, `tokens_out`, `tokens_in`, and `more_in_than_one_call_can_take` if so |
| [`approval_asked`](approval_asked.schema.json) | A request for approval was opened for a tool call | `tenant`, `session`, `tool`, `operation`, `approval`, `runs_out_in_ms` |
| [`approval_answered`](approval_answered.schema.json) | The operator said yes or no to a request | `tenant`, `session`, `tool`, `operation`, `approval`, `answer` |
| [`intent_recorded`](intent_recorded.schema.json) | An intent was added to the ledger. Stored together with it | `tenant`, `session`, `tool`, `operation`, `attempt`, `ledger_sequence`, `ledger_hash`, `scope`, and `approval` if the intent was made on one |
| [`receipt_recorded`](receipt_recorded.schema.json) | A receipt was added to the ledger. Stored together with it | The same six first members, and `effect` |
| [`resolution_recorded`](resolution_recorded.schema.json) | A resolution was added to the ledger. Stored together with it | The same six first members, `effect` and `settled_by` |

A ledger entry and the event that reports it are one step of the store: both are durable, or neither is. So the record holds exactly one such event for each entry of the ledger, in the ledger's order, and `ledger_sequence` and `ledger_hash` say which entry. The `tenant`, `session` and `tool` of a receipt or a resolution are those of the intent it belongs to.

`requests_rejected` has no session. Its `reason` is `no_valid_session_token`, `not_readable`, `could_not_check` or `out_of_calls`. The requests of the first three had no session that the gateway could believe. Those of the fourth were tool calls from sessions that had made as many as they may in all: nothing is done for such a call, and it is counted here, across all sessions, so that a session past its cap cannot make the record grow by an event for each call it tries.

**At the model door** the reasons are four others. `model_call_not_readable`: the request was not one the door could read as a model call, by its path, its method, its headers or the length of its body. `model_call_without_session`: it carried no token of a running session. `model_call_does_not_fit`: its session's policy grants no model call, or not this one: a body that is not strict JSON, the model, the length of the reply, a member, a tool or a part of a message that the door does not send on, the API version or a beta feature. `model_call_no_room`: a cap of the session's left no room for it. Nothing was sent on for any of them and nothing was reserved, and they are counted across all sessions, for the reason given above. A model call that was refused because the store could not be asked is counted under `could_not_check`, with the agent door's.

`model_call_finished` is written once for each model call that took room, with the call's count, in one step of the store: both are durable, or neither is. `call` is which of the session's model calls it was. `heard` says how far the call got: `never_sent`, nothing of it left the gateway; `nothing`, it left, or may have, and no reply began that the gateway takes, which is none at all or one whose first lines it refuses; `reply`, a reply began, with the provider's `status`. `cut_off` says why a reply was not passed back to its end, and is left out when it was. Its `session_over` also stands for a gateway that could not find out whether the session still runs, and so took it for over. `tokens_out` and `tokens_in` are what the call counts as against its session's caps: what the reply said it used, and what the call had reserved for whatever the reply did not say ([decision 0033](../../docs/decisions/0033-the-model-door.md)). The event holds nothing of what the model was told or what it said. A call that is still under way, and one whose count could not be written, has no event: in the store it stands at its reservation.

`session_out_of_calls` says when a session reached its cap on calls in all, and how many that is. It is written with the last call the session may make, which is then handled as any other. From that event on the session's tool calls end in no `tool_call_finished`.

`session_flagged` names the tool whose answer the session was flagged for, and in `ledger_entries` how many entries the ledger held at that moment. An intent whose `ledger_sequence` is larger was written for a flagged session. That is what lets the gate be checked afterwards from the events alone, with the policy the session was under ([decision 0029](../../docs/decisions/0029-the-untrusted-content-gate.md)).

### What `tool_call_finished` says

| Member | Meaning |
|---|---|
| `outcome` | `done`, `failed`, `unresolved`, `denied`, `held` or `refused` |
| `reason` | Why, as one of the fixed words below |
| `tool` | The tool, if the name was one the gateway offers. Left out when the headers named something other than the body did |
| `operation` | The operation key, if the call got far enough to have one. For a tool that only reads it is the key of what was asked, worked out the same way within the session: it ties the read to its request for approval, and the ledger holds nothing under it |
| `blocked` | `true` if the call was stopped because its session had been handed untrusted content: it was denied because its rule says `deny` for such a session, or it needed the operator's yes for that reason alone and did not get it. Left out for every other call; a `false` is not part of the format. The schema cannot say that, and the code that reads an event holds to it |
| `answer_not_handed_over` | `true` if the call ended as `done` or `failed` and the outside system's answer was not handed to the session. That happens when the answer is untrusted content and the session could not be flagged first (and it would happen if the gateway held no contract for the tool, which no call that ends so can reach today): the session is told a fixed note in the answer's place, and the same call made again gives the answer. Left out for every other call, as `blocked` is. A `done` or `failed` call of a tool whose answers are untrusted content, without this member, handed its session that answer: `check-gate` looks for a `session_flagged` before it |

| `reason` | Outcome | Meaning |
|---|---|---|
| `unlisted_tool` | denied | No tool has that name |
| `arguments_do_not_fit` | denied | The arguments failed the tool's schema |
| `header_disagrees_with_body` | denied | An `Mcp-Method` or `Mcp-Name` header named something other than the body did |
| `forbidden_by_policy` | denied | The session's policy has no rule for the tool, or forbids these arguments. In the first case the session was told what it is told for a name no tool has. The event tells the operator which case it was: with no rule for the tool the event has no `operation`, because the arguments were never read; with forbidden arguments it has one |
| `denied_by_operator` | denied | The operator said no to the request for approval |
| `session_ended` | denied | The session had run out or been ended at one of the moments it is looked at: when the call's request for approval was to be opened; when the call, waiting, found its request approved, before it used the approval up; when it found its request gone, which is what happens when the operator ends the session; or when the intent was to be written. Nothing was sent |
| `cap_reached` | denied | The session has used up what its policy lets it use of the tool, or this call would take it past that. Found before the operator was asked, or when the intent was to be written or the read to be counted. Nothing was sent |
| `not_enough_time_left` | denied | The session had less of its time left than the gateway waits for one answer from an outside system, when the intent was to be written or the read to be counted. Nothing was sent |
| `untrusted_content` | denied | The session had been handed untrusted content, and its policy denies this tool to such a session. Nothing was sent. Always `blocked` |
| `still_waiting_for_approval` | held | The call needs the operator's yes, and none came while it waited. The request is still open |
| `no_approval_in_time` | held | The request's time ran out while the call waited. Also given when the request was removed because the session that opened it was ended, to a call of another session that waited on the same request, which happens only with a tool shared across its tenant |
| `too_many_waiting` | held | The session already has as many requests waiting as one session may. No request was opened |
| `could_not_check` | refused | The gateway could not finish its checks. Nothing was sent |
| `flagged_meanwhile` | refused | The session was flagged after this call was judged and before its intent was written or its read counted. Nothing was sent. Made again, the call is judged as a flagged session's |
| `no_receipt` | unresolved | The intent was recorded, and then no definite answer came back, or it could not be recorded, or the outside system could not be reached at all |
| `still_unresolved` | unresolved | An earlier attempt has no receipt, and asking the outside system did not settle it. Nothing was sent |
| `answered_from_the_ledger` | done, failed | The ledger already held the answer. Nothing was sent |
| `settled_by_verifying` | done | The outside system confirmed an earlier attempt. Nothing was sent |
| `sent` | done, failed | The operation was sent now and its receipt is recorded |
| `stale` | failed | The tool is bound to a version. The operation was sent now, and the outside system refused it because the thing it acts on is not at the version the call names. The receipt is recorded, and the same call is not sent again |
| `read` | done | A tool that only reads was asked now, and answered. Nothing is in the ledger |
| `read_not_answered` | refused | A tool that only reads was asked now, and gave no answer that could be passed on. Nothing was changed and nothing is unresolved |
| `remembered` | done | `remember`, one of the gateway's own tools: the text is kept for the session's tenant under the name, and is durable. Nothing was asked of an outside system, and nothing is in the ledger. The same holds for the four below |
| `recalled` | done | `recall`: the tenant's newest memo under the name is fresh, and the answer is its text |
| `memo_too_old` | failed | `recall`: the tenant's newest memo under the name is past its time. Nothing was served, and no older memo in its place |
| `nothing_remembered` | failed | `recall`: the tenant has no memo under the name |
| `status_given` | done | `session_status`: the session was told how it stands |

A request for approval that is used, that runs out of time, or that is removed because its session was ended writes no event of its own. The intent in the ledger, and so its event, names the approval it was made on.

## The session runner's kinds

| `event` | Said when | Its own members |
|---|---|---|
| [`sandbox_made`](sandbox_made.schema.json) | The sandbox for the session exists | `sandbox`, `image`, `agent_door` |
| [`sandbox_policy_checked`](sandbox_policy_checked.schema.json) | The policy the sandbox really runs under was read back and compared with the reviewed one | `moment` (`before_the_command`, `after_the_command`), `found` (`as_reviewed`, `not_as_reviewed`, `not_read`) |
| [`command_started`](command_started.schema.json) | The command was started in the sandbox | none |
| [`command_over`](command_over.schema.json) | The command is over | `how` (`ran_to_its_end`, `time_was_up`, `gateway_was_gone`, `stopped_from_outside`), and `exit_code` if it ran to its end |
| [`source_closed`](source_closed.schema.json) | The session runner has read all it will read of another source for this session | `of` (`sandbox_runtime` or `sandbox_program`), `lines`, `made`, `read` (`whole`, `in_part`, `not_believed`) |
| [`session_taken_down`](session_taken_down.schema.json) | The sandbox and what was made for it were removed | `nothing_left` |

`source_closed` is how a reader of the record learns what is missing. `lines` is how many lines the session runner read from that source. `made` is how many events there were to make of them: for the program's output, every report the program printed, whether or not the runner kept it and the gateway took it; for the log, the events the runner made, whether or not the gateway took them all. So a program that printed 2,600 reports has `made` 2,600 beside the 2,000 events the record holds. Of a log that grew while the runner asked about it, `lines` counts only the lines that were shown to be the sandbox runtime's own. `read` says how the source was read:

| `read` | Meaning |
|---|---|
| `whole` | All of it, as far as the session runner can tell |
| `in_part` | The session runner knows there was more, or cannot know that there was not: the reading of the program's output broke off with an error; the sandbox runtime's log held as many records as it reads at most, or was read once, in a hurry, from a sandbox whose command was cut short, or grew while the runner asked about it, so that only its newest lines could be shown to be the runtime's own |
| `not_believed` | The session runner read the source and could not show that any of its lines is the source's own. It made no events of them: `made` is 0 |

A source with no `source_closed` was never read to its end. That is so for both sources when the session runner itself was killed or interrupted: the stand-by that takes such a session down hands in nothing, and there is no `command_over` either. `how: stopped_from_outside` is another thing. It is said by a runner that is still there, of a command that was ended from outside. And no record holds `how: gateway_was_gone` today: the runner says it, and hands nothing more to a gateway it has found gone, so the event is counted among the runner's own and never arrives.

## The sandbox runtime's kinds

The session runner makes these from the lines of the sandbox runtime's own log for the sandbox. Text taken from a log line is cut to 512 bytes.

| `event` | A log line that says | Its own members |
|---|---|---|
| [`connection`](connection.schema.json) | A program in the sandbox opened, or was denied, a connection | `decision` (`allowed`, `denied`), `program`, `to`, and `rule` if a rule of the policy decided it |
| [`request`](request.schema.json) | An HTTP request left, or was denied at, one of the sandbox's exits | `decision`, `method`, and where the line has them `url`, `rule`, `mcp_method`, `tool` |
| [`policy_loaded`](policy_loaded.schema.json) | The sandbox acknowledged a policy | `policy_version`, `policy_hash` |

These are observed: the sandbox runtime wrote the line, outside the sandbox. Parts of a line all the same come from inside, such as the path of the program that opened a connection or the address it asked for. They say what the program asked, and nothing more.

**A program in a sandbox can write whole lines into that log, and the session runner makes no event of a line it cannot show to be the sandbox runtime's own.** The sandbox runtime notes a connection with the path of the program that opened it, and a path may hold a line feed. The one record is then several lines of text, and the later lines are the program's to write: they can read exactly like the runtime's own. The sandbox runtime counts records and not lines ([docs/facts.md](../../docs/facts.md)). So the session runner asks it for the log, then for one record fewer than the log had lines, then for the log once more, each time at the lowest level, at which the runtime prints every record it counts. What the three answers show:

| The log | What is shown | `read` |
|---|---|---|
| Stood still, and the second answer is the first without its first line | Every line is one record. Events are made of the whole log | `whole`, or `in_part` for one of the other reasons above |
| Only grew, and the second answer has exactly as many lines as records were asked for and stands, word for word, in the third | Each line of the second answer is one record. They were the log's newest lines when the second question was asked. Events are made of them, and of no line before or after them | `in_part` |
| Anything else: a record of several lines within reach of the second question, a log that lost records, answers that do not fit together | Nothing. No event is made of the log | `not_believed` |

`not_believed` says the runner could not show the lines to be the runtime's own. It does not say that a program wrote any of them. So an event of this source is in the record only if its line was shown to be one record.

Three things follow for a reader. A program can make the record hold nothing of what its sandbox's edge saw, by writing one such path; the record then says so, in `source_closed`. A program that keeps its sandbox's log growing while the runner asks can keep the log's oldest lines out of the record, which then says `in_part`. And a program cannot take a line of the runtime's out of the log, so where the log was believed and read whole, what the edge let through is all there.

## The one kind a program in a sandbox can say

| `event` | Said when | Its own members |
|---|---|---|
| [`report`](report.schema.json) | The program printed a line that begins with the bytes `{"claimed":`. The line is not read as JSON by anything | `text` |

`text` is that line, as one string, cut to 4,096 bytes. The gateway does not read into it, and nothing in it sets any other member of the event: a line that says `"source":"gateway"` is a report whose text holds those words. A line that was cut says nowhere that it was cut. What the Claude adapter prints in such lines is listed in `adapters/claude/README.md`.

**What makes a line a report is the session runner's rule, not the gateway's.** The runner hands in the lines that begin `{"claimed":`. The gateway takes any text of 1 to 4,096 bytes as a report and does not look for that beginning: whatever it is handed under this source's name is a claim.

The session runner hands reports in about once a second while the program runs, and the rest when the sandbox is down. Every line of the program's output is passed on to whoever reads the session runner's output. A line that does not begin that way is counted in `source_closed` and not recorded. That holds for a line written exactly as the gateway writes an event, which begins `{"at":`: it is in no event.

## How many events one session can add

| Source | Most events for one session |
|---|---|
| `session_runner` | 200 |
| `sandbox_runtime` | 20,000 |
| `sandbox_program` | 2,000 |

Past that the record takes no more from that source for that session: a command that would go past the limit is refused whole. The rule is one function of `core`, `may_be_handed_in`, and the store applies it in the same step that adds the events. The operator door has no count of its own. The session runner stops at 2,000 reports itself and counts the rest, and its `source_closed` says how many there were. The gateway's own events have no such limit: each is the answer to a request the gateway has already limited, and the requests it cannot limit are counted, not listed.

## The record's chain

Each event is stored with its place, `sequence`, which starts at 1 and has no gaps, and with two hashes:

```text
hash = SHA-256( length-prefixed join of:
                  "event-record-v1"
                  the previous event's hash, 32 bytes (32 zero bytes before the first)
                  sequence, 8 bytes, most significant first
                  the event, as canonical JSON )
```

The length-prefixed join is the one the ledger uses: each piece is preceded by its length as 8 bytes, most significant first. Canonical JSON is the event's members in the order of their names' bytes, with no spaces, strings escaping only `"`, `\` and the control characters below U+0020 (as `\u00xx`), and whole numbers only.

Changing, removing or reordering an event breaks the chain from that place on. The store also refuses to change or delete an event. The gateway checks the whole record before it serves, and `gateway check-record --store FILE` checks it on request. Both also check that the record reports every entry of the ledger and no other.

**The head.** The newest place and its hash are the record's head. `gateway check-record` prints it as `head PLACE:HASH`. A chain cannot show that its own end was cut off, or that the whole file was replaced by an older copy. An operator who notes a head somewhere else can hand it back, `gateway check-record --store FILE --continues PLACE:HASH`, and the check fails unless the record still holds that hash at that place.

## An export

`gateway export-record --store FILE` prints the record, one event for each line. With `--session NAME` it prints one session's events, and it refuses a name the record holds no event of: an export of nothing would read as a session in which nothing happened. With `--after PLACE` as well, an export of nothing is not refused. It then says only that nothing of that session stands after that place, which is as true of a session the record does not know. Each line is the event with three more members beside its own: `sequence`, `previous` and `hash`, the last two as 64 hexadecimal characters. [examples/an-export.jsonl](examples/an-export.jsonl) is a small one whose hashes are right, for anyone writing a reader: one sealed session from its making to its taking down, in nineteen lines, with events of all four sources.

- `--session NAME` gives one session's events, together with the events about no session that were recorded between its first and its last.
- `--after PLACE` leaves out everything up to and including that place.
- A line is plain ASCII: every other character is written as a `\u` escape, so that a terminal shown an export is given nothing it could act on. A reader therefore reads a line as JSON, takes the three members out, and writes the event again in canonical form before it works out the hash.

A reader can check a whole export alone, with the definition above: every line's own hash, and that each line names the hash of the line before it. In a part of an export, a line can be checked against the line before it only where their places follow each other. One session's export leaves out the events of other sessions, so its places skip wherever another session's event was recorded in between; across such a skip each line's own hash is what can be checked. No export shows by itself that it is the newest: that takes a head noted earlier.

## A run rebuilt from an export

`gateway rebuild --export FILE` reads a file of exported lines, and neither a store nor a gateway. It works every line's hash out again and holds each line to the line before it. It refuses the file at the first line whose hash is not that of what the line says, and at a line that does not name the hash of the line before it where the two follow each other. That finds damage, and a change made without working the hashes out again.

**It does not find a change made on purpose wherever the next place is missing.** A line's hash has no secret in it. Whoever changes a line can work its hash out again, and only the line after it, which names the hash the line had, then gives the change away. So a changed line is taken at the export's end, before a gap, and when the line after it was removed; and a line put into a gap is taken, with the places around it counted as left out. An export is shown to be the record as it was only if all three hold: `from_place` is 1, `places_left_out` is 0, and `head` is one that was noted elsewhere, by `gateway check-record` at the time. `rebuild` prints the three and compares none of them. One session's export can never be shown so.

It prints what the lines tell, as lines of JSON:

| Line | Tells |
|---|---|
| `"rebuilt":"export"`, once | `lines`; `from_place`, `to_place` and `head`; `places_left_out`, the places between the first and the last that the file does not hold; `gateway_started`; `events_the_gateway_could_not_write`, the sum of `not_recorded_before`; `requests_rejected`, a count for each reason |
| `"rebuilt":"session"`, for each session | When it was made and ended and under which policy; `flagged`, if it was handed untrusted content: when, for which tool's answer, and how many entries the ledger held then; `tool_calls`, each with its outcome and reason, with `blocked` if it was, and with `answer_not_handed_over` if its answer was; `approvals`, each with its answer and with `asked_in_the_export`, which is false for an answer whose request stands before the export's first line; `model_calls`, each as its event tells it, and `model_calls_add_up_to`, the tokens out and in of them together, both left out for a session with none; `out_of_calls`, each time the session ran out of calls in all, when and at how many, left out for a session that never did; `sandbox`, what the session runner said of it; `sources`; `tool_call_counts`; `missing` |
| `"rebuilt":"operation"`, for each operation | Its tool and scope; its `attempts`, each with how it was settled; its `state` |

An operation's `state` is `done`, `failed`, `unresolved` or `no_effect_so_far`, by the ledger's own rule: it is what the last attempt came to. The record holds one event for each ledger entry, so for an export of the whole record this is the state the ledger gives. An export that leaves places out can give an earlier state: an operation shared across its tenant, whose later attempt was another session's, reads in one session's export as that session left it. `places_left_out`, in the line about the export, says whether it is whole.

**Three counts of a session's tool calls stand side by side in `tool_call_counts`, and none is taken for another:**

| Count | From | Standing |
|---|---|---|
| `ended_by_the_gateway` | The session's `tool_call_finished` events | Observed |
| `let_through_at_the_sandbox_edge` | The `request` events that are an allowed `POST` to the session's agent door with the MCP method `tools/call` | Observed. Left out, not given as 0, in four cases: the export holds nothing of the sandbox runtime; its log was not believed; its `source_closed` says events were made and the export holds none of them; or the export lacks the session's `sandbox_made` event, which is where the agent door's address is taken from |
| `reported_by_the_program` | The `report` events whose text begins `{"claimed":"tool_call"` | Claimed. A program can print as many as it likes. Left out, not given as 0, when the export holds nothing of the program, which is no report and no `source_closed` of its output, or when that `source_closed` says there were reports and the export holds none |

The three counts are of tool calls. A session's model calls are told from the gateway's `model_call_finished` events alone: no count of the sandbox's edge stands beside them.

The first two are seen by different software, and for a program that keeps to the protocol they are equal. They can differ for honest reasons: a request that the edge let through and the gateway rejected before it could be a tool call is in `requests_rejected`, about no session; a call the gateway was handling when it stopped has no event of its end; and the log may have been read in part.

**`missing` names, in words, what the export shows it does not hold:** the event that made the session; events of a source whose numbers skip; fewer events of a source than its `source_closed` says it made; a source read in part, not believed, or never closed; a session that nothing says was taken down; a gateway that started again while the session may still have been running, which is every session that no event says was taken down or ended, and whose time was not up when the gateway wrote its last event before that start. An empty list means the export shows no gap. It does not mean there is none: what a source never saw is in no count.

## What an event never holds

No event holds a credential or a session token.

An observed event of the gateway's holds no arguments of a tool call, no answer of an outside system, and nothing else a caller sent except the name of a tool the gateway offers. The sentence an agent was given is not in it either; `reason` is a fixed word.

A `report` holds whatever the program printed, up to its limit, and events made from the sandbox runtime's log hold the addresses and paths the program asked for. A program in a sandbox is never handed a credential or the session's token, so it has none to print (invariant 10). What a model said, and the arguments it chose, can be in a report. Whoever is given an export is given those.

## Limits of version 1

- **Nothing is enforced from the record.** The rules rest on the ledger. If an event that reports no ledger entry cannot be written, the gateway says so in its log, the call ends as it would have, and the next event the gateway writes on its own says in `not_recorded_before` how many were lost. "On its own" means in a step of its own in the store: not together with a ledger entry, with the making, the ending or the flagging of a session, with the count of a session's last tool call, or with the count of a model call. Events written together with one of those always say 0. The event that carries the number can be about another session, or about none, so an export of one session may not hold it.
- **The record is as safe as the store's file.** Whoever can write that file can replace the record with another whose chain holds. Only a head noted somewhere else shows that.
- **Times are each clock's own.** `at` is the gateway's clock and `seen_at` the source's. The order of the record is the order in which the gateway stored events, which for handed-in events is later than when they happened.
- **Not everything the operator does is an event.** Settling an operation by hand is in the ledger, and so in the record, as a resolution settled by the operator. Reading the record or the ledger writes nothing.
- **The sandbox runtime's log is read while the sandbox is still there, and no later.** What a command that was cut short did between that reading and the sandbox's end is in the gateway's events and not in the log's. Such a log is closed as read `in_part`.
- **A session whose runner was killed or interrupted has no closing events.** Nothing says how its command ended, how much its sources held or that it was taken down. A rebuilt run gives the command's end as not known, `command_over` being null, and names in `missing` each source that was not closed and that nothing says the session was taken down.
- **What the events of the sandbox runtime say rests on the sandbox runtime's wording,** in one release. A line laid out any other way is counted and makes no event.
- **This is the platform's own format.** It is not OpenTelemetry or OCSF, and nothing translates it to either yet.

## Adding a kind

Nothing does this by itself. The list is here so that no step is forgotten. A kind is added in one change, together with the code that first says it.

1. This folder: the source's table above and the count of kinds; a new `KIND.schema.json`; a new `examples/KIND.jsonl`. [examples/an-export.jsonl](examples/an-export.jsonl) only if the kind belongs in the small session it shows: its hashes then have to be made again by a gateway.
2. `crates/core/src/record/event.rs`: the kind, its source and its name. For a kind of the gateway's, two questions the compiler asks and one of them is a decision: which session it is about, and whether it is written on its own, which is whether it may carry `not_recorded_before`.
3. `crates/core/src/record/format.rs`: how it is written and read. Its unit tests read every schema and every example and hold three numbers that then change: how many kinds there are, how many example lines, and how many of those can be handed in.
4. `crates/core/src/record/rebuild.rs`: what a rebuilt run tells of it. The compiler asks for this.
5. The code that says it: the gateway, or the session runner. A kind of the gateway's that is written together with something else needs its step in `crates/store-sqlite/src/lib.rs`, beside the ledger entry or the session it goes with. A kind made from a line of the sandbox runtime's log is read in `crates/session-runner/src/sandbox_log.rs`, and what that line looks like is a dated row in `docs/facts.md`.
6. `tools/deliberate-defects.py`, if a line it names has moved, and the documents that list kinds or count tests: `docs/glossary.md` gives the number of kinds.
7. In a commit of their own: the tests in `tests/invariants/`. The test that hands in every example reads this folder, so a new example is tried with no change to it.

A new value of a member is a smaller change of the same shape: a new `reason`, a new reason for a rejection, a new `how` or `read`. The value goes into `event.rs`, where a reason and a rejection each also have a list of all their values that the unit tests walk; into the schema's `enum`; and into the table above that names it.

A gateway refuses a kind it does not know. Nothing is released, so version 1 still gains kinds. Whether a new kind makes a new version once something is released is not decided.
