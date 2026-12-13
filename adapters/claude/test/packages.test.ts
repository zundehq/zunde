import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";

// The packages the build installed, read where they lie. Which packages,
// at which versions and from where, is `tools/adapter-lock.mjs`'s to say,
// from the lock file. What only the installed files say is the licence,
// and whether a package has a script that an install would run: the lock
// file's own flag for that is not read here.

const ALLOWED = new Set(["MIT", "ISC", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "Unlicense"]);
// The harness is not open source: it is used under its publisher's own
// terms, and is installed from the registry, never copied into this
// repository (docs/dependencies.md).
const THE_HARNESS = /^@anthropic-ai\/claude-agent-sdk(-[a-z0-9-]+)?$/;

test("every installed package states an allowed licence, and the harness its publisher's terms", () => {
  const installed: Record<string, unknown> = JSON.parse(fs.readFileSync("node_modules/.package-lock.json", "utf8")).packages;
  const places = Object.keys(installed);
  assert.ok(places.length > 50, `only ${places.length} packages are installed, so this shows little`);

  const unwanted: string[] = [];
  let ofTheHarness = 0;
  for (const place of places) {
    const stated: { name?: unknown; license?: unknown } = JSON.parse(fs.readFileSync(`${place}/package.json`, "utf8"));
    const name = String(stated.name);
    if (THE_HARNESS.test(name)) {
      ofTheHarness += 1;
      if (typeof stated.license !== "string" || !stated.license.startsWith("SEE LICENSE IN ")) unwanted.push(`${name}: ${JSON.stringify(stated.license)}`);
    } else if (typeof stated.license !== "string" || !ALLOWED.has(stated.license)) {
      unwanted.push(`${name}: ${JSON.stringify(stated.license)}`);
    }
  }
  assert.deepEqual(unwanted, []);
  assert.ok(ofTheHarness >= 2, "the harness and its program are not among the installed packages");
});

test("no installed package has a script that an install would run", () => {
  const installed: Record<string, unknown> = JSON.parse(fs.readFileSync("node_modules/.package-lock.json", "utf8")).packages;
  const withOne: string[] = [];
  for (const place of Object.keys(installed)) {
    const stated: { name?: unknown; scripts?: Record<string, unknown> } = JSON.parse(fs.readFileSync(`${place}/package.json`, "utf8"));
    const scripts = Object.keys(stated.scripts ?? {}).filter((script) => ["preinstall", "install", "postinstall"].includes(script));
    // A package that holds this file is built by an install even where it names no script.
    if (scripts.length > 0 || fs.existsSync(`${place}/binding.gyp`)) withOne.push(`${String(stated.name)}: ${scripts.join(", ") || "binding.gyp"}`);
  }
  assert.deepEqual(withOne, []);
});
