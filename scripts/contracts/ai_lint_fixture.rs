use crate::module_api_fixtures::copy_tree;
use lekalo_contract_gates::{capture_for, check_status, sha256, Result};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use tempfile::TempDir;

pub(super) const VERSION: &str = "0.6.4";
pub(super) const FIXTURES: &str = "tests/fixtures/ai-lint";
pub(super) const RULES: &[&str] = &[
    "ambiguity.implicit-target-defaults",
    "ambiguity.multiple-resolutions",
    "ambiguity.scattered-state-writes",
    "hidden.convention-only-path",
    "hidden.dispatch-without-binding",
    "hidden.observer-write",
    "hidden.path-without-trace-owner",
    "hidden.reflective-call",
    "hidden.string-reference",
    "hidden.undeclared-effect",
    "indirection.depth-exceeded",
];

pub(super) fn canonical(value: &Value) -> String {
    let mut value = value.clone();
    value.sort_all_objects();
    value.to_string()
}

pub(super) fn hash(value: &Value) -> String {
    sha256(canonical(value))
}

pub(super) fn known(value: impl Into<Value>) -> Value {
    json!({"state": "known", "value": value.into()})
}

pub(super) fn unknown() -> Value {
    json!({"state": "unknown"})
}

pub(super) fn document(family: &str, properties: Value) -> Value {
    let mut value = json!({
        "schemaVersion": format!("lekalo/ai-lint-{family}/v{VERSION}"),
        "identity": format!("dev.lekalo.ai-lint-{family}@{VERSION}"),
    });
    value
        .as_object_mut()
        .unwrap()
        .extend(properties.as_object().unwrap().clone());
    value
}

pub(super) fn read(root: &Path, path: &str) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(root.join(path))?)?)
}

pub(super) fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key]
        .as_array()
        .unwrap_or_else(|| panic!("missing array {key}: {value}"))
}

pub(super) fn select<'a>(value: &'a Value, key: &str, expected: &str) -> &'a Value {
    value
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[key] == expected)
        .unwrap_or_else(|| panic!("missing {key} {expected}"))
}

pub(super) fn select_mut<'a>(value: &'a mut Value, key: &str, expected: &str) -> &'a mut Value {
    value
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row[key] == expected)
        .unwrap_or_else(|| panic!("missing {key} {expected}"))
}

pub(super) fn diagnostic(envelope: &Value, id: &str) -> bool {
    rows(envelope, "diagnostics")
        .iter()
        .any(|entry| entry["id"] == id)
}

fn config(root: &Path) -> Result<Value> {
    let registry = fs::read(root.join("contracts/diagnostic-registry.v0.6.4.json"))?;
    let profiles: Vec<_> = ["advisory", "ci", "off"].into_iter().map(|id| {
        let rules: Vec<_> = RULES.iter().map(|rule| {
            json!({"id": rule, "enabled": id != "off", "severity": unknown()})
        }).collect();
        json!({
            "id": id, "recipe": "ai-readability/1", "rules": rules,
            "thresholds": {
                "semanticDependencyDepth": known(0),
                "nativeCallDepth": known(1),
                "uncoveredWriterGroups": known(1),
            },
            "gate": {
                "minimumConfidence": "high", "failOnActiveWarnings": id == "ci",
                "requiredCoverage": [], "requireComparableBaseline": false, "failOnRegression": false,
            },
        })
    }).collect();
    Ok(document(
        "config",
        json!({
            "registryRef": {"version": VERSION, "digest": sha256(registry)},
            "relatedWriterGroups": [], "permittedDefaults": [], "profiles": profiles,
        }),
    ))
}

pub(super) struct Reply {
    pub envelope: Value,
    pub report: Value,
}

pub(super) struct Project<'a> {
    pub root: &'a Path,
    binary: &'a Path,
    work: TempDir,
    pub policy: Value,
    pub policy_path: String,
    pub(super) pins: Value,
}

