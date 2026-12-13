// The AI SDK adapter: what `node /app/adapter/main.js` runs in a sandbox
// whose session image holds this adapter. **Start reading here.**
//
// It connects one harness, the Vercel AI SDK, to the gateway, and gives the
// agent one task, with the agent's instructions if it was given them. It
// keeps the adapter contract (contracts/adapter.md) and decides nothing:
//
// 1. reads what it was given, and refuses to start if that holds a secret
//    (`what_it_was_given.ts`), and what it was asked (`what_it_was_asked.ts`);
// 2. connects the harness's MCP client to the agent door and its model
//    client to the model door, on the hardened baseline
//    (`hardened_baseline.ts`), and runs the harness's loop;
// 3. prints what the loop showed it, one JSON object on each line
//    (`reports.ts`).
//
// Everything it prints is claimed, not observed: it comes from inside a
// sandbox. What happened is what the gateway's own record says.
//
// It ends with 0 if the harness finished the task, with 1 if the harness
// stopped for any other reason, and with 2 if the adapter did not start it.
// These codes are claimed too: any program in a sandbox can end with them.

import { createAnthropic } from "@ai-sdk/anthropic";
import { createMCPClient } from "@ai-sdk/mcp";
import { generateText, isStepCount } from "ai";

import { runSettingsFrom, USAGE } from "./command_line.js";
import { gatewayClient, HARNESS, loopSettings, modelClient } from "./hardened_baseline.js";
import { claim, cut, reason, reportsOfStep } from "./reports.js";
import { whatItWasAsked } from "./what_it_was_asked.js";
import { whatItWasGiven } from "./what_it_was_given.js";

const NOT_STARTED = 2;

async function main(): Promise<number> {
  const run = runSettingsFrom(process.argv.slice(2));
  if ("refused" in run) {
    process.stderr.write(`ai sdk adapter: ${run.refused}\n${USAGE}\n`);
    return NOT_STARTED;
  }
  const given = whatItWasGiven(process.env);
  if ("refused" in given) {
    process.stderr.write(`ai sdk adapter: ${given.refused}\n`);
    return NOT_STARTED;
  }
  const asked = whatItWasAsked(await everythingOnStandardInput(), run.instructionsOnInput);
  if ("refused" in asked) {
    process.stderr.write(`ai sdk adapter: ${asked.refused}\n${USAGE}\n`);
    return NOT_STARTED;
  }

  // From here on the harness is started: whatever goes wrong is reported,
  // and the adapter ends with 1.
  let gateway: Awaited<ReturnType<typeof createMCPClient>> | undefined;
  try {
    gateway = await createMCPClient(gatewayClient(given));
    // The gateway's tools, each under its own name, and no other tool: the
    // harness has none of its own.
    const tools = await gateway.tools();
    claim("started", {
      harness: HARNESS,
      model: run.model,
      tools: Object.keys(tools),
      gateway: "connected",
      // `--max-budget-usd` was read and is not used: this harness keeps no count of the cost.
      counts_cost: false,
    });
    const { mostSteps, ...settings } = loopSettings(run, asked);
    const result = await generateText({
      ...settings,
      model: createAnthropic(modelClient(given))(run.model),
      tools,
      stopWhen: isStepCount(mostSteps),
      onStepEnd: (step) => {
        for (const [kind, fields] of reportsOfStep(step.content)) {
          claim(kind, fields);
        }
      },
    });
    // The loop ended by itself. It finished the task if the model's last
    // word was an answer, and not a tool call that the count of steps cut
    // off, a reply cut short, or an error.
    const finished = result.finishReason === "stop";
    claim("ended", { how: result.finishReason, is_error: !finished, turns: result.steps.length });
    return finished ? 0 : 1;
  } catch (error) {
    claim("stopped", { why: cut(reason(error)) });
    return 1;
  } finally {
    // Tidying up. Whatever goes wrong in it changes neither what was
    // reported nor how the adapter ends.
    try {
      await gateway?.close();
    } catch {
      // Nothing to add: the run's end was reported above.
    }
  }
}

async function everythingOnStandardInput(): Promise<string> {
  let text = "";
  process.stdin.setEncoding("utf8");
  for await (const piece of process.stdin) {
    text += piece;
  }
  return text;
}

// Whatever is thrown past `main` was thrown before the harness was started:
// while the task was read.
process.exitCode = await main().catch((error: unknown) => {
  process.stderr.write(`ai sdk adapter: the harness was not started: ${reason(error)}\n`);
  return NOT_STARTED;
});
