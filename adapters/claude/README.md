# The Claude adapter

## What it is

The thin piece inside a sandbox that connects one harness, the Claude Agent SDK, to the gateway. It is one of the platform's two adapters; [the other](../ai-sdk/README.md) connects the Vercel AI SDK. The adapters are the only parts of the platform written in TypeScript, and the only parts that run where the agent runs.

```
node /app/adapter/main.js --model NAME --max-turns N --max-budget-usd AMOUNT --max-reply-tokens N [--instructions-on-input]   < the task
```

The session runner starts it as the command of a sealed session. It reads the task from its standard input, has the harness work on it, and prints what the harness showed it, one JSON object on each line. With `--instructions-on-input`, standard input is one JSON object with the agent's instructions and the task, as the program `agent` writes it, and the adapter gives the harness the instructions as its system prompt ([contracts/agent-definition.md](../../contracts/agent-definition.md#how-the-instructions-reach-the-harness)). It ends with 0 if the harness finished the task, with 1 if the harness stopped for any other reason, and with 2 if the adapter did not start it.

**The adapter decides nothing.** Everything in a sandbox is taken to be hostile, the harness and the adapter included ([threat model](../../docs/threat-model.md)). Every rule is enforced by the gateway, which cannot tell the adapter from any other program and does not try: invariant 11 is tested with programs that have no adapter at all. What the adapter adds is that an honest agent has exactly one way to act, the gateway's tools, and that its run is easy to read.

**Start reading at `src/main.ts`.**

| File | What it does |
|---|---|
| `src/main.ts` | Reads what it was given, starts the harness, prints the reports |
| `src/what_it_was_given.ts` | What a sandbox gives the adapter: the addresses of the gateway's agent door and model door, and two placeholders. A secret in the place of a placeholder is refused |
| `src/command_line.ts` | The four settings the operator gives for a run: the model, the most turns, the most it may cost by the harness's own count, and the most tokens it asks for in one reply; and whether standard input holds the instructions too |
| `src/what_it_was_asked.ts` | What the agent is asked: the task, and the instructions when the run was given them |
| `src/hardened_baseline.ts` | The harness's settings. The one place they are written ([decision 0023](../../docs/decisions/0023-the-claude-adapter-and-its-hardened-baseline.md)) |
| `src/reports.ts` | What the adapter prints, and the look at how the harness started |

What it must get right:

- **It holds no secret and repeats none.** It is given two placeholders, both in place of the session's token: one for the agent door, and one where the harness looks for a model key, which the sandbox's edge swaps on the way to the model door. No sandbox holds a model key. If a variable that should hold a placeholder holds anything else, it does not start, and it does not print what it found.
- **The harness starts on the hardened baseline or not at all.** None of the harness's own tools that can act, no settings file, no other MCP server, no helper, no memory. When the harness says how it started, which is the first thing it says, the adapter looks at three things and stops the harness if any is beyond the baseline: the tools it offers, its MCP servers, and its permission mode.
- **The harness's model calls go to the gateway's model door, and ask for no longer a reply than the operator said.** The adapter sets the harness's address for its model to the model door's, and `--max-reply-tokens` as the most tokens it asks for in one reply. Left to itself the harness asks for 128,000, and the model door refuses a call that asks for more than the session's policy lets a reply hold ([contracts/policy.md](../../contracts/policy.md)). The model named with `--model` must be one the policy names.
- **Every line it prints begins with `claimed`.** It is a report from inside a sandbox. Nothing is decided from it.

What it does not do:

- **It is not a guard.** A harness that ignored its settings, or a program that replaced the adapter, would meet the same gateway and the same sandbox as before.
- **`--max-budget-usd` and `--max-reply-tokens` are not caps.** The harness stops when its own count of the cost passes the amount, and asks for replies of the length it was told. What caps a session's model calls is its policy, at the gateway's model door (invariant 20), whatever the harness or any other program in the sandbox asks for.
- **It does not choose what the harness sends with a model call.** The harness names beta features of the provider's, and the model door sends on only those in the operator's model provider file ([contracts/model-provider.md](../../contracts/model-provider.md)). A release of the harness that names another is refused there until the operator has added it. Release 0.3.335 was seen to name eight, on 10 December 2026, all of them in [the example model provider file](../../contracts/model-provider/example-model-provider.json), whose ninth is the one the other adapter's harness names.
- **It does not choose all that the model is shown.** Seen at the model's provider on 10 December 2026 ([docs/facts.md](../../docs/facts.md)): the harness puts two short texts of its own before the instructions, a line that names its release and the sentence "You are a Claude agent, built on Anthropic's Claude Agent SDK." Beside the gateway's tools it names one placeholder tool of its own to the model, `DeferredToolPlaceholder`, which takes no argument and which it tells the model never to call.
- **It does not keep the harness from asking its model again.** Seen on 10 December 2026, with a fake model provider that failed one call with 500: the harness made the call a second time and was answered. Each call counts against the session's caps at the model door. A call that the model door refused was not made again: the harness reported the door's words, ended with `is_error`, and the adapter ended with 1.
- **Its instructions are not rules.** The instructions of an agent definition steer an honest harness, as its system prompt. What the agent may do is its policy's to say, at the gateway, whatever the instructions say.
- **It gives the agent one task and no conversation.** Nothing is kept between runs.

## What it may import

The Claude Agent SDK, Node's own modules, and its own files. Nothing of the platform's: it speaks to the gateway through the harness's MCP client, as any MCP client would. `./check` reads the text of the sources for it: it fails on any other import, and on any way of loading a module that does not name it as an import does.

Its packages are in `package.json` and `package-lock.json`: the SDK at one exact version to run, and the TypeScript compiler and Node's types to build with. [`docs/dependencies.md`](../../docs/dependencies.md) lists them and why. They are installed only inside containers: when the session image is built, with install scripts off. Nothing here is installed on the machine that builds.

## Which invariants it owns

None. That is the point of invariant 11: every rule holds whatever runs in a sandbox, so no rule can rest on the adapter. It takes part in invariant 10 only in that it is given no secret and is built to refuse one.

## How to test it

```
sandbox/session-image.sh test
```

27 tests, compiled and run in a container with no network. They cover what the adapter refuses to start with, the reading of the command line and of standard input, the baseline, which is pinned whole, the look at how the harness started, the reports, the licences of the installed packages, and that none of them has an install script. None of them starts the harness or reaches a model.

What every adapter must do is in [contracts/adapter.md](../../contracts/adapter.md), and [`tests/conformance/`](../../tests/conformance/README.md) holds this adapter to it, in sealed sessions against the real gateway, with a fake model. `./check` runs those.

With a real model, in a sealed session against the real gateway: [`tests/model-runs/`](../../tests/model-runs/README.md). Those runs cost money and `./check` does not make them.
