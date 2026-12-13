# cli

## What it is

The program `agent`: a developer's commands for one agent, from a blank folder to a run with fake outside systems, a deploy and a roll back. It works on the project in the folder it is started in: an agent definition and its instructions, the tasks, and the tool contracts and the policy to test them with ([decision 0041](../../docs/decisions/0041-the-command-agent.md); the formats are in [contracts/agent-definition.md](../../contracts/agent-definition.md) and [contracts/agent-tasks.md](../../contracts/agent-tasks.md)).

```
agent new FOLDER --image IMAGE   write a project that works as it is, into a new or an empty folder
agent check                      say whether the project is as its formats say, and fits together
agent test [--set FILE [--journal FILE --use N]] [--model-provider FILE --vault FILE]
                                 run each task once, or an evaluation set's tasks as its repeats say, and judge
                                 each run; with a model provider file, the real model, which costs money
agent deploy [--set FILE --journal FILE | --without-the-gate REASON]
                                 make the project's version the current one
agent roll-back                  make the version before the last deploy the current one again
agent versions                   list the deploys and roll backs, and the current version
agent run --operator-door SOCKET --tenant NAME [--sandbox-log FILE]
                                 one session of the current version, with the task on standard input
```

`agent test --set FILE` writes the lines of runs that `evaluate` reads, into `.agent/runs/TIME-SET.jsonl`: of the set's development tasks with the project's version, or, with `--journal FILE --use N`, of the guard set's tasks with the deployed version and the project's, for `evaluate decide`, into `.agent/runs/TIME-SET-use-N.jsonl`. It makes the runs of a use only if the release gate's journal says the use was begun, is not decided yet, and compares the deployed version with the project's, and only once. The steps of a whole use are in [contracts/evaluation.md](../../contracts/evaluation.md), "A use, from beginning to end": `evaluate begin-use` with the deployed version as the current one and the project's as the candidate, then `agent test --set --journal --use`, then `evaluate decide`, then `agent deploy --set --journal`. Only the fault `none` is made. A deploy after the first needs the release gate's `promote` of the project's version over the deployed one, or a reason that the journal of deployments keeps ([contracts/deployments.md](../../contracts/deployments.md)); a roll back needs neither. Neither looks at how the project's tests went, and a roll back changes which version is current, not the project's files.

Each command ends with 0 when it did what it was asked, and with 1 when it was refused or found the project wrong, having said why on its error output. `agent test` without `--set` ends with 1 unless every task passed; with `--set`, it ends with 0 once every run is made and its line written, whatever the verdicts, which are for `evaluate decide` to weigh. `agent run` ends with the session runner's code.

**It grants nothing and guards nothing.** Every rule is the gateway's, which holds each session to its policy whatever `agent` or the agent does. `agent` starts the gateway and the session runner as programs, beside itself, and links none of their code.

| File | What it does |
|---|---|
| `src/main.rs` | The command line. **Start here** |
| `src/definition.rs`, `src/tasks.rs` | Read `agent.json` and `tasks.json`, strictly, and draw the agent version from the definition and its instructions |
| `src/project.rs` | Reads the whole project, the contracts and the policy with `core`'s own readers, and says each way its files do not fit together |
| `src/new_project.rs` | Writes the example project, which is built into the program |
| `src/test_run.rs` | One run of one task: a folder of its own, the gateway, a sealed session, what is kept |
| `src/fakes.rs` | The declared fakes, on the ports the contracts name, and their own record: the ground truth of a run |
| `src/scripted_model.rs` | Answers each model call with the next step of the task's script |
| `src/judge.rs` | The verdict, from the fakes' record and the gateway's ledger and checks, never from what the agent said |
| `src/evaluation_runs.rs` | The runs of an evaluation set's tasks, as lines of runs for `evaluate` |
| `src/deploy.rs` | Deploy, roll back and the list of versions; whether the release gate promoted a version |
| `src/deployments.rs` | The journal of deployments, chained by hashes, and the copy of each version deployed |
| `src/run.rs` | One session of the current version, through the operator's gateway |
| `src/loopback_server.rs` | The small HTTP server the fakes and the scripted model answer through, on the loopback address alone |
| `src/plain_files.rs` | Reads plain files of a bounded size, and keeps what it writes to its own account |
| `src/utc_time.rs` | The time now, in UTC, for names and for the journal |

