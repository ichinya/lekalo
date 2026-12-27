// Issue #105: bounded public-document maintenance, never application authority.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { resolve, dirname, join, isAbsolute, sep } from "node:path";
import { fileURLToPath } from "node:url";

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");
export const P0 = ["README.md", ...["architecture", "authority", "model", "project-layout", "target-protocol", "diagnostics", "adoption", "security", "integrations", "tutorial-greenfield-planner", "tutorial-brownfield-typescript", "roadmap"].map(x => `docs/${x}.md`)];
export const sha = bytes => `sha256:${createHash("sha256").update(bytes).digest("hex")}`;
export const text = path => readFileSync(safePath(path), "utf8");
export function safePath(path, base = ROOT) {
  assert.equal(typeof path, "string");
  assert.ok(path && !isAbsolute(path) && !path.includes("\\") && !path.split("/").some(x => !x || x === ".." || x === "."), `unsafe documentation path: ${path}`);
  const result = resolve(base, path);
  assert.ok(result.startsWith(resolve(base) + sep), "path escapes root");
  return result;
}
export function binary() {
  const result = process.env.LEKALO_BIN ?? join(ROOT, "target", "debug", process.platform === "win32" ? "lekalo.exe" : "lekalo");
  assert.ok(existsSync(result), "binary-missing: cargo build -p lekalo-cli --locked");
  return result;
}
export function fences(value) {
  return [...value.matchAll(/^```([^\n]*)\n([\s\S]*?)^```\s*$/gm)].map(m=>({info:m[1].trim(),body:m[2].trimEnd()}));
}
