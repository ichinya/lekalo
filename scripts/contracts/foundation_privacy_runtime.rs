use lekalo_contract_gates::{
    capture_for, check_status, physical_project_path, read_json_at, Result,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const SECRET: &str = "AKIAABCDEFGHIJKLMNOP";
const FIXTURES: &str = "tests/fixtures";
const CORPUS: &str = "tests/fixtures/privacy-leaks";
const EXPORT: &str = "project/.lekalo/privacy/exports";
const DECISIONS: &str = "project/.lekalo/privacy/decisions/export";
const BASE_BINARY: &str = "target/[debug|release]/lekalo";

pub(super) fn find_binary(root: &Path, required: bool) -> Option<PathBuf> {
    let profiles: &[&str] = if required {
        &["debug"]
    } else {
        &["debug", "release"]
    };
    profiles
        .iter()
        .map(|profile| {
            root.join("target")
                .join(profile)
                .join(format!("lekalo{}", std::env::consts::EXE_SUFFIX))
        })
        .find(|candidate| candidate.is_file())
}

fn verified_binary(root: &Path) -> Result<PathBuf> {
    find_binary(root, true)
        .ok_or_else(|| "Verified CI runtime is missing; refusing Cargo fallback".into())
}

pub(super) fn binary(root: &Path) -> Result<PathBuf> {
    if std::env::var("LEKALO_CI_RUNTIME").as_deref() == Ok("required") {
        return verified_binary(root);
    }
    if let Some(path) = std::env::var_os("LEKALO_BIN") {
        let path = std::path::absolute(path)?;
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!("Missing CLI binary {}", path.display()).into());
    }
    let args = ["build", "-p", "lekalo-cli", "--locked"];
    let result = capture_for(
        Command::new("cargo").current_dir(root).args(args),
        16 * 1024 * 1024,
        Duration::from_secs(240),
    )?;
    check_status(&result, &args, 0)?;
    find_binary(root, false).ok_or_else(|| "The checkout CLI build did not produce a binary".into())
}

struct Suite {
    binary: PathBuf,
    stage: PathBuf,
    _scratch: tempfile::TempDir,
}

impl Suite {
    fn new(root: &Path, family: &str, prefix: &str) -> Result<Self> {
        let binary = binary(root)?;
        let scratch = tempfile::Builder::new().prefix(prefix).tempdir()?;
        let stage = physical_project_path(scratch.path())?;
        fs::create_dir_all(stage.join("project/.lekalo"))?;
        let fixture_manifest = json!({
            "manifestId":"dev.lekalo.fixture-provenance","version":"0.1.0",
            "families":[{"family":family,"origin":"synthetic"}],
        });
        let suite = Self {
            binary,
            stage,
            _scratch: scratch,
        };
        fs::create_dir_all(suite.stage.join("project").join(FIXTURES).join(family))?;
        suite.write(
            &format!("project/{FIXTURES}/fixture-provenance.json"),
            &fixture_manifest,
        )?;
        Ok(suite)
    }

    fn write(&self, name: &str, value: &Value) -> Result<()> {
        fs::write(self.stage.join(name), serde_json::to_vec(value)?)?;
        Ok(())
    }

    fn read(&self, name: &str) -> Result<String> {
        Ok(fs::read_to_string(self.stage.join(name))?)
    }

    fn run(&self, args: &[&str], expected: i32) -> Result<Output> {
        let output = capture_for(
            Command::new(&self.binary)
                .current_dir(&self.stage)
                .arg("privacy")
                .args(args),
            16 * 1024 * 1024,
            Duration::from_secs(120),
        )?;
        check_status(&output, args, expected)?;
        Ok(output)
    }

    fn json(&self, args: &[&str], expected: i32) -> Result<Value> {
        Ok(serde_json::from_slice(&self.run(args, expected)?.stdout)?)
    }

    fn export(
        &self,
        artifact: &str,
        destination: &str,
        options: &[&str],
        expected: i32,
    ) -> Result<Value> {
        let mut args = vec!["export", artifact, "--destination", destination];
        args.extend_from_slice(options);
        args.extend(["--project", "project"]);
        self.json(&args, expected)
    }

    fn files(&self, directory: &str) -> Result<Vec<String>> {
        let mut entries = fs::read_dir(self.stage.join(directory))?
            .map(|entry| {
                Ok(entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| "Non-UTF-8 privacy output name")?)
            })
            .collect::<Result<Vec<_>>>()?;
        entries.sort();
        Ok(entries)
    }
}

fn synthetic(name: &str, payload: &str) -> (String, Value) {
    (
        format!("project/{FIXTURES}/runtime-fixtures/{name}.json"),
        json!({
            "artifactKind":"fixture","payload":payload,"class":["public"],"synthetic":true,
        }),
    )
}

