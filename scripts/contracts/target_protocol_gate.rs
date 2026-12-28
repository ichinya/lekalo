use lekalo_contract_gates::{
    read_json_at, separate_pattern_assertions, unique_json, Contracts, Result, SchemaResource,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const FIXTURES: &str = "tests/fixtures/target-protocol";
const PROTOCOL: &str = "target-protocol.schema.v0.3.2.json";
const WIRE: &str = "wire-0.3.2";
const LINT_SCHEMAS: &[(&str, &str, &str)] = &[
    ("evidence-0.6.4", "ai-lint-evidence.schema.v0.6.4.json", ""),
    ("evidence-1.3.2", "ai-lint-evidence.schema.v1.3.2.json", ""),
    (
        "wire-1.1.0",
        "target-protocol.schema.v1.1.0.json",
        "#/$defs/LintEvidence",
    ),
    (
        "wire-1.3.1",
        "target-protocol.schema.v1.3.1.json",
        "#/$defs/LintEvidence",
    ),
];

const RESERVED: &str = r"(?:^|/)(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$)|\.(?:/|$)";
const CASED_RESERVED: &str = r"(?:^|/)(?:[cC][oO][nN]|[pP][rR][nN]|[aA][uU][xX]|[nN][uU][lL]|[cC][oO][mM][1-9]|[lL][pP][tT][1-9])(?:[./]|$)|\.(?:/|$)";
// Anchored positive patterns retain each generation's path alphabet and bounds.
// Dots at the end of a segment include the separately excluded dot segments.
const PATH_RULES: &[(&str, &str, &str)] = &[
    (
        r"^(?!.*(?:^|/)\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*$",
        r"^[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*$",
        r"\.(?:/|$)",
    ),
    (
        r"^(?!(?:.*[/])?(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*$",
        r"^[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*$",
        RESERVED,
    ),
    (
        r"^(?!(?:.*[/])?(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*(?:/\*\*)?$",
        r"^[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*(?:/\*\*)?$",
        RESERVED,
    ),
    (
        r"^(?!(?:.*[/])?(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
        r"^[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
        RESERVED,
    ),
    (
        r"^(?!(?:.*[/])?(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*(?:/\*\*)?$",
        r"^[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*(?:/\*\*)?$",
        RESERVED,
    ),
    (
        r"^(?!.*(?:^|/)\.{1,2}(?:/|$))(?!.*\.(?:/|$))[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
        r"^[a-z0-9._][a-z0-9._-]{0,63}(?:/[a-z0-9._][a-z0-9._-]{0,63})*$",
        r"\.(?:/|$)",
    ),
    (
        r"^(?!(?:.*[/])?(?:[cC][oO][nN]|[pP][rR][nN]|[aA][uU][xX]|[nN][uU][lL]|[cC][oO][mM][1-9]|[lL][pP][tT][1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[A-Za-z0-9._][A-Za-z0-9._-]{0,63}(?:/[A-Za-z0-9._][A-Za-z0-9._-]{0,63})*$",
        r"^[A-Za-z0-9._][A-Za-z0-9._-]{0,63}(?:/[A-Za-z0-9._][A-Za-z0-9._-]{0,63})*$",
        CASED_RESERVED,
    ),
    (
        r"^(?!(?:.*[/])?(?:[cC][oO][nN]|[pP][rR][nN]|[aA][uU][xX]|[nN][uU][lL]|[cC][oO][mM][1-9]|[lL][pP][tT][1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))[A-Za-z0-9._][A-Za-z0-9._-]{0,63}(?:/[A-Za-z0-9._][A-Za-z0-9._-]{0,63})*(?:/\*\*)?$",
        r"^[A-Za-z0-9._][A-Za-z0-9._-]{0,63}(?:/[A-Za-z0-9._][A-Za-z0-9._-]{0,63})*(?:/\*\*)?$",
        CASED_RESERVED,
    ),
];

const GATE: &str = "target-protocol";

fn failure(reason: &str, detail: &str) -> Box<dyn std::error::Error> {
    json!({"ok": false, "gate": GATE, "reason": reason, "detail": detail})
        .to_string()
        .into()
}

fn check(condition: bool, reason: &str, detail: &str) -> Result<()> {
    if !condition {
        return Err(failure(reason, detail));
    }
    Ok(())
}

pub(super) fn wire_resource<'a>(
    root: &Path,
    name: &'a str,
    file: &str,
) -> Result<SchemaResource<'a>> {
    let mut resource = SchemaResource::read(root, name, file, None)?;
    separate_pattern_assertions(&mut resource.document, PATH_RULES);
    Ok(resource)
}

