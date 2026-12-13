# The tool contract, version 1

A tool contract is one JSON file that declares one tool: what it is called, what arguments it takes, and how the gateway reaches the outside system behind it. The gateway reads every `*.json` file in the folder it is given with `--contracts` when it starts. A file with any other ending is not read, and the gateway's log says so.

A contract says where a credential is sent. So the gateway refuses a contracts folder, or a contract, that anyone but its owner can change.

**A contract the gateway cannot enforce in full stops it from starting.** That covers a field it does not know, a schema keyword it does not check, and a credential the vault does not hold. The reasons are in [decision 0011](../docs/decisions/0011-tools-are-declared.md).

A complete example: [tool-contract/example-pay-order.json](tool-contract/example-pay-order.json). A second, [tool-contract/example-refund-order.json](tool-contract/example-refund-order.json), differs only in its name and its addresses. A third, [tool-contract/example-look-up-order.json](tool-contract/example-look-up-order.json), is a tool that only reads. A fourth, [tool-contract/example-read-order-note.json](tool-contract/example-read-order-note.json), only reads as well, and its answers are untrusted content. The example policy has a rule for each.

## The two kinds of tool

A tool either changes something in its outside system or only reads from it, and its contract says which, in `effect`.

| `effect` | The tool | Its calls |
|---|---|---|
| `true` | has an effect: a payment, a refund, a message sent | are operations. The ledger records each, and no operation has its effect twice |
| `false` | only reads: a look at an order, a balance, a status | are not operations. The ledger holds nothing of them, and each is asked of the outside system afresh, so its answer is the present one |

The two kinds have different fields, and a contract that mixes them is refused. Everything on this page up to "A tool that only reads" is about a tool with an effect.

**The gateway takes the contract's word.** It cannot see what an outside system does when it is asked. A tool that changes something and is declared with `"effect": false` gets none of the ledger's protection. See [decision 0027](../docs/decisions/0027-a-tool-that-only-reads.md).

## The fields

Every field but `version` is required, and no others are accepted.

| Field | Value |
|---|---|
| `contract_version` | `1` |
| `name` | The tool's name: a lowercase letter, then up to 63 lowercase letters, digits or `_`. Not `remember`, `recall` or `session_status`: those are [the gateway's own tools](own-tools.md), and a contract file that takes one of the names stops the gateway from starting |
| `description` | What the tool does, for the agent to read. 1 to 1,024 characters |
| `arguments` | A schema for the tool's arguments. It must describe an object. See below |
| `effect` | `true` or `false`, written so. See above |
| `untrusted_content` | `true` or `false`, written so. Whether the tool's answers may hold text that someone the operator does not answer for has written. See below |
| `scope` | `"session"` or `"tenant"`. How widely two calls count as the same operation. See below. A tool that only reads has no `scope` |
| `version` | May be left out. `{"argument": NAME}` binds the tool's calls to a version of the thing they act on. See "Bound to a version". A tool that only reads has no `version` |
| `connector` | How the outside system is reached. See below |

## Untrusted content

An answer is untrusted content if someone the operator does not answer for may have written part of it: a customer's note on an order, the body of a message, a page fetched from elsewhere. Such text can hold instructions meant for a model, and a model that reads it may do what it says.

| `untrusted_content` | The tool's answers | What the gateway does |
|---|---|---|
| `false` | hold only what the outside system itself says: a status, an amount, a reference | hands them over |
| `true` | may hold text from outside | flags the session before the first such answer is handed to it. From then on the session gets only what its policy grants a flagged session ([policy.md](policy.md)) |

This holds for both kinds of tool, and for every way an answer reaches a session: sent now, read now, given again from the ledger, or settled by asking the outside system.

**The gateway takes the contract's word, and does not read the answers.** It does not look for instructions and removes nothing. A tool declared with `false` whose answers do hold outside text flags nothing. When in doubt, say `true`: the cost is that the operator is asked more often. See [decision 0029](../docs/decisions/0029-the-untrusted-content-gate.md).

## Bound to a version

An agent looks at a thing and then acts on it, and the thing can change in between. An operator who approves a call approves it for the thing as it was shown. A tool can be bound to a version, so that a call acts only on the thing as the call saw it.

```json
"version": {"argument": "seen_version"}
```

- **`argument` names one of the tool's arguments,** which must be a required string that cannot be empty: its schema gives a `minLength` of 1 or more, or an `enum` with no empty value. Every call then names the version it was decided on. A call that names none does not fit the schema and is denied before anything is written.
- **The version is an argument like any other.** It is part of what policy judges, of what the operator is shown and approves, of the operation, and of what is sent. At another version the same request is another operation.
- **The outside system is what refuses an old version.** It must do nothing for a call whose version is not the thing's current one, and say so (see "What the outside system answers"). The gateway asks it nothing about versions and compares nothing.

