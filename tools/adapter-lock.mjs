#!/usr/bin/env node
// Reads an adapter's package list and its lock file, and says what is not
// as the owner agreed (docs/dependencies.md):
//
// - the packages asked for are the agreed ones, each at one exact version;
// - every package in the lock file comes from the public npm registry, from
//   the address that its own name and version give, and has a checksum, so
//   that an install takes exactly what was locked and what it is called;
// - the Claude Agent SDK's own packages for each kind of machine, one of
//   which holds the program that talks to the model, are all of the SDK's
//   version;
// - none has an install script, since installs run with scripts off and a
//   package that needs one would be broken, or worse, would not be;
// - the lock file was made for this package list;
// - the lock file is, byte for byte, the one that was read when the list
//   was agreed. The lines above say what was looked at in it; this one
//   holds every other line of it as well: a package added, or one of the
//   packages that the agreed ones bring changed, fails here.
//
//   node tools/adapter-lock.mjs adapters/claude
//   node tools/adapter-lock.mjs adapters/ai-sdk
//
// It reads two files and asks nobody. Known vulnerabilities are asked of
// the registry by ./check, in a step of its own. Nothing is installed.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const TO_BUILD = { "@types/node": "22.20.7", typescript: "7.0.2" };
// What the owner agreed to, for each adapter by its folder's name: on
// 3 December 2026 for the Claude adapter, on 10 December 2026 for the AI
// SDK adapter. A change here is a change to docs/dependencies.md, and
// needs the same agreement. `lockFile` is the SHA-256 of the lock file as
// it was then (`sha256sum adapters/NAME/package-lock.json`).
const AGREED = {
  claude: {
    toRun: { "@anthropic-ai/claude-agent-sdk": "0.3.335" },
    // A package the SDK's peers bring, held at a release without a known
    // advisory.
    held: { standardwebhooks: "1.3.0" },
    // Its packages for each kind of machine are named after it, and must
    // be of its version.
    bringsAProgram: "@anthropic-ai/claude-agent-sdk",
    lockFile: "b9076ad4de65debdecf2bcf02476069d25bdcdfe4d6e4f2c9e4714b6784282dc",
  },
  "ai-sdk": {
    toRun: { "@ai-sdk/anthropic": "4.0.113", "@ai-sdk/mcp": "2.0.109", ai: "7.0.188" },
    // A package the three ask their user to install beside them, held at
    // the release the Claude adapter's lock file holds.
    held: { zod: "4.6.7" },
    lockFile: "06edfd6648292749a372d2e2be06b3f210e81079e93c156082ebdac6203a1705",
  },
};
const REGISTRY = "https://registry.npmjs.org/";

const folder = process.argv[2];
if (folder === undefined) {
  console.error("usage: node tools/adapter-lock.mjs FOLDER");
  process.exit(2);
}
const agreed = Object.hasOwn(AGREED, path.basename(folder)) ? AGREED[path.basename(folder)] : undefined;
if (agreed === undefined) {
  console.log(`no package list is agreed for an adapter in ${folder}`);
  process.exit(1);
}
const read = (name) => JSON.parse(fs.readFileSync(path.join(folder, name), "utf8"));
const asked = read("package.json");
const lock = read("package-lock.json");

const problems = [];
const lockFile = crypto.createHash("sha256").update(fs.readFileSync(path.join(folder, "package-lock.json"))).digest("hex");
if (lockFile !== agreed.lockFile) problems.push(`the lock file is not the one that was agreed: its SHA-256 is ${lockFile}`);
const same = (one, other) => JSON.stringify(Object.entries(one ?? {}).sort()) === JSON.stringify(Object.entries(other ?? {}).sort());

if (!same(asked.dependencies, agreed.toRun)) problems.push("package.json asks for other packages to run than the agreed ones");
if (!same(asked.devDependencies, TO_BUILD)) problems.push("package.json asks for other packages to build with than the agreed ones");
if (!same(asked.overrides, agreed.held)) problems.push("package.json holds other packages back than the agreed one");
for (const kind of ["optionalDependencies", "peerDependencies", "bundledDependencies", "bundleDependencies"]) {
  if (asked[kind] !== undefined) problems.push(`package.json has ${kind}, which was not agreed`);
}

if (lock.lockfileVersion !== 3) problems.push(`the lock file is of version ${lock.lockfileVersion}, not 3`);
const top = lock.packages?.[""] ?? {};
if (!same(top.dependencies, asked.dependencies) || !same(top.devDependencies, asked.devDependencies)) {
  problems.push("the lock file was made for another package.json");
}
const packages = Object.entries(lock.packages ?? {}).filter(([place]) => place !== "");
let toRun = 0;
// Where a package lies: under `node_modules/`, by its own name, or under a
// package that lies so.
const A_PLACE = /^node_modules\/(@[a-z0-9._~-]+\/)?[a-z0-9._~-]+(\/node_modules\/(@[a-z0-9._~-]+\/)?[a-z0-9._~-]+)*$/;
for (const [place, entry] of packages) {
  const name = place.replace(/^.*node_modules\//, "");
  if (!A_PLACE.test(place)) problems.push(`${place} is no place a package is installed at`);
  if (typeof entry.version !== "string" || !/^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$/.test(entry.version)) {
    problems.push(`${name} has no exact version`);
  }
  // The address a package of this name and version has at the registry.
  // An entry that keeps its name and points at another package's file is
  // caught here: an install would take that other package.
  const file = `${name.replace(/^@[^/]+\//, "")}-${entry.version}.tgz`;
  if (entry.resolved !== `${REGISTRY}${name}/-/${file}`) {
    problems.push(`${name} does not come from its own address at the public npm registry`);
  }
  if (typeof entry.integrity !== "string" || !/^sha512-[A-Za-z0-9+/]{86}==$/.test(entry.integrity)) {
    problems.push(`${name} has no SHA-512 checksum`);
  }
  if (entry.hasInstallScript === true) problems.push(`${name} has an install script`);
  if (entry.link === true) problems.push(`${name} is a link to a folder, not a package`);
  if (entry.dev !== true) toRun += 1;
}
for (const [name, version] of Object.entries({ ...agreed.toRun, ...TO_BUILD })) {
  if (lock.packages?.[`node_modules/${name}`]?.version !== version) problems.push(`the lock file does not hold ${name} at ${version}`);
}
if (agreed.bringsAProgram !== undefined) {
  const sdk = agreed.bringsAProgram;
  for (const [place, entry] of packages) {
    const name = place.replace(/^.*node_modules\//, "");
    if (name.startsWith(`${sdk}-`) && entry.version !== agreed.toRun[sdk]) problems.push(`${name} is not of the SDK's version, ${agreed.toRun[sdk]}`);
  }
}
for (const [name, version] of Object.entries(agreed.held)) {
  const held = packages.filter(([place]) => place.endsWith(`node_modules/${name}`));
  if (held.length === 0 || held.some(([, entry]) => entry.version !== version)) {
    problems.push(`the lock file does not hold every ${name} at ${version}`);
  }
}
if (packages.length === 0) problems.push("the lock file names no package");

if (problems.length > 0) {
  console.log(problems.join("\n"));
  process.exit(1);
}
console.log(
  `the adapter's lock file holds ${packages.length} packages, ${toRun} to run and ${packages.length - toRun} to build with: ` +
    "the agreed ones at their exact versions, each from its own address at the public registry with a checksum, none with an install script, and the file is byte for byte the one that was agreed",
);
