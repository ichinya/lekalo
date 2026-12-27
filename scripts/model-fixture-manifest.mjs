// Single deterministic source for the Model fixture inventory shared by
// scripts/test-model-contracts.mjs and the native Model schema gate.
//
// Both suites must derive their fixture partitions from this manifest and
// verify it against the fixture tree. A fixture directory added on disk
// without a manifest entry therefore fails both suites instead of silently
// missing one of them, and the two suites can never hand-duplicate
// diverging partition lists again.

import { readFileSync } from "node:fs";

const manifest = JSON.parse(readFileSync(new URL("./model-fixture-manifest.json", import.meta.url), "utf8"));
export const MODEL_DOCUMENT_SCHEMA = manifest.documents;
export const MODEL_FIXTURE_SETS = manifest.fixtureSets;

export function manifestFixtureNames(fixtureSet) {
  return [...fixtureSet.schemaInvalid, ...fixtureSet.schemaValid].sort();
}

function partitionDefects(label, names) {
  const defects = [];
  if (!Array.isArray(names) || names.length === 0 || names.some((name) => typeof name !== "string" || name.length === 0)) {
    return [`${label} must be a non-empty array of non-empty strings`];
  }
  if (new Set(names).size !== names.length) {
    defects.push(`${label} must not repeat a fixture name`);
  }
  const sorted = [...names].sort();
  if (sorted.some((name, index) => name !== names[index])) {
    defects.push(`${label} must be listed in sorted order`);
  }
  return defects;
}

// Fail-closed partition parity for one fixture set: sorted, unique, disjoint
// partitions whose union is exactly the set of fixture directories observed
// on disk. The schemaValid partition intentionally holds checker-invalid
// fixtures whose documents are schema-valid. Returns null or a defect list.
export function fixtureManifestParityFailure(fixtureSet, diskNames) {
  const defects = [
    ...partitionDefects(`${fixtureSet.version}:schemaInvalid`, fixtureSet.schemaInvalid),
    ...partitionDefects(`${fixtureSet.version}:schemaValid`, fixtureSet.schemaValid)
  ];
  const overlap = fixtureSet.schemaInvalid.filter((name) => fixtureSet.schemaValid.includes(name));
  if (overlap.length > 0) {
    defects.push(`${fixtureSet.version}: partitions must be disjoint: ${overlap.join(",")}`);
  }
  const manifestNames = manifestFixtureNames(fixtureSet);
  const missing = diskNames.filter((name) => !manifestNames.includes(name));
  if (missing.length > 0) {
    defects.push(`${fixtureSet.version}: fixture directories missing from the manifest: ${missing.join(",")}`);
  }
  const unknown = manifestNames.filter((name) => !diskNames.includes(name));
  if (unknown.length > 0) {
    defects.push(`${fixtureSet.version}: manifest entries without fixture directories: ${unknown.join(",")}`);
  }
  return defects.length === 0 ? null : defects;
}

// Every fixture root is covered once; all sets use the current schema.
export function manifestIntegrityFailure(sets = MODEL_FIXTURE_SETS) {
 if (!Array.isArray(sets) || !sets.length) return ['fixture sets required'];
 const roots = new Set();
 for(const s of sets) {
  if (!s || s.version !== '0.2.16' || s.schema !== 'contracts/model.schema.v0.2.16.json' || typeof s.fixtures !== 'string' || !s.fixtures || roots.has(s.fixtures)) return ['invalid fixture set'];
  roots.add(s.fixtures);
 }
 return null;
}
