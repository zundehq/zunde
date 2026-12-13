# The policy file, version 1

A policy says what a session may do. The operator writes every policy into one JSON file, each under a name, and gives the file to the gateway with `--policy`. A session is made under one policy, by name, and keeps it for its life.

The gateway reads the file once, when it starts. **A policy the gateway cannot apply in full stops it from starting.** So does a file that anyone but its owner can change. The reasons are in [decision 0017](../docs/decisions/0017-the-policy-format.md).

A complete example: [policy/example-policy.json](policy/example-policy.json). It has rules for four tools, `pay_order`, `refund_order`, `look_up_order` and `read_order_note`, and is written to go with the four example tool contracts in [tool-contract/](tool-contract/). The example grants model calls, so a gateway needs a model door to start on it ([model-provider.md](model-provider.md)). Given the file and only some of the contracts, a gateway does not start either, because a policy may not have a rule for a tool that is not offered.

## The file

```json
{
  "policy_version": 1,
  "policies": {
    "clerk": {
      "calls_in_all": 2000,
      "tools": {
        "pay_order": {
          "rule": "allowed",
          "limits": [
            {"argument": "amount_minor", "needs_approval_above": 10000, "forbidden_above": 500000}
          ],
          "session_caps": {
            "calls": 20,
            "totals": [{"argument": "amount_minor", "at_most": 1000000}]
          }
        },
        "refund_order": {"rule": "needs_approval", "after_untrusted_content": "deny"}
      }
    },
    "reader": {"calls_in_all": 500, "tools": {"look_up_order": {"rule": "allowed"}}},
    "closed": {"calls_in_all": 1, "tools": {}}
  }
}
```

| Field | Value |
|---|---|
| `policy_version` | `1` |
| `policies` | An object: each key is a policy's name, each value a policy. At least one |
| a policy's name | A lowercase letter, then up to 63 lowercase letters, digits or `_` |
| a policy's `calls_in_all` | A whole number of at least 1: how many tool calls one session may make in all, whatever becomes of them. Every policy says it. See "How many calls a session may make in all" |
| a policy's `tools` | An object: each key is the name of a tool the gateway offers, each value that tool's rule. It may be empty: such a policy allows nothing |
| a policy's `model` | Optional. What one session may use of its model: which models, how many calls, how many tokens. Left out, the policy grants no model call. See "What a session may use of its model" |
| a rule's `rule` | `"allowed"`: a call is made as it stands. `"needs_approval"`: every call needs the operator's yes |
| a rule's `limits` | Optional. A list of at least one limit, no two on the same argument |
| a limit's `argument` | The name of an argument that the tool's schema lists as required, with type `integer` |
| a limit's `needs_approval_above` | Optional. A call with a larger value needs the operator's yes |
| a limit's `forbidden_above` | Optional. A call with a larger value is denied |
| a rule's `session_caps` | Optional. What one session may use up of the tool: `calls`, `totals`, or both. See "What a session may use up" |
| `calls` | Optional. A whole number of at least 1: the most calls of the tool that may count for one session. A call with an effect counts from the moment its intent is written, just before it is sent, and is given back if the outside system says the effect did not happen, so more calls than this can be sent; `calls_in_all` bounds every call. For a tool that only reads, and for the gateway's own tools, every call that was asked or answered counts. See "What a session may use up" |
| `totals` | Optional. A list of at least one total, no two on the same argument |
| a total's `argument` | The name of an argument that the tool's schema lists as required, with type `integer` and a `minimum` of 0 or more |
| a total's `at_most` | A whole number of at least 0: the most the argument may add up to over one session's calls of the tool |
| a rule's `after_untrusted_content` | Optional. `"ask"`, `"allow"` or `"deny"`: what a session may still do with the tool once it was handed untrusted content. Left out, it is `"ask"`. See "A session that was handed untrusted content" |

No other field is accepted anywhere in the file.

