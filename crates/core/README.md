# core

## What it is

The platform's decisions, and nothing else. Given a tool call and what is already recorded, `core` says what must happen: whether the arguments fit, which operation this is, whether the session's policy allows it, also once the session was handed untrusted content, whether a person has agreed, whether the session's caps have room for it, whether it may be sent, and what its entries in the ledger are.

`core` does no input or output of its own. It reads no file, opens no connection, reads no clock, draws no random number and starts no thread. Time and identifiers are handed to it; storage is reached through eight interfaces it defines.

| Module | What it decides |
|---|---|
| `json` | What counts as JSON here, strictly, and the canonical form |
| `schema` | The small part of JSON Schema that is enforced, in full |
| `tool_contract` | What a tool contract may say, for each of the two kinds of tool a contract file declares: one with an effect, which may be bound to a version, and one that only reads. And the contract of one of the gateway's own tools, which no file declares |
| `session` | Who is calling, from a session token, whether the session is still running, and how much time it has left |
| `operation` | The operation key, for each of the two scopes; and `ToolCall`, the one description of a call that policy, a request for approval and the intent are each handed |
| `policy` | What a policy file may say; whether a call is forbidden, needs a person, or is allowed as it stands, for a session that is flagged and for one that is not; which caps a rule sets |
| `content_gate` | The untrusted-content gate: which answers flag a session, whether a session was flagged since a call of its was judged, and which intents in a ledger violate the gate |
| `budget` | What a session has used up of a tool, read off the ledger, and whether its caps have room for one more call |
| `own_tools` | The gateway's own tools: what the three are called, what their arguments look like, the answer permit a call of one needs before it is answered, and what `session_status` tells |
| `memory` | What a memo is, which memo is eligible, and what `remember` and `recall` do |
| `read` | When a tool that only reads may be asked: with a consent, and counted against the session's caps |
| `model_call` | A session's model calls: what a policy's model rule may say; what a call may ask, with only the members on one list; whether the session's caps have room for it, and the reservation that takes the room; and what a call counts as once its reply is heard, or is not |
| `approval` | A request for approval and the queue of them: when one is waiting, answered, used or out of time, and when one says too little for the call that asks |
| `ledger` | Intents, receipts and resolutions; when an operation may be sent; the chain of hashes |
| `record` | What an event is and who may say which kind (`event`); how one is written and read, strictly (`format`); the record's chain of hashes, and the check that the record and the ledger tell of the same entries (`chain`); what an export of the record tells of each session and each operation, and what it shows to be missing (`rebuild`) |
| `outcome` | The closed set of outcomes |
| `secret` | A value that cannot be printed |
| `storage` | The eight interfaces storage must offer |
| `framing`, `hex`, `time` | Joining pieces for hashing; hexadecimal; a moment in time, and time counted since the gateway started |

## What it may import

`serde`, `serde_json` and `sha2`: three libraries that only compute. Nothing of the platform's own, and nothing that does input or output. See [decision 0008](../../docs/decisions/0008-what-core-may-depend-on.md). `./check` fails if the manifest names anything else.

## Which invariants it owns