**By binding a tool, its operator says that the outside system checks.** In front of a system that does not, the binding protects nothing. See [decision 0032](../docs/decisions/0032-version-bound-actions.md).

## The scope

Two calls with the same arguments are one operation, and one operation has its effect at most once. `scope` says among whom.

| `scope` | The same arguments are one operation | Use it when |
|---|---|---|
| `"session"` | within one session. From another session they are another operation | the arguments could honestly be repeated: "send 25.00 to this account" |
| `"tenant"` | across every session of one tenant | the arguments name the thing that is to happen once: an invoice number, an order number |

With `"tenant"`, a job that is started again in a new session does not repeat what the first session did, and a second session making the same call is given the first one's answer. The cost: two sessions of a tenant that each really want the same payment cannot both make it. With `"session"` it is the other way round. Nothing is ever shared between tenants.

**A tool's scope cannot be changed once it has been used.** The gateway does not start with a contract whose scope differs from the one its operations in the ledger were recorded under. A tool that needs the other scope is declared again under another name. See [decision 0015](../docs/decisions/0015-a-tool-declares-its-scope.md).

## The schema of the arguments

The schema is written in JSON Schema, using only the keywords below. Each is enforced in full, and any other keyword is refused.

| `type` | Keywords |
|---|---|
| every type | `type` (required), `description` |
| `object` | `properties` (required); `required`; `additionalProperties` (required, and it must be `false`) |
| `string` | either `enum`, or `maxLength` (required, at most 65,536) with optional `minLength` and `pattern` |
| `integer` | `minimum` and `maximum` (both required, both within 9,007,199,254,740,991 of zero) |
| `boolean` | none |

A `pattern` must have the form `^[...]*$`: a list of the characters a value may contain. Letters, digits, ranges of either, and any of `_ . : @ / + ,`, the space, and `-` written last.

**Give each value one spelling.** Two calls are the same operation when their arguments are the same, so a schema that lets one thing be written two ways lets it be done twice. Money is a whole number of the smallest unit, never a decimal. An identifier has a pattern that allows one form of it. A choice is an `enum`.

A schema that contradicts itself is refused as well: a `minimum` above its `maximum`, a `minLength` above its `maxLength`, an `enum` that is empty or lists a value twice, a `required` that names a property twice or one that is not listed, a `pattern` that lists no character.

There are no arrays, no decimals and no nested patterns yet. They are added when a tool needs them, each enforced in full.

## The connector

```json
"connector": {
  "kind": "http",
  "send": "http://127.0.0.1:8801/send/pay_order",
  "verify": "http://127.0.0.1:8801/verify/pay_order",
  "credential": "payments"
}
```

| Field | Value |
|---|---|
| `kind` | `"http"`, the only kind so far |
| `send` | Where an operation is sent |
| `verify` | Where the gateway asks what became of an attempt. It must not be the same address as `send` |
| `credential` | The name of a credential in the gateway's vault: a lowercase letter, then up to 63 lowercase letters, digits or `_` |

In version 1 both addresses must be plain `http://127.0.0.1:<port>/<path>`: a port written without a leading zero, and a path of at most 200 characters, each a letter, a digit or one of `/ _ . -`. Only fake outside systems are used until the review in stage 10.

Two contracts may not declare the same tool, and a folder with no contract in it stops the gateway from starting.

The credential itself is in the vault: a JSON file of names and credentials, such as `{"payments": "fake_cred_0123abcd"}`, that only its owner can read. A credential is sent as a bearer token, so it may hold letters, digits and `- . _ ~ + / =` and nothing else.

## What the gateway says to the outside system

For every attempt of an operation the gateway makes one request to `send`:

```
POST /send/pay_order HTTP/1.1
Host: 127.0.0.1:8801
Attempt-Reference: 5f2c…e1-1
Content-Type: application/json
Content-Length: 55
Connection: close
Authorization: Bearer <the credential>

{"amount_minor":2500,"currency":"EUR","order_id":"A-1"}
```

- **The body is the arguments in canonical form:** member names in byte order, no spaces. It is what the gateway checked against the schema, not the bytes the agent sent. See [decision 0009](../docs/decisions/0009-the-canonical-form-and-the-operation-key.md).
- **`Attempt-Reference` names this attempt:** the operation key as 64 hexadecimal digits, a dash, and the attempt number. It is the outside system's handle for asking and answering about the attempt later.
- Nothing about the session or the agent is sent.

