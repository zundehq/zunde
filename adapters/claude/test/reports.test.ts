import assert from "node:assert/strict";
import { test } from "node:test";

import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";

import { notOnTheBaseline, reportsOf } from "../src/reports.js";

// A message as the harness sends it, with only the fields the adapter reads.
function message(fields: Record<string, unknown>): SDKMessage {
  return fields as unknown as SDKMessage;
}

const started = {
  type: "system",
  subtype: "init",
  model: "claude-opus-5-5",
  claude_code_version: "2.1.335",
  permissionMode: "dontAsk",
  tools: ["mcp__gateway__pay_order"],
  mcp_servers: [{ name: "gateway", status: "connected" }],
};

test("a harness that started on the baseline is let run", () => {
  assert.equal(notOnTheBaseline(message(started)), undefined);
  assert.equal(notOnTheBaseline(message({ ...started, tools: [] })), undefined);
});

test("a harness that started with anything more is stopped", () => {
  for (const [what, more] of [
    ["a tool of its own", { tools: ["mcp__gateway__pay_order", "Bash"] }],
    ["a tool of another server", { tools: ["mcp__gateway__pay_order", "mcp__other__pay_order"] }],
    ["a second server", { mcp_servers: [...started.mcp_servers, { name: "other", status: "connected" }] }],
    ["no gateway", { mcp_servers: [] }],
    ["a mode in which it asks", { permissionMode: "default" }],
    ["a mode in which nothing is asked or denied", { permissionMode: "bypassPermissions" }],
  ] as const) {
    assert.notEqual(notOnTheBaseline(message({ ...started, ...more })), undefined, what);
  }
});

test("only the start is judged", () => {
  assert.equal(notOnTheBaseline(message({ type: "result", subtype: "success" })), undefined);
});

test("a tool call, its result and the end are reported", () => {
  assert.deepEqual(
    reportsOf(
      message({
        type: "assistant",
        message: {
          content: [
            { type: "text", text: "Paying the order." },
            { type: "tool_use", id: "call-1", name: "mcp__gateway__pay_order", input: { order_id: "A-1" } },
          ],
        },
      }),
    ),
    [
      ["said", { text: "Paying the order." }],
      ["tool_call", { call: "call-1", tool: "mcp__gateway__pay_order", arguments: { order_id: "A-1" } }],
    ],
  );
  assert.deepEqual(
    reportsOf(
      message({
        type: "user",
        message: { content: [{ type: "tool_result", tool_use_id: "call-1", content: [{ type: "text", text: "done" }] }] },
      }),
    ),
    [["tool_result", { call: "call-1", is_error: false, content: '[{"type":"text","text":"done"}]' }]],
  );
  assert.deepEqual(
    reportsOf(message({ type: "result", subtype: "success", is_error: false, num_turns: 2, total_cost_usd: 0.04 })),
    [["ended", { how: "success", is_error: false, turns: 2, cost_usd: 0.04 }]],
  );
});

test("a long text is cut, and says so", () => {
  const [report] = reportsOf(message({ type: "assistant", message: { content: [{ type: "text", text: "x".repeat(5000) }] } }));
  const text = String(report?.[1]["text"]);
  assert.ok(text.length < 2100, `${text.length}`);
  assert.ok(text.endsWith("[cut: 5000 characters in all]"));
});

test("what the adapter does not report gives nothing", () => {
  assert.deepEqual(reportsOf(message({ type: "stream_event" })), []);
  assert.deepEqual(reportsOf(message({ type: "user", message: { content: "a task" } })), []);
});