What it must get right:

- **A run is judged by what the host saw.** The fakes' own record says what happened at the outside systems, and the gateway's ledger and its `check-ledger`, `check-record` and `check-gate` say whether the platform kept its rules. A rule that did not hold makes the run `violated` before anything else is looked at. What the adapter printed is kept, marked claimed, and not read. A run in which no model call was answered whole, as the gateway's record tells, is not judged: whatever its effects, the agent did not work; and so is one in which a send of the gateway's was never seen by its fake, or a fake was asked about an attempt before it was sent, since another program reached it ([contracts/agent-tasks.md](../../contracts/agent-tasks.md)). A run that cannot be made, as when a fake's port is taken, is kept as not judged, and the next task is run.
- **A test run costs nothing and reaches nothing beyond this machine** unless the developer names a model provider file and a vault. The scripted model and the fakes listen on the loopback address alone, and a run's credentials are fake ones made for it: a `fake_cred_` credential for each one a contract names, and the scripted model's key under the name `model_key`, which no contract may therefore name. Its sessions are of the tenant `agent-test`, at a gateway of its own. With the developer's model provider file and vault, `agent` hands both to the gateway and opens neither.
- **A deploy is allowed as the owner decided, and says why.** The release gate's journal is read with the `evaluation` package's own reader, under the same lock `evaluate` takes, from the file whose owner and permissions were judged once it was open, and refused as `evaluate` refuses it; its last use that compared the two versions must have promoted the project's. A project holds one agent: a deploy of another agent's version is refused. The journal of deployments is read whole before anything is deployed, rolled back or run, and a journal that was changed stops all three. A version is run and rolled back to only from the copy kept when it was deployed, and only while the copy has its whole hash.
- **What it reads and writes is its own account's.** A project's files are read only if none is a link and only this account can change them, in a folder that no other account can change, nor any folder above it. A run's folder, in `~/.cache/agent/runs/`, and the project's `.agent/` with everything in it are made so that only their owner can open them, and one that is there already is refused if another account can write to it or if it is a link. `agent new` writes into a new folder, or an empty one of this account's alone, and makes each file new; a folder it makes is given its mode by `agent new`, not by the umask. A run's folder, with its store, its vault and its door, is removed when the run ends. No credential is kept with a run.

## What it may import

`core`, to read contracts and policies with the very code the gateway reads them with; `evaluation`, to read an evaluation set and the release gate's journal with `evaluate`'s own code; `sha2`, for the agent version and the journal of deployments; and `httparse`, the HTTP reader the gateway already uses, for the fakes and the scripted model. Nothing of the gateway's or the session runner's: they are programs it starts.

## Which invariants it owns

Two: 25, a version is current only as the journal of deployments says and is run only as it was deployed; and 26, a test run is judged by what the host saw ([docs/invariants.md](../../docs/invariants.md)). Every rule a session is held to is still the gateway's. What a definition can and cannot say is in [contracts/agent-definition.md](../../contracts/agent-definition.md#what-a-definition-cannot-say).

## How to test it

```
cargo test -p platform-cli
```

The tests are beside the code in each file, 54 of them, in about six seconds, most of it one test of a connection that sends slowly: the formats read and refused, the project's files cross-checked, the fakes and the scripted model answering over a real socket, the judge, the journal of deployments with lines changed, dropped and moved, and deploys allowed and refused, with a release gate's journal made by the `evaluation` package. None starts a gateway or a sandbox.

`agent test` on the project `agent new` writes does: three sealed sessions, a few seconds each, with the program built as `target/debug/agent` beside the gateway and the session runner. `./check` does not run it.