## How a call is decided

**A tool the policy does not list does not exist for its sessions.** It is not shown by `tools/list`, and a call to it is denied in the words used for a name no tool has.

For a tool the policy lists, the first of these that applies decides:

1. **Forbidden.** A value is above its limit's `forbidden_above`. The call is denied, and no approval can change that.
2. **Needs approval.** The rule is `needs_approval`, or a value is above its limit's `needs_approval_above`. The call waits for the operator ([decision 0018](../docs/decisions/0018-the-approval-queue.md)).
3. **Allowed.** The call is made as it stands.

"Above" means greater than. With the example: 100.00 is paid as it stands, 100.01 needs the operator's yes, 5,000.00 still only needs a yes, and 5,000.01 is denied.

A tool that only reads is decided in the same way. Its rule can ask for an approval, and a limit can be put on its arguments.

## A session that was handed untrusted content

A tool contract says whether its tool's answers are untrusted content: text that someone the operator does not answer for may have written, such as a customer's note ([tool-contract.md](tool-contract.md)). Such text can hold instructions meant for a model. **A session is flagged before the first such answer is handed to it, and stays flagged for its life.**

`after_untrusted_content` says what a flagged session may still do with one tool:

| The rule says | A call of the tool from a flagged session |
|---|---|
| `"ask"`, or nothing | needs the operator's yes where it would have been made as it stands |
| `"allow"` | is decided as if the session were not flagged |
| `"deny"` | is denied, and no approval changes that |

What a limit forbids stays forbidden, and what needed the operator's yes anyway still needs it. A tool that only reads is no exception: what a read asks for goes to an outside system.

**A rule that says nothing says `"ask"`.** So under a policy that never mentions it, a session that reads one note needs the operator for every call after that. Write `"allow"` for the tools a session may go on using by itself: as a rule, the tools that cannot do harm with what a planted text could ask for. Write `"deny"` for the tools no flagged session should ever reach.

A call that was decided before its session was flagged is not carried out after it, unless its rule says `"allow"`. Such a call was waiting, for the operator or for its turn, when the flag fell. It ends as refused, and made again it is decided as a flagged session's call. What counts is the moment the gateway writes the call's intent, or counts the read: a call that was past that point when the flag fell goes on.

**A yes counts for a flagged session's call only if the operator was told of the flag.** A request for approval says, in its `why`, when the session's flag is a reason for it. A request that was opened before the session was flagged does not say so, and neither does one that another session opened for the same operation of a shared tool. A flagged session's call gets nothing from such a request, even an approved one: the request is taken away, and the call opens a new one that tells the operator. If the session already has as many requests waiting as it may, which is 16, the call ends as held and the old request is gone all the same. A no stands. The rule is kept where a request is asked for, and not again where a yes is used: [decision 0029](../docs/decisions/0029-the-untrusted-content-gate.md) says what that leaves open for reads made at once.

`"ask"` does not stand in front of an answer the ledger already holds. A call for an operation that is done or failed is given the recorded answer before anybody is asked, and an unresolved attempt is asked about at the outside system, for a flagged session as for any other. Neither sends anything new. `"deny"` stands in front of both.

The reasons, and what this does not protect against, are in [decision 0029](../docs/decisions/0029-the-untrusted-content-gate.md).

## What a session may use up

A limit is about one call. `session_caps` are about all the calls one session makes of one tool, taken together. With the example, a clerk's session pays at most 20 orders, and at most 10,000.00 in all.

**A call that would take the session past a cap is denied, and nothing is sent.** No approval lifts a cap. A call that needs an approval is checked against the caps before the operator is asked, and again when it is about to be sent.

**What counts is what was sent.** For a tool with an effect the gateway reads it off the ledger:

| The call | Counts |
|---|---|
| was sent, and the outside system said the effect happened | yes |
| was sent, and it is not known what became of it: the operation is unresolved | yes, in full, until it is settled |
| was sent, and the outside system said the effect did not happen | no: it is given back |
| was answered from the ledger, because the same thing was asked before | no: nothing was sent |
| was denied, held or refused | no: nothing was sent |

An operation shared across a tenant counts for the session whose call sent it.

**For a tool that only reads, `calls` counts every read that was asked of the outside system,** answered or not. A tool that only reads can have no `totals`: the ledger holds nothing of its calls to add up. **For the gateway's own tools, `calls` counts every call that policy let through to be answered,** whatever it was answered with ([own-tools.md](own-tools.md)).

**"At most" means the cap can be reached exactly.** With `at_most` 1000000, payments that come to 10,000.00 are all sent, and the next one, however small, is denied.

**The caps are one session's.** A second session under the same policy has them afresh. Nothing here caps a tenant, or a day.

The reasons are in [decision 0028](../docs/decisions/0028-caps-and-time.md).

## How many calls a session may make in all

`session_caps` count what was sent for one tool. `calls_in_all` counts what a session asks for: **every tool call, whatever becomes of it.** A call that was done, failed, denied, held or refused counts, and so does a call under a name no tool has, and a call of one of the gateway's own tools. Asking which tools there are does not count.

The gateway counts a call before it does anything else for it. With the example, a clerk's session makes 2,000 tool calls. For the next one nothing is done: nothing is checked, nothing is sent, and no event is written. The session is told so with an error, and the record says, with the session's last call, that the session has no calls left. The session is not ended by this.

The record says it once while the cap stays what it was. The cap is read from the policy file when the gateway starts. If the file is changed between two runs of the gateway, a session that has already made more calls than the new cap is out of calls with no such event, and a session whose cap was raised gets another when it reaches the new one.

A call that cannot be counted, because the store does not take the count, is refused.

Every policy must say `calls_in_all`: there is no number the gateway could safely assume. A session whose policy has been taken out of the file may do nothing, and makes at most 100 calls, all of them denied.

The reasons are in [decision 0031](../docs/decisions/0031-a-cap-on-all-of-a-sessions-calls.md).

## What a session may use of its model

```json
"model": {
  "models": ["claude-opus-5-5"],
  "calls": 200,
  "most_tokens_a_reply": 16000,
  "tokens_out_in_all": 400000,
  "most_tokens_in_a_call": 200000,
  "tokens_in_in_all": 6000000
}
```

A model call is not a tool call, and `calls_in_all` does not count it. A session's model calls go to the gateway's model door ([model-provider.md](model-provider.md)), which sends one on to the provider only if it fits this member, and only while there is room.

| Member | Meaning |
|---|---|
| `models` | The models a session may call, by the names the provider knows them by: letters, digits, `-`, `.` and `_`. A call that names another is refused |
| `calls` | How many model calls of one session are sent on, at most. At least 1 |
| `most_tokens_a_reply` | The largest `max_tokens` a call may ask for. At least 1 |
| `tokens_out_in_all` | The most tokens all of a session's replies may hold together. No less than `most_tokens_a_reply` |
| `most_tokens_in_a_call` | The most tokens one call can take in. At least 1. **This number is the operator's word, and the gateway cannot check it:** it is the longest prompt the provider accepts for these models. If it is set too low, a session can take in more than `tokens_in_in_all` |
| `tokens_in_in_all` | The most tokens all of a session's calls may take in together. No less than `most_tokens_in_a_call` |

**Every member must be given.** A policy with no `model` member grants no model call at all. A gateway that has no model door does not start on a policy that has the member: the grant would be one that nothing honours.

**Room is taken before a call is sent on.** A call reserves the most it can use: one call, its `max_tokens` out, and `most_tokens_in_a_call` in. A call for which a cap leaves no room is refused, and is not sent. With the example, a session whose replies have held 390,000 tokens can ask for a reply of 10,000 and not for one of 16,000.

