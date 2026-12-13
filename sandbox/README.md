# sandbox

What the sandbox of a sealed session is made from, and what it is allowed. The session runner ([`crates/session-runner`](../crates/session-runner/README.md)) builds four of these texts into itself and uses no others: the sandbox policy, the two exits and the reviewed policy. Both exits lead to the gateway. No sandbox is given a way to the model's provider, and no model key is stored with the sandbox runtime: the key is in the gateway's vault.

| File | What it is |
|---|---|
| `policy.yaml` | The sandbox policy of every sealed session: what a sandbox may touch in its own file system. It opens no address |
| `agent-door-profile.yaml` | The gateway exit, to the gateway's agent door. The runner fills in the door's port and stores one session's token under it |
| `model-door-profile.yaml` | The model exit, to the gateway's model door: one request, the model call, for `node` and whatever `node` starts. The runner fills in the door's port and stores the same session's token under it a second time |
| `effective-policy.yaml` | What the sandbox runtime must report for a sandbox made from the three above. **This is the reviewed policy** |
| `image/Dockerfile` | A session image: what a sandbox is made from. One recipe for every adapter's image |
| `session-image.sh` | Says a session image's name, builds it, and runs its adapter's tests in a container |

Words in braces in three of the files, such as `{port}`, are filled in by the runner for each session.

## The reviewed policy

A sandbox's rules for the network do not come from one file. The sandbox runtime puts them together from the sandbox policy and from each provider attached to the sandbox. So the runner does not trust what it asked for. It asks the sandbox runtime what it will enforce, and compares the answer with `effective-policy.yaml` line for line. If they differ, nothing is run in the sandbox.

What the reviewed policy allows:

- **Files.** Reading under `/usr`, `/lib`, `/etc`, `/app`, `/proc` and `/var/log`, and from `/dev/urandom`. Writing in the working folder and `/tmp`, and to `/dev/null`, which keeps nothing. The machine must be able to enforce this, or the sandbox does not start. Nothing here limits how much a sandbox writes, or how much of the machine it uses.
- **The model exit.** `POST /v1/messages` at the gateway's model door on this machine, for `node` and whatever `node` starts. An adapter runs under `node`, and its harness makes its model calls from `node` itself or from a program it starts, as the Claude Agent SDK does with the copy of Claude Code it brings. It leads to the gateway and not to the model's provider: the gateway holds each model call against the session's policy and sends on the ones that fit, under a key that only it holds ([invariant 20](../docs/invariants.md)). **The exit's rule is no guard on which program makes a model call, and is not meant as one** ([record 0044](../docs/decisions/0044-the-model-exit-names-node.md)). Every program that `node` starts can send a model call, with any content, as its session, and in an agent's session that is every program: the sandbox's edge checks the address, the method and the path, and does not read the body. Until 10 December 2026 the rule named the Claude harness's program alone, and that kept no program out either: a program started the harness's program and had it start a child, which was shown when the exit still led to the model's provider, with a key that is no key ([the experiment](../spikes/2026-12-03-model-exit-relay/README.md)). What bounds a session's model calls is the gateway's model door, whichever program sends them.
- **The gateway exit.** The path `/mcp` at the gateway's agent door on this machine, for `node`, speaking MCP revision 2025-11-25, with five methods: the four the gateway answers, `initialize`, `ping`, `tools/list` and `tools/call`, and the one notice a client sends after `initialize`, to which there is no answer. Which tools a session may call is not written here: that is the gateway's decision, made from the session's policy. The sandbox runtime passes on three kinds of request that these rules do not name: the GET by which an MCP client asks to be sent the server's messages, a POST that carries a reply and no method, and a request with something after a `?`. Each arrives at the gateway, which refuses it; the boundary test requires that. It also tidies a path first, so that `/%6dcp` and `//mcp` arrive as `/mcp`.
- **Nothing else.** Both exits are enforcing: a request outside the rules is refused, not just logged.

It was read and compared with the sandbox runtime's own report on 5 December 2026, with OpenShell 0.1.10 on WSL 2. On 10 December 2026 one line of it changed, the program that the model exit names ([record 0044](../docs/decisions/0044-the-model-exit-names-node.md)). The runner found the changed file equal to the runtime's report in every session made after the change that day, on the same release. No person has read it against the report since; reading it is the owner's.

## What a program in a sandbox is given

| Variable | Holds |
|---|---|
| `PLATFORM_GATEWAY_URL` | The address of the gateway's agent door, as the sandbox reaches it |
| `PLATFORM_MODEL_URL` | The address of the gateway's model door, as the sandbox reaches it |
| `PLATFORM_SESSION_TOKEN` | A placeholder. Sent as `Authorization: Bearer <placeholder>` to the agent door, it is swapped for the session's token at the sandbox's edge |
| `ANTHROPIC_API_KEY` | A second placeholder, in the variable where an adapter or its harness looks for a key. Sent as `x-api-key` to the model door, it is swapped for the session's token in the same way. It is no model key and stands for none |

It is given nothing else of the platform's, and is trusted with nothing.

## When any of this changes

A change to a file here, to the image, or to the release of the sandbox runtime changes what a sandbox can do. Each one needs the following, in this order:

1. `effective-policy.yaml` brought in line with what the sandbox runtime then reports, and read by a person. The runner names the first line that differs and takes the sandbox down. To read the whole report, make a sandbox by hand with `policy.yaml` and a provider of each exit's profile, ask `openshell sandbox get NAME --policy-only`, and delete it again;
2. the session runner built again: four of the texts here, the sandbox policy, the two exits and the reviewed policy, are built into it, and a runner built before the change goes on using the old ones. The tests refuse a runner that is older than these texts;
3. the boundary probed again on the new arrangement: `cargo test -p platform-invariant-tests --test inv_12_two_exits_of_a_sandbox`, which runs a program in a real sandbox that tries every way out its authors thought of, and `--test inv_20_model_calls_from_a_sandbox`, which runs the real harness through the model exit, against a fake model provider;
4. the boundary probe and the planted defects read again. Both name particular requests as "what the exit does not allow": `tests/invariants/in_a_sandbox/ways_out.mjs` and `tools/deliberate-defects.py` use the method `resources/list`, the path `/mcp-other`, the folder `/var/tmp` and the page `/v1/models` at the model exit, among others. A change that allows one of those needs another example there, in a commit of its own;
5. the words that describe the exits brought in line: this file, `SECURITY.md`, [`docs/invariants.md`](../docs/invariants.md), [`docs/threat-model.md`](../docs/threat-model.md) and the glossary's entries for the two exits;
6. for a new release of the sandbox runtime: the release named in `crates/session-runner/src/sandbox_runtime.rs` and a dated line in [`docs/facts.md`](../docs/facts.md);
7. for a new release of a harness: the beta features it names, held against the list in the model provider's file ([contracts/model-provider.md](../contracts/model-provider.md)). The model door refuses a call that names one the file does not list. `inv_20_model_calls_from_a_sandbox` fails when the example file's list no longer covers the Claude harness in its session image, and the conformance tests fail when it no longer covers either harness;
8. for a new release of the sandbox runtime or of the Agent SDK, or a change to the model exit: [the experiment on the model exit](../spikes/2026-12-03-model-exit-relay/README.md) read again. It was made when the exit named the Claude harness's program and led to the model's provider, and shows what another program could send through it then. No test repeats it, and as it is written it sends its requests to the provider, which is the owner's decision each time. Since the exit names `node`, the boundary test holds the exit's method and path from a program the exit lets through, its own, and two planted defects open them.

A change to the model exit is also a change to three decisions: [record 0023](../docs/decisions/0023-the-claude-adapter-and-its-hardened-baseline.md) says why the exit allows one address and no more, [record 0033](../docs/decisions/0033-the-model-door.md) says why that address is the gateway's, and [record 0044](../docs/decisions/0044-the-model-exit-names-node.md) says why its rule names `node`.

The runner refuses to start a session on any release but the one named there.

## The session images

**Each adapter has a session image of its own, and one recipe builds them all** ([record 0045](../docs/decisions/0045-a-second-adapter-on-the-vercel-ai-sdk.md)). An agent definition names an image, and with it a harness.

```
sandbox/session-image.sh build            # the Claude adapter's image
sandbox/session-image.sh build ai-sdk     # the AI SDK adapter's image
```

builds one with Podman and prints its name, which ends in a hash of the files it is built from: the recipe, and that adapter's sources, tests, package list, lock file, compiler settings and list of what a build leaves out. A change to one adapter gives the other's image no new name; a change to the recipe gives both a new one. The base image is named by its digest.

**The name does not say which adapter an image holds.** `sandbox/session-image.sh name ADAPTER` prints an adapter's, and a run's `started` report names the harness. A build leaves the image, and the base image it starts from, in Podman's store; an image built from older files stays there under its older name until it is removed (`podman rmi NAME`).

**Nothing is built from a lock file that is not the agreed one.** Before it builds or tests, the script reads the adapter's lock file with `tools/adapter-lock.mjs`, which needs `node` on this machine, and stops if the file is not, byte for byte, the one [docs/dependencies.md](../docs/dependencies.md) tells of.

An image holds Node 22, one adapter, compiled, at `/app/adapter`, and its harness: the packages its lock file names. The recipe has three steps. The first installs the adapter's packages from its lock file, with install scripts off, and compiles the adapter. The second runs the adapter's tests. The compiler and the tests run with no network: only the two steps that install have one. The third makes the image, with the packages that are needed to run and the compiled adapter from the second step: there is no image unless the tests passed, and the compiler is not in it. The image of the [Claude adapter](../adapters/claude/README.md) is about 1.5 GB, most of it the harness's program. The image of the [AI SDK adapter](../adapters/ai-sdk/README.md), whose harness is a library, is about 264 MB.

**Nothing else under `sandbox/` knows which adapter an image holds.** The policy, the two exits' profiles and the reviewed policy are the same for every session, and both exits name `node`.

```
sandbox/session-image.sh test             # or: test ai-sdk
```

compiles the adapter and runs its tests again, in a container, and leaves no image behind. `./check` does this for each adapter on every full run. Nothing of an adapter's packages is installed on the machine that builds.