impl<'a> Project<'a> {
    pub(super) fn create(root: &'a Path, binary: &'a Path) -> Result<Self> {
        let work = tempfile::Builder::new()
            .prefix("lekalo-issue-76-")
            .tempdir()?;
        copy_tree(&root.join(FIXTURES).join("model"), work.path())?;
        let mut project = Self {
            root,
            binary,
            work,
            policy: config(root)?,
            policy_path: String::new(),
            pins: Value::Null,
        };
        project.policy_path = project.write("lint-config.json", &project.policy)?;
        let base = project.lint(&[], "valid")?.report;
        project.pins = json!({
            "model": known(base["modelRef"].clone()), "ir": known(base["irRef"].clone()),
            "observed": unknown(), "revision": known("a".repeat(40)),
            "profile": unknown(), "capabilities": unknown(),
        });
        Ok(project)
    }

    pub(super) fn path(&self) -> &Path {
        self.work.path()
    }

    pub(super) fn write_raw(&self, name: &str, bytes: impl AsRef<[u8]>) -> Result<String> {
        let path = self.path().join(name);
        fs::write(&path, bytes)?;
        utf8_path(path)
    }

    pub(super) fn write(&self, name: &str, doc: &Value) -> Result<String> {
        self.write_raw(name, canonical(doc) + "\n")
    }

    pub(super) fn raw(&self, args: &[&str], status: i32) -> Result<String> {
        let output = capture_for(
            Command::new(self.binary)
                .args(["--json", "--no-cache"])
                .args(args)
                .current_dir(self.path()),
            16 * 1024 * 1024,
            Duration::from_secs(60),
        )?;
        check_status(&output, args, status)?;
        let stdout = std::str::from_utf8(&output.stdout)?.trim();
        let stderr = std::str::from_utf8(&output.stderr)?.trim();
        Ok(if stdout.is_empty() { stderr } else { stdout }.to_owned())
    }

    pub(super) fn lint(&self, args: &[&str], expected: &str) -> Result<Reply> {
        let status = match expected {
            "valid" => 0,
            "invalid" => 1,
            "unsupported-version" => 5,
            "denied" => 3,
            _ => return Err(format!("unknown expected status {expected}").into()),
        };
        let cli = [["ai-lint", "--module", "planner"].as_slice(), args].concat();
        let raw = self.raw(&cli, status)?;
        let envelope: Value = serde_json::from_str(&raw)
            .map_err(|error| format!("{error}: {}", raw.chars().take(1000).collect::<String>()))?;
        assert_eq!(envelope["status"], expected, "{cli:?}: {envelope}");
        let report = envelope
            .get("report")
            .filter(|value| !value.is_null())
            .unwrap_or(&envelope["payload"]["report"])
            .clone();
        Ok(Reply { envelope, report })
    }

    pub(super) fn configured(&self, args: &[&str], status: &str) -> Result<Reply> {
        self.lint(
            &[["--config", self.policy_path.as_str()].as_slice(), args].concat(),
            status,
        )
    }

    pub(super) fn refusal(&self, args: &[&str], id: &str, status: &str) -> Result<()> {
        let reply = self.lint(args, status)?;
        assert!(
            diagnostic(&reply.envelope, id),
            "missing {id}: {}",
            reply.envelope
        );
        Ok(())
    }