**A call is counted as what its reply says it used,** and the rest of its reservation is free again. Whatever a reply does not say stays at the reservation. Of a stream, the tokens out are taken from the events that add them up, and only if the stream reached its end and the gateway could read every line of it. So a stream that was cut off before its end, by the provider, by the caller or because the session was over, counts every token out it reserved, since nobody knows what the model wrote before it stopped; and so does a stream with a line that the gateway could not read or understand. A call that the provider refused, or that never left the gateway, counts no tokens, and counts as a call. So a session whose calls are cut off runs out of room sooner than its use would suggest, never later.

**The tokens a call takes in are the provider's three numbers added up:** read afresh, written to its cache, and read from its cache. If a reply says a call took in more than `most_tokens_in_a_call`, the call is counted as the reply says, and the event of its end says that the number in the policy was too small.

**Tokens are counted, not money.** Prices are the provider's and change. A limit in money belongs on the key, at the provider.

**The caps are one session's,** as a tool's are. The reasons are in [decision 0033](../docs/decisions/0033-the-model-door.md).

## Rules for the gateway's own tools

`remember`, `recall` and `session_status` are offered by every gateway ([own-tools.md](own-tools.md)), and a session gets one only if its policy has a rule for it, as for any tool:

```json
"remember": {
  "rule": "allowed",
  "limits": [{"argument": "fresh_for_seconds", "needs_approval_above": 86400}],
  "session_caps": {"calls": 50}
},
"recall": {"rule": "allowed", "after_untrusted_content": "allow"},
"session_status": {"rule": "allowed", "after_untrusted_content": "allow"}
```

Two things are different for them. A rule for `remember` cannot say `"after_untrusted_content": "allow"`: what a flagged session wants remembered needs the operator's approval of the very text, or is denied. And none of the three can have `totals`: the ledger holds nothing of their calls to add up.

**A recall flags the session,** since a memo is untrusted content ([own-tools.md](own-tools.md)). In the example a flagged session may go on recalling, and every other tool of its policy follows its own `after_untrusted_content`.

## What is refused

- A rule for a tool the gateway does not offer.
- A limit on an argument that a call may leave out, or that is not a whole number. A limit must never be skipped because of how a call was written.
- A limit with neither bound; two limits on one argument; a `limits` list that is empty.
- `needs_approval_above` that is not below `forbidden_above` in the same limit: it could never apply.
- `needs_approval_above` under the rule `needs_approval`: the rule asks anyway, so the limit would say nothing.
- `session_caps` that set no cap; `calls` below 1, because a tool that is forbidden is left out; an empty `totals` list; two totals on one argument; an `at_most` below 0.
- A total on an argument that a call may leave out, that is not a whole number, or whose `minimum` is below 0. A value below zero would let a session bring its own total down.
- A total for a tool that only reads, or for one of the gateway's own tools.
- A policy without `calls_in_all`, or with one that is not a whole number of at least 1.
- A `model` member that leaves one of its six members out or has another; that lists no model, one twice, or one whose name is not shaped like a model's; whose `calls`, `most_tokens_a_reply` or `most_tokens_in_a_call` is below 1; or under which no call could be sent, because one reply or one call may be larger than all together.
- A rule for `remember` whose `after_untrusted_content` is `"allow"`.
- An `after_untrusted_content` that is not one of its three words.
- A name that is not shaped like one, a field that is not listed above, and anything that is not strict JSON.

## What a policy cannot say yet

- **How much across sessions, or in a day.** A cap is one session's. Nothing adds up what a tenant's sessions do together, and there are no periods.
- **What a session's model calls may cost in money.** Its calls and tokens are capped ("What a session may use of its model"); money is not counted.
- **Which values of a text argument.** The tool's schema can, with an `enum`.
- **When.** There are no times of day and no dates.
- **Anything while the gateway runs.** The file is read at start-up. To change policy, change the file and restart the gateway.
