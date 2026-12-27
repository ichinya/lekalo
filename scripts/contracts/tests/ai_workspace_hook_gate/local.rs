use super::{
    fixture_binary, git, repository, save, Result, Suite, CONSUMER, DOC, FAILING, POISONED,
    PRIVATE_MARKER, PROJECT_WIDE, SIBLING, SOURCE, UNHEALTHY, WRITE,
};
use serde_json::{json, Value};
use std::{fs, path::Path};

fn history(outbox: &Path, event: &Value) -> Result<Vec<Value>> {
    let document: Value = serde_json::from_slice(&fs::read(outbox.join("outbox.json"))?)?;
    document["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["eventKey"] == event["eventKey"])
        .and_then(|entry| entry["states"].as_array())
        .cloned()
        .ok_or_else(|| "Missing matching outbox history".into())
}

fn states_include(states: &[Value], state: &str, reason: &str) {
    assert!(states
        .iter()
        .any(|entry| entry["state"] == state && entry["reason"] == reason));
}

fn fake_graph() -> String {
    json!({"links":[{"from":CONSUMER,"to":SOURCE},{"from":SIBLING,"to":SOURCE}]}).to_string()
}

pub(super) fn verify(suite: &Suite) -> Result<()> {
    let root = repository();
    let known = suite.change();
    let (unchanged, _) = suite.hook(root, suite.plan("HEAD", "HEAD", &suite.manifest), &[], 0)?;
    assert_eq!(unchanged["state"], "no-change");
    assert_eq!(unchanged["reason"], "no-approved-artifact-changed");
    let (planned, _) = suite.hook(root, &known, &[], 0)?;
    assert_eq!(planned["state"], "planned");
    assert!(planned["eventKey"].as_str().unwrap().starts_with("sha256:"));

    let area = suite.area("local")?;
    let mut defaults: Value = serde_json::from_slice(&fs::read(&suite.manifest)?)?;
    for key in ["origin", "dependencyKind", "reaction"] {
        defaults["routes"][0]
            .as_object_mut()
            .unwrap()
            .shift_remove(key);
    }
    let path = area.join("routing-defaults.json");
    save(&path, &defaults)?;
    let (result, _) = suite.hook(root, suite.plan("4a084aab~1", "4a084aab", &path), &[], 0)?;
    assert_eq!(
        result["envelope"]["manifest"]["digest"],
        "sha256:c94865792949bb599bd7c4cc5e7abc92050e41eeb2eba57e94e450e28ca2b8aa"
    );

    let db = area.join("unused.db");
    let missing = area.join("missing.exe");
    let outbox = area.join("policy-refused");
    let (blocked, _) = suite.hook(root, suite.send(&outbox, &db, &missing, false), &[], 3)?;
    assert_eq!(blocked["state"], "refused");
    assert_eq!(blocked["reason"], "policy-not-admitted");
    let states = history(&outbox, &blocked)?;
    assert!(states.iter().any(|entry| entry["state"] == "planned"));
    states_include(&states, "refused", "policy-not-admitted");
    let unavailable = area.join("unavailable");
    let (result, _) = suite.hook(root, suite.send(&unavailable, &db, &missing, true), &[], 0)?;
    assert_eq!(result["state"], "unavailable");
    assert_eq!(result["reason"], "upstream-binary-missing");
    states_include(
        &history(&unavailable, &result)?,
        "unavailable",
        "upstream-binary-missing",
    );
    let unhealthy = fixture_binary(&area, UNHEALTHY)?;
    let unavailable = area.join("unhealthy");
    let (result, _) = suite.hook(
        root,
        suite.send(&unavailable, &db, &unhealthy, true),
        &[],
        0,
    )?;
    assert_eq!(result["state"], "unavailable");
    assert_eq!(result["reason"], "upstream-probe-nonzero");
    states_include(
        &history(&unavailable, &result)?,
        "unavailable",
        "upstream-probe-nonzero",
    );

    let doc = suite.checkout.join(DOC);
    let original = fs::read(&doc)?;
    let mut tainted = original.clone();
    tainted.extend_from_slice(b"\n<!-- staged-taint probe -->\n");
    fs::write(&doc, tainted)?;
    git(&suite.checkout, &["add", "--", DOC], None)?;
    let (dirty, _) = suite.hook(root, &known, &[], 3)?;
    assert_eq!(dirty["reason"], "worktree-dirty");
    fs::write(&doc, original)?;
    git(&suite.checkout, &["reset", "--quiet", "--", DOC], None)?;
    suite.hook(root, &known, &[], 0)?;
    for (arg, detail, secret) in [
        (
            r"C:\Users\alice\topsecret-positional",
            "unexpected-positional",
            "alice",
        ),
        (
            "--synthetic-private-option",
            "unknown-option",
            "synthetic-private-option",
        ),
    ] {
        let (result, output) = suite.hook(root, [arg], &[], 2)?;
        assert_eq!(result["reason"], "usage");
        assert_eq!(result["detail"], detail);
        assert!(!String::from_utf8_lossy(&output.stdout).contains(secret));
    }

    let poisoned = fixture_binary(&area, POISONED)?;
    let graph = fake_graph();
    let outbox = area.join("poison-quarantine");
    let (result, output) = suite.hook(
        root,
        suite.send(&outbox, &db, &poisoned, true),
        &[("LEKALO_FAKE_GRAPH", &graph)],
        4,
    )?;
    assert_eq!(result["state"], "unknown-delivery");
    assert_eq!(result["reason"], "upstream-nonzero");
    let output = [output.stdout, output.stderr].concat();
    let output = String::from_utf8_lossy(&output).to_lowercase();
    for marker in ["alice", "topsecret", "hunter2", "consumer-checkout"] {
        assert!(!output.contains(marker), "poison escaped quarantine");
    }
    states_include(
        &history(&outbox, &result)?,
        "unknown-delivery",
        "upstream-nonzero",
    );
    Ok(())
}

pub(super) fn repeat_failure(suite: &Suite) -> Result<()> {
    let root = repository();
    let area = suite.area("repeat-failure")?;
    let outbox = area.join("outbox");
    let db = area.join("x.db");
    let failing = fixture_binary(&area, FAILING)?;
    let graph = fake_graph();
    let args = suite.send(&outbox, &db, &failing, true);
    let env = [("LEKALO_FAKE_GRAPH", graph.as_str())];
    let (first, output) = suite.hook(root, &args, &env, 4)?;
    assert_eq!(first["state"], "unknown-delivery");
    assert_eq!(first["reason"], "upstream-nonzero");
    assert!(!String::from_utf8_lossy(&output.stdout).contains(PRIVATE_MARKER));
    let before = history(&outbox, &first)?;
    let (repeat, _) = suite.hook(root, &args, &env, 4)?;
    assert_eq!(repeat["eventKey"], first["eventKey"]);
    let after = history(&outbox, &repeat)?;
    assert!(before.iter().all(|row| row["state"] != "delivered"));
    assert_eq!(&after[..before.len()], &before);
    assert!(after[before.len()..]
        .iter()
        .any(|row| row["state"] == "reconciled" && row["outcome"] == "not-found"));
    let (widening, _) = suite.hook(root, &args, &[(PROJECT_WIDE, "1"), (WRITE, "1")], 3)?;
    assert_eq!(widening["reason"], "widening-flags-enabled");
    Ok(())
}
