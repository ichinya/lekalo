use crate::{fixtures, foundation_format::copy_fixture, schema_names};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, read_json, repository, Contracts, Result,
};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const ROOT: &str = "tests/fixtures/diff/cases";
const CLASS_ORDER: &[&str] = &[
    "unknown",
    "data-loss-risk",
    "storage-migration-required",
    "wire-breaking",
    "source-breaking",
    "behavioral",
    "target-specific",
    "additive",
];
const BREAKING: &[&str] = &[
    "data-loss-risk",
    "storage-migration-required",
    "wire-breaking",
    "source-breaking",
];

fn array<'a>(document: &'a Value, key: &str) -> &'a [Value] {
    document[key].as_array().unwrap()
}

fn subject(value: &Value) -> (&str, &str, &str) {
    (
        value["family"].as_str().unwrap(),
        value["id"].as_str().unwrap(),
        value["member"].as_str().unwrap_or_default(),
    )
}

fn digest(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|hex| {
            hex.len() == 64
                && hex
                    .bytes()
                    .all(|byte| matches!(byte,b'0'..=b'9'|b'a'..=b'f'))
        })
}

fn class_order(name: &str, classes: &[Value]) {
    let order: Vec<_> = classes
        .iter()
        .map(|class| {
            CLASS_ORDER
                .iter()
                .position(|name| class == *name)
                .unwrap_or_else(|| panic!("{name}: unknown class {class}"))
        })
        .collect();
    assert!(
        order.windows(2).all(|pair| pair[0] < pair[1]),
        "{name}: classifications out of dominance order"
    );
}

fn verify_document(schemas: &Contracts, name: &str, document: &Value) -> Result<usize> {
    schemas
        .validate("diff", document)
        .map_err(|error| format!("{name}: {error}"))?;
    assert_eq!(
        document["identity"], "dev.lekalo.semantic-diff@0.8.0",
        "{name}"
    );
    assert!(digest(&document["comparisonId"]), "{name}: comparison ID");
    let changes = array(document, "changes");
    assert_eq!(document["equal"], changes.is_empty(), "{name}");
    assert_eq!(document["complete"], true, "{name}");
    assert!(
        document["completeReason"].is_null(),
        "{name}: complete result carries a reason"
    );
    for (field, key) in [
        ("adapters", "adapterCount"),
        ("changes", "changeCount"),
        ("migrationHints", "hintCount"),
        ("profiles", "profileCount"),
        ("reasons", "reasonCount"),
        ("affectedSeeds", "seedCount"),
    ] {
        assert_eq!(
            document["metadata"][key],
            array(document, field).len(),
            "{name}: {key}"
        );
    }

    let mut previous = None;
    let mut ids = BTreeSet::new();
    for change in changes {
        let id = change["changeId"].as_str().unwrap();
        assert!(digest(&change["changeId"]), "{name}: malformed change ID");
        ids.insert(id);
        let kind = change["kind"].as_str().unwrap();
        let reasons = array(change, "reasons");
        assert!(
            !reasons.is_empty()
                && reasons
                    .iter()
                    .map(|reason| reason.as_str().unwrap())
                    .is_sorted(),
            "{name}: missing or unordered reasons for {id}"
        );
        assert!(
            reasons.iter().any(|reason| reason == kind),
            "{name}: missing change reason for {kind}"
        );
        let key = (subject(&change["subject"]), kind, id);
        assert!(
            previous.is_none_or(|prior| prior < key),
            "{name}: change order"
        );
        previous = Some(key);
    }
    let reasons = array(document, "reasons");
    assert!(
        reasons
            .windows(2)
            .all(|pair| pair[0].as_str() < pair[1].as_str()),
        "{name}: repeated or unordered result reasons"
    );
    class_order(name, array(document, "classification"));

    let mut previous = None;
    for seed in array(document, "affectedSeeds") {
        assert_eq!(seed["origin"], "direct-diff", "{name}");
        let key = subject(&seed["subject"]);
        assert!(
            previous.is_none_or(|prior| prior < key),
            "{name}: affected seed order"
        );
        previous = Some(key);
    }

    let profiles = array(document, "profiles");
    assert!(
        profiles
            .iter()
            .map(|profile| profile["profileId"].as_str().unwrap())
            .is_sorted(),
        "{name}: profile order"
    );
    for profile in profiles {
        let location = format!("{name}/{}", profile["profileId"].as_str().unwrap());
        assert_eq!(
            profile["profileVersion"], "lekalo/diff-profile/v0.8.0",
            "{location}"
        );
        assert_eq!(profile["policyRevision"], "diff-policy/v1", "{location}");
        assert!(
            digest(&profile["policyDigest"]),
            "{location}: policy digest"
        );
        let classes = array(profile, "classes");
        class_order(&location, classes);
        let outcomes = array(profile, "outcomes");
        assert!(
            outcomes
                .iter()
                .map(|outcome| outcome["changeId"].as_str().unwrap())
                .is_sorted(),
            "{location}: outcome order"
        );
        for outcome in outcomes {
            let id = outcome["changeId"].as_str().unwrap();
            assert!(ids.contains(id), "{location}: unknown change {id}");
            let outcomes = array(outcome, "classes");
            assert!(
                !outcomes.is_empty(),
                "{location}: missing outcome classification"
            );
            class_order(&location, outcomes);
        }
        let verdict = &profile["verdict"];
        assert_eq!(
            *verdict == "blocked",
            !profile["blockedOn"].is_null(),
            "{location}: blocked reason"
        );
        if *verdict == "breaking" {
            assert!(
                classes
                    .iter()
                    .any(|name| BREAKING.contains(&name.as_str().unwrap())),
                "{location}: breaking verdict has no breaking class"
            );
        }
    }

    for adapter in array(document, "adapters") {
        assert!(
            digest(&adapter["contributionDigest"]),
            "{name}: contribution digest"
        );
        for effect in array(adapter, "effects") {
            assert!(
                ids.contains(effect["changeId"].as_str().unwrap()),
                "{name}: adapter effect references unknown change"
            );
        }
    }
    Ok(changes.len())
}

