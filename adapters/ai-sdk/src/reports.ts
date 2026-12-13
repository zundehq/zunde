// What the adapter reports: one JSON object on each line of its output.
//
// Every line begins with the word `claimed` (contracts/adapter.md). It is
// what the harness showed the adapter, inside a sandbox, and nothing is
// enforced from it. Two long texts are cut to 2,000 characters: what the
// agent said, and what a tool answered. A tool call's arguments are printed
// whole.

const MOST_TEXT = 2000;

type Fields = Record<string, unknown>;

/** Prints one report. */
export function claim(kind: string, fields: Fields): void {
  process.stdout.write(`${JSON.stringify({ claimed: kind, ...fields })}\n`);
}

/** One part of what a step of the loop holds. The adapter looks at four kinds, and at the members named below. */
type Part = { readonly type: string };

function member(part: Part, name: string): unknown {
  return (part as Record<string, unknown>)[name];
}

/**
 * The reports one step of the loop gives rise to, in the step's own order:
 * what the model said, each tool call it asked for, and each answer.
 *
 * A tool of the gateway's answers with MCP's own envelope, `content` and
 * `isError`, and the report holds both. An answer that never came, because
 * the call itself failed, is reported as an error with the reason.
 */
export function reportsOfStep(content: readonly Part[]): Array<[string, Fields]> {
  return content.flatMap((part): Array<[string, Fields]> => {
    switch (part.type) {
      case "text": {
        const text = member(part, "text");
        return typeof text === "string" && text.trim() !== "" ? [["said", { text: cut(text) }]] : [];
      }
      case "tool-call":
        return [["tool_call", { call: member(part, "toolCallId"), tool: member(part, "toolName"), arguments: member(part, "input") }]];
      case "tool-result": {
        const answer = envelope(member(part, "output"));
        return [["tool_result", { call: member(part, "toolCallId"), is_error: answer.isError, content: cut(JSON.stringify(answer.content) ?? "") }]];
      }
      case "tool-error":
        return [["tool_result", { call: member(part, "toolCallId"), is_error: true, content: cut(reason(member(part, "error"))) }]];
      default:
        return [];
    }
  });
}

/** MCP's envelope of a tool's answer, or the answer itself where it is none. */
function envelope(output: unknown): { content: unknown; isError: boolean } {
  if (typeof output === "object" && output !== null && "content" in output) {
    return { content: output.content, isError: "isError" in output && output.isError === true };
  }
  return { content: output, isError: false };
}

/** Why something failed, as text. */
export function reason(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** A long text, cut to 2,000 characters, with a word of how long it was. */
export function cut(text: string): string {
  return text.length <= MOST_TEXT ? text : `${text.slice(0, MOST_TEXT)} [cut: ${text.length} characters in all]`;
}
