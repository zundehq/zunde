# session-runner

## What it is

The program that starts one sealed session and takes it down again. A sealed session is a session at the gateway together with the one sandbox made for it.

```
session-runner run --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
                   --image IMAGE [--sandbox-log FILE]
                   -- COMMAND [ARGUMENT ...]
```

`run` has the gateway make a session, seals a sandbox around it, runs COMMAND in the sandbox with its own input and output, and removes everything again. It ends with COMMAND's exit code. It ends with 125 and a reason if the session did not run to its end, or could not be taken down completely. Along the way it hands the gateway events for the record: what it did, what COMMAND printed as reports, and what the sandbox runtime's log of the sandbox held.

**COMMAND is not trusted, and what it prints goes to the runner's own outputs unchanged.** Its error output goes there straight, and its standard output passes through the runner, byte for byte. A line on the terminal that begins `session-runner:` may be COMMAND's, and so may the exit code 125. What is true of a session is what the gateway's ledger and the gateway's record say.

The runner is the operator's program: it runs on the host, as the account the gateway runs under, and uses the operator door. It decides nothing about tool calls. What a session may do is the gateway's decision, and the runner's job is that the sandbox can reach the gateway, at its agent door and its model door, and nothing else.

**Start reading at `src/sealed_session.rs`.** It lists the eight steps of a sealed session and carries them out.

**[REFERENCE.md](REFERENCE.md) has what does not fit on this page:** what `run` needs, every file, what the runner must get right, what it does not do, and what its own tests cover.

## What it may import

`core`, for strict JSON, the `Secret` type and the events it hands in. Nothing else: not the store, not the gateway. It speaks to the gateway as any operator's program does, in the format of [`contracts/operator-door.md`](../../contracts/operator-door.md).

## Which invariants it owns

- **Invariant 12**, the sandbox half: a sandbox has two exits only and every sandbox rule is enforcing. The runner attaches the reviewed sandbox policy and the two providers, and refuses to run anything if the sandbox runtime reports any other policy.
- **Invariant 10**, the half that concerns a sandbox: a sandbox holds placeholders only.
- **Invariant 20**, the part that concerns a sandbox: a sandbox's only way to a model is the gateway's model door. The model exit's profile names that door and no address of the provider's, and the reviewed policy is compared with what the sandbox runtime reports. Everything else of invariant 20 is the gateway's.
- **Invariant 14**: when a sealed session is over, however it ended, nothing of it is left. `take_down.rs` is the one list of what is removed; `stand_by.rs` covers a runner that is stopped from outside or paused, and a take-down that left something.
- **Invariant 15**, what the gateway cannot see for itself: which lines a program in the sandbox printed, and what the sandbox runtime's log held. The runner says "the program's" of every report and of nothing else (`program_output.rs`, `record.rs`), makes no event of a line of the log that it cannot show to be the runtime's own (`sandbox_runtime.rs`, `read_log` and `what_is_shown`; `sandbox_log.rs`), and says how much of each it read (`record.rs`, `Relay::close`).

Invariant 11 is not its own. That every rule holds whatever runs in the sandbox is the gateway's doing; the runner only puts a program where it can reach the gateway.

## How to test it

```
cargo test -p platform-session-runner
```

34 tests, none of which starts a sandbox. [REFERENCE.md](REFERENCE.md#its-own-tests) lists what they cover.

What the runner is for is tested from outside, with real sandboxes, in [`tests/invariants/`](../../tests/invariants/README.md): 27 tests in the six files `inv_10_no_secret_in_a_sandbox.rs`, `inv_11_no_adapter_in_a_sandbox.rs`, `inv_12_two_exits_of_a_sandbox.rs`, `inv_14_nothing_left_of_a_sealed_session.rs`, `inv_15_claims_from_a_sandbox.rs` and `inv_20_model_calls_from_a_sandbox.rs`. They start this program as an operator would and import none of its code.
