// What a program in a sandbox is given (sandbox/README.md): the addresses of
// the gateway's two doors, the agent door and the model door, and two
// placeholders, both in place of the session's token. The adapter holds no
// secret, and refuses to start if it is handed one in the place of either
// placeholder. It looks at these four variables and no others.

/** How every placeholder of the sandbox runtime begins. */
export const PLACEHOLDER_BEGINS = "openshell:resolve:";

const GATEWAY_URL = "PLATFORM_GATEWAY_URL";
const MODEL_URL = "PLATFORM_MODEL_URL";
const SESSION_TOKEN = "PLATFORM_SESSION_TOKEN";
// Where a model key would be. What a sandbox holds there is the second
// placeholder for the session's token: the sandbox's edge swaps it on the
// way to the model door, and no sandbox holds a model key.
const MODEL_KEY = "ANTHROPIC_API_KEY";

export type Given = {
  /** Where the gateway's agent door is, as this sandbox reaches it. */
  gatewayUrl: string;
  /** Where the gateway's model door is, as this sandbox reaches it. */
  modelUrl: string;
  /** The stand-in for the session token at the agent door. The sandbox's edge swaps it. */
  sessionPlaceholder: string;
  /** The stand-in for the session token at the model door. The sandbox's edge swaps it. */
  modelPlaceholder: string;
};

/** Why the adapter will not start. It never repeats a variable's value. */
export type Refused = { refused: string };

export function whatItWasGiven(environment: Record<string, string | undefined>): Given | Refused {
  const gatewayUrl = environment[GATEWAY_URL];
  if (gatewayUrl === undefined || !isTheAgentDoor(gatewayUrl)) {
    return { refused: `${GATEWAY_URL} is not the address of an agent door: http, with the path /mcp` };
  }
  const modelUrl = environment[MODEL_URL];
  if (modelUrl === undefined || !isTheModelDoor(modelUrl)) {
    return { refused: `${MODEL_URL} is not the address of a model door: http, a host and a port, and nothing after them` };
  }
  for (const variable of [SESSION_TOKEN, MODEL_KEY]) {
    const value = environment[variable];
    if (value === undefined) {
      return { refused: `${variable} is not set. The session runner's sandbox sets it to a placeholder` };
    }
    if (!value.startsWith(PLACEHOLDER_BEGINS)) {
      return {
        refused: `${variable} does not hold a placeholder. Whatever it holds, the adapter will not use it: no secret belongs in a sandbox`,
      };
    }
  }
  return {
    gatewayUrl,
    modelUrl,
    sessionPlaceholder: environment[SESSION_TOKEN] ?? "",
    modelPlaceholder: environment[MODEL_KEY] ?? "",
  };
}

function isTheModelDoor(address: string): boolean {
  let url: URL;
  try {
    url = new URL(address);
  } catch {
    return false;
  }
  // Exactly `http://host:port`: no path, nothing after a `?`, nobody's name.
  return url.protocol === "http:" && url.port !== "" && address === url.origin;
}

function isTheAgentDoor(address: string): boolean {
  let url: URL;
  try {
    url = new URL(address);
  } catch {
    return false;
  }
  return url.protocol === "http:" && url.pathname === "/mcp" && url.search === "" && url.username === "" && url.password === "";
}
