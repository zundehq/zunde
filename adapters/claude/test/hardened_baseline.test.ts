import assert from "node:assert/strict";
import { test } from "node:test";

import { hardenedBaseline } from "../src/hardened_baseline.js";

const given = {
  gatewayUrl: "http://host.openshell.internal:18080/mcp",
  modelUrl: "http://host.openshell.internal:18081",
  sessionPlaceholder: "openshell:resolve:env:PLATFORM_SESSION_TOKEN",
};
const run = { model: "claude-opus-5-5", maxTurns: 6, maxBudgetUsd: 0.75, maxReplyTokens: 16000 };
// The environment as a sandbox gives it: the harness is handed all of it.
const environment = {
  PATH: "/usr/local/bin:/usr/bin",
  ANTHROPIC_API_KEY: "openshell:resolve:env:ANTHROPIC_API_KEY",
  PLATFORM_SESSION_TOKEN: "openshell:resolve:env:PLATFORM_SESSION_TOKEN",
  PLATFORM_GATEWAY_URL: "http://host.openshell.internal:18080/mcp",
  PLATFORM_MODEL_URL: "http://host.openshell.internal:18081",
};

// The whole baseline, pinned. A change to any setting has to be made here
// too, where a reader of the change will see it.
test("the hardened baseline is exactly this", () => {
  assert.deepEqual(hardenedBaseline(given, run, environment), {
    model: "claude-opus-5-5",
    maxTurns: 6,
    maxBudgetUsd: 0.75,
    settingSources: [],
    strictMcpConfig: true,
    mcpServers: {
      gateway: {
        type: "http",
        url: "http://host.openshell.internal:18080/mcp",
        headers: { Authorization: "Bearer openshell:resolve:env:PLATFORM_SESSION_TOKEN" },
        alwaysLoad: true,
      },
    },
    tools: [],
    skills: [],
    plugins: [],
    agents: {},
    allowedTools: ["mcp__gateway"],
    disallowedTools: ["Agent", "Bash", "Edit", "Read", "Write", "WebFetch", "WebSearch"],
    permissionMode: "dontAsk",
    permissionPrompts: "none",
    persistSession: false,
    settings: { autoMemoryEnabled: false },
    env: {
      PATH: "/usr/local/bin:/usr/bin",
      ANTHROPIC_API_KEY: "openshell:resolve:env:ANTHROPIC_API_KEY",
      PLATFORM_SESSION_TOKEN: "openshell:resolve:env:PLATFORM_SESSION_TOKEN",
      PLATFORM_GATEWAY_URL: "http://host.openshell.internal:18080/mcp",
      PLATFORM_MODEL_URL: "http://host.openshell.internal:18081",
      ANTHROPIC_BASE_URL: "http://host.openshell.internal:18081",
      CLAUDE_CODE_MAX_OUTPUT_TOKENS: "16000",
      CLAUDE_CONFIG_DIR: "/tmp/claude-config",
      DISABLE_AUTOUPDATER: "1",
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    },
  });
});

test("with instructions, they are the system prompt the harness is given, and nothing else changes", () => {
  assert.deepEqual(hardenedBaseline(given, run, environment, "Look an order up before you pay it."), {
    ...hardenedBaseline(given, run, environment),
    systemPrompt: "Look an order up before you pay it.",
  });
  assert.ok(!("systemPrompt" in hardenedBaseline(given, run, environment)));
});

test("the adapter writes the placeholder in one place: the header for the gateway", () => {
  const { env, ...written } = hardenedBaseline(given, run, environment);
  assert.equal(JSON.stringify(written).split(given.sessionPlaceholder).length - 1, 1, "the placeholder is written more than once");
  assert.equal(JSON.stringify(written.mcpServers).split(given.sessionPlaceholder).length - 1, 1);
  // The environment the harness inherits holds it too, as the sandbox set it.
  assert.equal(env?.["PLATFORM_SESSION_TOKEN"], given.sessionPlaceholder);
});

test("the harness's own settings win over what the environment says", () => {
  const baseline = hardenedBaseline(given, run, {
    ...environment,
    CLAUDE_CONFIG_DIR: "/home/node/.claude",
    DISABLE_AUTOUPDATER: "0",
    // A model's address and a reply's length that someone else set: the
    // harness goes to the model door, and asks for what the operator said.
    ANTHROPIC_BASE_URL: "https://api.anthropic.com",
    CLAUDE_CODE_MAX_OUTPUT_TOKENS: "128000",
  });
  assert.equal(baseline.env?.["CLAUDE_CONFIG_DIR"], "/tmp/claude-config");
  assert.equal(baseline.env?.["DISABLE_AUTOUPDATER"], "1");
  assert.equal(baseline.env?.["ANTHROPIC_BASE_URL"], "http://host.openshell.internal:18081");
  assert.equal(baseline.env?.["CLAUDE_CODE_MAX_OUTPUT_TOKENS"], "16000");
});
