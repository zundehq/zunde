import assert from "node:assert/strict";
import { test } from "node:test";

import { whatItWasGiven } from "../src/what_it_was_given.js";

const asInASandbox = {
  PLATFORM_GATEWAY_URL: "http://host.openshell.internal:18080/mcp",
  PLATFORM_MODEL_URL: "http://host.openshell.internal:18081",
  PLATFORM_SESSION_TOKEN: "openshell:resolve:env:PLATFORM_SESSION_TOKEN",
  ANTHROPIC_API_KEY: "openshell:resolve:env:ANTHROPIC_API_KEY",
};

test("what a sandbox gives is taken as it is", () => {
  assert.deepEqual(whatItWasGiven(asInASandbox), {
    gatewayUrl: "http://host.openshell.internal:18080/mcp",
    modelUrl: "http://host.openshell.internal:18081",
    sessionPlaceholder: "openshell:resolve:env:PLATFORM_SESSION_TOKEN",
    modelPlaceholder: "openshell:resolve:env:ANTHROPIC_API_KEY",
  });
});

test("a variable that is missing is refused", () => {
  for (const missing of Object.keys(asInASandbox)) {
    const given = whatItWasGiven({ ...asInASandbox, [missing]: undefined });
    assert.ok("refused" in given, missing);
    assert.ok(given.refused.includes(missing), given.refused);
  }
});

test("a secret in the place of a placeholder is refused, and not repeated", () => {
  const secret = "fake_cred_handed_to_the_adapter_5d1c";
  for (const variable of ["PLATFORM_SESSION_TOKEN", "ANTHROPIC_API_KEY"]) {
    const given = whatItWasGiven({ ...asInASandbox, [variable]: secret });
    assert.ok("refused" in given, variable);
    assert.ok(given.refused.includes(variable), given.refused);
    assert.ok(!given.refused.includes(secret), "the refusal repeats what it was handed");
  }
});

test("an address that is not an agent door's is refused", () => {
  for (const address of [
    "",
    "host.openshell.internal:18080/mcp",
    "https://host.openshell.internal:18080/mcp",
    "http://host.openshell.internal:18080/",
    "http://host.openshell.internal:18080/mcp/operator",
    "http://host.openshell.internal:18080/mcp?token=fake_cred_in_an_address",
    "http://someone:fake_cred_in_an_address@host.openshell.internal:18080/mcp",
  ]) {
    const given = whatItWasGiven({ ...asInASandbox, PLATFORM_GATEWAY_URL: address });
    assert.ok("refused" in given, address);
    assert.ok(!given.refused.includes("fake_cred"), "the refusal repeats the address");
  }
});

test("an address that is not a model door's is refused", () => {
  for (const address of [
    "",
    "host.openshell.internal:18081",
    "https://host.openshell.internal:18081",
    "http://host.openshell.internal",
    "http://host.openshell.internal:18081/",
    "http://host.openshell.internal:18081/v1/messages",
    "http://host.openshell.internal:18081?key=fake_cred_in_an_address",
    "http://someone:fake_cred_in_an_address@host.openshell.internal:18081",
  ]) {
    const given = whatItWasGiven({ ...asInASandbox, PLATFORM_MODEL_URL: address });
    assert.ok("refused" in given, address);
    assert.ok(given.refused.includes("PLATFORM_MODEL_URL"), given.refused);
    assert.ok(!given.refused.includes("fake_cred"), "the refusal repeats the address");
  }
});