fn record_name(stem: &str, summary: &Value) -> Result<String> {
    let digest = summary["artifactRef"]
        .as_str()
        .and_then(|value| value.strip_prefix("artifact-sha256:"))
        .and_then(|value| value.get(..12))
        .ok_or("Missing export receipt digest")?;
    Ok(format!("{stem}-{digest}.json"))
}

fn assertion_reason(doc: &Value, decision: &str, reason: &str) {
    assert_eq!(doc["decision"], decision);
    assert_eq!(doc["reasonCodes"][0], reason);
}

fn consent_controls(suite: &Suite) -> Result<String> {
    const SUMMARY: &str = "project/summary.json";
    const CONSENT: &str = "project/consent.json";
    suite.write(SUMMARY,&json!({
        "artifactKind":"generated.summary","payload":format!("summary containing {SECRET} inside"),"class":["public"]
    }))?;
    let subject = suite.json(
        &[
            "subject",
            "--artifact",
            SUMMARY,
            "--destination",
            "publish",
            "--project",
            "project",
        ],
        0,
    )?;
    let digest = subject["subjectDigest"]
        .as_str()
        .and_then(|digest| digest.strip_prefix("subject-sha256:"))
        .ok_or("Missing authorization subject digest")?;
    assert_eq!(digest.len(), 64);
    assert!(digest
        .bytes()
        .all(|byte| matches!(byte,b'0'..=b'9'|b'a'..=b'f')));
    let mut consent = json!({
        "contractId":"dev.lekalo.privacy-authorizing-evidence","version":"0.2.16",
        "digest":"sha256:cba51a4d9ae21a8d6ad7ebcb98f63410d918b0308ebcbdce1a165e084f52957e",
        "evidenceKind":"export-transfer-consent","purpose":"authorize-export-transfer-or-storage",
        "outcome":"granted","evidenceId":format!("evidence-sha256:{}","9".repeat(64)),
        "verificationState":"verified","freshnessState":"current",
        "binding":{"subjectProfileRef":subject["subjectProfileRef"],"subjectDigest":subject["subjectDigest"]},
    });
    suite.write(CONSENT, &consent)?;
    let binding_free = "project/consent-binding-free.json";
    consent.as_object_mut().unwrap().shift_remove("binding");
    suite.write(binding_free, &consent)?;
    let missing = suite.run(
        &[
            "export",
            SUMMARY,
            "--destination",
            "publish",
            "--consent",
            binding_free,
            "--dry-run",
            "--project",
            "project",
        ],
        1,
    )?;
    assert!(String::from_utf8_lossy(&missing.stderr).contains("privacy.input-malformed"));
    let mismatched = "project/consent-mismatched.json";
    consent["binding"] = json!({
        "subjectProfileRef":subject["subjectProfileRef"],"subjectDigest":format!("subject-sha256:{}","f".repeat(64)),
    });
    suite.write(mismatched, &consent)?;
    let mismatch = suite.export(
        SUMMARY,
        "publish",
        &["--consent", mismatched, "--dry-run"],
        3,
    )?;
    assertion_reason(&mismatch, "deny", "evidence.binding-mismatch");

    let dry = suite.export(SUMMARY, "publish", &["--consent", CONSENT, "--dry-run"], 0)?;
    assert_eq!(dry["status"], "ready");
    assert_eq!(dry["decision"]["decision"], "transform-required");
    let payload = dry["payload"].as_str().ok_or("Missing dry-run payload")?;
    assert!(payload.contains("redacted-content") && !payload.contains("AKIA"));
    assert_eq!(dry["written"], false);
    let export = suite.export(SUMMARY, "publish", &["--consent", CONSENT], 0)?;
    assert_eq!(export["written"], true);
    assert!(!suite
        .read(&format!("{EXPORT}/summary.json"))?
        .contains("AKIA"));
    let record = record_name("summary", &export)?;
    let receipt = suite.read(&format!("{DECISIONS}/{record}"))?;
    assert!(receipt.contains("transform-required") && !receipt.contains("AKIA"));
    Ok(record)
}

