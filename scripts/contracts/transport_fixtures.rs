// Independent projection for the authored HTTP fixtures. The core suite
// compares its runtime projection to these bytes.
use lekalo_contract_gates::{read_json_at, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::{env, fs};

const FIXTURE: &str = "tests/fixtures/transport-http";
const NAMESPACES: &[&str] = &["go", "laravel", "node", "rust"];

fn string<'a>(document: &'a Value, key: &str) -> Result<&'a str> {
    document[key]
        .as_str()
        .ok_or_else(|| format!("missing text field {key}").into())
}

fn selected(document: &Value, fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|&key| {
            document
                .get(key)
                .map(|value| (key.to_owned(), value.clone()))
        })
        .collect()
}

fn projected_rows(document: &Value, field: &str, keys: &[&str]) -> Result<Vec<Value>> {
    let rows = document[field]
        .as_array()
        .ok_or_else(|| format!("missing array {field}"))?;
    Ok(rows
        .iter()
        .map(|row| Value::Object(selected(row, keys)))
        .collect())
}

fn upper_first(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .into_iter()
        .flat_map(char::to_uppercase)
        .chain(chars)
        .collect()
}

fn operation_id(binding: &Value, endpoint: &str) -> String {
    if let Some(id) = binding["operationId"].as_str() {
        return id.to_owned();
    }
    let mut parts = endpoint.split('.');
    let mut name = parts.next().unwrap().to_owned();
    for word in parts.flat_map(|part| part.split('_')) {
        name.push_str(&upper_first(word));
    }
    name
}

fn handler(namespace: &str, project: &str, endpoint: &str, invokes: &str) -> String {
    let module = endpoint.split('.').next().unwrap();
    let name = invokes.rsplit('.').next().unwrap();
    match namespace {
        "laravel" => {
            let root: String = project
                .split(|c: char| !c.is_ascii_alphanumeric())
                .map(upper_first)
                .collect();
            format!("{root}/{module}/{name}Controller")
        }
        "go" => format!("{module}.{name}Handler"),
        "rust" => format!("{module}::{name}Route"),
        "node" => format!("{module}/{name}.handler"),
        _ => unreachable!("fixture namespace"),
    }
}

fn body(parent: &Value) -> Result<Option<Value>> {
    parent
        .get("body")
        .map(|body| {
            let mut fields = selected(body, &["mode"]);
            if body.get("fields").is_some() {
                fields.insert(
                    "fields".into(),
                    json!(projected_rows(
                        body,
                        "fields",
                        &["name", "field", "required"]
                    )?),
                );
            }
            Ok(Value::Object(fields))
        })
        .transpose()
}

fn route_headers(binding: &Value) -> Result<Vec<String>> {
    let mut headers = Vec::new();
    if let Some(key) = binding.get("idempotency") {
        let requirement = if key["required"] == true {
            "required"
        } else {
            "optional"
        };
        headers.push(format!("{}:{requirement}", string(key, "header")?));
    }
    if let Some(correlation) = binding.get("correlation") {
        let mut names = correlation["headers"]
            .as_array()
            .ok_or("missing correlation headers")?
            .iter()
            .map(|name| name.as_str().ok_or("invalid correlation header"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        names.sort_unstable();
        headers.push(format!("correlation:{}", names.join(",")));
    }
    headers.sort_unstable();
    Ok(headers)
}

fn route(namespace: &str, project: &str, binding: &Value, symbol: &Value) -> Result<Value> {
    let endpoint = string(binding, "endpoint")?;
    let invokes = string(symbol, "invokes")?;
    let params = if binding["params"].is_null() {
        Vec::new()
    } else {
        projected_rows(
            binding,
            "params",
            &["name", "in", "field", "required", "style"],
        )?
    };
    let mut decode = json!({"params": params});
    if let Some(body) = body(binding)? {
        decode["body"] = body;
    }
    let mut success = json!({"status": binding["success"]["status"]});
    if let Some(body) = body(&binding["success"])? {
        success["body"] = body;
    }
    let mut encode = json!({"success": success});
    if let Some(defaults) = binding.get("errorDefaults") {
        encode["errorDefaults"] = defaults.clone();
    }
    if binding.get("errors").is_some() {
        encode["errors"] = json!(projected_rows(binding, "errors", &["error", "status"])?);
    }
    let mut route = json!({
        "operationId": operation_id(binding, endpoint),
        "method": symbol["method"], "pathTemplate": symbol["path"], "invokes": invokes,
        "handler": handler(namespace, project, endpoint, invokes), "decode": decode, "encode": encode,
    });
    if let Some(auth) = binding.get("auth") {
        route["security"] = Value::Object(selected(auth, &["actor", "schemes", "policyRef"]));
    }
    let headers = route_headers(binding)?;
    if !headers.is_empty() {
        route["headers"] = json!(headers);
    }
    route.as_object_mut().unwrap().extend(selected(
        binding,
        &[
            "pagination",
            "rateLimit",
            "cache",
            "apiVersion",
            "capabilities",
        ],
    ));
    Ok(route)
}

pub(super) fn generate(check: bool) -> Result<()> {
    let root = env::current_dir()?.join(FIXTURE);
    let attachment = read_json_at(&root, "valid/planner.transport.json")?;
    let bindings = read_json_at(&root, "project/lekalo/modules/planner/bindings.yaml")?;
    let symbols: BTreeMap<_, _> = bindings["definitions"]
        .as_array()
        .ok_or("missing definitions")?
        .iter()
        .filter(|definition| definition["kind"] == "endpoint")
        .map(|definition| Ok((string(definition, "id")?, definition)))
        .collect::<Result<_>>()?;
    let mut endpoints = attachment["endpoints"]
        .as_array()
        .ok_or("missing fixture endpoints")?
        .iter()
        .map(|binding| Ok((string(binding, "endpoint")?, binding)))
        .collect::<Result<Vec<_>>>()?;
    endpoints.sort_by_key(|(id, _)| *id);
    let project = string(&attachment, "projectId")?;
    let generated = NAMESPACES
        .iter()
        .map(|namespace| {
            let routes: Vec<_> = endpoints
                .iter()
                .map(|(endpoint, binding)| {
                    let symbol = symbols
                        .get(endpoint)
                        .ok_or_else(|| format!("unresolved endpoint {endpoint}"))?;
                    route(namespace, project, binding, symbol)
                })
                .collect::<Result<_>>()?;
            let mut surface = json!({
                "namespace": namespace, "projectId": project, "wire": attachment["wire"]["dialect"],
                "errorEnvelope": attachment["defaults"]["errorEnvelope"], "routes": routes,
            });
            surface.sort_all_objects();
            let path = root.join(format!("projected/{namespace}/{namespace}.expect.json"));
            Ok((path, serde_json::to_string(&surface)?))
        })
        .collect::<Result<Vec<_>>>()?;
    for (path, bytes) in generated {
        if check {
            if fs::read(&path)? != bytes.as_bytes() {
                return Err(format!("{}: projection golden drift", path.display()).into());
            }
            println!("{}", json!({"checked": path, "bytes": bytes.len()}));
        } else {
            fs::write(&path, &bytes)?;
            println!("{}", json!({"written": path, "bytes": bytes.len()}));
        }
    }
    Ok(())
}
