# Zunde

A platform that makes AI agents safe to run in production. An agent runs sealed in a sandbox, and everything it does to the outside world goes through one gateway that checks it, records it, and makes sure it happens at most once.

Not yet released: the formats and the commands may still change. Website: [zunde.ai](https://zunde.ai).

## How it works

![How Zunde fits together: the sandbox and its two exits, the gateway's agent, model and operator doors with the steps of a tool call and a model call, the outside systems and the model provider, the operator and the session runner, the store, and what reads the record after the fact](assets/architecture.svg)

1. An agent runs in a sandbox with two exits only, and both lead to the gateway: one for its tool calls, one for its model calls. A sandbox is made for one session and taken down with it.
2. The gateway is the only door to the outside world, the model included. It enforces every rule on its own side and trusts nothing inside the sandbox, including the platform's own adapter.
3. Before the gateway sends anything outside, it records the intent. Afterwards it records the receipt. No receipt means unresolved, never failed or done.
4. Every part reports what it did in one versioned event format. The gateway alone writes the events down, in a chained record, and what a program in a sandbox says is kept as a claim and never taken for what was observed.
5. The agent SDK and the model can be swapped. Only a thin adapter knows which SDK is in use.

A session may do nothing unless the operator's policy says so. A tool the policy does not list does not exist for the session, a limit can forbid a call or send it to the operator, and an approval is the operator's yes to one exact call, used once.

## What the machine needs

| Needed | How to see that it is there |
|---|---|
| Linux, with your home folder on an ext4, xfs or btrfs disk | `df -T ~` |
| The Rust toolchain, from rustup. The release is pinned in `rust-toolchain.toml` and fetched on the first build | `cargo --version` |
| The sandbox runtime, [OpenShell](https://github.com/ai-openshell/openshell) 0.1.10, with its service running | `openshell --version` and `openshell status` |
| Podman | `podman --version` |
| Node 22, for one script that reads an adapter's lock file before a session image is built from it | `node --version` |

The gateway keeps no store on a disk held in memory, and refuses files and folders that another account can write to. On a system whose umask is 0002, as Ubuntu sets it, run `chmod -R go-w .` in the clone once.

## Quick start

Build the programs, and the session image that sandboxes are made from:

```
cargo build --workspace
sandbox/session-image.sh build          # the Claude adapter's image; prints its name
export PATH="$PWD/target/debug:$PATH"
```

Write an agent project, and run its tasks on fake tools with a scripted model that costs nothing:

```
agent new ~/orders --image IMAGE         # IMAGE: the name the build printed
cd ~/orders
agent check                              # do the files fit together?
agent test                               # each task in a sealed session of its own
```

Each run is judged from what the fakes and the gateway saw, never from what the agent said, and ends as `passed`, `not_as_asked`, `not_judged` or `violated`. Then deploy, change and roll back:

```
agent deploy
agent versions
agent roll-back
```

[crates/cli/README.md](crates/cli/README.md) describes every command of `agent`, and [contracts/agent-project/](contracts/agent-project/agent.json) holds the project that `agent new` writes.

## Running the parts by hand

```
target/debug/gateway serve --store FILE --contracts FOLDER --policy FILE --vault FILE \
                           --listen 127.0.0.1:PORT --operator-door SOCKET \
                           [--model-door 127.0.0.1:PORT --model-provider FILE]
target/debug/gateway new-session --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N
target/debug/gateway approvals --operator-door SOCKET
target/debug/gateway approve --operator-door SOCKET --approval NAME
target/debug/gateway check-record --store FILE [--continues PLACE:HASH]
target/debug/gateway export-record --store FILE [--session NAME] [--after PLACE]
target/debug/gateway rebuild --export FILE

target/debug/session-runner run --operator-door SOCKET --tenant NAME --policy NAME --lifetime-seconds N \
                                --image IMAGE -- COMMAND [ARGUMENT ...]

target/debug/dashboard numbers FILES
target/debug/dashboard page FILES
target/debug/dashboard serve PORT FILES
```

The gateway is started first, and a session is made at its operator door. [crates/gateway/REFERENCE.md](crates/gateway/REFERENCE.md) describes each command and what each file must be, [crates/session-runner/REFERENCE.md](crates/session-runner/REFERENCE.md) the sealed session, and [crates/dashboard/README.md](crates/dashboard/README.md) the numbers. A model provider that has a name is reached over TLS 1.3 and in no other way; the model's key stays in the gateway's vault and never reaches a sandbox.

## Testing

```
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny --locked check                       # needs cargo-deny
node tools/adapter-lock.mjs adapters/claude     # the adapter's lock file, read offline
sandbox/session-image.sh test claude            # compiles the adapter and runs its tests, in a container
```

For the other adapter, give them `adapters/ai-sdk` and `ai-sdk`. Nothing of an adapter's packages is installed on the machine: they are fetched and used inside the build's containers.

## Where things are

| Path | What it is |
|---|---|
| [contracts/](contracts/README.md) | The formats that cross a boundary: the tool contract, the policy file, the operator door, the model provider file, events, the evaluation files, the numbers, the agent definition, a project's tasks and the journal of deployments |
| [crates/core/](crates/core/README.md) | The decisions, and nothing else. No input or output |
| [crates/store-sqlite/](crates/store-sqlite/README.md) | Durable storage for the ledger, the sessions and the record |
| [crates/gateway/](crates/gateway/README.md) | The process between a sandbox and the outside world |
| [crates/session-runner/](crates/session-runner/README.md) | The program that starts one sealed session, takes it down, and hands the gateway what happened in it |
| [crates/evaluation/](crates/evaluation/README.md) | Whether one agent version does better than another: the comparison in pairs, the release gate, and the program `evaluate` |
| [crates/stats/](crates/stats/README.md) | The numbers, counted from an export of the record and from the evaluation files |
| [crates/dashboard/](crates/dashboard/README.md) | The program that prints the numbers, writes them as a page, or serves the page on this machine alone |
| [crates/cli/](crates/cli/README.md) | The program `agent`: a developer's commands for one agent, from a blank folder to a test run, a deploy and a roll back |
| [sandbox/](sandbox/README.md) | What a sandbox is made from: its policy, its two exits, the session image |
| [adapters/claude/](adapters/claude/README.md) | The thin piece inside a sandbox between the Claude Agent SDK and the gateway. TypeScript |
| [adapters/ai-sdk/](adapters/ai-sdk/README.md) | The same for the Vercel AI SDK. TypeScript |
| `tools/adapter-lock.mjs` | Reads an adapter's lock file before anything is installed from it |

Rust for everything but the adapters, which are TypeScript and run inside a sandbox beside their harness. The workspace forbids `unsafe`, and `unwrap`, `expect`, `panic` and unchecked indexing. `core` does no input or output of its own, reads no clock and draws no random numbers. There is no async: the gateway uses plain threads.

## Security

To report a vulnerability, follow [SECURITY.md](SECURITY.md). Do not open a public issue for it.

## Licence

Apache-2.0. See [LICENSE](LICENSE).
