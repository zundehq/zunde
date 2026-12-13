// The hardened baseline: the settings this adapter starts its harness with.
// It is the one place they are written.
//
// The harness is the Vercel AI SDK: its loop (`generateText`), its model
// client for the Messages API, and its MCP client. Unlike a harness that
// is a program of its own, it brings no tools, reads no settings file and
// keeps nothing between runs. So this baseline is short. It says three
// things: where the two clients may speak, that nothing is tried a second
// time, and where the loop ends.
//
// It is not a guard. A program that ignored all of it would meet the same
// gateway and the same sandbox (invariant 11).
//
// Each setting is written against the harness's own type for it
// (`satisfies`), so that a name the harness does not know, which it would
// pass over in silence, does not compile.

import type { MCPClientConfig } from "@ai-sdk/mcp";
import type { generateText } from "ai";

import type { Asked } from "./what_it_was_asked.js";
import type { Given } from "./what_it_was_given.js";

/** What the operator sets for one run: the model, and where the run ends. */
export type RunSettings = {
  model: string;
  maxTurns: number;
  /** Read and held to its form. The harness keeps no count of the cost, so nothing is done with it. */
  maxBudgetUsd: number;
  /** The most tokens the harness asks the model for in one reply. */
  maxReplyTokens: number;
};

/** What the harness's loop takes, by its own type: any of these, and no name it does not know. */
type LoopSettings = Partial<Parameters<typeof generateText>[0]>;

/** The harness's name and release, as the adapter says them when it starts. The package list pins the release, and a test holds the two together. */
export const HARNESS = "ai sdk 7.0.188";

/** The name the adapter gives when it greets the agent door. */
export const CLIENT_NAME = "platform-ai-sdk-adapter";

/**
 * The MCP client's settings: the gateway's agent door and nothing else.
 *
 * - The session's placeholder is written here once, as the bearer token.
 *   The sandbox's edge swaps it on the way out.
 * - A redirect is an error, never followed: the agent door sends none.
 * - `initialize` is the first request. Left to itself this client first
 *   asks `server/discover` in a newer revision of MCP, which the sandbox's
 *   edge and the agent door both refuse.
 * - A tool call is sent once. A call that got no answer may have had its
 *   effect, and the gateway's ledger is what settles that, not a second
 *   try from here.
 */
export function gatewayClient(given: Given) {
  return {
    transport: {
      type: "http" as const,
      url: given.gatewayUrl,
      headers: { Authorization: `Bearer ${given.sessionPlaceholder}` },
      redirect: "error" as const,
    },
    protocolVersionDiscovery: false,
    maxRetries: 0,
    clientName: CLIENT_NAME,
  } satisfies MCPClientConfig;
}

/**
 * The model client's settings: the gateway's model door and nothing else.
 * The client adds `/messages` to the address it is given, so that address
 * ends in `/v1`. The second placeholder goes where a model key would.
 */
export function modelClient(given: Given) {
  return {
    baseURL: `${given.modelUrl}/v1`,
    apiKey: given.modelPlaceholder,
  };
}

/**
 * Where the loop ends and what one model call may ask for. A turn is one
 * step of the loop: one model call and the tool calls it asked for. A
 * model call is sent once: a second try would be a second call against the
 * session's cap, made without the operator having asked for it.
 */
export function loopSettings(run: RunSettings, asked: Asked) {
  const settings = {
    prompt: asked.task,
    maxOutputTokens: run.maxReplyTokens,
    maxRetries: 0,
  } satisfies LoopSettings;
  return {
    ...(asked.instructions === undefined ? {} : ({ instructions: asked.instructions } satisfies LoopSettings)),
    ...settings,
    mostSteps: run.maxTurns,
  };
}