To ask about an attempt, the gateway makes the same request to `verify`, with the same `Attempt-Reference` and the body `{}`. A request to `verify` must never cause the effect.

## What the outside system answers

A **definite answer** is a complete reply with status `200`, exactly one `Content-Length`, no `Transfer-Encoding`, and this body and nothing else:

```json
{"effect": "happened", "answer": "paid; reference 8841"}
```

| `effect` | From `send` | From `verify` |
|---|---|---|
| `"happened"` | The effect took place. The call ends as done, and `answer` is given to the agent | The same |
| `"did_not_happen"` | The effect did not take place and will not. The call ends as failed, and `answer` is given to the agent | **A promise:** this attempt has had no effect and never will. The gateway may make one more attempt |
| anything else | No answer | The outside system cannot tell. The attempt stays unresolved |

`answer` is a string of at most 16,384 characters. It may be empty.

**For a tool bound to a version** there is one definite answer more. An outside system that did nothing, because the call names another version than the thing's current one, says:

```json
{"effect": "did_not_happen", "stale": true, "answer": "the order has changed"}
```

From `send`, the call ends as failed with the reason `stale`, and the receipt records that the effect did not happen: the same call is not sent again. From `verify` the mark adds nothing to `"did_not_happen"`. `stale` is `true` or it is left out. With any other value, beside any other `effect`, or from the outside system of a tool that is not bound, a reply with a `stale` member is no answer.

**Everything else is no answer:** a connection that is refused or breaks, no reply within the gateway's wait, any status other than `200`, a body in any other form, and a reply that arrives with more bytes after its declared length. After a send, no answer means the operation is unresolved. It is never reported as failed, and it is never sent again until asking about it gives a definite answer.

## What an outside system must be able to do

The ledger's promise, at most one effect for each operation, rests on two things only the outside system can provide.

1. **It can say what became of an attempt, by its reference.**
2. **When it says an attempt did not happen, it keeps to that.** If a request for that attempt arrives later, delayed on the network, it must not act on it. Many payment systems offer this as an idempotency key that can be looked up or voided.

A system that cannot do the second must answer `verify` with something other than `"did_not_happen"` when it has no record of an attempt. Its unresolved operations then wait for a person: the operator settles each through the operator door, with `resolve` ([operator-door.md](operator-door.md)).

## What the gateway does with the answer

- A definite answer to `send` is written to the ledger as the receipt before the agent is told anything.
- An `answer` that contains the credential is withheld: the effect it reports still counts, and its text is replaced by a fixed note. The credential is looked for as it was sent. A copy that was reversed, split or encoded is not recognised.
- The agent sees the outcome and the `answer`, and never the connector, the address or the credential's name.
- For a tool whose answers are untrusted content, the session is flagged before the `answer` is handed over. If the flag cannot be written, the answer is not handed over: the call keeps its outcome, and the agent is told a fixed note in the answer's place.

## A tool that only reads

Its contract has `"effect": false`, no `scope`, and a connector with one address:

```json
"effect": false,
"connector": {
  "kind": "http",
  "read": "http://127.0.0.1:8801/read/look_up_order",
  "credential": "payments"
}
```

| Field | Value |
|---|---|
| `kind` | `"http"` |
| `read` | Where a read is asked for. The same form as `send` |
| `credential` | As above |

`name`, `description`, `arguments` and `untrusted_content` are as for any tool. There is no `send` and no `verify`: nothing is sent that could have an effect, so there is nothing to ask about afterwards.

For every call the gateway makes one request to `read`:

```
POST /read/look_up_order HTTP/1.1
Host: 127.0.0.1:8801
Content-Type: application/json
Content-Length: 18
Connection: close
Authorization: Bearer <the credential>

{"order_id":"A-1"}
```

The body is the arguments in canonical form. There is no `Attempt-Reference`: a read is not an attempt of an operation.

**An answer** is a complete reply with status `200`, exactly one `Content-Length`, no `Transfer-Encoding`, and this body and nothing else:

```json
{"answer": "order A-1: 25.00 EUR, not paid"}
```

`answer` is a string of at most 16,384 characters. The call ends as done and the agent is given the answer. A reply that says anything of an `effect` is not an answer to a read.

**Everything else is no answer,** as above. The call then ends as refused: nothing was changed, nothing is unresolved, and the same call can be made again. An answer that contains the credential is withheld.

**A read must change nothing.** An outside system that acts when it is asked at a `read` address acts every time it is asked, and the gateway will ask as often as an agent calls.

**A tool that has operations in the ledger cannot be declared again as one that only reads.** The gateway does not start. It is declared as a new tool, under another name.

A policy can ask for an approval before a read and can cap how many of them a session makes ([policy.md](policy.md)).