    pub(super) fn evidence(&self, target: &str) -> Result<Value> {
        let bytes = fs::read(self.path().join("src/events.ts"))?;
        let text = std::str::from_utf8(&bytes)?;
        let fingerprint = sha256(&bytes);
        let source_id = hash(&json!(["src/events.ts", fingerprint]));
        let source = json!({
            "id": source_id, "path": "src/events.ts", "fingerprint": fingerprint, "bytes": bytes.len(),
        });
        let needle = "task.state";
        let start = text
            .find(needle)
            .ok_or("missing evidence source marker task.state")?;
        let end = start + needle.len();
        let (line, column) = position(&text[..start]);
        let (end_line, end_column) = position(&text[..end]);
        let location = json!({
            "id": hash(&json!([source_id, start, end])), "source": source_id,
            "start": start, "end": end, "line": line, "column": column,
            "endLine": end_line, "endColumn": end_column,
        });
        let coverage: Vec<_> = RULES
            .iter()
            .map(|rule| {
                json!({
                    "rule": rule, "target": target, "scope": "planner", "state": "complete",
                    "eligible": known(1), "examined": known(1), "limitations": [],
                })
            })
            .collect();
        Ok(document(
            "evidence",
            json!({
                "target": target, "scope": ["planner"],
                "producer": {
                    "id": "synthetic.ai-lint", "version": VERSION, "artifactDigest": sha256("synthetic-source-collector/1"),
                    "tool": "synthetic-static", "compiler": known("fixture/1"),
                    "framework": known("fixture-events/1"), "recipe": "ai-readability/1",
                },
                "pins": self.pins, "inputManifestDigest": hash(&json!([source])),
                "sources": [source], "locations": [location], "records": [], "coverage": coverage, "limitations": [],
            }),
        ))
    }

    pub(super) fn all_evidence(&self, target: &str) -> Result<Value> {
        let mut evidence = self.evidence(target)?;
        let mut candidates = record(&evidence, "binding-candidates", "binding-candidates");
        candidates["confidence"] = json!("exact");
        candidates["claim"] = json!("structural");
        let choices: Vec<_> = ["one", "two"].into_iter().map(|identity| json!({
            "identity": identity, "confidence": "exact", "currency": "current", "origin": "explicit",
        })).collect();
        candidates["candidates"] = json!(choices);
        add(&mut evidence, candidates);
        for kind in ["dispatch", "reflection", "string-reference"] {
            let mut item = record(&evidence, kind, kind);
            item["binding"] = known(false);
            add(&mut evidence, item);
        }
        let mut convention = record(&evidence, "convention", "convention");
        convention["configuration"] = known(false);
        add(&mut evidence, convention);
        let path = record(&evidence, "path", "path");
        add(&mut evidence, path);
        for mechanism in ["direct", "observer"] {
            let mut effect = record(&evidence, "effect", mechanism);
            effect["mechanism"] = json!(mechanism);
            effect["resource"] = known("planner.task");
            effect["field"] = known("state");
            effect["key"] = known("update");
            let activation: Vec<_> = ["binding", "trigger", "registration", "callback", "effect"]
                .into_iter()
                .map(|role| {
                    json!({
                        "role": role, "identity": format!("fixture/{role}"),
                        "locations": [evidence["locations"][0]["id"]],
                        "guards": ["listener-still-registered"], "confidence": "high",
                    })
                })
                .collect();
            effect["activation"] = json!(activation);
            add(&mut evidence, effect);
        }
        for operation in ["planner.focus_task", "planner.edit_task_cmd"] {
            let mut writer = record(&evidence, "field-write", operation);
            writer["operation"] = known(operation);
            writer["semanticSymbol"] = known(operation);
            writer["resource"] = known("planner.task");
            writer["field"] = known("state");
            writer["claim"] = json!("structural");
            add(&mut evidence, writer);
        }
        let mut default = record(&evidence, "default", "planner.focus_task");
        default["key"] = known("batch-size");
        default["value"] = known(if target == "node-typescript" {
            "1"
        } else {
            "20"
        });
        default["configuration"] = known(false);
        default["claim"] = json!("structural");
        add(&mut evidence, default);
        for index in 0..3 {
            add_edge(&mut evidence, "call", index);
        }
        Ok(evidence)
    }

