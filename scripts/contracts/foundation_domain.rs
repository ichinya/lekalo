use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, repository, sha256, snapshot_files, Result,
};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

struct Workspace<'a> {
    project: &'a Path,
    binary: &'a Path,
}

impl Workspace<'_> {
    fn cli(&self, arguments: &[&str], exit: i32) -> Result<Value> {
        let output = capture_for(
            Command::new(self.binary)
                .current_dir(self.project)
                .arg("--json")
                .args(arguments)
                .args(["--project", "."]),
            16 * 1024 * 1024,
            Duration::from_secs(120),
        )?;
        check_status(&output, arguments, exit)?;
        let json = if output.stdout.iter().all(u8::is_ascii_whitespace) {
            &output.stderr
        } else {
            &output.stdout
        };
        Ok(serde_json::from_slice(json)?)
    }

    fn set_authorization(&self, authorization: &Value) -> Result<()> {
        fs::write(
            self.project.join("lekalo/authorization.yaml"),
            serde_json::to_string_pretty(authorization)? + "\n",
        )?;
        Ok(())
    }

    fn refused(&self, diagnostic: &str) -> Result<()> {
        let report = self.cli(&["validate", "--strict"], 3)?;
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["id"] == diagnostic),
            "missing diagnostic {diagnostic}"
        );
        Ok(())
    }
}

pub fn verify() -> Result<Value> {
    let binary = checkout_binary()?;
    let fixtures = repository().join("tests/fixtures/public-typescript-scan");
    let working = tempfile::Builder::new()
        .prefix("lekalo-domain-workspace-")
        .tempdir()?;
    let project = working.path();
    let workspace = Workspace {
        project,
        binary: &binary,
    };
    let source = snapshot_files(&fixtures.join("workspace"))?;
    for (name, bytes) in &source {
        let target = project.join(name);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(target, bytes)?;
    }

    let init = ["init", "--adopt", "--project-id", "domain_workspace"];
    let mut preview = init.to_vec();
    preview.push("--dry-run");
    assert_eq!(workspace.cli(&preview, 0)?["status"], "valid");
    assert!(!project.join("lekalo").exists());
    assert_eq!(workspace.cli(&init, 0)?["status"], "valid");
    let modules = project.join("lekalo/modules");
    for name in ["public_core", "public_web"] {
        if !modules.join(name).exists() {
            workspace.cli(&["module", "new", name], 0)?;
        }
    }
    fs::copy(
        fixtures.join("model/entities.yaml"),
        modules.join("public_core/entities.yaml"),
    )?;
    fs::copy(
        fixtures.join("domain/commands.yaml"),
        modules.join("public_core/commands.yaml"),
    )?;

    workspace.refused("authorization.effect-unprotected")?;
    let model = workspace.cli(&["load", "--ir"], 0)?;
    let mut authorization: Value =
        serde_json::from_slice(&fs::read(fixtures.join("domain/authorization.json"))?)?;
    let current = sha256(model["ir"].to_string());
    authorization["model_ref"]["ir_digest"] = json!(current);
    workspace.set_authorization(&authorization)?;
    assert_eq!(
        workspace.cli(&["validate", "--strict"], 0)?["status"],
        "valid"
    );
    authorization["model_ref"]["ir_digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    workspace.set_authorization(&authorization)?;
    workspace.refused("authorization.mapping-stale")?;
    authorization["model_ref"]["ir_digest"] = json!(current);
    workspace.set_authorization(&authorization)?;

    let command = workspace.cli(&["inspect", "public_core.set_value"], 0)?;
    let effect = workspace.cli(&["inspect", "public_core.write_score"], 0)?;
    assert!(command.to_string().contains("public_core.write_score"));
    assert!(effect.to_string().contains("public_core.score"));
    workspace.cli(&["impact", "public_core.score"], 0)?;
    workspace.cli(&["context", "public_core.set_value", "--budget", "4000"], 0)?;
    let loaded = workspace.cli(&["load", "--ir"], 0)?.to_string();
    assert!(!loaded.contains(r#""kind":"http""#));
    assert!(!loaded.contains(r#""kind":"persistence""#));
    for (path, expected) in source {
        assert!(
            fs::read(project.join(&path))? == expected,
            "source/config changed: {}",
            path.display()
        );
    }
    assert!(!project.join("node_modules").exists());
    Ok(json!({
        "ok": true, "gate": "domain-workspace", "strict": true, "domainCommand": "public_core.set_value",
        "localEffect": "public_core.write_score", "sourcePreserved": true, "backendRequired": false,
    }))
}