fn schemas(root: &Path) -> Result<Contracts> {
    let registrations = [
        (WIRE, PROTOCOL, ""),
        ("path", PROTOCOL, "#/$defs/logicalPath"),
        ("scope", PROTOCOL, "#/$defs/scope"),
    ];
    let resources = registrations
        .iter()
        .chain(LINT_SCHEMAS)
        .map(|&(name, file, fragment)| {
            let mut resource = wire_resource(root, name, file)?;
            resource.fragment = fragment;
            Ok(resource)
        })
        .collect::<Result<Vec<_>>>()?;
    Contracts::compile(resources)
}

#[derive(Deserialize)]
struct ErrorCode {
    name: String,
    unit: String,
    repeat: usize,
    valid: bool,
}

#[derive(Deserialize)]
struct Scope {
    value: String,
    path: bool,
    scope: bool,
}

fn check_vectors(root: &Path, schemas: &Contracts) -> Result<()> {
    let errors: Vec<ErrorCode> = serde_json::from_value(read_json_at(
        root,
        &format!("{FIXTURES}/error-code-vectors.json"),
    )?)?;
    let mut response = read_json_at(root, &format!("{FIXTURES}/valid/describe-response.json"))?;
    response
        .as_object_mut()
        .ok_or("expected target describe response")?
        .shift_remove("capabilities");
    response["status"] = json!("error");
    for vector in errors {
        response["error"] = json!({"class":"invalid", "code":vector.unit.repeat(vector.repeat), "message":"owned synthetic error"});
        check(
            schemas.validate(WIRE, &response).is_ok() == vector.valid,
            "error-code-parity",
            &vector.name,
        )?;
    }
    let vectors: Vec<Scope> = serde_json::from_value(read_json_at(
        root,
        &format!("{FIXTURES}/scope-grammar.json"),
    )?)?;
    for vector in vectors {
        let value = Value::String(vector.value);
        for (field, expected) in [("path", vector.path), ("scope", vector.scope)] {
            check(
                schemas.validate(field, &value).is_ok() == expected,
                "scope-parity",
                &format!("{field}: {value}"),
            )?;
        }
    }
    for field in ["path", "scope"] {
        check(
            schemas
                .validate(field, &Value::String("x".repeat(64)))
                .is_ok()
                && schemas
                    .validate(field, &Value::String("x".repeat(65)))
                    .is_err(),
            "scope-bound",
            field,
        )?;
    }
    Ok(())
}

fn check_lint_paths(root: &Path, schemas: &Contracts) -> Result<()> {
    let mut evidence = read_json_at(root, "tests/fixtures/ai-lint-evidence/golden/evidence.json")?;
    let legacy: &[&str] = &["evidence-0.6.4", "wire-1.1.0", "wire-1.3.1"];
    let successor: &[&str] = &["evidence-1.3.2", "wire-1.3.1"];
    let overlong = "A".repeat(65);
    let cases = [
        ("0.6.4", "src/service.src", legacy),
        ("0.6.4", "src/Service.src", &[]),
        ("1.3.2", "src/service.src", successor),
        ("1.3.2", "src/Service.src", successor),
        ("1.3.2", ".Generated/Service.src", successor),
        ("1.3.2", "../Service.src", &[]),
        ("1.3.2", "/src/Service.src", &[]),
        ("1.3.2", "src/Service.", &[]),
        ("1.3.2", "src/Con.src", &[]),
        ("1.3.2", overlong.as_str(), &[]),
    ];
    for (version, path, expected) in cases {
        evidence["schemaVersion"] = json!(format!("lekalo/ai-lint-evidence/v{version}"));
        evidence["identity"] = json!(format!("dev.lekalo.ai-lint-evidence@{version}"));
        evidence["sources"][0]["path"] = json!(path);
        for (name, _, _) in LINT_SCHEMAS {
            check(
                schemas.validate(name, &evidence).is_ok() == expected.contains(name),
                "lint-source-path",
                &format!("{name} with evidence {version} {path}"),
            )?;
        }
    }
    Ok(())
}

