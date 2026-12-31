use crate::{assert_source_tokens, fixtures, schema_names};
use lekalo_contract_gates::{read_json, repository, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

const ROOT: &str = "tests/fixtures/expressions";
const SOURCE: &str = "crates/lekalo-core/src/expressions";
const SCHEMA: &str = "expressions.schema.v0.2.16.json";
const VERSION: &str = "lekalo/expressions/v0.2.16";
const NODE_OPS: &[&str] = &[
    "lit-bool",
    "lit-int",
    "lit-string",
    "lit-datetime",
    "lit-duration",
    "lit-set",
    "ref",
    "now",
    "eq",
    "ne",
    "lt",
    "le",
    "gt",
    "ge",
    "add",
    "sub",
    "mul",
    "div",
    "mod",
    "is-null",
    "not-null",
    "not",
    "in-set",
    "not-in-set",
    "and",
    "or",
    "if",
    "builtin",
];
const WIRE_REFUSALS: &[&str] = &[
    "bad-expression-id.json",
    "int-literal-bound.json",
    "target-readonly-scope.json",
    "unknown-builtin.json",
    "unknown-record-field.json",
    "unknown-top-field.json",
    "wrong-builtin-semantics.json",
    "wrong-identity.json",
];

fn declared_values(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .unwrap()
        .iter()
        .map(|member| member.as_str().unwrap())
}

fn schema_pins(schema: &Value) -> BTreeSet<&str> {
    let properties = &schema["properties"];
    assert_eq!(properties["schemaVersion"]["const"], VERSION);
    assert_eq!(
        properties["identity"]["const"],
        "dev.lekalo.expressions@0.2.16"
    );
    assert_eq!(schema["additionalProperties"], false);
    for member in [
        "schemaVersion",
        "identity",
        "attachmentRevision",
        "projectId",
        "modelRef",
        "irRef",
        "builtinSemantics",
        "expressions",
    ] {
        assert!(
            properties.get(member).is_some(),
            "missing expression wire field {member}"
        );
    }
    let definitions = schema["$defs"].as_object().unwrap();
    for family in ["expressionRecord", "node", "scalarLiteral", "exprType"] {
        assert!(
            definitions.contains_key(family),
            "missing expression definition {family}"
        );
    }
    assert_eq!(properties["expressions"]["maxItems"], 10_000);
    let binary = &definitions["binaryNode"]["properties"]["op"]["enum"];
    assert_eq!(
        declared_values(binary).collect::<BTreeSet<_>>(),
        ["eq", "ne", "lt", "le", "gt", "ge", "add", "sub", "mul", "div", "mod"]
            .into_iter()
            .collect()
    );

    let mut opcodes = BTreeSet::new();
    for definition in definitions.values() {
        let variants = definition
            .get("oneOf")
            .or_else(|| definition.get("anyOf"))
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        for node in std::iter::once(definition).chain(variants) {
            let op = &node["properties"]["op"];
            if let Some(name) = op["const"].as_str() {
                assert!(opcodes.insert(name), "repeated opcode {name}");
            }
            if let Some(options) = op.get("enum") {
                for name in declared_values(options) {
                    assert!(opcodes.insert(name), "repeated opcode {name}");
                }
            }
        }
    }
    assert_eq!(opcodes, NODE_OPS.iter().copied().collect());

    let integer = definitions["literalNode"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .find(|literal| literal["properties"]["op"]["const"] == "lit-int")
        .unwrap();
    let bounds = &integer["properties"]["value"];
    assert_eq!(bounds["minimum"], -9_007_199_254_740_991_i64);
    assert_eq!(bounds["maximum"], 9_007_199_254_740_991_i64);
    let scopes = declared_values(&definitions["scope"]["enum"]).collect::<BTreeSet<_>>();
    assert_eq!(
        scopes,
        ["input", "actor", "entity", "result"].into_iter().collect()
    );
    let builtins = declared_values(&definitions["builtinNode"]["properties"]["name"]["enum"])
        .collect::<BTreeSet<_>>();
    assert_eq!(builtins.len(), 15);
    builtins
}

fn has_now(node: &Value) -> bool {
    if let Some(fields) = node.as_object() {
        node["op"] == "now" || fields.values().any(has_now)
    } else {
        node.as_array()
            .is_some_and(|children| children.iter().any(has_now))
    }
}

fn vector_custody(planner: &Value, vectors: &[Value]) -> Result<usize> {
    let expressions: BTreeMap<_, _> = planner["expressions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| (record["id"].as_str().unwrap(), record))
        .collect();
    let mut ids = BTreeSet::new();
    let mut epoch = 0;
    for vector in vectors {
        let id = vector["id"].as_str().unwrap();
        assert!(ids.insert(id), "duplicate vector {id}");
        let expression = vector["expression"].as_str().unwrap();
        let declared = expressions
            .get(expression)
            .ok_or_else(|| format!("{id}: unknown expression {expression}"))?;
        if has_now(&declared["body"]) && vector.get("clock").is_none() {
            epoch += 1;
        }
    }
    Ok(epoch)
}

fn registry_pins() -> Result<(usize, usize)> {
    let registry = read_json("contracts/diagnostic-registry.v0.6.4.json")?;
    assert_eq!(registry["registry_version"], "0.6.4");
    let entries = registry["entries"].as_array().unwrap();
    let expected = [
        "input-invalid",
        "contract-invalid",
        "type-invalid",
        "complexity-limit",
        "builtin-unsupported",
        "eval-invalid",
        "binding-invalid",
        "diff-invalid",
        "export-limit",
    ];
    for (index, family) in expected.iter().enumerate() {
        let id = format!("expression.{family}");
        let entry = entries
            .iter()
            .find(|row| row["id"] == id)
            .ok_or_else(|| format!("missing registry rule {id}"))?;
        assert_eq!(entry["code"], format!("LEK-EXPR-{:03}", index + 1), "{id}");
        assert_eq!(entry["lifecycle"], "active", "{id}");
        assert_eq!(entry["default_severity"], "error", "{id}");
        assert_eq!(entry["category"], "semantic", "{id}");
    }
    Ok((entries.len(), expected.len()))
}

fn source_pins(builtins: &BTreeSet<&str>) -> Result<()> {
    for (file, required) in [
        (
            "version.rs",
            &[
                r#"FAMILY: &str = "dev.lekalo.expressions""#,
                r#"VERSION: &str = "0.2.16""#,
                r#"IDENTITY: &str = "dev.lekalo.expressions@0.2.16""#,
                r#"IR_IDENTITY: &str = "dev.lekalo.ir@0.2.16""#,
                r#"SCHEMA_VERSION: &str = "lekalo/expressions/v0.2.16""#,
                r#"VECTORS_SCHEMA_VERSION: &str = "lekalo/expressions/vectors/v0.2.16""#,
                r#"SUPPORT_SCHEMA_VERSION: &str = "lekalo/expressions/builtin-support/v0.2.16""#,
                r#"BUILTIN_SEMANTICS_VERSION: &str = "0.2.16""#,
                r#"CORE_CAPABILITY: &str = "expression.core""#,
                r#"BUILTIN_CAPABILITY_PREFIX: &str = "expression.builtin/""#,
                "MAX_EXPRESSIONS: usize = 10_000",
                "MAX_PARAMS: usize = 64",
                "MAX_DEPTH: usize = 12",
                "MAX_NODES: usize = 256",
                "MAX_OPERANDS: usize = 16",
                "MAX_SET_ITEMS: usize = 64",
                "MAX_LITERAL_BYTES: usize = 256",
                "MAX_INT: i64 = 9_007_199_254_740_991",
                "MAX_DURATION_SECONDS: i64 = 31_536_000_000",
                "MAX_VECTORS: usize = 10_000",
                "MAX_CANONICAL_BYTES: usize = 32 * 1024 * 1024",
            ][..],
        ),
        ("eval.rs", &["Clock", "clock"][..]),
        ("wire.rs", &["MAX_DEPTH", "unknown-field"][..]),
        (
            "typing.rs",
            &["expression.type-invalid", "expression.complexity-limit"][..],
        ),
    ] {
        assert_source_tokens(&format!("{SOURCE}/{file}"), required)?;
    }
    assert_source_tokens(
        "crates/lekalo-core/src/diagnostics/version.rs",
        &[
            r#"REGISTRY_VERSION: &str = "0.6.4""#,
            r#"REGISTRY_IDENTITY: &str = "dev.lekalo.diagnostic-registry@0.6.4""#,
        ],
    )?;
    let table = fs::read_to_string(repository().join(SOURCE).join("builtin.rs"))?;
    for builtin in builtins {
        assert!(
            table.contains(&format!("name: \"{builtin}\"")),
            "missing builtin {builtin}"
        );
    }
    let ast = fs::read_to_string(repository().join(SOURCE).join("ast.rs"))?;
    for forbidden in ["Call", "Loop", "While", "For(", "Eval", "Reflect"] {
        assert!(!ast.contains(forbidden), "forbidden AST shape {forbidden}");
    }
    for name in fixtures(SOURCE)? {
        let source = fs::read_to_string(repository().join(SOURCE).join(&name))?;
        for forbidden in ["std::fs", "std::net", "std::process", "Command::new"] {
            assert!(
                !source.contains(forbidden),
                "{name}: expression engine host access through {forbidden}"
            );
        }
    }
    Ok(())
}

pub fn verify() -> Result<Value> {
    let contract = read_json(&format!("contracts/{SCHEMA}"))?;
    let builtins = schema_pins(&contract);
    let schemas = schema_names(&[
        ("attachment", SCHEMA),
        ("vectors", "expressions-vectors.schema.v0.2.16.json"),
        ("support", "expressions-builtin-support.schema.v0.2.16.json"),
    ])?;
    let planner = read_json(&format!("{ROOT}/valid/planner.json"))?;
    schemas.validate("attachment", &planner)?;
    for name in WIRE_REFUSALS {
        let vector = read_json(&format!("{ROOT}/invalid/{name}"))?;
        schemas.rejects("attachment", &vector);
    }
    let semantic = fixtures(&format!("{ROOT}/invalid"))?
        .into_iter()
        .filter(|name| name.ends_with(".json") && !WIRE_REFUSALS.contains(&name.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(semantic.len(), 20, "semantic refusal coverage");
    for name in &semantic {
        let vector = read_json(&format!("{ROOT}/invalid/{name}"))?;
        schemas.validate("attachment", &vector)?;
    }
    let vectors = read_json(&format!("{ROOT}/vectors.json"))?;
    schemas.validate("vectors", &vectors)?;
    for name in ["full", "core-only"] {
        let support = read_json(&format!("{ROOT}/builtin-support/{name}.json"))?;
        schemas.validate("support", &support)?;
    }
    let vectors = vectors["vectors"].as_array().unwrap();
    let epoch = vector_custody(&planner, vectors)?;
    let (registry, rules) = registry_pins()?;
    source_pins(&builtins)?;
    Ok(json!({
        "ok": true, "validator": "boon", "schema": VERSION,
        "registryEntries": registry, "expressionRules": rules, "builtins": builtins.len(),
        "nodeOps": NODE_OPS.len(), "vectors": vectors.len(), "epochClockVectors": epoch,
        "invalidFixtures": WIRE_REFUSALS.len() + semantic.len(),
    }))
}
