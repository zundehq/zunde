# gateway

## What it is

The platform's process between a sandbox and the outside world. It has two doors, and a third when it is started with one. At the agent door it takes a tool call from a session, checks it against the session's policy, waits for the operator where the policy asks for a person, makes sure the session's caps and its time have room for it, records it in the ledger, sends it to an outside system, and records what came back. A call of a tool that only reads takes the same steps without the ledger. At the operator door it does what only the operator may ask. At the model door it takes a session's model call, holds it against what the session's policy grants of a model, reserves room for it in the store, sends it on to the model provider under the model key, passes the reply back and counts what it used.

The decisions are `core`'s. This package does the input and output around them.

**Start reading at `src/tool_call.rs`:** one tool call, step by step. [docs/tour.md](../../docs/tour.md) follows one tool call through the files.

| Where, under `src/` | What is there |
|---|---|
| `main.rs`, `serve.rs` | The fourteen commands, and start-up: every check that must pass before a door opens |
| `agent_door/`, `tool_call.rs`, `approval_queue.rs`, `outside.rs` | A tool call: who is calling, its steps, the wait for the operator, and the connector to an outside system |
| `model_door/` | A model call, the model provider, and the TLS connection to it |
| `operator_door.rs`, `operator_commands.rs` | The socket on the host, and the operator's side of each command |
| `record.rs`, `ledger_check.rs`, `gate_check.rs` | The gateway's part in the record, and the checks of a stored ledger and of the untrusted-content gate after the fact |
| `vault.rs`, `private_path.rs`, `lock_file.rs` | The credentials, whether a path can be trusted, and one gateway for one store |

**[REFERENCE.md](REFERENCE.md) has what does not fit on this page:** every file and what it does, how to run the gateway and what it refuses to start without, the operator's commands, and where each invariant is kept.

## What it may import

`core`, `store-sqlite`, `httparse`, and `rustls`, which only the model door's `tls.rs` names. It must not import the test kit, and nothing imports it: the tests see it only as a running program.

## Which invariants it owns

The gateway applies the rules, and where a rule is a decision, the decision is `core`'s. It has a part in invariants 1, 3 to 10, 13 and 15 to 20, and in the half of invariant 12 that is about the ledger and the record. [REFERENCE.md](REFERENCE.md#which-invariants-it-owns) says, for each, what the gateway's part is and which file keeps it.

## How to test it

```
cargo test -p platform-gateway        # 58 tests of its own parts
./check                               # those, and the black-box tests against the running program
```

The black-box tests need a second build, with crash points, which `./check` makes. See [decision 0012](../../docs/decisions/0012-crash-points-only-in-a-test-build.md).
