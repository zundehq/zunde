// The Claude adapter: what `node /app/adapter/main.js` runs in a sandbox.
// **Start reading here.**
//
// It connects one harness, the Claude Agent SDK, to the gateway, and gives
// the agent one task, with the agent's instructions if it was given them.
// It does three things and decides nothing:
//
// 1. reads what it was given, and refuses to start if that holds a secret
//    (`what_it_was_given.ts`), and what it was asked (`what_it_was_asked.ts`);
// 2. starts the harness on the hardened baseline (`hardened_baseline.ts`),
//    and stops it if the harness did not start as that baseline says;
// 3. prints what the harness showed it, one JSON object on each line
//    (`reports.ts`).
//
// Everything it prints is claimed, not observed: it comes from inside a
// sandbox. What happened is what the gateway's own record says.
//
// It ends with 0 if the harness finished the task, with 1 if the harness
// stopped for any other reason, and with 2 if the adapter did not start it.
// These codes are claimed too: any program in a sandbox can end with them.

import { query } from "@anthropic-ai/claude-agent-sdk";

import { runSettingsFrom, USAGE } from "./command_line.js";
import { hardenedBaseline } from "./hardened_baseline.js";
import { claim, cut, notOnTheBaseline, reportsOf } from "./reports.js";
import { whatItWasAsked } from "./what_it_was_asked.js";
import { whatItWasGiven } from "./what_it_was_given.js";

const NOT_STARTED = 2;

async function main(): Promise<number> {
  const run = runSettingsFrom(process.argv.slice(2));
  if ("refused" in run) {
    process.stderr.write(`claude adapter: ${run.refused}\n${USAGE}\n`);
    return NOT_STARTED;
  }
  const given = whatItWasGiven(process.env);
  if ("refused" in given) {
    process.stderr.write(`claude adapter: ${given.refused}\n`);
    return NOT_STARTED;
  }
  const asked = whatItWasAsked(await everythingOnStandardInput(), run.instructionsOnInput);
  if ("refused" in asked) {
    process.stderr.write(`claude adapter: ${asked.refused}\n${USAGE}\n`);
    return NOT_STARTED;
  }

  const harness = query({
    prompt: asked.task,
    options: {
      ...hardenedBaseline(given, run, process.env, asked.instructions),
      stderr: (text) => process.stderr.write(`claude adapter: the harness said: ${text}`),
    },
  });
  let finished = false;
  // Whether the harness has said how it ended. One report tells of a run's
  // end (contracts/adapter.md): after `ended`, nothing more is reported.
  let ended = false;
  try {
    for await (const message of harness) {
      const wrong = notOnTheBaseline(message);
      if (wrong !== undefined) {
        // The harness is not what this adapter was written for. It is
        // stopped as soon as it has said so, which is the first thing it
        // says: `close` ends the harness's own program.
        claim("stopped", { why: cut(wrong) });
        harness.close();
        return 1;
      }
      for (const [kind, fields] of reportsOf(message)) {
        claim(kind, fields);
      }
      if (message.type === "result") {
        ended = true;
        finished = message.subtype === "success" && !message.is_error;
      }
    }
  } catch (error) {
    const why = error instanceof Error ? error.message : String(error);
    if (ended) {
      // The harness had said how it ended, and its program then ended
      // badly, as it does after a model call that was refused. That goes
      // to a person, not into a second report of the end.
      process.stderr.write(`claude adapter: after the harness ended: ${cut(why)}\n`);
    } else {
      claim("stopped", { why: cut(why) });
    }
    return 1;
  }
  return finished ? 0 : 1;
}

async function everythingOnStandardInput(): Promise<string> {
  let text = "";
  process.stdin.setEncoding("utf8");
  for await (const piece of process.stdin) {
    text += piece;
  }
  return text;
}

// Whatever is thrown past `main` was thrown before the harness said
// anything: while the task was read, or while the harness was started.
process.exitCode = await main().catch((error: unknown) => {
  process.stderr.write(`claude adapter: the harness was not started: ${error instanceof Error ? error.message : String(error)}\n`);
  return NOT_STARTED;
});
