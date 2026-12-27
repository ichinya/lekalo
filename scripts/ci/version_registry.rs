use lekalo_ci::Result;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

const FAMILIES: &[&str] = &["model", "ir", "protocol"];
const HISTORY: &[&str] = &["1.1.0", "1.3.0", "1.3.1", "1.3.6"];

fn read(root: &Path, path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join(path))?)?)
}

fn expected_versions(version: &str, protocol: bool) -> Vec<&'static str> {
    if !protocol {
        let mut model = vec!["0.2.16", "0.8.0"];
        if version == "1.3.6" {
            model.push("1.3.6");
        }
        return model;
    }
    let mut list = vec!["0.3.2", "0.6.4", "0.8.0", "0.9.0", "0.9.1", "1.1.0"];
    if version != "1.1.0" {
        list.extend(["1.2.0", "1.3.0"]);
        if version != "1.3.0" {
            list.push("1.3.1");
        }
        list.push("1.4.0");
    }
    list
}

pub fn verify(root: &Path) -> Result<Vec<Value>> {
    let mut reports = Vec::new();
    for version in HISTORY {
        let registry = read(
            root,
            &format!(
                "crates/lekalo-core/src/versioning/contracts/version-registry.v{version}.json"
            ),
        )?;
        assert_eq!(registry["registry"], "dev.lekalo.version-registry");
        assert_eq!(&registry["registryVersion"], version);
        let families = registry["families"]
            .as_object()
            .ok_or("Missing registry families")?;
        assert_eq!(
            families.keys().map(String::as_str).collect::<Vec<_>>(),
            FAMILIES
        );
        let mut projection = Vec::new();
        for (name, family) in families {
            let properties = family.as_object().ok_or("Invalid registry family")?;
            let mut keys: Vec<_> = properties.keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(keys, ["aliases", "current", "migrations", "versions"]);
            assert_eq!(family["aliases"], json!([]));
            assert_eq!(family["migrations"], json!([]));
            let versions = family["versions"]
                .as_array()
                .ok_or("Missing family versions")?;
            let expected = expected_versions(version, name == "protocol");
            let actual: Vec<_> = versions
                .iter()
                .map(|value| value["version"].as_str().expect("version word"))
                .collect();
            assert_eq!(actual, expected);
            let current = match (name.as_str(), *version) {
                ("protocol", _) => "0.3.2",
                (_, "1.3.6") => "1.3.6",
                _ => "0.8.0",
            };
            assert_eq!(family["current"], current);
            let first = &versions[0];
            let last = versions.last().unwrap();
            assert_eq!(
                &family["current"],
                if name == "protocol" {
                    &first["version"]
                } else {
                    &last["version"]
                }
            );
            assert_eq!(first["state"], "supported");
            assert!(first["reason"]
                .as_str()
                .is_some_and(|reason| !reason.is_empty()));
            let projected_versions: Vec<_> = versions
                .iter()
                .map(|entry| {
                    let mut projection =
                        json!({"version": entry["version"], "state": entry["state"]});
                    if let Some(classification) = entry.get("classification") {
                        projection["classification"] = classification.clone();
                    }
                    projection
                })
                .collect();
            projection.push(json!({
                "family": name, "current": current, "min": first["version"], "max": last["version"],
                "aliases": [], "versions": projected_versions,
            }));
        }
        let suffix = if *version == "1.1.0" {
            String::new()
        } else {
            format!(".product-{version}")
        };
        let golden = read(
            root,
            &format!("tests/fixtures/versioning/compatibility{suffix}.golden.json"),
        )?;
        assert_eq!(
            golden,
            json!({"status": "valid", "registryVersion": version, "families": projection}),
            "{version} compatibility"
        );
        reports.push(json!({"ok": true, "version": version, "families": FAMILIES}));
    }
    Ok(reports)
}
