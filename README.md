# Zunde

**A platform that makes AI agents safe to run in production.** An agent runs sealed in a sandbox, and everything it
does to the outside world goes through one gateway that checks it, records it, and makes sure it happens at most once.

[![Licence: Apache 2.0](https://img.shields.io/badge/licence-Apache%202.0-2f81f7)](LICENSE)
[![Rust 1.100.1](https://img.shields.io/badge/Rust-1.100.1-b7410e)](rust-toolchain.toml)
[![No unsafe](https://img.shields.io/badge/unsafe-forbidden-2b8a3e)](Cargo.toml)
[![Sandbox: OpenShell 0.1.10](https://img.shields.io/badge/sandbox-OpenShell%200.1.10-1971c2)](sandbox/README.md)
[![Model door: TLS 1.3, post-quantum](https://img.shields.io/badge/model%20door-TLS%201.3%20·%20post--quantum-7048e8)](contracts/model-provider.md)
[![Adapters: Claude Agent SDK, Vercel AI SDK](https://img.shields.io/badge/adapters-Claude%20Agent%20SDK%20·%20Vercel%20AI%20SDK-e8590c)](adapters/claude/README.md)

![How Zunde fits together: the sandbox and its two exits, the gateway's agent, model and operator doors with the steps of a tool call and a model call, the outside systems and the model provider, the operator and the session runner, the store, and what reads the record after the fact](assets/architecture.svg)

## 🛡️ What it guarantees

| | | |
|---|---|---|
| 🔒 | **Sealed** | The agent runs in a sandbox made for one session and taken down with it. Its two exits both lead to the gateway: one for tool calls, one for model calls |
| 🚪 | **One door out** | The gateway is the only way to the outside world, the model included. It enforces every rule on its own side and trusts nothing from the sandbox, the platform's own adapter included |
| 🧾 | **At most once** | The intent is written down before anything is sent, and the receipt after. No receipt means unresolved: never failed, never done |
| 📜 | **One record** | Every part reports in one versioned event format, and the gateway alone writes the events down, chained. What a program in a sandbox says is kept as a claim, never taken for what was observed |
| 🔄 | **Any SDK, any model** | Only a thin adapter knows which agent SDK is in use |

> [!IMPORTANT]
> **A session may do nothing unless the operator's policy says so.** A tool the policy does not list does not exist
> for the session, a limit can forbid a call or send it to the operator, and an approval is the operator's yes to one
> exact call, used once.

## 🚀 Quick start

> [!TIP]
> **Fake tools and a scripted model: nothing is spent, and nothing leaves this machine.** Each task runs in a sealed
> session of its own, and is judged from what the fakes and the gateway saw, never from what the agent said.

**① Check the machine.**

| | Needed | Check |
|---|---|---|
| 🐧 | Linux, with your home folder on ext4, xfs or btrfs | `df -T ~` |
| 🦀 | Rust, from rustup: the release in `rust-toolchain.toml` comes with the first build | `cargo --version` |
| 📦 | [OpenShell](https://github.com/ai-openshell/openshell) 0.1.10 with its service running, and Podman | `openshell status` · `podman --version` |
| 🟢 | Node 22, for the script that reads an adapter's lock file | `node --version` |

The gateway refuses files and folders another account can write to, and a store on a disk held in memory. On a system
whose umask is 0002, as Ubuntu sets it, run `chmod -R go-w .` in the clone once.

**② Build** the programs, and the session image that sandboxes are made from:

```bash
cargo build --workspace
sandbox/session-image.sh build          # the Claude adapter's image; prints its name
export PATH="$PWD/target/debug:$PATH"
```

**③ Write an agent project, and run its tasks:**

```bash
agent new ~/orders --image IMAGE         # IMAGE: the name the build printed
cd ~/orders
agent check                              # do the files fit together?
agent test                               # each task in a sealed session of its own
```

| | Verdict | When |
|---|---|---|
| ✅ | `passed` | The effects at the outside systems are exactly those the task expects, each once |
| ↩️ | `not_as_asked` | They are not |
| ❔ | `not_judged` | What the run did cannot be told: no model call was answered whole, or the run could not be made |
| ⛔ | `violated` | A rule of the platform did not hold, whatever else is true of the run |

**④ Deploy, change, and roll back:** `agent deploy`, `agent versions`, `agent roll-back`.
[crates/cli/README.md](crates/cli/README.md) describes every command of `agent`, and
[contracts/agent-project/](contracts/agent-project/agent.json) holds the project that `agent new` writes.

## 🧩 The parts

| | Path | What it is |
|---|---|---|
| 📐 | [contracts/](contracts/README.md) | The formats that cross a boundary: tools, policy, operator door, model provider, events, evaluation, numbers, agents, tasks, deployments |
| 🧠 | [crates/core/](crates/core/README.md) | The decisions, and nothing else: no input or output, no clock, no random numbers |
| 🚪 | [crates/gateway/](crates/gateway/README.md) | The process between a sandbox and the outside world |
| 🗄️ | [crates/store-sqlite/](crates/store-sqlite/README.md) | The ledger, the sessions and the record, on disk |
| 📦 | [crates/session-runner/](crates/session-runner/README.md) | Starts one sealed session, takes it down, and hands the gateway what happened in it |
| ⚖️ | [crates/evaluation/](crates/evaluation/README.md) | Whether one agent version does better than another, and the release gate: `evaluate` |
| 📊 | [crates/stats/](crates/stats/README.md), [crates/dashboard/](crates/dashboard/README.md) | The numbers, counted from the record: printed, as a page, or served on this machine alone |
| 🛠️ | [crates/cli/](crates/cli/README.md) | `agent`: from a blank folder to a test run, a deploy and a roll back |
| 🔒 | [sandbox/](sandbox/README.md) | What a sandbox is made from: its policy, its two exits, the session image |
| 🔌 | [adapters/claude/](adapters/claude/README.md), [adapters/ai-sdk/](adapters/ai-sdk/README.md) | Inside the sandbox, between the gateway and the Claude Agent SDK, or the Vercel AI SDK. TypeScript |

Rust for everything but the adapters. The workspace forbids `unsafe`, `unwrap`, `expect`, `panic` and unchecked
indexing, and there is no async: the gateway uses plain threads.

## ⌨️ Running the parts by hand

```bash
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

target/debug/dashboard numbers FILES      # or: page FILES, serve PORT FILES
```

The gateway starts first, and a session is made at its operator door.
[crates/gateway/REFERENCE.md](crates/gateway/REFERENCE.md) describes each command and file,
[crates/session-runner/REFERENCE.md](crates/session-runner/REFERENCE.md) the sealed session. A named model provider
is reached over TLS 1.3 alone, and the model's key stays in the gateway's vault: it never reaches a sandbox.

## 🧪 Testing

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny --locked check                       # needs cargo-deny
node tools/adapter-lock.mjs adapters/claude     # the adapter's lock file, read offline
sandbox/session-image.sh test claude            # compiles the adapter and runs its tests, in a container
```

For the other adapter, `adapters/ai-sdk` and `ai-sdk`. Nothing of an adapter's packages is installed on the machine:
they are fetched and used inside the build's containers.

---

Apache License 2.0 ([LICENSE](LICENSE)) · [Reporting a vulnerability](SECURITY.md): privately, never in a public issue
