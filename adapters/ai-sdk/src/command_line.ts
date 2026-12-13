// The adapter's command line.
//
//   node main.js --model NAME --max-turns N --max-budget-usd AMOUNT --max-reply-tokens N [--instructions-on-input]
//
// The task for the agent is read from standard input. The first four options
// are required, as the adapter contract says (contracts/adapter.md): a run
// with no end to its turns is not started, and neither is one that leaves
// the length of a reply to the harness. This harness keeps no count of the
// cost, so `--max-budget-usd` is read, held to its form and not used; the
// adapter says so when it starts. The fifth option says that standard input
// holds the agent's instructions as well as the task (what_it_was_asked.ts).

import type { RunSettings } from "./hardened_baseline.js";

export const USAGE =
  "usage: node main.js --model NAME --max-turns N --max-budget-usd AMOUNT --max-reply-tokens N [--instructions-on-input]   (the task is read from standard input; with --instructions-on-input, a JSON object with the instructions and the task)";

const INSTRUCTIONS_ON_INPUT = "--instructions-on-input";

/** What the command line says: the run's settings, and how standard input is read. */
export type CommandLine = RunSettings & {
  /** Standard input is one JSON object with the agent's instructions and the task. */
  instructionsOnInput: boolean;
};

export function runSettingsFrom(argumentsGiven: readonly string[]): CommandLine | { refused: string } {
  const values = new Map<string, string>();
  let instructionsOnInput = false;
  let index = 0;
  while (index < argumentsGiven.length) {
    const option = argumentsGiven[index];
    if (option === INSTRUCTIONS_ON_INPUT) {
      if (instructionsOnInput) {
        return { refused: `${option} is given twice` };
      }
      instructionsOnInput = true;
      index += 1;
      continue;
    }
    const value = argumentsGiven[index + 1];
    if (option === undefined || !["--model", "--max-turns", "--max-budget-usd", "--max-reply-tokens"].includes(option)) {
      return { refused: `${option ?? "nothing"} is not an option` };
    }
    if (value === undefined) {
      return { refused: `${option} has no value` };
    }
    if (values.has(option)) {
      return { refused: `${option} is given twice` };
    }
    values.set(option, value);
    index += 2;
  }
  const model = values.get("--model");
  const maxTurns = wholeNumber(values.get("--max-turns"));
  const maxBudgetUsd = amount(values.get("--max-budget-usd"));
  const maxReplyTokens = tokens(values.get("--max-reply-tokens"));
  if (model === undefined || model === "") {
    return { refused: "--model is missing" };
  }
  if (maxTurns === undefined) {
    return { refused: "--max-turns must be a whole number from 1 to 1000" };
  }
  if (maxBudgetUsd === undefined) {
    return { refused: "--max-budget-usd must be an amount above 0, such as 0.75" };
  }
  if (maxReplyTokens === undefined) {
    return { refused: "--max-reply-tokens must be a whole number from 1 to 1000000" };
  }
  return { model, maxTurns, maxBudgetUsd, maxReplyTokens, instructionsOnInput };
}

function tokens(text: string | undefined): number | undefined {
  if (text === undefined || !/^[1-9][0-9]{0,6}$/.test(text)) {
    return undefined;
  }
  const number = Number(text);
  return number <= 1_000_000 ? number : undefined;
}

function wholeNumber(text: string | undefined): number | undefined {
  if (text === undefined || !/^[1-9][0-9]{0,3}$/.test(text)) {
    return undefined;
  }
  const number = Number(text);
  return number <= 1000 ? number : undefined;
}

function amount(text: string | undefined): number | undefined {
  if (text === undefined || !/^[0-9]{1,4}(\.[0-9]{1,2})?$/.test(text)) {
    return undefined;
  }
  const number = Number(text);
  return number > 0 ? number : undefined;
}
