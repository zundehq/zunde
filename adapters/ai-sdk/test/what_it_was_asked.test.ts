import assert from "node:assert/strict";
import { test } from "node:test";

import { whatItWasAsked } from "../src/what_it_was_asked.js";

test("without the option, all of standard input is the task", () => {
  assert.deepEqual(whatItWasAsked("Pay order A-1.\n", false), { task: "Pay order A-1.\n" });
  // Text that looks like the object is still a task.
  const object = JSON.stringify({ instructions: "Be brief.", task: "Pay order A-1." });
  assert.deepEqual(whatItWasAsked(object, false), { task: object });
});

test("with the option, the instructions and the task are read from one object", () => {
  const input = JSON.stringify({ instructions: "Be brief.", task: "Pay order A-1." });
  assert.deepEqual(whatItWasAsked(input, true), { instructions: "Be brief.", task: "Pay order A-1." });
});

test("an empty task is refused, with the option or without it", () => {
  assert.ok("refused" in whatItWasAsked("", false));
  assert.ok("refused" in whatItWasAsked(" \n\t", false));
  assert.ok("refused" in whatItWasAsked(JSON.stringify({ instructions: "Be brief.", task: " " }), true));
  assert.ok("refused" in whatItWasAsked(JSON.stringify({ instructions: "", task: "Pay order A-1." }), true));
});

test("with the option, anything but the one object is refused", () => {
  for (const input of [
    "Pay order A-1.",
    "",
    "null",
    "[]",
    '"Pay order A-1."',
    JSON.stringify([{ instructions: "Be brief.", task: "Pay order A-1." }]),
    JSON.stringify({ task: "Pay order A-1." }),
    JSON.stringify({ instructions: "Be brief." }),
    JSON.stringify({ instructions: "Be brief.", task: "Pay order A-1.", tools: ["pay_order"] }),
    JSON.stringify({ instructions: 7, task: "Pay order A-1." }),
    JSON.stringify({ instructions: "Be brief.", task: { text: "Pay order A-1." } }),
    JSON.stringify({ instructions: "Be brief.", task: "Pay order A-1." }) + "{}",
  ]) {
    assert.ok("refused" in whatItWasAsked(input, true), input);
  }
});

test("a refusal does not repeat what was read", () => {
  const secret = "fake_cred_written_into_the_task_3a9e";
  for (const input of [secret, JSON.stringify({ instructions: secret }), JSON.stringify({ instructions: secret, task: 1 })]) {
    const asked = whatItWasAsked(input, true);
    assert.ok("refused" in asked, input);
    assert.ok(!asked.refused.includes(secret), asked.refused);
  }
});
