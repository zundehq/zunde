// What the agent is asked to do in this run, read from standard input.
//
// Without `--instructions-on-input`, all of standard input is the task, as
// it always was. With it, standard input is one JSON object with exactly
// two members, `instructions` and `task`, each text that is not empty
// (contracts/agent-definition.md). The program `agent` writes it so, with
// the instructions of an agent definition.
//
// The instructions go to the harness as its system prompt, and the task as
// its prompt. Neither is a secret and neither is a rule: what the agent may
// do is its policy's to say, at the gateway. A refusal never repeats what
// was read.

export type Asked = {
  task: string;
  /** Left out when the run was given no instructions. */
  instructions?: string;
};

const NOT_ONE_OBJECT = "standard input is not one JSON object with the instructions and the task";

export function whatItWasAsked(input: string, instructionsOnInput: boolean): Asked | { refused: string } {
  if (!instructionsOnInput) {
    return input.trim() === "" ? { refused: "no task was given on standard input" } : { task: input };
  }
  let read: unknown;
  try {
    read = JSON.parse(input);
  } catch {
    return { refused: NOT_ONE_OBJECT };
  }
  if (typeof read !== "object" || read === null || Array.isArray(read)) {
    return { refused: NOT_ONE_OBJECT };
  }
  const members = Object.keys(read);
  if (members.length !== 2 || !members.includes("instructions") || !members.includes("task")) {
    return { refused: "standard input must have two members, instructions and task, and no others" };
  }
  const { instructions, task } = read as Record<string, unknown>;
  if (typeof instructions !== "string" || instructions.trim() === "") {
    return { refused: "the instructions are not text, or are empty" };
  }
  if (typeof task !== "string" || task.trim() === "") {
    return { refused: "the task is not text, or is empty" };
  }
  return { instructions, task };
}
