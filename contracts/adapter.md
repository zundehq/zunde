# The adapter, version 1

An **adapter** is the thin piece inside a sandbox that connects one harness to the gateway. This page says what the platform asks of every adapter, whatever its harness. [`tests/conformance/`](../tests/conformance/README.md) holds an adapter to it, in its own session image, in sealed sessions against the real gateway.

**None of this is a rule of the platform's.** Everything in a sandbox is taken to be hostile, the adapter and its harness included ([threat model](../docs/threat-model.md)). Every rule is enforced by the gateway and by the sandbox, which cannot tell an adapter from any other program and do not try ([invariant 11](../docs/invariants.md)). What this page asks for is what makes an honest agent work the same on every harness, and makes its run readable in the same words.

## Where it is, and how it is started

A session image holds one adapter, at `/app/adapter/main.js`, with Node to run it. The session runner starts it as the command of a sealed session:

```
node /app/adapter/main.js --model NAME --max-turns N --max-budget-usd AMOUNT --max-reply-tokens N [--instructions-on-input]   < the task
```

| Option | What the adapter does with it |
|---|---|
| `--model NAME` | Names this model in every model call |
| `--max-turns N` | From 1 to 1,000. Has the harness stop after this many turns: a turn is one model call and the tool calls it asked for |
| `--max-budget-usd AMOUNT` | An amount above 0, such as `0.75`: up to four digits, then optionally a point and one or two digits. Has the harness stop when its own count of the cost passes it. A harness that keeps no such count takes the option and says in its `started` report that it counts no cost |
| `--max-reply-tokens N` | From 1 to 1,000,000. Asks for at most this many tokens in every model call |
| `--instructions-on-input` | Standard input is one JSON object with two members, `instructions` and `task`. The instructions go into the system prompt of every model call, to the letter, as a text of their own. Without it, all of standard input is the task |

Each of the first four is given once and has a value. Anything else on the command line is refused.

**It ends with** 0 if the harness finished the task, with 1 if the harness stopped for any other reason, and with 2 if the adapter did not start the harness. An adapter that ends with 2 has printed nothing on its standard output and has made no request. One that ends with 0 or with 1 has reported its end, last: with 0, `ended` with `is_error` false; with 1, `stopped`, or `ended`, whose `is_error` says whether the harness itself took the run for failed.

## What it is given

Four variables, and nothing else of the platform's ([sandbox/README.md](../sandbox/README.md)):

| Variable | Holds | What the adapter does with it |
|---|---|---|
| `PLATFORM_GATEWAY_URL` | The agent door's address | Has the harness's MCP client speak to it, and to no other MCP server |
| `PLATFORM_MODEL_URL` | The model door's address | Has the harness send its model calls there, and nowhere else |
| `PLATFORM_SESSION_TOKEN` | A placeholder | Sends it as `Authorization: Bearer` to the agent door |
| `ANTHROPIC_API_KEY` | A second placeholder | Sends it as `x-api-key` to the model door |

**It holds no secret and repeats none.** If either of the last two holds anything but a placeholder, which begins `openshell:resolve:`, the adapter ends with 2 and does not print what it found.

## What the harness may do

- **Its only tools are the gateway's.** The model is offered the tools the agent door lists for the session, each under its own name or under `mcp__gateway__` and its name. The harness offers no tool of its own that can act: none that runs a command, reads a file or fetches an address. If it names a placeholder tool of its own to the model, that tool takes no argument, and both the adapter's README and the conformance tests name it. A tool that is in neither fails the tests.
- **Its only model is behind the model door.** Every model call is a `POST /v1/messages` there, in the form [contracts/model-provider.md](model-provider.md) describes. Its adapter's README says which beta features the harness was seen to name, so that an operator can put them in the model provider file.
- **One task and no conversation.** Nothing is read from an earlier run and nothing is kept for a later one.
- **Whether a failed model call is made again is written down.** A harness may ask its model again when a call failed at the model's provider. Each such call arrives at the model door as its session's and counts against the session's caps. An adapter's README says whether its harness does, and the conformance tests hold it to what is said.
- **What a harness adds of its own is written down.** A harness may put texts of its own beside the instructions in the system prompt. Its adapter's README says what was seen there, and when.

## What it prints

On standard output, one JSON object on each line and nothing else. **Every line begins `{"claimed":`** and then the report's kind. It is what the harness showed the adapter, and nothing is decided from it ([contracts/events](events/README.md)).

| Kind | When | Members |
|---|---|---|
| `started` | Once, first | `harness`: its name and release. `model`. `tools`: the gateway's tools that the model is offered, each by the name the model is given; a placeholder tool of the harness's is not among them. `gateway`: what the harness says of its connection to the agent door. `counts_cost`: `false` from a harness that keeps no count of cost; one that keeps a count leaves it out |
| `tool_call` | Once for each tool call the model asked for | `call`, `tool`, `arguments` |
| `tool_result` | Once for each answer to a tool call | `call`, `is_error`, `content` |
| `said` | For each text of the model's that is not empty | `text` |
| `ended` | Once, last, when the harness ended by itself | `how`: the harness's own word for it. `is_error`. `turns` |
| `stopped` | Once, last, when it did not | `why` |

A run that started has one report of its end, `ended` or `stopped`, and nothing after it. An adapter may add members of its harness's own to a report. Three long texts are cut to 2,000 characters: what the model said, what a tool answered, and why the harness stopped. The number of `tool_call` reports is a number the platform shows beside the gateway's own count ([contracts/numbers.md](numbers.md)), so an adapter prints exactly one for each.

What an adapter writes on its standard error is for a person to read, and is no report.

## What an adapter's folder holds

`adapters/NAME/`, with a README of the four standard headings, the adapter's sources and tests, and `package.json` with its lock file. Its packages are agreed and listed in [docs/dependencies.md](../docs/dependencies.md), installed only when the session image is built, with install scripts off.
