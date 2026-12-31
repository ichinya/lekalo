use super::{lock_digest, sorted, Author, PROVIDER, REPORTS};
use lekalo_contract_gates::{capture_for, check_status, read_json_at, sha256, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn git(project: &Path, args: &[&str]) -> Result<()> {
    let output = capture_for(
        Command::new("git")
            .args(args)
            .current_dir(project)
            .env_remove("LEKALO_PROJECT"),
        1024 * 1024,
        Duration::from_secs(30),
    )?;
    check_status(&output, args, 0)
}

pub(super) fn reports(author: &mut Author<'_>) -> Result<()> {
    let product = author.product.clone();
    let lock_row = Regex::new(r"\| lock \| `[^`]+` \|")?;
    let digest_line = Regex::new(r"report digest: `[^`]+`")?;
    for (name, args) in [
        ("verify", ["verify", "--locked"]),
        ("generate-check", ["generate", "--check"]),
    ] {
        let project = author.fixture(name, "tests/fixtures/loader/valid-direct-visibility")?;
        git(&project, &["init", "-q"])?;
        git(
            &project,
            &[
                "-c",
                "user.name=Fixture author",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "--allow-empty",
                "-qm",
                "fixture",
            ],
        )?;
        author.json(&project, &["lock"])?;
        fs::create_dir(project.join("out"))?;
        let command = [
            args[0],
            args[1],
            "--project",
            ".",
            "--report-file",
            "out/report.json",
        ];
        author.json(&project, &command)?;
        let prior = read_json_at(author.root, &format!("{REPORTS}/valid.{name}.golden.json"))?;
        let mut live = read_json_at(&project, "out/report.json")?;
        for field in ["commit", "dirty"] {
            live["provenance"]["git"][field] = prior["provenance"]["git"][field].clone();
        }
        let lock = live["provenance"]["lock"]["digest"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let mut report = sorted(live, false)?;
        report.push(b'\n');
        let report_digest = sha256(&report);
        author.save(
            format!("{REPORTS}/product-{product}/valid.{name}.golden.json"),
            report,
        );
        if name == "verify" {
            let path = "valid.verify.golden.md";
            let markdown = fs::read_to_string(author.root.join(REPORTS).join(path))?;
            let lock = format!("| lock | `{lock}` |");
            let digest = format!("report digest: `{report_digest}`");
            let markdown = lock_row.replace(&markdown, lock.as_str());
            let markdown = digest_line.replace(&markdown, digest.as_str());
            author.save(
                format!("{REPORTS}/product-{product}/{path}"),
                markdown.into_owned().into_bytes(),
            );
        }
    }

    let path = format!("{REPORTS}/valid.sarif.golden.sarif");
    let sarif = fs::read_to_string(author.root.join(&path))?;
    let blocked = fs::read(
        author
            .root
            .join(REPORTS)
            .join("valid.validate-blocked.golden.json"),
    )?;
    let marker = Regex::new(r#""lekaloReportDigest":"sha256:[0-9a-f]{64}""#)?;
    let replacement = format!("\"lekaloReportDigest\":\"{}\"", sha256(blocked));
    author.save(
        path,
        marker
            .replace(&sarif, replacement.as_str())
            .into_owned()
            .into_bytes(),
    );
    Ok(())
}

pub(super) fn provider(author: &mut Author<'_>) -> Result<()> {
    let project = author.fixture("provider", "tests/fixtures/artifacts/project")?;
    author.json(&project, &["lock"])?;
    let model = author.json(&project, &["load"])?;
    let ir = author.json(&project, &["load", "--ir"])?;
    let lock = fs::read(project.join("lekalo.lock"))?;
    let content = "export function focusHook() {\n  return planner.focusTask();\n}\n";
    let mut manifest = json!({
        "schema_version":"lekalo/artifact-manifest/v0.2.16",
        "identity":"dev.lekalo.artifact-manifest@0.2.16",
        "project_ref":"planner",
        "lock_ref":{"schema_version":"lekalo/lock/v0.3.2", "digest":lock_digest(&lock)?},
        "inputs":{
            "model":{"version":model["modelVersion"], "digest":sha256(serde_json::to_vec(&model)?)},
            "ir":{"version":ir["modelVersion"], "digest":sha256(serde_json::to_vec(&ir["ir"])?)}
        },
        "artifacts":[{
            "semantic_owner":"planner.focus_task",
            "path":"apps/api/src/planner/focus-hook.ts",
            "artifact_kind":"source",
            "lifecycle":"custom",
            "content":{"algorithm":"sha256","digest":sha256(content),"canonicalization":"exact-file-bytes"},
            "input_refs":["planner.focus_task"],
            "regeneration_policy":"manual-only"
        }],
        "source_maps":[]
    });
    manifest["manifest_digest"] = json!(sha256(sorted(manifest.clone(), false)?));
    let manifests = project.join(".lekalo/generated/manifests");
    fs::create_dir_all(&manifests)?;
    fs::write(manifests.join("ownership.json"), sorted(manifest, false)?)?;
    let source = project.join("apps/api/src/planner/focus-hook.ts");
    fs::create_dir_all(source.parent().expect("provider source parent"))?;
    fs::write(
        source,
        "export function focusHook() {\n  return 'drifted';\n}\n",
    )?;
    let receipt: Value = author.json(&project, &["generate", "--check"])?;
    if receipt["verdict"] != "reported" {
        return Err("provider regeneration did not report custom artifact drift".into());
    }
    author.save(
        format!(
            "{PROVIDER}/drift-reported.product-{}.golden.json",
            author.product
        ),
        (serde_json::to_string_pretty(&receipt)? + "\n").into_bytes(),
    );
    Ok(())
}
