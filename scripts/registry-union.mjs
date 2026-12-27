// Shared fail-closed admission for every landed 0.8.0 family gate.
// Run before dependency/schema/binary checks so missing sibling families
// are diagnosed as union gaps, not hidden by an unrelated unavailable lane.
// The live-line base ref is overridable (LEKALO_UNION_BASE) so a fixer
// task can pin the merge-base its HEAD was cut from.
import { execFileSync } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const base = process.env.LEKALO_UNION_BASE;
// Never let an env operand become a mode flag (notably --selftest).
// This shared admission runs before any gate's dependency qualification.
if (base?.startsWith("-")) {
  throw new Error("registry union guard: invalid LEKALO_UNION_BASE: expected a non-option ref");
}
const target = resolve(root, process.env.CARGO_TARGET_DIR || "scripts/ci/target");
const supplied = process.env.LEKALO_REGISTRY_UNION_BIN;
if (!supplied) {
  execFileSync("cargo", [
    "build", "--quiet", "--locked", "--manifest-path", resolve(root, "scripts/ci/Cargo.toml"),
    "--bin", "ci-registry-union", "--target-dir", target,
  ], { cwd: root });
}
export const registryUnionBinary = supplied
  ? resolve(supplied)
  : resolve(target, "debug", process.platform === "win32" ? "ci-registry-union.exe" : "ci-registry-union");
execFileSync(registryUnionBinary, base ? ["--base", base] : [], { cwd: root });
