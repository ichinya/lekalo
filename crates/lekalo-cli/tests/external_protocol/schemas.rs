//! Exercise published wire contracts, independently of CLI deserialization.
use super::*;

fn schema(name: &str) -> Value {
    read(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../contracts")
            .join(name),
    )
}

fn definition(kind: &str) -> jsonschema::Validator {
    let mut root = schema("external-runtime.schema.v1.json");
    root["$ref"] = json!(format!("#/$defs/{kind}"));
    jsonschema::validator_for(&root).unwrap()
}

pub(super) fn platform(version: &str) -> jsonschema::Validator {
    jsonschema::validator_for(&schema(&format!(
        "runtime-platform-lock.schema.v{version}.json"
    )))
    .unwrap()
}

#[test]
fn platform_locks_require_at_least_one_platform() {
    let empty = json!({"schema":"lekalo/runtime-lock/v3",
        "config_digest": format!("sha256:{}","a".repeat(64)), "platforms":{}});
    for version in ["1.3.1", "1.3.8"] {
        assert!(!platform(version).is_valid(&empty), "{version}");
    }
}

#[test]
fn config_and_wire_shapes_are_open_to_unknown_providers() {
    let config = definition("config");
    let mut unknown = json!({"schema":"lekalo/runtime-config/v1","components":{
        "unknown":{"path":"src","runtime":"gh/anybody/never-seen-language","rules":["gh/another/portable-rules"]}}});
    config.validate(&unknown).unwrap();
    unknown["components"]["unknown"]["language"] = json!("must-not-be-registered");
    assert!(!config.is_valid(&unknown));
    config.validate(&json!({"schema":"lekalo/runtime-config/v1","services":{"sql":"gh/ichinya/lekalo-sql"}})).unwrap();
    assert!(!config.is_valid(&json!({"schema":"lekalo/runtime-config/v1"})));

    definition("description").validate(&json!({
        "id":"example","version":"1.0.0","rules_api":["lekalo/contract-rules/v1"],
        "capabilities":["http.routes/v1"],"operations":["check"],"binding_apis":["php.static-router/v1"]
    })).unwrap();
    let result = definition("result");
    result
        .validate(&json!({"state":"complete","facts":{}}))
        .unwrap();
    assert!(!result.is_valid(&json!({"state":"partial","facts":{}})));
    assert!(!definition("response").is_valid(&json!({
        "protocol":"lekalo/runtime/v99","request_id":format!("sha256:{}","a".repeat(64)),"result":{}
    })));
}

#[test]
fn manifest_fields_are_scoped_to_the_package_kind() {
    let manifest = definition("manifest");
    let mut runtime = json!({"schema":"lekalo/package/v1","id":"runtime","version":"1.0.0",
        "kind":"runtime","files":["main"]});
    assert!(!manifest.is_valid(&runtime), "missing entry");
    runtime["command"] = json!(["provider", "main"]);
    manifest.validate(&runtime).unwrap();
    let mut invalid = runtime.clone();
    invalid["dependencies"] = json!([{"id":"base","source":"path:base"}]);
    assert!(!manifest.is_valid(&invalid));
    invalid = runtime.clone();
    invalid["compatibility"] = json!({"bindings":["x"]});
    assert!(!manifest.is_valid(&invalid));

    let mut rules = json!({"schema":"lekalo/package/v1","id":"rules","version":"1.0.0",
        "kind":"rules","files":["rules.json"],"rules":"rules.json"});
    manifest.validate(&rules).unwrap();
    let mut compatible = rules.clone();
    compatible["compatibility"] = json!({"runtimes":[{"id":"lekalo-php","version":">=0.3.0"}],
        "bindings":["php.static-router/v1"]});
    manifest.validate(&compatible).unwrap();
    let mut dependent = rules.clone();
    dependent["dependencies"] = json!([{"id":"base",
        "source":format!("gh/example/base#{}","a".repeat(40)),"version":">=1.0.0"}]);
    manifest.validate(&dependent).unwrap();

    let assets = json!({"linux-x86_64":{"url":"https://github.com/example/rt/releases/download/v1/rt",
        "sha256":format!("sha256:{}","a".repeat(64)),"path":"bin/rt"}});
    runtime["command"] = json!(["$asset"]);
    runtime["files"] = json!(["README.md"]);
    runtime["assets"] = assets.clone();
    manifest.validate(&runtime).unwrap();
    rules["assets"] = assets;
    assert!(!manifest.is_valid(&rules));

    let mut evidence = json!({"schema":"lekalo/package/v1","id":"example-evidence","version":"0.2.0",
        "kind":"evidence","files":["payload.schema.json"]});
    manifest.validate(&evidence).unwrap();
    evidence["files"] = json!(["payload.schema.json", "bindings.json"]);
    manifest.validate(&evidence).unwrap();
    evidence["files"] = json!(["bindings.json"]);
    assert!(!manifest.is_valid(&evidence));
    evidence["files"] = json!(["payload.schema.json"]);
    evidence["command"] = json!(["provider"]);
    assert!(!manifest.is_valid(&evidence));
}