    pub(super) fn attachments(&self) -> Result<Attachments> {
        let transition = json!({
            "attachmentRevision": "0.2.16", "identity": "dev.lekalo.invariant-transition@0.2.16",
            "schemaVersion": "lekalo/invariant-transition/v0.2.16", "projectId": "planner",
            "modelRef": {"digest": self.pins["model"]["value"], "modelVersion": "0.2.16"},
            "irRef": {"digest": self.pins["ir"]["value"], "identity": "dev.lekalo.ir@0.2.16"},
            "stateSpaces": [{
                "stateSpaceId": "planner.task", "entity": "planner.task", "cyclePolicy": "allow", "deadPolicy": "allow",
                "states": [{"stateId": "backlog", "initial": true, "terminal": true}],
            }],
            "invariants": [], "transitions": [], "verificationMappings": [], "propertyHints": [],
        });
        let mut trace = read(self.root, "tests/fixtures/trace/full.trace.json")?;
        trace["modelRef"]["digest"] = self.pins["model"]["value"].clone();
        trace["irRef"] = json!({"schemaVersion": "0.2.16", "digest": self.pins["ir"]["value"]});
        trace["sourceRevision"] = json!("a".repeat(40));
        let lock = self.path().join("lekalo.lock");
        if !lock.exists() {
            let _: Value = serde_json::from_str(&self.raw(&["lock"], 0)?)?;
        }
        let current_load = self.raw(&["load"], 0)?;
        let mut manifest = json!({
            "schema_version": "lekalo/artifact-manifest/v0.2.16",
            "identity": "dev.lekalo.artifact-manifest@0.2.16", "project_ref": "planner",
            "lock_ref": {
                "schema_version": "lekalo/lock/v0.3.2",
                "digest": sha256(fs::read_to_string(lock)?.trim_end()),
            },
            "inputs": {
                "model": {"version": "0.2.16", "digest": sha256(current_load)},
                "ir": {"version": "0.2.16", "digest": self.pins["ir"]["value"]},
            },
            "artifacts": [], "source_maps": [],
        });
        manifest["manifest_digest"] = json!(hash(&manifest));
        trace["artifactManifestRef"] =
            json!({"schemaVersion": "0.2.16", "digest": manifest["manifest_digest"]});
        let transition_path = self.write("transitions.json", &transition)?;
        let trace_path = self.write("trace.json", &trace)?;
        let manifest_path = self.write("artifacts.json", &manifest)?;
        Ok(Attachments {
            transition,
            trace,
            manifest,
            transition_path,
            trace_path,
            manifest_path,
        })
    }
}

fn utf8_path(path: PathBuf) -> Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| "fixture path is not UTF-8".into())
}

fn position(prefix: &str) -> (usize, usize) {
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    (line, column)
}

pub(super) fn record(evidence: &Value, kind: &str, subject: &str) -> Value {
    json!({
        "id": "", "kind": kind, "mechanism": "direct", "subject": subject,
        "semanticSymbol": known("planner.focus_task"), "operation": known("planner.focus_task"),
        "resource": unknown(), "field": unknown(), "nativeId": format!("fixture/{subject}"),
        "confidence": "high", "currency": "current", "origin": "extracted", "claim": "possible-behavior",
        "binding": unknown(), "configuration": unknown(), "ownership": unknown(),
        "trace": unknown(), "value": unknown(), "key": unknown(), "candidates": [],
        "activation": [], "locations": [evidence["locations"][0]["id"]], "guards": [],
    })
}

pub(super) fn add(evidence: &mut Value, mut entry: Value) {
    entry["id"] = json!(hash(&json!([
        entry["kind"],
        entry["subject"],
        entry["nativeId"],
        entry["locations"]
    ])));
    let records = evidence["records"].as_array_mut().unwrap();
    records.push(entry);
    records.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
}

pub(super) fn add_edge(evidence: &mut Value, prefix: &str, index: usize) {
    let name = format!("{prefix}{index}");
    let mut edge = record(evidence, "native-edge", &name);
    edge["nativeId"] = json!(name);
    edge["value"] = known(format!("{prefix}{}", index + 1));
    edge["claim"] = json!("structural");
    add(evidence, edge);
}

pub(super) struct Attachments {
    pub transition: Value,
    pub trace: Value,
    pub manifest: Value,
    pub transition_path: String,
    pub trace_path: String,
    pub manifest_path: String,
}

impl Attachments {
    pub(super) fn args(&self) -> [&str; 6] {
        [
            "--transitions",
            &self.transition_path,
            "--trace",
            &self.trace_path,
            "--artifacts",
            &self.manifest_path,
        ]
    }
}
