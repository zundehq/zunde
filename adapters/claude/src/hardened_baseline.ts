// The harness's settings. **This is the one place they are written.**
//
// The Claude Agent SDK is a general harness: left alone it reads settings
// files, offers tools that run commands and edit files, starts helpers of
// its own and remembers things between runs. A sealed session wants none of
// that. The agent can act through the gateway and in no other way.
//
// None of this is a guard. Everything in a sandbox is taken to be hostile,
// the harness and this file included, and every rule is enforced by the
// gateway on its own side. The baseline is here so that an honest agent
// does not wander, and so that what the harness reports is easy to read.
// docs/decisions/0023 says why each setting has the value it has.

import type { Options } from "@anthropic-ai/claude-agent-sdk";

import type { Given } from "./what_it_was_given.js";

/** The name the gateway has among the harness's MCP servers. */
export const GATEWAY = "gateway";

/** How a tool of the gateway is named by the harness: `mcp__gateway__` and the tool's name. */
export const GATEWAY_TOOLS_BEGIN = `mcp__${GATEWAY}__`;

/** What the operator sets for one run: the model, and where the run ends. */
export type RunSettings = {
  model: string;
  maxTurns: number;
  /** The harness stops when its own count of the cost passes this. It is no cap: the session's policy caps its model calls, at the gateway's model door. */
  maxBudgetUsd: number;
  /** The most tokens the harness asks the model for in one reply. The model door refuses a call that asks for more than the session's policy lets a reply hold. */
  maxReplyTokens: number;
};

export function hardenedBaseline(
  given: Given,
  run: RunSettings,
  environment: Record<string, string | undefined>,
  instructions?: string,
): Options {
  return {
    model: run.model,
    maxTurns: run.maxTurns,
    maxBudgetUsd: run.maxBudgetUsd,

    // The agent's instructions, when the run was given them, are what the
    // harness is given as its system prompt (docs/decisions/0040). It was
    // seen to put two short texts of its own before them (the README).
    // Without them the harness keeps its own.
    ...(instructions === undefined ? {} : { systemPrompt: instructions }),

    // No settings file of a user or a project is read, and no MCP server
    // is taken from anywhere but the line below. (The harness would still
    // read a machine-wide managed settings file. The session image has
    // none.)
    settingSources: [],
    strictMcpConfig: true,
    mcpServers: {
      [GATEWAY]: {
        type: "http",
        url: given.gatewayUrl,
        // The placeholder, and never a token. The sandbox's edge swaps it
        // on the way to the agent door, and nowhere else.
        headers: { Authorization: `Bearer ${given.sessionPlaceholder}` },
        alwaysLoad: true,
      },
    },

    // None of the harness's own tools: no commands, no files, no web, no
    // helpers. It is `tools: []` that turns them all off; the seven named
    // under `disallowedTools` are named a second time in case a later
    // release reads the first setting differently. What is left is what
    // the gateway offers this session.
    tools: [],
    skills: [],
    plugins: [],
    agents: {},
    allowedTools: [`mcp__${GATEWAY}`],
    disallowedTools: ["Agent", "Bash", "Edit", "Read", "Write", "WebFetch", "WebSearch"],

    // Nobody is there to answer a question. What is not allowed above is
    // denied, at once.
    permissionMode: "dontAsk",
    permissionPrompts: "none",

    // Nothing is kept between runs: no saved conversation, no memory.
    persistSession: false,
    settings: { autoMemoryEnabled: false },

    // The harness's model calls go to the gateway's model door, and it is
    // told how long a reply to ask for. Its own files go where a sandbox
    // may write, and it is told not to update itself or to send what it
    // need not. It still asks for two things on every run that the model
    // exit refuses (docs/facts.md), and runs without them.
    //
    // The rest of the environment is handed on as it is. It holds the
    // sandbox's own variables, which the harness needs to reach anything,
    // and the two placeholders.
    env: {
      ...environment,
      ANTHROPIC_BASE_URL: given.modelUrl,
      CLAUDE_CODE_MAX_OUTPUT_TOKENS: String(run.maxReplyTokens),
      CLAUDE_CONFIG_DIR: "/tmp/claude-config",
      DISABLE_AUTOUPDATER: "1",
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    },
  };
}
