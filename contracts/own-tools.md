# The gateway's own tools

Three tools are answered by the gateway itself: `remember`, `recall` and `session_status`. Nothing is asked of an outside system for them, so they have no contract file, and a contract file that declares a tool of one of their names stops the gateway from starting. Their contracts are written in `crates/core/src/own_tools.rs`. Why they are built this way is in [decision 0030](../docs/decisions/0030-the-gateways-own-tools-memory-and-session-status.md).

In everything else they are tools like any other:

- A session is offered one only if its policy has a rule for it. A policy with no rule for `remember` has sessions that cannot write memory.
- The arguments must fit the schema below, and nothing else is taken.
- Policy judges every call, with the rule's limits, its caps on calls and its `after_untrusted_content` ([policy.md](policy.md)).
- Every call counts among its session's calls in all.
- A rule's `session_caps` `calls` counts a call of one of them as it counts a read: before the call is answered, and whatever the answer is. A `recall` that finds nothing has used one, and so has a `remember` that is denied because the tenant's memory is full.

A call of one leaves nothing in the ledger. Its end is an event in the record, like every tool call's.

## `remember`

Keeps a text for the session's tenant, under a name, until its time is up. The text is a **memo**.

| Argument | Type | Meaning |
|---|---|---|
| `name` | string, 1 to 64 of `a` to `z`, `0` to `9`, `_`, `.` and `-` | The name the memo is kept under. Writing a name that is taken adds a memo, and the older one is never served again |
| `text` | string, 1 to 4,096 characters | What is remembered |
| `fresh_for_seconds` | whole number, 1 to 2,592,000 (thirty days) | How long the memo may be served, from now. A policy narrows this with a limit on the argument |

| It ends as | With the reason | When |
|---|---|---|
| done | `remembered` | The memo is in the store |
| denied | `cap_reached` | The tenant has 1,000 names with a fresh memo and this would be one more. Nothing fresh is dropped to make room. A name that has a fresh memo can be written again |
| denied, held or refused | as for any tool | Policy, an approval that is needed, a cap, or a check that could not be made |

**A session that was handed untrusted content does not remember as it stands.** For a flagged session the rule's `after_untrusted_content` decides: `ask`, which is also what a rule says that says nothing, or `deny`. With `ask`, the operator is shown the call's arguments, so the very text, and approves or denies that text. A policy file whose rule for `remember` says `allow` stops the gateway from starting.

## `recall`

Gives the memo the session's tenant has under a name, if it is eligible: of the memos under the name only the newest, and only while it is fresh.

| Argument | Type | Meaning |
|---|---|---|
| `name` | as for `remember` | The name to look under |

| It ends as | With the reason | What the session is told |
|---|---|---|
| done | `recalled` | The memo's text, and nothing else |
| failed | `memo_too_old` | That what was remembered under the name is past its time. The text is not served |
| failed | `nothing_remembered` | That nothing is remembered under the name |

A memo of another tenant is never served. A memo that was replaced is never served again, also when the memo that replaced it has run out.

**A memo is untrusted content.** It was written by a program in a sandbox, and a session that was never flagged writes as it stands. So `recall`'s contract says that its answers are untrusted content, and a session that recalls is flagged before it is answered, whether it is served a text or told that there is none. From then on each of its tools follows its rule's `after_untrusted_content` ([policy.md](policy.md)). A rule for `recall` that says `allow` lets a flagged session go on recalling ([decision 0030](../docs/decisions/0030-the-gateways-own-tools-memory-and-session-status.md), as amended on 6 December 2026).

## `session_status`

Takes no arguments. Tells the session how it stands, read from the store at that moment, as one JSON object:

```json
{"calls":{"at_most":2000,"made":17},"flagged":false,"time_left_seconds":540}
```

| Member | Meaning |
|---|---|
| `calls.made` | The tool calls the session has made, this one included |
| `calls.at_most` | How many its policy lets it make in all |
| `flagged` | Whether the session was handed untrusted content |
| `time_left_seconds` | Whole seconds until the session's time is up, rounded down |

It ends as done with the reason `status_given`. It does not list the session's unresolved operations, its requests for approval, or what it has used of each tool's caps.
