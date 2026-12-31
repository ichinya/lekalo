use crate::framework_lift_fixtures::{canonical, digest};
use lekalo_contract_gates::{capture, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;

pub(super) struct Inputs {
    pub baseline: String,
    pub task: String,
    pub campaign: String,
}

impl Inputs {
    pub(super) fn args(&self) -> [&str; 6] {
        [
            "--baseline",
            &self.baseline,
            "--task",
            &self.task,
            "--campaign",
            &self.campaign,
        ]
    }
}

fn preflight(binary: &Path, inputs: &Inputs, workspace: &str) -> Result<Value> {
    let output = capture(
        Command::new(binary)
            .args(["--json", "evaluation", "preflight"])
            .args(inputs.args())
            .args(["--workspace", workspace]),
        8 * 1024 * 1024,
    )?;
    if !output.status.success() {
        return Err("evaluation-admission-refused".into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

/// Runs a supplied callback only after preflight admits the declared
/// campaign and slot. The callback owns its working copy and tool views.
pub(super) fn execute_arm<T>(
    binary: &Path,
    inputs: &Inputs,
    workspace: &str,
    slot: &Value,
    callback: impl FnOnce(&Value) -> Result<T>,
) -> Result<T> {
    let approved = preflight(binary, inputs, workspace)?;
    let scheduled = approved["slots"]
        .as_array()
        .ok_or("missing approved slots")?;
    if !scheduled
        .iter()
        .any(|entry| canonical(entry) == canonical(slot))
    {
        return Err("slot-not-scheduled".into());
    }
    let task: Value = serde_json::from_slice(&fs::read(&inputs.task)?)?;
    let baseline: Value = serde_json::from_slice(&fs::read(&inputs.baseline)?)?;
    if approved["taskRef"]["digest"] != digest(&task)
        || approved["baselineRef"]["digest"] != digest(&baseline)
    {
        return Err("protocol-changed-after-preflight".into());
    }
    let assisted = slot["arm"] == "B";
    let context = json!({
        "campaignRef": {"id": approved["campaignId"], "digest": digest(&approved)},
        "taskRef": approved["taskRef"], "baselineRef": approved["baselineRef"],
        "profileDigest": digest(&approved["profile"]), "applicationDigest": baseline["approval"]["contentDigest"],
        "slot": slot, "profile": approved["profile"], "requestDigest": task["requestDigest"],
        "policy": {"lekalo": assisted, "semanticExposure": assisted, "network": approved["profile"]["network"]},
    });
    let result = callback(&context)?;
    let after = preflight(binary, inputs, workspace)?;
    if canonical(&after) != canonical(&approved) {
        return Err("protocol-changed-during-execution".into());
    }
    Ok(result)
}
