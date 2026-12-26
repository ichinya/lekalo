//! Evidence quality controls for the CLI conformance battery and installation tests.
mod evidence;
use evidence::{capabilities, entry, envelope, sha};
use serde_json::{json, Value};
use std::{env, io, process};

fn main() {
    let request: Value = serde_json::from_reader(io::stdin().lock()).unwrap();
    let mode = env::args().nth(1).unwrap_or_default();
    let adapter = json!({
        "id":"conformance-evidence","version":"1.0.0","digest":sha("conformance fixture")
    });
    let mut response = envelope(&request, &adapter);
    match request["operation"].as_str() {
        Some("describe") => {
            let targets: &[&str] = if mode == "targetless" {
                &[]
            } else {
                &["conformance-evidence"]
            };
            response["capabilities"] =
                capabilities(&adapter, "1.4.0", ["0.2.16", "0.8.0"], targets);
        }
        Some("scan") => {
            if mode == "targetless" && !request["target"].is_null() {
                eprintln!("the fixture scan must omit its target");
                process::exit(1);
            }
            let path = "src/conformance-evidence.txt";
            let native = "conformance-marker";
            let row = entry(path, "planner.task", "entity", "variable", native, None);
            let source = if mode == "bad-digest" {
                json!(sha("changed source"))
            } else {
                row["evidence"]["source_digest"].clone()
            };
            let subject = if mode == "bad-subject" {
                "missing"
            } else {
                native
            };
            let groups = if mode == "empty" {
                json!([])
            } else {
                json!([{
                    "family":"fixture-label","package_digest":sha("fixture package"),
                    "schema_digest":sha("fixture schema"),"coverage":"complete",
                    "facts":[{
                        "subject":subject,"key":"primary","references":{},
                        "sources":[{"path":path,"source_digest":source}], "payload":{"label":"fixture"}
                    }]
                }])
            };
            response["evidence"]["scan_profile_digest"] = json!(sha("fixture scan profile"));
            response["evidence"]["native_uncertainty"] = json!([]);
            response["result"] = json!({"entries":[row],"evidence_groups":groups});
        }
        _ => {
            eprintln!("unexpected conformance operation");
            process::exit(1);
        }
    }
    print!("{response}");
}
