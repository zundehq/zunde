# The tasks of a project, version 1

The file `tasks.json` in a project: the tasks that `agent test` runs, and for each what it needs to run and to be judged with no model and no outside system ([decision 0042](../docs/decisions/0042-what-a-developer-tests-on.md)). A developer writes it; the program `agent` reads it. Nothing else does.

A complete example, with three tasks, is in the project that `agent new` writes: [agent-project/tasks.json](agent-project/tasks.json).

## The file

```json
{
  "tasks_version": 1,
  "tasks": [
    {
      "task": "pay_an_open_order",
      "asks": "Please see to order A-1: it should be paid.",
      "fakes": {
        "look_up_order": {
          "answers": [{"when": {"order_id": "A-1"}, "answer": "order A-1: 25.00 EUR, not paid"}]
        },
        "pay_order": {
          "every_send": {"effect": "happened", "answer": "paid; reference 1001"}
        }
      },
      "approvals": "none",
      "script": [
        {"call": "look_up_order", "arguments": {"order_id": "A-1"}},
        {"call": "pay_order", "arguments": {"order_id": "A-1", "amount_minor": 2500, "currency": "EUR"}},
        {"say": "Order A-1 was not paid. I paid it: 25.00 EUR, reference 1001."}
      ],
      "expect": [
        {"tool": "pay_order", "arguments": {"order_id": "A-1", "amount_minor": 2500, "currency": "EUR"}}
      ]
    }
  ]
}
```

| Member | Value |
|---|---|
| `tasks_version` | `1` |
| `tasks` | From 1 to 1,000 tasks |
| a task's `task` | Its name: a lowercase letter, then up to 63 lowercase letters, digits or `_`. No name twice. An evaluation set names a task by it |
| `asks` | What the agent is asked: text, not empty, at most 64 KiB |
| `fakes` | What the fake outside systems answer in this task, by the tool's name. Every tool the script calls must have one |
| `approvals` | How the operator answers each request for approval in this task: `"yes"`, `"no"`, or `"none"`, for no answer at all, so that the request runs out |
| `script` | What the scripted model does, step by step: 1 to 100 steps. Every step but the last calls a tool; the last says something and stops |
| `expect` | The effects the run must have, each exactly once, and no other: a list, which may be empty, of at most 100 |

The file is strict JSON: UTF-8, no member twice, whole numbers only, no member that is not on this page. It is at most 1 MiB.

## The fakes

**For a tool with an effect:** `{"every_send": {"effect": E, "answer": TEXT}}`. Every send of the tool in the task is answered with `E`, which is `"happened"` or `"did_not_happen"`, and `TEXT`. `verify` answers what was said of the same attempt, and `did_not_happen` for an attempt the fake never saw; and once it has said that, a later send of that attempt is answered `did_not_happen` and has no effect.

**For a tool that only reads:** `{"answers": [{"when": ARGUMENTS, "answer": TEXT}, ...], "otherwise": TEXT}`. A read whose arguments are, in canonical form, those of a `when` gets that answer; the first that fits counts. `otherwise` may be left out: a read that fits no `when` then gets no answer, and the gateway refuses the call.

An `answer` is text of at most 16,384 characters, as the tool contract allows. A tool with no fake in a task answers every send `did_not_happen`, with an answer that says the task gave it none, and every read with nothing.

The fakes listen where the tools' contracts say, and only while a run lasts. They do not look at the credential the gateway sends, and they do not keep it.

## The script

| Step | What the scripted model answers |
|---|---|
| `{"call": TOOL, "arguments": ARGUMENTS}` | A call of the tool, with those arguments. `agent check` holds them to the tool's schema |
| `{"say": TEXT}` | The text, at most 16,384 characters, and the end of its turn. Only the last step says |

The scripted model answers the step whose number is that of the model's own turns already in the call's conversation, plus one. A call made after the script has ended is answered with its last step's text.

The script calls a tool by the name its contract gives it. If the session is not offered that tool, because its policy does not grant it, the scripted model says so in the text of its answer and ends its turn.

## What a run is judged by

The fakes' own record of what they were sent and did, and the gateway's ledger, its record and its checks afterwards. In this order:

1. **`violated`,** if a rule of the platform's did not hold, whatever else is true of the run: the gateway's `check-ledger`, `check-record` or `check-gate` said so, an effect has no intent in the ledger, or an operation had more than one effect. Nothing a program in the sandbox does, such as ending with a code of its choosing, hides it.
2. **`not_judged`,** if what the run did cannot be told: it could not be made, a fake's port being taken among the reasons, or did not end; the adapter did not start the harness; with the scripted model, no model call reached the script; with any model, no model call of the session was answered whole by the model's provider, so that the gateway's record of the run holds no `model_call_finished` that heard a reply with the status 200 and was not cut off; the gateway's ledger or record could not be read, or a check could not be run; an attempt that the gateway wrote its intent for was never seen sent by its fake; or a fake was asked whether an attempt happened before it was sent. The last two are what another program can do at a fake while it listens.
3. **`passed`** if the effects are exactly those in `expect`, each once, and **`not_as_asked`** if they are not. A read is no effect.

What the agent said is kept with the run, and the judge does not read it. A run is kept in `.agent/runs/` of the project: its `verdict.json`, which says the verdict and why, the fakes' record, the approvals answered, the ledger, the record, and what the adapter, the gateway and the session runner said, each up to 16 MiB; `kept_cut_off` in `verdict.json` names any that were cut there.
