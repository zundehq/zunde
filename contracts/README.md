# Contracts

The formats that parts of the platform, and code written by other people, must agree on. Each is written down here once, with examples that every implementation must accept.

| Format | Where | Who must agree |
|---|---|---|
| The tool contract, version 1 | [tool-contract.md](tool-contract.md), with four examples: [a payment](tool-contract/example-pay-order.json), [a refund](tool-contract/example-refund-order.json), [a tool that only reads](tool-contract/example-look-up-order.json) and [one whose answers are untrusted content](tool-contract/example-read-order-note.json) | A developer who declares a tool; the gateway that loads it; the outside system the connector talks to |
| The policy file, version 1 | [policy.md](policy.md), with [an example](policy/example-policy.json) written for those four tools | The operator who writes the policies; the gateway that applies them |
| The gateway's own tools | [own-tools.md](own-tools.md): `remember`, `recall` and `session_status`, which no contract file declares | The operator who writes rules for them; the gateway that answers them; an agent that calls them |
| The operator door, version 1 | [operator-door.md](operator-door.md) | The gateway; its own commands; any program the operator writes to drive it |
| The model provider file, version 1 | [model-provider.md](model-provider.md) | The operator who says where model calls go; the gateway's model door; a harness whose model calls pass through it |
| Events, version 1 | [events/](events/README.md) | The gateway that writes and stores them; the session runner that hands in the other sources' events; everything that reads an export |
| The evaluation files, version 1 | [evaluation.md](evaluation.md), with [an evaluation set](evaluation/example-set.json), [a file of runs](evaluation/example-runs.jsonl) and [a journal](evaluation/example-journal.jsonl) | Whoever chooses the tasks and the release gate's settings; whoever makes and judges the runs; the program `evaluate` |
| The numbers, version 1 | [numbers.md](numbers.md), with an example | The program `dashboard`, which prints them; any program that reads what it prints |
| The agent definition, version 1 | [agent-definition.md](agent-definition.md), with [an example](agent-project/agent.json) | A developer who writes an agent down; the program `agent`, which reads it; the adapter, which is given the instructions it names |
| The tasks of a project, version 1 | [agent-tasks.md](agent-tasks.md), with [an example](agent-project/tasks.json) | A developer who tests an agent; the program `agent`, which runs and judges the tasks |
| The adapter, version 1 | [adapter.md](adapter.md) | Whoever writes an adapter for a harness; the session runner and the program `agent`, which start it; the program `dashboard`, which counts one kind of its reports; the conformance tests, which hold each adapter to it |
| The journal of deployments, version 1 | [deployments.md](deployments.md), with [an example](deployments/example-deployments.jsonl) | The program `agent`, which writes it and reads the current version from it; a person who looks at what was deployed, when and why |

[agent-project/](agent-project/agent.json) is the project that `agent new` writes, whole: a definition, its instructions, its tasks, two tool contracts and a policy.

## How a format is kept honest

- Each format has a version number, and a file says which version it is written in.
- Each has examples in this folder, and the Rust code is tested against them: the unit tests read every example, and the black-box tests hand every example event in at the operator door. Nothing is generated from a schema: the types are written by hand and must pass the examples. The TypeScript adapter reads none of these formats but one small object: with `--instructions-on-input`, the instructions and the task on its standard input ([agent-definition.md](agent-definition.md#how-the-instructions-reach-the-harness)). What it prints goes into the record as a report, whose text nothing opens.
- Schemas here use only the part of JSON Schema that the platform enforces in full. It is listed in [tool-contract.md](tool-contract.md#the-schema-of-the-arguments).
