use crate::{foundation_model, model_shape::FILE_KINDS};
use lekalo_contract_gates::{sha256, Contracts, Result, SchemaResource};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const SCHEMA: &str = "model.schema.v0.2.16.json";
const SCHEMA_DIGEST: &str =
    "sha256:0bf1d8274e6bc5501d68b55944e562ac999210803e10bdaf69e4cf14ab1ccba2";
const SEMANTIC_DIGEST: &str =
    "sha256:ae399d9d1eeb755fe7db08cd84e539d6372ee7dbab02a4fe4a006bfcabc815bd";

fn keys(value: &Value, expected: &[&str]) {
    let actual: BTreeSet<_> = value
        .as_object()
        .expect("closed contract object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(actual, expected.iter().copied().collect());
}

fn canonical(value: &Value) -> BTreeSet<&str> {
    value
        .as_array()
        .expect("contract token list")
        .iter()
        .map(|value| value.as_str().expect("contract token"))
        .collect()
}

fn strict_types(node: &Value, at: &str) {
    let Some(node) = node.as_object() else { return };
    let types = match node.get("type") {
        Some(Value::String(kind)) => vec![kind.as_str()],
        Some(Value::Array(kinds)) => kinds.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    for (kind, keywords) in [
        (
            "object",
            &[
                "additionalProperties",
                "dependentRequired",
                "dependentSchemas",
                "maxProperties",
                "minProperties",
                "patternProperties",
                "properties",
                "propertyNames",
                "required",
            ][..],
        ),
        (
            "array",
            &[
                "contains",
                "items",
                "maxContains",
                "maxItems",
                "minContains",
                "minItems",
                "prefixItems",
                "uniqueItems",
            ],
        ),
        ("string", &["maxLength", "minLength", "pattern"]),
        (
            "number",
            &[
                "exclusiveMaximum",
                "exclusiveMinimum",
                "maximum",
                "minimum",
                "multipleOf",
            ],
        ),
    ] {
        for keyword in keywords {
            if node.contains_key(*keyword) {
                assert!(
                    types.contains(&kind) || (kind == "number" && types.contains(&"integer")),
                    "{at}: {keyword} requires type {kind}"
                );
            }
        }
    }
    for key in ["allOf", "anyOf", "oneOf", "prefixItems"] {
        if let Some(children) = node.get(key).and_then(Value::as_array) {
            for (index, child) in children.iter().enumerate() {
                strict_types(child, &format!("{at}/{key}/{index}"));
            }
        }
    }
    for key in [
        "$defs",
        "definitions",
        "dependentSchemas",
        "patternProperties",
        "properties",
    ] {
        if let Some(children) = node.get(key).and_then(Value::as_object) {
            for (name, child) in children {
                strict_types(child, &format!("{at}/{key}/{name}"));
            }
        }
    }
    for key in [
        "additionalProperties",
        "contains",
        "else",
        "if",
        "items",
        "not",
        "propertyNames",
        "then",
        "unevaluatedItems",
        "unevaluatedProperties",
    ] {
        if let Some(child) = node.get(key) {
            strict_types(child, &format!("{at}/{key}"));
        }
    }
}

fn definition_name(kind: &str) -> String {
    let mut segments = kind.split('-');
    let mut name = segments.next().expect("kind").to_owned();
    for segment in segments {
        let mut letters = segment.chars();
        let first = letters.next().expect("kind segment");
        name.push(first.to_ascii_uppercase());
        name.push_str(letters.as_str());
    }
    name + "Definition"
}

fn model_schema(root: &Path, manifest: &foundation_model::Manifest) -> Result<Value> {
    let raw = fs::read_to_string(root.join("contracts").join(SCHEMA))?;
    assert_eq!(sha256(&raw), SCHEMA_DIGEST);
    let schema: Value = serde_json::from_str(&raw)?;
    let definitions = &schema["$defs"];
    assert_eq!(
        schema["$id"],
        "https://lekalo.dev/schemas/model/0.2.16/schema.json"
    );
    assert_eq!(definitions["schemaVersion"]["const"], "0.2.16");
    let kinds: BTreeSet<_> = FILE_KINDS
        .iter()
        .flat_map(|(_, kinds)| kinds.iter().copied())
        .collect();
    assert_eq!(
        canonical(&definitions["commonFields"]["properties"]["kind"]["enum"]),
        kinds
    );
    for kind in kinds {
        let shape = &definitions[definition_name(kind)];
        let branches = shape["allOf"].as_array().expect("definition branches");
        assert!(branches
            .iter()
            .any(|branch| branch["type"] == "object" && branch["additionalProperties"] == false));
        let fields = &shape["allOf"][1]["properties"];
        if matches!(kind, "project" | "module") {
            assert!(fields.get("renamed_from").is_none());
        } else {
            assert_eq!(fields["renamed_from"]["$ref"], "#/$defs/renamedFrom");
        }
    }
    assert_ne!(definitions["commonFields"]["additionalProperties"], false);
    assert_eq!(
        definitions["typeExpression"]["oneOf"][1]["properties"]["list"]["$ref"],
        "#/$defs/typeExpressionLevel2"
    );
    assert_eq!(
        definitions["typeExpressionLevel4"]["$ref"],
        "#/$defs/typeExpressionLeaf"
    );
    assert!(
        !Regex::new(r"\b(PHP|Laravel|Node\.js|TypeScript|Go|Rust|npm|composer)\b")?.is_match(&raw)
    );
    strict_types(&schema, "$");
    for name in manifest.documents.values() {
        let branch = &definitions[name]["allOf"][1];
        assert_eq!(branch["type"], "object");
        assert_eq!(branch["properties"]["definitions"]["type"], "array");
    }
    let segment = &definitions["segmentId"];
    assert_eq!(segment["pattern"], "^[a-z][a-z0-9_]{0,62}$");
    assert_eq!(segment["minLength"], 1);
    assert_eq!(segment["maxLength"], 63);
    let symbol = &definitions["symbolId"];
    assert_eq!(
        symbol["pattern"],
        r"^[a-z][a-z0-9_]{0,62}\.[a-z][a-z0-9_]{0,62}(\.[a-z][a-z0-9_]{0,62})?$"
    );
    assert_eq!(symbol["minLength"], 3);
    assert_eq!(symbol["maxLength"], 191);
    for name in ["projectId", "moduleId"] {
        assert_eq!(
            canonical(&definitions[name]["allOf"][1]["not"]["enum"]),
            BTreeSet::from(["lekalo", "dev"])
        );
    }
    let registry = &definitions["idRegistry"];
    assert_eq!(registry["type"], "object");
    assert_eq!(registry["additionalProperties"], false);
    assert_eq!(registry["minProperties"], 1);
    for field in ["rename_history", "tombstones"] {
        assert_eq!(registry["properties"][field]["minItems"], 1);
    }
    let mut grammar = SchemaResource::read(root, "symbol", SCHEMA, None)?;
    grammar.fragment = "#/$defs/symbolId";
    let schemas = Contracts::compile(vec![grammar])?;
    let maximum = json!(format!(
        "{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63)
    ));
    let overlong = json!(format!(
        "{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(64)
    ));
    schemas.validate("symbol", &maximum)?;
    schemas.rejects("symbol", &overlong);
    Ok(schema)
}

fn semantic_contract(root: &Path, schema: &Value) -> Result<Value> {
    let text = fs::read_to_string(root.join("contracts/semantic-ids.v0.2.16.json"))?;
    assert_eq!(sha256(&text), SEMANTIC_DIGEST);
    let ids: Value = serde_json::from_str(&text)?;
    keys(
        &ids,
        &[
            "contractId",
            "version",
            "status",
            "closed",
            "releaseBinding",
            "segment",
            "idClasses",
            "kindNamespaces",
            "canonicalOrdering",
            "identityHistory",
            "renameGraph",
            "tombstones",
            "targetCanonicalKey",
            "diagnostics",
        ],
    );
    for (group, fields) in [
        (
            "releaseBinding",
            &[
                "productCandidate",
                "modelSchemaSuccessor",
                "versionsIndependent",
            ][..],
        ),
        (
            "segment",
            &[
                "pattern",
                "encoding",
                "minBytes",
                "maxBytes",
                "normalization",
                "caseFolding",
                "wordSeparator",
                "forbiddenExamples",
            ],
        ),
        ("idClasses", &["projectId", "moduleId", "symbolId"]),
        (
            "kindNamespaces",
            &[
                "optional",
                "exactKindTokenRequiredWhenPresent",
                "kindToTokenTransform",
                "tokens",
                "fuzzyEquivalence",
            ],
        ),
        (
            "canonicalOrdering",
            &[
                "encoding",
                "comparisonUnit",
                "direction",
                "completeDottedId",
                "sourceOrderRequired",
                "localeComparison",
            ],
        ),
        (
            "identityHistory",
            &[
                "scope",
                "projectAndModuleIdsImmutable",
                "renamedFromField",
                "renamedFromMeaning",
                "historicalIdsResolveAsLiveReferences",
            ],
        ),
        (
            "renameGraph",
            &[
                "registryPath",
                "functional",
                "acyclic",
                "sourceMayBeLive",
                "sourceMayBeTombstoned",
                "target",
                "chainTermination",
                "directIncomingMustEqualRenamedFrom",
                "versionField",
                "versionRule",
                "convergence",
            ],
        ),
        (
            "tombstones",
            &[
                "registryPath",
                "reasons",
                "unique",
                "disjointFromLiveAndRenameGraph",
                "permanentNonReuse",
                "deletedAllowsReplacedBy",
                "replacedRequiresLiveReplacedBy",
                "sinceIsProjectDefinitionVersion",
                "sinceMustNotExceedProjectVersion",
            ],
        ),
        (
            "targetCanonicalKey",
            &[
                "source",
                "verbatim",
                "transformation",
                "caseFolding",
                "truncation",
                "translation",
                "adapterMayInventCanonicalId",
                "canonicalKeyConsumers",
            ],
        ),
        ("diagnostics", &["precedence", "semanticIdCodes"]),
    ] {
        keys(&ids[group], fields);
    }
    assert_eq!(ids["contractId"], "dev.lekalo.semantic-ids");
    assert_eq!(ids["version"], "0.2.16");
    assert_eq!(ids["closed"], true);
    assert_eq!(ids["releaseBinding"]["productCandidate"], "0.2.16");
    assert_eq!(ids["releaseBinding"]["versionsIndependent"], false);
    assert_eq!(
        ids["segment"]["pattern"],
        schema["$defs"]["segmentId"]["pattern"]
    );
    assert_eq!(
        ids["idClasses"]["symbolId"]["maxLength"],
        schema["$defs"]["symbolId"]["maxLength"]
    );
    for class in ["projectId", "moduleId"] {
        assert_eq!(
            canonical(&ids["idClasses"][class]["reserved"]),
            BTreeSet::from(["lekalo", "dev"])
        );
    }
    assert_eq!(
        canonical(&ids["kindNamespaces"]["tokens"]),
        BTreeSet::from([
            "scalar",
            "enum",
            "value_object",
            "entity",
            "command",
            "query",
            "policy",
            "event",
            "effect",
            "endpoint",
            "scenario",
            "target_binding",
        ])
    );
    assert_eq!(ids["identityHistory"]["scope"], "symbol-only");
    for (group, flags) in [
        (
            "identityHistory",
            &[
                ("projectAndModuleIdsImmutable", true),
                ("historicalIdsResolveAsLiveReferences", false),
            ][..],
        ),
        (
            "renameGraph",
            &[
                ("functional", true),
                ("acyclic", true),
                ("sourceMayBeLive", false),
                ("sourceMayBeTombstoned", false),
                ("directIncomingMustEqualRenamedFrom", true),
            ],
        ),
        (
            "tombstones",
            &[
                ("permanentNonReuse", true),
                ("unique", true),
                ("disjointFromLiveAndRenameGraph", true),
                ("deletedAllowsReplacedBy", false),
                ("replacedRequiresLiveReplacedBy", true),
            ],
        ),
        (
            "targetCanonicalKey",
            &[
                ("verbatim", true),
                ("caseFolding", false),
                ("truncation", false),
                ("translation", false),
                ("adapterMayInventCanonicalId", false),
            ],
        ),
        (
            "canonicalOrdering",
            &[
                ("completeDottedId", true),
                ("sourceOrderRequired", false),
                ("localeComparison", false),
            ],
        ),
    ] {
        for &(name, expected) in flags {
            assert_eq!(ids[group][name], expected, "{group}.{name}");
        }
    }
    assert_eq!(
        ids["renameGraph"]["convergence"]["requiredOnEveryConvergingEdge"],
        true
    );
    assert_eq!(ids["targetCanonicalKey"]["transformation"], "none");
    let ordering = &ids["canonicalOrdering"];
    assert_eq!(ordering["encoding"], "UTF-8");
    assert_eq!(ordering["comparisonUnit"], "unsigned-byte");
    assert_eq!(ordering["direction"], "ascending");
    assert_eq!(
        ids["diagnostics"]["precedence"],
        json!([
            "structure containment",
            "document parse and closed shape",
            "exact and uniform schema version",
            "ID grammar, class, and reserved IDs",
            "module and live-symbol uniqueness",
            "module qualification and kind namespace",
            "rename and tombstone registry",
            "live-only reference resolution",
            "named-type recursion"
        ])
    );
    let diagnostics = canonical(&ids["diagnostics"]["semanticIdCodes"]);
    assert_eq!(diagnostics.len(), 19);
    assert!(diagnostics
        .iter()
        .all(|code| code.starts_with("semantic-id.")));
    consumers(root, &ids["targetCanonicalKey"]["canonicalKeyConsumers"])?;
    Ok(ids)
}

fn consumers(root: &Path, consumers: &Value) -> Result<()> {
    keys(
        consumers,
        &["closed", "binding", "entries", "implementedSurfaces"],
    );
    assert_eq!(consumers["closed"], true);
    assert!(consumers["binding"]
        .as_str()
        .is_some_and(|text| text.contains("verbatim")));
    let expected = BTreeMap::from([
        ("context.capsule", "artifact"),
        ("generated-artifacts", "artifact"),
        ("impact", "command"),
        ("inspect", "command"),
        ("target-adapters", "adapter"),
        ("trace.manifest", "manifest"),
    ]);
    let entries = consumers["entries"]
        .as_array()
        .expect("canonical key consumers");
    assert_eq!(entries.len(), expected.len());
    let mut actual = BTreeMap::new();
    for entry in entries {
        keys(entry, &["kind", "name", "status"]);
        assert_eq!(entry["status"], "deferred");
        actual.insert(
            entry["name"].as_str().expect("consumer name"),
            entry["kind"].as_str().expect("consumer kind"),
        );
    }
    assert_eq!(actual, expected);
    let surfaces = consumers["implementedSurfaces"]
        .as_array()
        .expect("implemented canonical key surfaces");
    assert_eq!(surfaces.len(), 1);
    assert_eq!(surfaces[0]["name"], "model-checker");
    assert_eq!(surfaces[0]["status"], "implemented");
    let docs = fs::read_to_string(root.join("docs/semantic-ids.md"))?;
    let chapter = docs
        .split_once("## Target canonical keys")
        .expect("canonical-key documentation chapter")
        .1;
    let body = chapter
        .split("\n## ")
        .next()
        .expect("canonical-key documentation body");
    assert!(expected.keys().all(|name| body.contains(name)));
    let message = body.to_ascii_lowercase();
    assert!(message.contains("closed") && message.contains("verbatim"));
    Ok(())
}

pub(super) fn verify(
    root: &Path,
    manifest: &foundation_model::Manifest,
    bytes: &[u8],
) -> Result<(Value, usize)> {
    let source: Value = serde_json::from_slice(bytes)?;
    for edit in [
        |doc: &mut Value| {
            let duplicated = doc["fixtureSets"][0].clone();
            doc["fixtureSets"]
                .as_array_mut()
                .expect("fixture sets")
                .push(duplicated);
        },
        |doc: &mut Value| {
            doc["fixtureSets"][0]["schema"] = json!("unknown");
        },
        |doc: &mut Value| {
            doc["fixtureSets"][0]
                .as_object_mut()
                .expect("fixture set")
                .remove("fixtures");
        },
        |doc: &mut Value| {
            doc["fixtureSets"][0]["version"] = json!("0.2.15");
        },
    ] {
        let mut invalid = source.clone();
        edit(&mut invalid);
        assert!(foundation_model::Manifest::read(&serde_json::to_vec(&invalid)?).is_err());
    }
    let schema = model_schema(root, manifest)?;
    Ok((semantic_contract(root, &schema)?, 4))
}
