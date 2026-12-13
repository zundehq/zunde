import assert from "node:assert/strict";
import { test } from "node:test";

import { runSettingsFrom } from "../src/command_line.js";

test("the four settings for a run are read", () => {
  assert.deepEqual(runSettingsFrom(["--model", "claude-opus-5-5", "--max-turns", "6", "--max-budget-usd", "0.75", "--max-reply-tokens", "16000"]), {
    model: "claude-opus-5-5",
    maxTurns: 6,
    maxBudgetUsd: 0.75,
    maxReplyTokens: 16000,
    instructionsOnInput: false,
  });
});

test("the option that puts the instructions on standard input is read once, wherever it stands", () => {
  const all = ["--model", "claude-opus-5-5", "--max-turns", "6", "--max-budget-usd", "0.75", "--max-reply-tokens", "16000"];
  for (const at of [0, 2, 4, 6, 8]) {
    const given = [...all.slice(0, at), "--instructions-on-input", ...all.slice(at)];
    const read = runSettingsFrom(given);
    assert.ok(!("refused" in read) && read.instructionsOnInput, given.join(" "));
  }
  assert.ok("refused" in runSettingsFrom([...all, "--instructions-on-input", "--instructions-on-input"]));
  assert.ok("refused" in runSettingsFrom([...all, "--instructions-on-input", "yes"]));
});

test("a run without all four settings is refused", () => {
  const all = ["--model", "claude-opus-5-5", "--max-turns", "6", "--max-budget-usd", "0.75", "--max-reply-tokens", "16000"];
  for (const leftOut of [0, 2, 4, 6]) {
    const given = [...all.slice(0, leftOut), ...all.slice(leftOut + 2)];
    assert.ok("refused" in runSettingsFrom(given), given.join(" "));
  }
  assert.ok("refused" in runSettingsFrom([]));
});

test("a number that sets no end is refused", () => {
  for (const [option, value] of [
    ["--max-turns", "0"],
    ["--max-turns", "-1"],
    ["--max-turns", "6.5"],
    ["--max-turns", "1001"],
    ["--max-turns", "many"],
    ["--max-budget-usd", "0"],
    ["--max-budget-usd", "0.00"],
    ["--max-budget-usd", "-1"],
    ["--max-budget-usd", "1e9"],
    ["--max-budget-usd", "Infinity"],
    ["--max-budget-usd", "NaN"],
    ["--max-reply-tokens", "0"],
    ["--max-reply-tokens", "-1"],
    ["--max-reply-tokens", "16000.5"],
    ["--max-reply-tokens", "1000001"],
    ["--max-reply-tokens", "16k"],
    ["--model", ""],
  ] as const) {
    const given = ["--model", "claude-opus-5-5", "--max-turns", "6", "--max-budget-usd", "0.75", "--max-reply-tokens", "16000"];
    given[given.indexOf(option) + 1] = value;
    assert.ok("refused" in runSettingsFrom(given), `${option} ${value}`);
  }
});

test("an option that is unknown, has no value or comes twice is refused", () => {
  const all = ["--model", "claude-opus-5-5", "--max-turns", "6", "--max-budget-usd", "0.75", "--max-reply-tokens", "16000"];
  assert.ok("refused" in runSettingsFrom([...all, "--allow-everything", "yes"]));
  assert.ok("refused" in runSettingsFrom([...all, "--max-turns"]));
  assert.ok("refused" in runSettingsFrom([...all, "--max-turns", "9"]));
  assert.ok("refused" in runSettingsFrom(["a task given as an argument", ...all]));
});