fn export_controls(suite: &Suite) -> Result<[String; 2]> {
    suite.write(
        "project/prompt.json",
        &json!({
            "artifactKind":"ai.prompt","payload":"the raw user prompt","class":["confidential"],
        }),
    )?;
    assertion_reason(
        &suite.export("project/prompt.json", "publish", &[], 3)?,
        "deny",
        "disposition.forbidden-dominates",
    );
    let (path, leaky) = synthetic("leaky", "see https://private.example/acme");
    suite.write(&path, &leaky)?;
    let summary = suite.export(&path, "publish", &[], 0)?;
    let payload = summary["payload"]
        .as_str()
        .ok_or("Missing pseudonymized payload")?;
    assert!(payload.contains("<redacted:url>") && !payload.contains("https://"));
    let leaky = record_name("leaky", &summary)?;

    let (path, secret) = synthetic(
        "secret-leak",
        "token ghp_abcdefghijklmnopqrstuvwxyz0123456789abcd",
    );
    suite.write(&path, &secret)?;
    let refusal = suite.export(&path, "publish", &[], 3)?;
    assert_eq!(refusal["status"], "refused-leaks");
    assert!(refusal["reasonCodes"]
        .as_array()
        .is_some_and(|codes| codes.iter().any(|code| code == "leak.secret-token")));
    assert!(!refusal.to_string().contains("ghp_"));

    let (path, fixture) = synthetic("fixture", "synthetic fixture text");
    suite.write(&path, &fixture)?;
    let summary = suite.export(&path, "publish", &[], 0)?;
    assert_eq!(summary["decision"]["decision"], "allow");
    assert_eq!(summary["payload"], "synthetic fixture text");
    assert_eq!(summary["written"], true);
    let fixture = record_name("fixture", &summary)?;
    assertion_reason(
        &suite.export("project/summary.json", "transfer-tenant", &[], 3)?,
        "deny",
        "provenance.consent-required",
    );

    let classless = "project/classless.json";
    suite.write(
        classless,
        &json!({"artifactKind":"generated.summary","payload":"text"}),
    )?;
    let missing = suite.run(
        &[
            "export",
            classless,
            "--destination",
            "workspace",
            "--project",
            "project",
        ],
        3,
    )?;
    assert!(String::from_utf8_lossy(&missing.stdout).contains("privacy.class-missing"));
    let summary = suite.stage.join("project/summary.json");
    let summary = summary.to_str().ok_or("Invalid summary path")?;
    let unknown = suite.run(
        &[
            "export",
            summary,
            "--destination",
            "elsewhere",
            "--project",
            "project",
        ],
        1,
    )?;
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("privacy.destination-unknown"));
    Ok([leaky, fixture])
}

fn kinds(report: &Value) -> Result<Vec<&str>> {
    report["diff"]
        .as_array()
        .ok_or("Missing redaction diff")?
        .iter()
        .map(|finding| {
            finding["kind"]
                .as_str()
                .ok_or_else(|| "Missing redaction finding kind".into())
        })
        .collect()
}