fn live_diff(binary: &Path, base: &str, candidate: &str) -> Result<Value> {
    let args = ["--no-cache", "--json", "diff", "--base", base, candidate];
    let output = capture_for(
        Command::new(binary).current_dir(repository()).args(args),
        32 * 1024 * 1024,
        Duration::from_secs(120),
    )?;
    check_status(&output, &args, 0)?;
    let mut envelope: Value = serde_json::from_slice(&output.stdout)?;
    Ok(envelope
        .as_object_mut()
        .and_then(|fields| fields.shift_remove("diff"))
        .ok_or("missing live diff")?)
}

fn check_source_pin(document: &Value, version: &str) {
    for selector in ["base", "candidate"] {
        let snapshot = &document[selector];
        assert_eq!(snapshot["modelVersion"], version);
        assert_eq!(snapshot["irIdentity"], format!("dev.lekalo.ir@{version}"));
    }
}

fn live(schemas: &Contracts) -> Result<usize> {
    let binary = checkout_binary()?;
    if !binary.is_file() {
        return Err(format!(
            "binary-missing: build the checkout CLI at {}",
            binary.display()
        )
        .into());
    }
    let target = repository().join("target");
    fs::create_dir_all(&target)?;
    let work = tempfile::Builder::new()
        .prefix("diff-contract-")
        .tempdir_in(target)?;
    let candidate = work.path().join("candidate");
    let base = "tests/fixtures/task-external-links/project";
    copy_fixture(&repository().join(base), &candidate)?;
    let file = candidate.join("lekalo/modules/tasklinks/entities.yaml");
    let before = fs::read_to_string(&file)?;
    let pattern = Regex::new(r#"(id: "?tasklinks\.rel\.task_links[\s\S]*?max: )1"#)?;
    let changed = pattern.replace(&before, "${1}2");
    assert_ne!(
        before,
        changed,
        "relation mutation failed to change {}",
        file.display()
    );
    fs::write(&file, changed.as_bytes())?;
    let relative = candidate
        .strip_prefix(repository())?
        .to_string_lossy()
        .replace('\\', "/");
    let current = live_diff(&binary, base, &relative)?;
    let current_count = verify_document(schemas, "live/model-0.8.0-relation", &current)?;
    check_source_pin(&current, "0.8.0");
    assert_eq!(current["equal"], false);
    assert!(
        array(&current, "changes").iter().any(|change| {
            change["subject"]["member"]
                .as_str()
                .is_some_and(|member| member.starts_with("relations/"))
        }),
        "missing live relation fact"
    );

    let legacy = live_diff(
        &binary,
        &format!("{ROOT}/equal-formatting/base"),
        &format!("{ROOT}/equal-formatting/candidate"),
    )?;
    let legacy_count = verify_document(schemas, "live/model-0.2.16", &legacy)?;
    check_source_pin(&legacy, "0.2.16");
    Ok(current_count + legacy_count)
}

pub fn verify() -> Result<Value> {
    let predecessor = read_json("contracts/semantic-diff.schema.v0.2.16.json")?;
    assert_eq!(
        predecessor["properties"]["schemaVersion"]["const"],
        "lekalo/semantic-diff/v0.2.16"
    );
    let schemas = schema_names(&[("diff", "semantic-diff.schema.v0.8.0.json")])?;
    let cases = fixtures(ROOT)?;
    assert!(!cases.is_empty(), "no semantic diff cases");
    let mut changes = 0;
    for case in &cases {
        for file in ["expect.json", "expect.profiles.json"] {
            let name = format!("{ROOT}/{case}/{file}");
            let document = read_json(&name)?;
            changes += verify_document(&schemas, &name, &document)?;
        }
    }
    let equal = read_json(&format!("{ROOT}/equal-formatting/expect.json"))?;
    assert_eq!(equal["equal"], true);
    assert!(array(&equal, "changes").is_empty() && array(&equal, "affectedSeeds").is_empty());
    changes += live(&schemas)?;
    Ok(json!({
        "ok":true,"validator":"boon","cases":cases.len(),"documents":2*cases.len()+2,"changes":changes,
    }))
}