- **Invariant 6**, at the level of types. Only `ledger::search` gives a `Clearance`, and only when a send may be prepared. Only `ledger::record_intent` turns one into a `Permit`, and only after storage has reported the intent durable. The gateway's send function takes the permit and uses it up; what is left, a `SpentPermit`, can only be handed to `ledger::record_receipt`. None of the three can be copied, or made anywhere else.
- **Invariants 9 and 13**, at the level of types. `ledger::record_intent` also takes a `Consent` for the same operation. Only `policy::decide` gives one, when the policy allows the call as it stands, and `approval::Request::use_up`, which takes an approved request that is still in time. A consent cannot be copied or made anywhere else. What `core` cannot know is whether the policy it is handed is the one the operator wrote, or the queue the one the operator answers: that is the gateway's part, and `./check` watches where the gateway makes each.
- **Invariants 2, 8 and 9**, at the level of types. `policy::decide`, `approval::Asked::about` and `ledger::record_intent` each take the `ToolCall` and work the operation key out from it. None takes a key on its caller's word, and `record_intent` refuses a clearance or a consent that was given for another operation.
- **Invariant 9**, the rules: silence is no, a request is for one operation, it takes one answer, and it is used once (`approval`). The time is handed in, so every rule is tested with any time at all.
- **Invariant 13**, the rules: default deny, forbidden first, and no limit that a call's layout could slip past (`policy`).
- **Invariant 16**, in how the functions are cut and in the rules. `ledger::record_intent` takes the caps of the session's rule and calls `budget::room_for` itself, on the storage it then writes the intent to. It is the only way to a `Permit`. So no caller can write an intent without the look, or put anything between the look and the write. The rule for what counts is one function, `budget::used_up`: every attempt the session sent, unless it was settled as not having happened. `read::permit` is the same for a read: it takes the consent, looks for room and counts the read, and only it makes the `ReadPermit` the gateway's read function takes. `session::time_left` says how long a session has; that it is enough is the gateway's comparison, because the wait is the gateway's. A policy whose caps could not be applied as written is refused by `Policy::check_against`.
- **Invariant 17**, the rules. `content_gate::hands_over_untrusted_content` says which of a call's ends hand a session untrusted content: done and failed, for a tool whose contract says so. `policy::decide` reads whether the session is flagged and what the rule's `after_untrusted_content` grants it; a rule that says nothing says `ask`. `content_gate::flagged_since_judged` is the second look, for a call that waited. `approval::Queue::ask` takes out a request that does not tell of the flag when the call that asks needs a person because of it, so a yes the operator gave without word of the flag is not used; the rule is kept there and not again where a yes is used, and the request is taken out before the session's room for one more is looked at (two limits, in decision 0029). `content_gate::violates` is the rule of the check afterwards, for intents. A contract that does not say whether its answers are untrusted content is refused (`tool_contract`). The types do not hold this invariant: that every call's end passes the place where a session is flagged is how the gateway is cut, and the black-box tests are what show it.
- **Invariant 16**, the cap on all of a session's calls. `policy` refuses a policy that does not say `calls_in_all`. `storage::CallStorage::count_call` is the one way to count a call, and its contract is the rule: one step that adds one below the cap and nothing at it. `policy::CALLS_WITHOUT_A_POLICY` is what a session gets whose policy is gone.
- **Invariant 18**, the half the platform has. `tool_contract::VersionBinding` takes only an argument that every call must give, as a string, so a call that names no version does not fit its tool's schema. The version is then in the canonical arguments, and with them in the operation key and in everything that is worked out from a `ToolCall`. That the outside system refuses an old version is not `core`'s to check.
- **Invariant 19**, the rules, and at the level of types. `memory::recall` serves the newest memo of the session's own tenant under a name, and only while `Memo::is_fresh`; it asks storage for nothing older, and refuses a memo of another tenant that storage hands back. `memory::remember` only adds, and drops nothing to make room. Both take an `own_tools::AnswerPermit`, which only `own_tools::permit` makes, from a consent for this very call and a counted call, so neither can be reached past policy, the approval queue or a cap. `policy` refuses a rule that lets a flagged session `remember` as it stands, and `tool_contract` refuses a contract file under the name of one of the gateway's own tools. `tool_contract::ToolContract::of_own_tool` says that what `recall` answers is untrusted content, so a session that recalls is flagged before it is answered.
- **Invariant 20**, the rules, and at the level of types. `model_call::ModelCallAsked::from_body` takes a body only if every member of it is on `MEMBERS_ALLOWED`, its model is one the session's rule names, its `max_tokens` is from 1 to what the rule lets one reply hold, and its tools are ones the caller runs itself. `model_call::reserve` is the only way to a `ModelPermit`, which the function that sends a call on takes: it hands storage the rule's caps and the most the call can use, and `storage::ModelCallStorage`'s contract is that the look at the session, the look for room and the writing of the reservation are one step. `model_call::counted_as` is the rule for what a call counts as: what the reply said, and the reservation for whatever it did not say, with every token out counted for a reply that did not reach its end. `policy` refuses a model rule that leaves a member out or sets a cap below what one call may use.
- **Invariant 7.** An operation with an intent and no receipt is found as unresolved, and stays so until a resolution exists. A resolution records who settled it.
- **Invariant 8.** One reading of JSON, one canonical form, one operation key.
- **Invariant 4**, the checking half: `ToolContract::check_arguments`.
- **Invariants 1 and 2**, the deciding half: `session::identify`; the tenant's place in every operation key, and the session's in the key of a tool whose scope is one session; and an intent that must describe its own operation.
- **Invariant 12**, the half about the ledger and the record: `ledger::check_chain` and `ledger::check_history` for the ledger, and `record::RecordCheck` for the events, which also holds the record to the ledger entry by entry.
- **Invariant 15**, at the level of types and in the rules. An `Event` has no field for its source or its standing: `Event::source` works the source out from the kind of thing that was said, and `Source::standing` the standing from the source, so a report cannot be made observed. `Event::from_json` takes an event only in the one form of the format, with the source and standing that follow from its kind. `record::may_be_handed_in` refuses a source's count that does not go up and more events than one session may add. `record::rebuild` puts the three counts of a session's tool calls side by side, takes none for another, and counts or names what an export does not hold.
- **Invariant 10**, at the level of types: `Secret`.

## How to test it

```
cargo test -p platform-core
```

162 tests, none of which starts anything. The black-box tests in `tests/invariants/` attack the same rules through a running gateway.
