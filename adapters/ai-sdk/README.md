# The AI SDK adapter

## What it is

The thin piece inside a sandbox that connects one harness, the Vercel AI SDK, to the gateway. It is the platform's second adapter, and it keeps [the adapter contract](../../contracts/adapter.md) as the [Claude adapter](../claude/README.md) does: the same place in its session image, the same command, the same reports.

```
node /app/adapter/main.js --model NAME --max-turns N --max-budget-usd AMOUNT --max-reply-tokens N [--instructions-on-input]   < the task
```

The session runner starts it as the command of a sealed session whose image holds it. It reads the task from its standard input, has the harness work on it, and prints what the harness showed it, one JSON object on each line. With `--instructions-on-input`, standard input is one JSON object with the agent's instructions and the task, and the adapter gives the harness the instructions as its system prompt. It ends with 0 if the harness finished the task, with 1 if the harness stopped for any other reason, and with 2 if the adapter did not start it.

**The adapter decides nothing.** Everything in a sandbox is taken to be hostile, the harness and the adapter included ([threat model](../../docs/threat-model.md)). Every rule is enforced by the gateway and the sandbox, which cannot tell the adapter from any other program and do not try (invariant 11).

**This harness is a library, not a program.** It is three packages that run under the adapter's own `node`: a loop, a model client for the Messages API and an MCP client. It brings no tool, no prompt and no settings file, and keeps nothing between runs. So its hardened baseline is short ([decision 0045](../../docs/decisions/0045-a-second-adapter-on-the-vercel-ai-sdk.md)).

**Start reading at `src/main.ts`.**

| File | What it does |
|---|---|
| `src/main.ts` | Reads what it was given, connects the two clients, runs the loop, prints the reports |
| `src/what_it_was_given.ts` | What a sandbox gives the adapter: the addresses of the gateway's agent door and model door, and two placeholders. A secret in the place of a placeholder is refused |
| `src/command_line.ts` | The four settings the operator gives for a run, and whether standard input holds the instructions too |
| `src/what_it_was_asked.ts` | What the agent is asked: the task, and the instructions when the run was given them |
| `src/hardened_baseline.ts` | The harness's settings. The one place they are written |
| `src/reports.ts` | What the adapter prints: one report for each thing a step of the loop held |

What it must get right:

- **It holds no secret and repeats none.** It is given two placeholders, both in place of the session's token: one for the agent door, written once as the MCP client's bearer token, and one for the model door, where the model client puts a model key. The sandbox's edge swaps each on the way out. If a variable that should hold a placeholder holds anything else, it does not start, and it does not print what it found.
- **The two clients are given the gateway's addresses and no other.** The MCP client is given the agent door's, and takes a redirect as an error; the model client is given the model door's.
- **Nothing is sent a second time.** A tool call that got no answer may have had its effect, and the gateway's ledger settles that, not a second try. A model call that failed is not made again: it would be a second call against the session's cap that the operator did not ask for. Both are settings of the harness's, written against its own types so that a name it does not know does not compile. For the model call it was seen: when the fake provider failed one call, the provider saw one call and the adapter ended with 1 ([`tests/conformance/`](../../tests/conformance/README.md)). For a tool call no test shows it.
- **The loop ends.** After `--max-turns` steps, each one model call and the tool calls it asked for, and every model call asks for at most `--max-reply-tokens`.
- **Every line it prints begins with `claimed`.** It is a report from inside a sandbox. Nothing is decided from it.

What it does not do:

- **It is not a guard.** A program that ignored its settings, or replaced the adapter, would meet the same gateway and the same sandbox as before.
- **It keeps no count of cost.** It takes `--max-budget-usd`, holds it to its form, and says `"counts_cost": false` in its `started` report, as the contract lets an adapter do. What caps a session's model calls is its policy, at the gateway's model door (invariant 20).
- **It does not choose what the harness sends with a model call.** Release 7.0.188 was seen to name one beta feature of the provider's, on 10 December 2026: `structured-outputs-2025-11-13`, which is in [the example model provider file](../../contracts/model-provider/example-model-provider.json). The model door refused its calls until that file named it. The model client can name others, for tools and settings this adapter does not use ([docs/facts.md](../../docs/facts.md)).
- **It adds nothing to what the model is shown.** Seen at the fake model provider on 10 December 2026: the system prompt was the instructions, to the letter, and no text of the harness's; the tools were the gateway's, each under its own name, and no tool of the harness's.
- **It does not keep the harness's packages from printing.** A line of theirs on standard output would stand among the reports. In the releases the image holds, none of the harness's six packages writes there ([docs/facts.md](../../docs/facts.md)); a later release might.
- **Its MCP client asks the agent door for an event stream, three times in a run.** Seen on 10 December 2026: a `GET /mcp` when it starts, another after `initialize` and another after the notification that follows. The agent door answers each with 405, the client takes that as "none" and goes on, and the gateway's record counts three requests it could not read. No setting of the client's was found that leaves them out and keeps the revision of MCP the agent door speaks.
- **Its image holds code it never uses.** The MCP package can start a server as a program, and the loop's package holds a client for its publisher's hosted service. The adapter uses the HTTP transport and hands the loop a model client. No exit of a sandbox leads anywhere but the gateway, whatever code in the image tries.
- **Its instructions are not rules.** What the agent may do is its policy's to say, at the gateway.
- **It gives the agent one task and no conversation.** Nothing is kept between runs.

## What it may import

The three packages of its harness, `ai`, `@ai-sdk/anthropic` and `@ai-sdk/mcp`; Node's own modules; and its own files. Nothing of the platform's. `./check` reads the text of the sources for it: it fails on any other import, and on any way of loading a module that does not name it as an import does.

Its packages are in `package.json` and `package-lock.json`: the three at exact versions to run, and the TypeScript compiler and Node's types to build with. [`docs/dependencies.md`](../../docs/dependencies.md) lists them, what they bring and why one is held. They are installed only inside containers, when the session image is built, with install scripts off. Nothing here is installed on the machine that builds.

## Which invariants it owns

None. That is the point of invariant 11: every rule holds whatever runs in a sandbox, so no rule can rest on the adapter. It takes part in invariant 10 only in that it is given no secret and is built to refuse one.

## How to test it

```
sandbox/session-image.sh test ai-sdk
```

30 tests, compiled and run in a container with no network. They cover what the adapter refuses to start with, the reading of the command line and of standard input, the baseline, which is pinned whole, the reports, the licences of the installed packages, that none of them has an install script, and that the release it names when it starts is the one its package list pins. None of them starts the loop or reaches a model.

```
sandbox/session-image.sh build ai-sdk
```

builds its session image and prints the name, which is what an agent definition's `image` takes to run on this harness. The name does not say which adapter the image holds: `sandbox/session-image.sh name ai-sdk` prints this one's, and a run's `started` report names the harness.

[`tests/conformance/`](../../tests/conformance/README.md) holds this adapter to the contract, in sealed sessions against the real gateway, with a fake model. `./check` runs those. **It has run with a real model once:** the example agent's three tasks, once each, with `claude-opus-5-5` through the gateway's model door, on 11 December 2026, and all three passed ([SECURITY.md](../../SECURITY.md)). Every other run of it has been with a fake model. A run with a real model costs money, and is the owner's decision each time.
