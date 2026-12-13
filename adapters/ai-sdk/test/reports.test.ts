import assert from "node:assert/strict";
import { test } from "node:test";

import { reason, reportsOfStep } from "../src/reports.js";

/** The parts of a step as these tests write them: each has its type, and whatever else its kind carries. */
type Written = { type: string } & Record<string, unknown>;
const parts = (...written: Written[]): Written[] => written;

test("a step gives its reports in its own order: what was said, the call, the answer", () => {
  const reports = reportsOfStep(
    parts(
      { type: "text", text: "I will pay the order." },
      { type: "tool-call", toolCallId: "call-1", toolName: "pay_order", input: { order: "D-1" }, dynamic: true },
      {
        type: "tool-result",
        toolCallId: "call-1",
        toolName: "pay_order",
        input: { order: "D-1" },
        output: { content: [{ type: "text", text: "done" }], isError: false },
        dynamic: true,
      },
    ),
  );
  assert.deepEqual(reports, [
    ["said", { text: "I will pay the order." }],
    ["tool_call", { call: "call-1", tool: "pay_order", arguments: { order: "D-1" } }],
    ["tool_result", { call: "call-1", is_error: false, content: '[{"type":"text","text":"done"}]' }],
  ]);
});

test("each tool call gives exactly one tool_call report", () => {
  const calls = ["a", "b", "c"].map((id) => ({ type: "tool-call", toolCallId: id, toolName: "pay_order", input: {} }));
  const kinds = reportsOfStep(calls).map(([kind]) => kind);
  assert.deepEqual(kinds, ["tool_call", "tool_call", "tool_call"]);
});

test("an answer the gateway marked as an error is reported as one", () => {
  const [report] = reportsOfStep(
    parts({ type: "tool-result", toolCallId: "call-2", output: { content: [{ type: "text", text: "denied" }], isError: true } }),
  );
  assert.deepEqual(report, ["tool_result", { call: "call-2", is_error: true, content: '[{"type":"text","text":"denied"}]' }]);
});

test("a call that got no answer is reported as an error, with the reason", () => {
  const [report] = reportsOfStep(parts({ type: "tool-error", toolCallId: "call-3", toolName: "pay_order", input: {}, error: new Error("fetch failed") }));
  assert.deepEqual(report, ["tool_result", { call: "call-3", is_error: true, content: "fetch failed" }]);
});

test("text that is empty, and parts the adapter does not report, give nothing", () => {
  assert.deepEqual(reportsOfStep(parts({ type: "text", text: "  \n" }, { type: "reasoning", text: "thinking" }, { type: "source" }, { type: "file" })), []);
});

test("what was said and what a tool answered are cut to 2,000 characters; arguments are not", () => {
  const long = "x".repeat(2500);
  const reports = reportsOfStep(
    parts(
      { type: "text", text: long },
      { type: "tool-call", toolCallId: "call-4", toolName: "pay_order", input: { note: long } },
      { type: "tool-result", toolCallId: "call-4", output: { content: [{ type: "text", text: long }], isError: false } },
    ),
  );
  const [said, call, result] = reports;
  assert.equal(String(said?.[1]["text"]).length, 2000 + " [cut: 2500 characters in all]".length);
  assert.deepEqual(call?.[1]["arguments"], { note: long });
  assert.ok(String(result?.[1]["content"]).startsWith('[{"type":"text","text":"xxx'));
  assert.ok(String(result?.[1]["content"]).endsWith("characters in all]"));
});

test("a reason is the error's own words, or the thing itself as text", () => {
  assert.equal(reason(new Error("no route")), "no route");
  assert.equal(reason("stopped"), "stopped");
  assert.equal(reason(undefined), "undefined");
});
