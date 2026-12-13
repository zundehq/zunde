import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";

import { HARNESS } from "../src/hardened_baseline.js";

// The packages the build installed, read where they lie. Which packages,
// at which versions and from where, is `tools/adapter-lock.mjs`'s to say,
// from the lock file. What only the installed files say is the licence,
// and whether a package has a script that an install would run: the lock
// file's own flag for that is not read here.

const ALLOWED = new Set(["MIT", "ISC", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "Unlicense"]);
// One package offers a choice of two licences. It is taken under the
// second, which is on the list above (docs/dependencies.md).
const A_CHOICE = new Map([["json-schema", "(AFL-2.1 OR BSD-3-Clause)"]]);

test("every installed package states an allowed licence", () => {
  const installed: Record<string, unknown> = JSON.parse(fs.readFileSync("node_modules/.package-lock.json", "utf8")).packages;
  const places = Object.keys(installed);
  assert.ok(places.length >= 19, `only ${places.length} packages are installed, so this shows little`);

  const unwanted: string[] = [];
  for (const place of places) {
    const stated: { name?: unknown; license?: unknown } = JSON.parse(fs.readFileSync(`${place}/package.json`, "utf8"));
    const name = String(stated.name);
    const allowed = typeof stated.license === "string" && (ALLOWED.has(stated.license) || A_CHOICE.get(name) === stated.license);
    if (!allowed) unwanted.push(`${name}: ${JSON.stringify(stated.license)}`);
  }
  assert.deepEqual(unwanted, []);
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

test("the release the adapter names when it starts is the one its package list pins", () => {
  const asked: { dependencies?: Record<string, unknown> } = JSON.parse(fs.readFileSync("package.json", "utf8"));
  assert.equal(HARNESS, `ai sdk ${String(asked.dependencies?.["ai"])}`);
});
