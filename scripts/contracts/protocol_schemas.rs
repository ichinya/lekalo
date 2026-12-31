mod adoption_gate;
mod adoption_schemas;
mod ai_lint_evidence_gate;
mod ai_lint_fixture;
mod ai_lint_gate;
mod architecture_profile_gate;
mod architecture_profile_schema;
mod context_successor;
mod coupling_fixtures;
mod coupling_gate;
mod coupling_schemas;
mod framework_lift_executor;
mod framework_lift_fixtures;
mod framework_lift_gate;
mod framework_lift_outcomes_gate;
mod framework_lift_schemas;
mod framework_lift_tokens_gate;
mod framework_lift_v11_gate;
mod golden_publication;
mod lint_schemas;
mod managed_gate;
mod managed_schemas;
mod mcp_boundaries;
mod mcp_contract_gate;
mod mcp_notifications;
mod mcp_process;
mod mcp_schemas;
mod mcp_stdio_gate;
mod mcp_stdio_policy;
mod mcp_union_gate;
mod metrics_schemas;
mod module_api_fixtures;
mod module_api_gate;
mod portability_fixtures;
mod portability_gate;
mod protocol_native;
mod protocol_predecessors;
mod protocol_scans;
mod target_protocol_gate;
mod transport_fixtures;
mod waiver_gate;
mod waiver_producer_gate;
mod watch_contract_gate;
mod watch_schemas;

