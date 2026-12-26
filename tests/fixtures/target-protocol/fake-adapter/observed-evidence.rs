//! The entry document and the native program have independent launch pins.
mod evidence;
use evidence::{capabilities, entry, envelope, sha};
use serde_json::{json, Value};
use std::{env, fs, io};

fn main() {
    let mut args = env::args().skip(1);
    let path = args.next().expect("pinned entry document");
    let wire: Value = serde_json::from_str(&args.next().expect("scan settings")).unwrap();
    let version = args.next().expect("negotiated version");
    let request: Value = serde_json::from_reader(io::stdin().lock()).unwrap();
    let adapter = &wire["producer"];
    let mut response = envelope(&request, adapter);
    if request["operation"] == "describe" {
        let target = wire["target"].as_str().unwrap_or("evidence-demo");
        response["capabilities"] = capabilities(adapter, &version, ["0.8.0", "0.2.16"], &[target]);
    } else {
        let mut rows: Vec<[String; 5]> = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        if let Some(kind) = wire["root_kind"].as_str() {
            rows[0][2] = kind.to_owned();
        }
        if let Some(extra) = wire["extra_entries"].as_array() {
            for row in extra {
                rows.push(serde_json::from_value(row.clone()).unwrap());
            }
        }
        let mut entries = Vec::new();
        for [path, symbol, kind, family, native] in rows {
            let root = native == "root";
            let quality = if root { "high" } else { "exact" };
            let mut item = entry(
                &path,
                &format!("taskboard.{symbol}"),
                &kind,
                &family,
                &native,
                Some(quality),
            );
            item["evidence"]["references"] = if root {
                json!([{"target":"dependency","role":"reference","confidence":"high"}])
            } else {
                json!([])
            };
            entries.push(item);
        }
        response["evidence"]["scan_profile_digest"] = json!(sha("scan-profile"));
        response["evidence"]["native_uncertainty"] = json!([]);
        response["result"] = json!({"entries":entries});
        if version == "1.4.0" {
            if let Some(groups) = wire.get("groups") {
                response["result"]["evidence_groups"] = groups.clone();
            }
        }
    }
    print!("{response}");
}
