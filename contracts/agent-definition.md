# The agent definition, version 1

The file that writes one agent version down: `agent.json`, with the agent's instructions in a text file beside it. A developer writes it; the program `agent` reads it ([decision 0040](../docs/decisions/0040-the-agent-definition.md)). The gateway and the session runner never read it.

A complete example is the project that `agent new` writes: [agent-project/](agent-project/agent.json), with [its instructions](agent-project/instructions.md).

## The file

```json
{
  "agent_definition_version": 1,
  "name": "orders",
  "instructions": "instructions.md",
  "model": "claude-opus-5-5",
  "image": "localhost/platform-session:a54e4795dbef",
  "max_turns": 12,
  "max_budget_usd": "0.50",
  "max_reply_tokens": 4096,
  "policy": "orders",
  "lifetime_seconds": 600,
  "tools": ["look_up_order", "pay_order"]
}
```

| Member | Value |
|---|---|
| `agent_definition_version` | `1` |
| `name` | The agent's name: a lowercase letter, then up to 39 lowercase letters, digits or `-` |
| `instructions` | The name of a file in the same folder as `agent.json`: a lowercase letter or a digit, then up to 63 lowercase letters, digits, `-`, `_` or `.`, and not a path. The file is the agent's instructions: UTF-8 text, not empty, at most 64 KiB, with no character below a space but the tab, the line feed and the carriage return |
| `model` | The model its sessions call, written as a policy writes a model's name: 1 to 100 letters, digits, `-`, `.` or `_`. The policy the definition names must list it under `model.models` |
| `image` | The session image, by the whole name that `sandbox/session-image.sh name` prints: `localhost/platform-session:` and twelve hexadecimal digits, which are drawn from what the image is built of. Each adapter has a session image of its own (`sandbox/session-image.sh name ADAPTER`), so this is also what chooses the agent's harness. The name does not say which: a run's `started` report names the harness |
| `max_turns` | From 1 to 1,000: how many turns the harness may take |
| `max_budget_usd` | Text such as `"0.50"`: up to four digits, then optionally a point and one or two digits, above zero. A harness that keeps a count of the cost stops when its count passes it; one that keeps none, as the Vercel AI SDK does, is given the amount and does nothing with it. It is no cap: the policy's caps are |
| `max_reply_tokens` | From 1 to 1,000,000: the most tokens the harness asks for in one reply. The policy's `most_tokens_a_reply` must be at least as large, or the model door refuses the calls |
| `policy` | The name of the policy its sessions are made under, as the operator's policy file names it |
| `lifetime_seconds` | From 10 to 86,400: how long each of its sessions lasts |
| `tools` | The names of the tools the agent is written for: at least one and at most 64, no name twice |

The file is strict JSON: UTF-8, no member twice, whole numbers only, and no member that is not in the table. It is at most 64 KiB.

**What `agent check` holds a definition to, beyond its format:** the instructions file is there and as above; the policy file holds the named policy; that policy lists the model, lets a reply hold `max_reply_tokens`, and has a rule for each named tool, since a tool a policy has no rule for is forbidden; and a contract declares each named tool.

## The agent version

An agent version is named by the agent's name, a dash, and the first twelve of the 64 hexadecimal digits of a SHA-256 hash: `orders-3f9a0c1d2e4b`. The hash is taken of the definition in canonical form, with the instructions' text in the place of their file's name. The canonical form is the gateway's: members in the byte order of their names, no spaces, strings escaped as JSON escapes them ([decision 0009](../docs/decisions/0009-the-canonical-form-and-the-operation-key.md)).

So the same two files give the same version on any machine, and a change of one byte in either gives another. The file's own spacing and the order of its members do not count. The name fits the evaluation files' rule for an agent version ([evaluation.md](evaluation.md)).

## How the instructions reach the harness

A session of an agent version is made by the session runner, and the adapter runs in it as:

```
node /app/adapter/main.js --model claude-opus-5-5 --max-turns 12 --max-budget-usd 0.50 --max-reply-tokens 4096 --instructions-on-input
```

With `--instructions-on-input`, the adapter's standard input is one JSON object with exactly two members, `instructions` and `task`, each text that is not empty. `agent` writes it in canonical form, each member once; the adapter's JSON reader takes the last of a member given twice. The adapter gives the instructions to the harness as its system prompt, and the task as the prompt. A harness may put texts of its own beside them: the Claude harness puts two short ones first ([adapters/claude/README.md](../adapters/claude/README.md)). Without the option, all of standard input is the task, and the harness gets no instructions, as before stage 8.

## What a definition cannot say

No member takes a credential, an address, a cap or a rule. Which tools a session may call, how often, at what cost and with which approvals is its policy's to say; where each tool's outside system is, and under which credential, its contract's and the vault's. A definition that names a tool its policy does not grant gets sessions in which that tool is not offered.