pub fn runtime(root: &Path) -> Result<Value> {
    let suite = Suite::new(root, "runtime-fixtures", "lekalo-privacy-runtime-")?;
    let allowed = read_json_at(root, "tests/fixtures/privacy/allowed.json")?;
    suite.write("decision.json", &allowed[0]["decision"])?;
    let decision = suite.stage.join("decision.json");
    let decision = decision.to_str().ok_or("Invalid decision path")?;
    let evaluate = suite.json(&["evaluate", "--decision", decision], 0)?;
    assertion_reason(&evaluate, "allow", "policy.allow");
    assert_eq!(evaluate["effectiveRefs"]["policyRef"]["version"], "0.3.2");

    let summary = consent_controls(&suite)?;
    let [leaky, fixture] = export_controls(&suite)?;
    fs::write(
        suite.stage.join("project/leak.txt"),
        "mail bob@corp.example token ghp_abcdefghijklmnopqrstuvwxyz0123456789abcd",
    )?;
    let redact = suite.json(&["redact", "--payload", "project/leak.txt", "--dry-run"], 0)?;
    assert_eq!(redact["status"], "ready");
    let kinds = kinds(&redact)?;
    for kind in ["secret-token", "email"] {
        assert!(kinds.contains(&kind), "Missing diff class {kind}");
    }
    let redacted = redact["redacted"]
        .as_str()
        .ok_or("Missing redacted payload")?;
    for sensitive in ["bob@corp.example", "ghp_"] {
        assert!(!redacted.contains(sensitive));
    }
    for marker in ["<redacted:secret>", "<redacted:pii>"] {
        assert!(redacted.contains(marker));
    }

    assert_eq!(
        suite.files(EXPORT)?,
        ["fixture.json", "leaky.json", "summary.json"]
    );
    assert_eq!(suite.files(DECISIONS)?, [fixture, leaky, summary]);
    Ok(json!({"ok":true,"cases":13,"binary":BASE_BINARY}))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sample {
    file: String,
    declared_classes: Vec<String>,
    refuses_export: bool,
    marker: Option<String>,
    repository: Option<String>,
    protected_terms: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Corpus {
    corpus_id: String,
    origin: String,
    samples: Vec<Sample>,
}

fn relative(from: &Path, to: &Path) -> PathBuf {
    let common = from
        .components()
        .zip(to.components())
        .take_while(|(left, right)| left == right)
        .count();
    if common == 0 {
        return to.to_owned();
    }
    from.components()
        .skip(common)
        .map(|_| "..".as_ref())
        .chain(to.components().skip(common).map(|part| part.as_os_str()))
        .collect()
}

pub fn leaks(root: &Path) -> Result<Value> {
    let manifest: Corpus =
        serde_json::from_value(read_json_at(root, &format!("{CORPUS}/manifest.json"))?)?;
    assert_eq!(manifest.corpus_id, "dev.lekalo.privacy-leak-corpus");
    assert_eq!(manifest.origin, "synthetic");
    assert!(!manifest.samples.is_empty());
    let suite = Suite::new(root, "leak-corpus", "lekalo-privacy-leak-corpus-")?;
    let corpus = physical_project_path(&root.join(CORPUS))?;
    for sample in &manifest.samples {
        let stem = sample
            .file
            .strip_suffix(".txt")
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\', ':']))
            .ok_or("Invalid leak sample filename")?;
        let filename = corpus.join(&sample.file);
        let path = relative(&suite.stage, &filename);
        let path = path.to_str().ok_or("Invalid leak sample path")?;
        let mut args = vec!["redact", "--payload", path];
        if let Some(repository) = &sample.repository {
            args.extend(["--repository", repository]);
        }
        for term in sample.protected_terms.iter().flatten() {
            args.extend(["--term", term]);
        }
        let redact = suite.json(&args, 0)?;
        let kinds = kinds(&redact)?;
        for declared in &sample.declared_classes {
            assert!(
                kinds.contains(&declared.as_str()),
                "{} must report {declared}",
                sample.file
            );
        }
        if sample.declared_classes.is_empty() {
            assert!(kinds.is_empty(), "Clean sample has a finding");
        }
        let mut artifact = json!({
            "artifactKind":"fixture","payload":fs::read_to_string(filename)?,
            "class":["public"],"synthetic":true,
        });
        if let Some(repository) = &sample.repository {
            artifact["repository"] = json!(repository);
        }
        if let Some(terms) = &sample.protected_terms {
            artifact["protectedTerms"] = json!(terms);
        }
        let path = format!("project/{FIXTURES}/leak-corpus/{stem}.json");
        suite.write(&path, &artifact)?;
        let exported = suite.export(
            &path,
            "publish",
            &[],
            if sample.refuses_export { 3 } else { 0 },
        )?;
        if sample.refuses_export {
            assert_eq!(exported["status"], "refused-leaks");
            let reasons = exported["reasonCodes"]
                .as_array()
                .ok_or("Missing leak refusal reason codes")?;
            for declared in &sample.declared_classes {
                assert!(
                    reasons.contains(&json!(format!("leak.{declared}"))),
                    "{} did not refuse leak.{declared}",
                    sample.file
                );
            }
        } else {
            assert_eq!(exported["status"], "ready");
            if let Some(marker) = &sample.marker {
                assert!(
                    exported["payload"]
                        .as_str()
                        .is_some_and(|value| value.contains(marker)),
                    "{} did not pseudonymize its payload",
                    sample.file
                );
            }
        }
    }
    Ok(json!({"ok":true,"samples":manifest.samples.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker(root: &Path, profile: &str) -> Result<PathBuf> {
        let directory = root.join("target").join(profile);
        fs::create_dir_all(&directory)?;
        let path = directory.join(format!("lekalo{}", std::env::consts::EXE_SUFFIX));
        fs::write(&path, "synthetic executable marker")?;
        Ok(path)
    }

    #[test]
    fn required_runtime_uses_the_debug_handoff() -> Result<()> {
        let root = tempfile::tempdir()?;
        let debug = marker(root.path(), "debug")?;
        marker(root.path(), "release")?;
        assert_eq!(verified_binary(root.path())?, debug);
        Ok(())
    }

    #[test]
    fn required_runtime_refuses_missing_debug_even_with_release() -> Result<()> {
        let root = tempfile::tempdir()?;
        for release in [false, true] {
            if release {
                marker(root.path(), "release")?;
            }
            assert!(verified_binary(root.path())
                .expect_err("missing verified debug runtime")
                .to_string()
                .contains("refusing Cargo fallback"));
        }
        Ok(())
    }

    #[test]
    fn standalone_lookup_retains_release_fallback() -> Result<()> {
        let root = tempfile::tempdir()?;
        let release = marker(root.path(), "release")?;
        assert_eq!(find_binary(root.path(), false), Some(release));
        Ok(())
    }
}
