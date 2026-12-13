// What the adapter reports: one JSON object on each line of its output.
//
// Every line begins with the word `claimed`. It is what the harness showed
// the adapter, inside a sandbox, and nothing is enforced from it. Two long
// texts are cut to 2,000 characters: what the agent said, and what a tool
// answered. A tool call's arguments are printed whole.

import type { SDKMessage } from "@anthropic-ai/claude-agent-sdk";

import { GATEWAY, GATEWAY_TOOLS_BEGIN } from "./hardened_baseline.js";

const MOST_TEXT = 2000;

type Fields = Record<string, unknown>;

/** Prints one report. */
export function claim(kind: string, fields: Fields): void {
  process.stdout.write(`${JSON.stringify({ claimed: kind, ...fields })}\n`);
}

/**
 * What is wrong with the way the harness started, if anything: a tool that
 * is not the gateway's, an MCP server that is not the gateway, or a
 * permission mode in which the harness would ask.
 *
 * The baseline asks for none of these. A new release of the harness could
 * still bring one, and this is where the adapter would see it.
 */
export function notOnTheBaseline(message: SDKMessage): string | undefined {
  if (message.type !== "system" || message.subtype !== "init") {
    return undefined;
  }
  const strangers = message.tools.filter((tool) => !tool.startsWith(GATEWAY_TOOLS_BEGIN));
  if (strangers.length > 0) {
    return `the harness offers the agent tools that are not the gateway's: ${strangers.join(", ")}`;
  }
  const servers = message.mcp_servers.map((server) => server.name);
  if (servers.length !== 1 || servers[0] !== GATEWAY) {
    return `the harness has MCP servers other than the gateway alone: ${servers.join(", ") || "none"}`;
  }
  if (message.permissionMode !== "dontAsk") {
    return `the harness is in permission mode ${message.permissionMode}, not dontAsk`;
  }
  return undefined;
}

/** The reports one message of the harness gives rise to. Most give none. */
export function reportsOf(message: SDKMessage): Array<[string, Fields]> {
  switch (message.type) {
    case "system":
      if (message.subtype !== "init") {
        return [];
      }
      return [
        [
          "started",
          {
            model: message.model,
            harness: `claude code ${message.claude_code_version}`,
            permission_mode: message.permissionMode,
            tools: message.tools,
            gateway: message.mcp_servers.find((server) => server.name === GATEWAY)?.status ?? "missing",
          },
        ],
      ];
    case "assistant":
      return blocksOf(message.message.content).flatMap((block): Array<[string, Fields]> => {
        if (block["type"] === "tool_use") {
          return [["tool_call", { call: block["id"], tool: block["name"], arguments: block["input"] }]];
        }
        if (block["type"] === "text" && typeof block["text"] === "string" && block["text"].trim() !== "") {
          return [["said", { text: cut(block["text"]) }]];
        }
        return [];
      });
    case "user":
      return blocksOf(message.message.content).flatMap((block): Array<[string, Fields]> => {
        if (block["type"] !== "tool_result") {
          return [];
        }
        return [
          [
            "tool_result",
            { call: block["tool_use_id"], is_error: block["is_error"] === true, content: cut(JSON.stringify(block["content"]) ?? "") },
          ],
        ];
      });
    case "result":
      return [
        [
          "ended",
          {
            how: message.subtype,
            is_error: message.is_error,
            turns: message.num_turns,
            cost_usd: message.total_cost_usd,
          },
        ],
      ];
    default:
      return [];
  }
}

/** The blocks of a message's content, each as a plain object. A text alone has none. */
function blocksOf(content: unknown): Array<Record<string, unknown>> {
  if (!Array.isArray(content)) {
    return [];
  }
  return content.filter((block): block is Record<string, unknown> => typeof block === "object" && block !== null);
}

/** A long text, cut to 2,000 characters, with a word of how long it was. */
export function cut(text: string): string {
  return text.length <= MOST_TEXT ? text : `${text.slice(0, MOST_TEXT)} [cut: ${text.length} characters in all]`;
}