use lekalo_contract_gates::{managed_fixture, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;
use std::process::ExitCode;

const DIALECT: &str = "https://json-schema.org/draft/2020-12/schema";

fn read(path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn save(path: &str, value: &Value, check: bool) -> Result<()> {
    save_bytes(path, &(serde_json::to_string_pretty(value)? + "\n"), check)
}

fn save_bytes(path: &str, bytes: &str, check: bool) -> Result<()> {
    if check {
        if fs::read(Path::new(path))? != bytes.as_bytes() {
            return Err(format!("{path}: generated schema drift").into());
        }
    } else {
        fs::write(path, bytes)?;
    }
    Ok(())
}

fn target(version: &str) -> String {
    format!("contracts/target-protocol.schema.v{version}.json")
}

fn successor(predecessor: &str, version: &str, note: &str) -> Result<Value> {
    let mut document = read(&target(predecessor))?;
    document["$id"] = json!(format!(
        "https://dev.lekalo/target-protocol.schema.v{version}.json"
    ));
    let description = document["description"]
        .as_str()
        .expect("target protocol description");
    document["description"] = json!(format!("{description} {note}"));
    document["$defs"]["protocolVersion"] = json!({"const": version});
    Ok(document)
}

fn reference(name: &str) -> Value {
    json!({"$ref": format!("#/$defs/{name}")})
}

fn referenced_defs(shape: &Value, definitions: &Value) -> Result<Map<String, Value>> {
    fn visit(shape: &Value, definitions: &Value, selected: &mut Map<String, Value>) -> Result<()> {
        match shape {
            Value::Array(values) => {
                for item in values {
                    visit(item, definitions, selected)?;
                }
            }
            Value::Object(object) => {
                if let Some(name) = object
                    .get("$ref")
                    .and_then(Value::as_str)
                    .and_then(|path| path.strip_prefix("#/$defs/"))
                {
                    if !selected.contains_key(name) {
                        let definition = definitions
                            .get(name)
                            .ok_or_else(|| format!("Unknown schema definition: {name}"))?;
                        selected.insert(name.to_owned(), definition.clone());
                        visit(definition, definitions, selected)?;
                    }
                }
                for value in object.values() {
                    visit(value, definitions, selected)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    let mut selected = Map::new();
    visit(shape, definitions, &mut selected)?;
    Ok(selected)
}

fn digest() -> Value {
    json!({"type": "string", "pattern": "^sha256:[a-f0-9]{64}$"})
}

fn strings(value: &mut Value, replace: &impl Fn(&str) -> Option<String>) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(|value| strings(value, replace)),
        Value::Object(object) => object
            .values_mut()
            .for_each(|value| strings(value, replace)),
        Value::String(value) => {
            if let Some(replacement) = replace(value) {
                *value = replacement;
            }
        }
        _ => {}
    }
}

fn object(properties: Value) -> Value {
    let required: Vec<_> = properties.as_object().unwrap().keys().collect();
    json!({"type": "object", "additionalProperties": false, "required": required, "properties": properties})
}

fn run() -> Result<Option<Value>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args == [managed_fixture::ARG] {
        return managed_fixture::inspect().map(Some);
    }
    if let [command, target, runtime, mode] = args.as_slice() {
        if command == "ai-lint-adapter" && matches!(mode.as_str(), "--check" | "--write-goldens") {
            return ai_lint_gate::adapter::verify(target, runtime, mode == "--write-goldens")
                .map(Some);
        }
    }
    if let [command, family, mode] = args.as_slice() {
        let write = mode == "--write-goldens";
        if write || mode == "--check" {
            match command.as_str() {
                "ai-lint-gate" => return ai_lint_gate::verify(family, write).map(Some),
                "framework-lift-gate" if !write => {
                    return framework_lift_gate::verify(&std::env::current_dir()?, family).map(Some)
                }
                "waiver-gate" => return waiver_gate::verify(family, write).map(Some),
                _ => {}
            }
        }
    }
    let [family, mode] = args.as_slice() else {
        return Err("Usage: protocol-schema-tool <family> --check|--write".into());
    };
    if family == "framework-lift-fixtures" && matches!(mode.as_str(), "--write" | "--result") {
        framework_lift_fixtures::generate(mode == "--result")?;
        return Ok(None);
    }
    if family == "architecture-profile-gate"
        && matches!(mode.as_str(), "--check" | "--write-goldens")
    {
        return architecture_profile_gate::verify(
            &std::env::current_dir()?,
            mode == "--write-goldens",
        )
        .map(Some);
    }
    let check = match mode.as_str() {
        "--check" => true,
        "--write" => false,
        _ => return Err(format!("Unknown schema mode: {mode}").into()),
    };
    match family.as_str() {
        "adoption-gate" if check => {
            return adoption_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "adoption" => {
            let report = adoption_schemas::generate(&std::env::current_dir()?, check)?;
            if check {
                return Ok(Some(report));
            }
            println!("{}", serde_json::to_string_pretty(&report)?);
            return Ok(None);
        }
        "architecture-profile" => {
            let artifacts =
                architecture_profile_schema::generate(&std::env::current_dir()?, check)?;
            return Ok(Some(json!({"ok":true,"artifacts":artifacts,"mode":mode})));
        }
        "ai-lint" => protocol_predecessors::ai_lint(check)?,
        "ai-lint-contracts" => lint_schemas::ai_lint(check)?,
        "coupling" => return coupling_schemas::generate(check).map(Some),
        "coupling-fixtures" if !check => return coupling_fixtures::generate().map(Some),
        "coupling-gate" if check => {
            return coupling_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "framework-lift" => framework_lift_schemas::base(check)?,
        "framework-lift-v11" => return framework_lift_schemas::successor(check).map(Some),
        "framework-lift-v11-gate" if check => return framework_lift_v11_gate::verify().map(Some),
        "framework-lift-gate" if check => {
            return framework_lift_gate::verify(&std::env::current_dir()?, "all").map(Some)
        }
        "managed" => return managed_schemas::generate(&std::env::current_dir()?, check).map(Some),
        "managed-gate" if check => {
            return managed_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "context-successor" if check => {
            return context_successor::verify(&std::env::current_dir()?).map(Some)
        }
        "module-api-fixtures" if !check => return module_api_fixtures::goldens().map(Some),
        "module-api-gate" if check => {
            return module_api_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "module-mapping-fixtures" if !check => return module_api_fixtures::mapping().map(Some),
        "mcp" => return mcp_schemas::generate(check).map(Some),
        "mcp-boundaries" if check => {
            return mcp_boundaries::verify(&std::env::current_dir()?).map(Some)
        }
        "mcp-gate" if check => {
            return mcp_contract_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "mcp-notifications" if check => {
            return mcp_notifications::verify(&std::env::current_dir()?).map(Some)
        }
        "mcp-stdio" if check => return mcp_stdio_gate::verify(&std::env::current_dir()?).map(Some),
        "mcp-union" if check => return mcp_union_gate::verify(&std::env::current_dir()?).map(Some),
        "metrics-export" => return metrics_schemas::generate(check).map(Some),
        "portability-fixtures" => {
            return portability_fixtures::generate(&std::env::current_dir()?, check).map(Some)
        }
        "portability-gate" if check => {
            return portability_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "waiver-contracts" => lint_schemas::waivers(check)?,
        "transport-fixtures" => transport_fixtures::generate(check)?,
        "watch" => protocol_predecessors::watch(check)?,
        "watch-contracts" => watch_schemas::generate(check)?,
        "watch-gate" if check => return watch_contract_gate::verify().map(Some),
        "target-protocol-gate" if check => {
            return target_protocol_gate::verify(&std::env::current_dir()?).map(Some)
        }
        "public-scan" => protocol_scans::public_scan(check)?,
        "native-protocol" => protocol_native::protocol(check)?,
        "native-contracts" => protocol_native::contracts(check)?,
        "node-tool-contracts" => protocol_native::node_tools(check)?,
        "native-symbols" => return protocol_scans::native_symbols(check).map(Some),
        "http-scan" => return protocol_scans::http_scan(check).map(Some),
        _ => return Err(format!("Unknown schema family: {family}").into()),
    }
    Ok(None)
}

fn main() -> ExitCode {
    match run() {
        Ok(report) => {
            if let Some(report) = report {
                println!("{report}");
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
