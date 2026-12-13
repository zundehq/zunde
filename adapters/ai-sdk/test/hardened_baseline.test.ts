import assert from "node:assert/strict";
import { test } from "node:test";

import { gatewayClient, loopSettings, modelClient } from "../src/hardened_baseline.js";

const given = {
  gatewayUrl: "http://host.openshell.internal:18080/mcp",
  modelUrl: "http://host.openshell.internal:18081",
  sessionPlaceholder: "openshell:resolve:env:PLATFORM_SESSION_TOKEN",
  modelPlaceholder: "openshell:resolve:env:ANTHROPIC_API_KEY",
};
const run = { model: "claude-opus-5-5", maxTurns: 6, maxBudgetUsd: 0.75, maxReplyTokens: 16000 };

// The whole baseline, pinned. A change to any setting has to be made here
// too, where a reader of the change will see it.
test("the MCP client is given the agent door and exactly this", () => {
  assert.deepEqual(gatewayClient(given), {
    transport: {
      type: "http",
      url: "http://host.openshell.internal:18080/mcp",
      headers: { Authorization: "Bearer openshell:resolve:env:PLATFORM_SESSION_TOKEN" },
      redirect: "error",
    },
    protocolVersionDiscovery: false,
    maxRetries: 0,
    clientName: "platform-ai-sdk-adapter",
  });
});

test("the model client is given the model door and exactly this", () => {
  assert.deepEqual(modelClient(given), {
    baseURL: "http://host.openshell.internal:18081/v1",
    apiKey: "openshell:resolve:env:ANTHROPIC_API_KEY",
  });
});

test("the loop is given the task, an end to its steps and to a reply, and no second try", () => {
  assert.deepEqual(loopSettings(run, { task: "Pay order D-1." }), {
    prompt: "Pay order D-1.",
    maxOutputTokens: 16000,
    maxRetries: 0,
    mostSteps: 6,
  });
});

test("the instructions go to the loop to the letter, and only when the run was given them", () => {
  const instructions = "You pay orders.\n  Keep this spacing. ";
  assert.equal(loopSettings(run, { task: "Pay order D-1.", instructions }).instructions, instructions);
  assert.ok(!("instructions" in loopSettings(run, { task: "Pay order D-1." })));
});

test("neither placeholder is written anywhere but its one place", () => {
  const all = JSON.stringify([gatewayClient(given), modelClient(given), loopSettings(run, { task: "t" })]);
  assert.equal(all.split(given.sessionPlaceholder).length - 1, 1);
  assert.equal(all.split(given.modelPlaceholder).length - 1, 1);
});