fn check_duplicate_lexer() -> Result<()> {
    for control in [
        r#"{"a":1,"a":2}"#,
        r#"{"a":1,"\u0061":2}"#,
        r#"{"nested":{"a":1,"\u0061":2}}"#,
    ] {
        check(
            unique_json::parse(control)
                .is_err_and(|error| error.to_string().contains("duplicate object key")),
            "duplicate-control",
            "decoded duplicate was lost",
        )?;
    }
    check(
        unique_json::parse(r#"{"a":{"b":1},"c":{"b":2}}"#).is_ok(),
        "duplicate-control",
        "distinct objects collided",
    )
}

fn read_cases(root: &Path, folder: &str) -> Result<Vec<String>> {
    let mut filenames = Vec::new();
    for entry in fs::read_dir(root.join(FIXTURES).join(folder))? {
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| "non-UTF-8 target fixture name")?;
        if name.ends_with(".json") && !name.ends_with(".expect.json") {
            filenames.push(name);
        }
    }
    filenames.sort_unstable();
    Ok(filenames)
}

fn invalid_case(root: &Path, name: &str, rule_id: &regex::Regex) -> Result<()> {
    let stem = name
        .strip_suffix(".json")
        .ok_or("expected a target fixture JSON filename")?;
    let expectation = read_json_at(root, &format!("{FIXTURES}/invalid/{stem}.expect.json"))
        .map_err(|_| "missing or unparseable .expect.json")?;
    if !expectation["rule"]
        .as_str()
        .is_some_and(|rule| rule_id.is_match(rule))
    {
        return Err(format!("bad rule: {}", expectation["rule"]).into());
    }
    if !expectation["detail"]
        .as_str()
        .is_some_and(|detail| (1..=128).contains(&detail.encode_utf16().count()))
    {
        return Err(format!("bad detail: {}", expectation["detail"]).into());
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let schemas = schemas(root)?;
    check_vectors(root, &schemas)?;
    check_lint_paths(root, &schemas)?;
    check_duplicate_lexer()?;
    let rule_id = regex::Regex::new(r"^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$")?;
    let mut goldens = 0;
    let mut invalid = 0;
    let mut contextual = 0;
    let mut failures = Vec::new();
    for folder in ["invalid", "valid"] {
        for name in read_cases(root, folder)? {
            let case = format!("{folder}/{name}");
            let raw = fs::read_to_string(root.join(FIXTURES).join(&case))?;
            let value = match unique_json::parse(&raw) {
                Ok(value) => value,
                Err(error) => {
                    failures.push(json!({"case":case, "detail":error.to_string()}));
                    continue;
                }
            };
            if folder == "valid" {
                goldens += 1;
                if let Err(error) = schemas.validate(WIRE, &value) {
                    failures.push(json!({"case":case, "detail":format!("schema: {error}")}));
                    continue;
                }
                let mut canonical = value;
                canonical.sort_all_objects();
                if raw.ends_with('\n') {
                    failures.push(json!({"case":case, "detail":"trailing LF"}));
                } else if serde_json::to_string(&canonical)? != raw {
                    failures
                        .push(json!({"case":case, "detail":"bytes are not the canonical form"}));
                }
            } else {
                invalid += 1;
                if let Err(error) = invalid_case(root, &name, &rule_id) {
                    failures.push(json!({"case":case, "detail":error.to_string()}));
                    continue;
                }
                // The runtime conformance gate owns contextual refusals.
                contextual += usize::from(schemas.validate(WIRE, &value).is_ok());
            }
        }
    }
    check(goldens > 0, "no-goldens", "the valid/ directory is empty")?;
    check(
        invalid > 0,
        "no-invalid-vectors",
        "the invalid/ directory is empty",
    )?;
    if !failures.is_empty() {
        return Err(json!({"ok":false, "gate":GATE, "failures":failures})
            .to_string()
            .into());
    }
    Ok(json!({
        "ok": true, "gate": GATE, "validator": "boon", "goldens": goldens,
        "invalidVectors": invalid, "schemaAcceptedContextualVectors": contextual,
        "runtimeGate": "cargo test -p lekalo-kernel --lib target_protocol_conformance --locked",
    }))
}
