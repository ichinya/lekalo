//! Replay an external collector both directly and through the installed CLI.
use super::Gate;
use crate::ai_lint_fixture::{
    canonical, diagnostic, known, rows, Project, Reply, FIXTURES, VERSION,
};
use crate::target_protocol_gate::wire_resource;
use lekalo_contract_gates::{
    capture_with_pipe, check_status, sha256, unique_json, Contracts, Result,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

const FOCUS: &str = "planner.focus_task";
const EDIT: &str = "planner.edit_task_cmd";
const OBSERVER: &str = "hidden.observer-write";
const REFLECTION: &str = "hidden.reflective-call";
const LIMIT: &str = "document-location-limit";
const INDEX: &str = ".lekalo/import/observed/index.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Case {
    native_names: [String; 3],
    registration: String,
    overflow: String,
    compiler: String,
    observed_version: String,
    invalid_diagnostic: String,
    retained_records: usize,
}

struct Collector<'a> {
    project: &'a Project<'a>,
    target: &'a str,
    runtime: &'a str,
    home: PathBuf,
    entry: &'a str,
    source: &'a str,
    case: Case,
    wire: Contracts,
    schemas: &'a Contracts,
}

pub(crate) fn verify(target: &str, runtime: &str, write: bool) -> Result<Value> {
    let (home, entry, source, mixed_case) = match target {
        "php-laravel" => (
            "adapters/php-laravel",
            "adapter.php",
            "app/events.php",
            None,
        ),
        "node-typescript" => (
            "tests/external/lekalo-typescript/adapters/node-typescript",
            "test/native-test-entry.mjs",
            "src/events.ts",
            Some("src/Service.ts"),
        ),
        _ => return Err(format!("unknown AI lint adapter {target}").into()),
    };
    let root = env::current_dir()?;
    let fixtures = root.join(FIXTURES);
    let inputs = fixtures.join("adapters").join(target);
    let case: Case = serde_json::from_value(read(&inputs.join("case.json"))?)?;
    let gate = Gate::new(&root, write)?;
    let wire = Contracts::compile(vec![
        wire_resource(&root, "lint", "target-protocol.schema.v0.6.4.json")?,
        wire_resource(&root, "frozen", "target-protocol.schema.v0.3.2.json")?,
    ])?;
    let project = Project::create(&root, &gate.binary)?;
    let collector = Collector {
        project: &project,
        target,
        runtime,
        home: root.join(home),
        entry,
        source,
        case,
        wire,
        schemas: &gate.schemas,
    };
    let original = fs::read_to_string(project.path().join(source))?;
    let request = collector.request(&original);
    collector.wire.validate("lint", &request)?;
    collector.wire.rejects("frozen", &request);
    let mut snapshot = collector.direct(&request)?;
    assert!(
        rows(&snapshot, "records").iter().any(|r| {
            r["kind"] == "effect"
                && r["mechanism"] == "observer"
                && rows(r, "activation").len() == 5
        }),
        "missing observer activation chain"
    );
    assert!(rows(&snapshot, "records")
        .iter()
        .any(|r| r["kind"] == "reflection"));
    assert!(rows(&snapshot, "coverage")
        .iter()
        .all(|c| c["state"] != "complete"));
    let live = project.write(&format!("{target}-live.json"), &snapshot)?;
    check_findings(&project.configured(&["--evidence", &live], "valid")?.report);
    // Keep the real compiler identity in the admitted evidence. Normalize only the golden.
    snapshot["producer"]["compiler"] = known(collector.case.compiler.as_str());
    let golden = fixtures
        .join("golden")
        .join(format!("adapter-{target}.product-{}.json", gate.product));
    collector.refusals(&request)?;
    collector.unregistered(&original)?;
    collector.installed(&request, &original, mixed_case)?;
    let limits = inputs
        .join("locations")
        .with_extension(Path::new(source).extension().unwrap());
    collector.boundaries(&request, &fs::read_to_string(limits)?)?;
    // Publish only after every refusal, binding and boundary check has succeeded.
    gate.check_golden(&golden, &snapshot)?;
    Ok(json!({
        "ok": true, "gate": "ai-lint-adapter", "target": target, "schema": VERSION,
        "locations": [32, 33], "retainedRecords": collector.case.retained_records,
        "mixedCase": mixed_case.is_some()
    }))
}

fn read(path: &Path) -> Result<Value> {
    unique_json::parse(&fs::read_to_string(path)?)
}

// A stale mutation must fail the test, even when its unmodified result would pass.
fn change_line(text: &str, marker: &str, comment: bool) -> Result<String> {
    let mut lines = text
        .split_inclusive('\n')
        .filter(|line| line.contains(marker));
    let line = lines
        .next()
        .ok_or_else(|| format!("missing fixture marker {marker}"))?;
    if marker.is_empty() || lines.next().is_some() {
        return Err(format!("ambiguous fixture marker {marker}").into());
    }
    let replacement = if comment {
        format!("// {line}")
    } else {
        String::new()
    };
    Ok(text.replacen(line, &replacement, 1))
}

fn observer(report: &Value, symbol: &str) -> bool {
    rows(report, "findings")
        .iter()
        .any(|f| f["ruleId"] == OBSERVER && f["semanticSymbol"]["value"] == symbol)
}

fn check_findings(report: &Value) {
    assert!(observer(report, FOCUS), "missing observer finding");
    assert!(
        !observer(report, EDIT),
        "declared effect reported as hidden"
    );
    assert!(rows(report, "findings")
        .iter()
        .any(|f| f["ruleId"] == REFLECTION));
    assert_eq!(report["summary"]["verifiedEffects"], 0);
}

impl Collector<'_> {
    fn request(&self, source: &str) -> Value {
        let fingerprint = sha256(source);
        let bindings: Vec<_> = self
            .case
            .native_names
            .iter()
            .zip([
                ("planner.task", "entity"),
                (FOCUS, "command"),
                (EDIT, "command"),
            ])
            .map(|(name, (symbol, kind))| {
                json!({
                    "path": self.source, "nativeId": format!("{}#{name}", self.source),
                    "symbol": symbol, "kind": kind, "fingerprint": fingerprint,
                })
            })
            .collect();
        json!({
            "protocol": "lekalo.target/v1", "protocol_version": VERSION,
            "request_id": format!("req-{}", "7".repeat(64)), "operation": "lint", "project_root": ".",
            "target": self.target, "limits": {"max_output_bytes": 8388608, "timeout_ms": 600000},
            "lint_request": {
                "scope": ["planner"], "pins": self.project.pins,
                "bindings": bindings, "files": [self.source]
            }
        })
    }

    fn call(&self, request: &Value, expected: i32) -> Result<Value> {
        let out = capture_with_pipe(
            Command::new(self.runtime)
                .arg(self.home.join(self.entry))
                .current_dir(self.project.path()),
            canonical(request).as_bytes(),
            16 * 1024 * 1024,
            Duration::from_secs(60),
        )?;
        check_status(&out, &[self.target, "lint"], expected)?;
        let bytes = if expected == 0 {
            &out.stdout
        } else {
            &out.stderr
        };
        unique_json::parse(std::str::from_utf8(bytes)?)
    }

    fn direct(&self, request: &Value) -> Result<Value> {
        let mut reply = self.call(request, 0)?;
        self.wire.validate("lint", &reply)?;
        let evidence = reply["result"]["lint_evidence"].take();
        self.schemas.validate("evidence", &evidence)?;
        Ok(evidence)
    }

    fn refusals(&self, request: &Value) -> Result<()> {
        let mut duplicate = request.clone();
        let bindings = duplicate["lint_request"]["bindings"]
            .as_array_mut()
            .unwrap();
        let mut extra = bindings[0].clone();
        extra["symbol"] = json!(EDIT);
        bindings.push(extra);
        let mut legacy = request.clone();
        legacy["protocol_version"] = json!("0.3.2");
        let mut unknown = request.clone();
        unknown["lint_request"]["extra"] = json!(true);
        let mut null = request.clone();
        null["lint_request"] = Value::Null;
        let mut traversal = request.clone();
        traversal["lint_request"]["files"] = json!(["../host.ts"]);
        for invalid in [duplicate, legacy, unknown, null, traversal] {
            let error = self.call(&invalid, 1)?;
            let expected = if invalid["lint_request"].is_null() {
                "null-member"
            } else {
                &self.case.invalid_diagnostic
            };
            assert_eq!(error["diagnostic"], expected, "{error}");
            assert_eq!(error["kernel"], format!("lekalo-target-{}", self.target));
        }
        Ok(())
    }

    fn unregistered(&self, original: &str) -> Result<()> {
        let negative = change_line(original, &self.case.registration, true)?;
        self.project.write_raw(self.source, &negative)?;
        let evidence = self.direct(&self.request(&negative))?;
        assert!(
            !rows(&evidence, "records")
                .iter()
                .any(|r| r["kind"] == "effect"),
            "effect without registration"
        );
        self.project.write_raw(self.source, original)?;
        Ok(())
    }

    fn cli(&self, args: &[&str]) -> Result<Value> {
        unique_json::parse(&self.project.raw(args, 0)?)
    }

    fn observe(&self, request: &Value, path: &str, mixed: bool) -> Result<()> {
        let bindings = rows(&request["lint_request"], "bindings");
        let symbols: Vec<_> = bindings.iter().zip(&self.case.native_names).map(|(binding, name)|json!({
            "id": binding["symbol"], "kind": binding["kind"], "stableKey": format!("{path}#{name}"),
            "location": {"path": path, "line": 1}, "fingerprint": binding["fingerprint"],
            "mappingConfidence": "high", "evidence": {}
        })).collect();
        let mut observed = json!({
            "schemaVersion": "lekalo/observed-scan/v0.2.16",
            "adapter": {
                "id": format!("lekalo-target-{}", self.target),
                "version": self.case.observed_version, "digest": null
            },
            "project": "planner", "revision": bindings[0]["fingerprint"],
            "symbols": symbols, "endpoints": [], "schemas": []
        });
        let file = if mixed {
            observed["schemaVersion"] = json!("lekalo/observed-scan/v1.3.1");
            for field in ["nativeSymbols", "bindingEvidence", "nativeUncertainty"] {
                observed[field] = json!([]);
            }
            "observed-mixed.json"
        } else {
            "observed-scan.json"
        };
        let scan = self.project.write(file, &observed)?;
        self.cli(&["observe", "update", "--scan", &scan])?;
        for binding in bindings {
            self.cli(&["observe", "confirm", binding["symbol"].as_str().unwrap()])?;
        }
        Ok(())
    }

    fn installed(&self, request: &Value, original: &str, mixed_case: Option<&str>) -> Result<()> {
        let source = format!(
            "path:{}",
            self.home.to_str().ok_or("non-UTF-8 adapter path")?
        );
        let plan = self.cli(&["adapter", "install", &source, "--dry-run"])?;
        let id = [
            &plan["plan"]["planId"],
            &plan["planId"],
            &plan["plan"]["id"],
        ]
        .into_iter()
        .find_map(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or("missing installation plan")?;
        self.cli(&["adapter", "install", &source, "--confirm", id])?;
        let project = self.project;
        let scan = ["--scan-target", self.target, "--source-file", self.source];
        let first = project.configured(&scan, "valid")?.report;
        assert!(rows(&first, "coverage")
            .iter()
            .any(|r| r["target"] == self.target));
        assert_eq!(first["summary"]["verifiedEffects"], 0);

        self.observe(request, self.source, false)?;
        let index = project.path().join(INDEX);
        let before = fs::read(&index)?;
        let collected = project.configured(&[&scan[..], &["--spans"]].concat(), "valid")?;
        check_findings(&collected.report);
        let selected = self.cli(&[
            "ai-lint",
            "--symbol",
            FOCUS,
            "--config",
            &project.policy_path,
            "--scan-target",
            self.target,
            "--source-file",
            self.source,
        ])?;
        assert!(
            observer(&selected["report"], FOCUS),
            "single-symbol scan lost entity mapping"
        );
        assert_eq!(fs::read(&index)?, before, "lint changed observed index");
        assert_eq!(
            fs::read_to_string(project.path().join(self.source))?,
            original,
            "lint changed source"
        );
        fs::remove_file(&index)?;

        if let Some(path) = mixed_case {
            project.write_raw(path, original)?;
            self.observe(request, path, true)?;
            let scan = project.configured(
                &[
                    "--scan-target",
                    self.target,
                    "--source-file",
                    path,
                    "--spans",
                ],
                "valid",
            )?;
            assert!(
                observer(&scan.report, FOCUS),
                "case-preserving scan lost entity mapping"
            );
            fs::remove_file(&index)?;
            fs::remove_file(project.path().join(path))?;
        }
        Ok(())
    }

    fn projection(&self, reply: &Reply, overflow: bool) -> (Vec<Value>, Vec<Value>) {
        assert!(diagnostic(&reply.envelope, "ai-lint.coverage-incomplete"));
        let findings: Vec<_> = rows(&reply.report, "findings")
            .iter()
            .filter(|r| r["target"] == self.target)
            .map(|r| json!([r["id"], r["ruleId"], r["confidence"], r["severity"]]))
            .collect();
        assert_eq!(findings.len(), self.case.retained_records);
        let coverage: Vec<_> = rows(&reply.report, "coverage")
            .iter()
            .filter(|r| r["target"] == self.target)
            .cloned()
            .collect();
        let reflected = coverage
            .iter()
            .find(|r| r["rule"] == REFLECTION)
            .expect("missing reflective-call coverage");
        assert_eq!(reflected["state"], "partial");
        assert_eq!(
            rows(reflected, "limitations").contains(&json!(LIMIT)),
            overflow
        );
        (findings, coverage)
    }

    fn boundaries(&self, request: &Value, full: &str) -> Result<()> {
        let project = self.project;
        let mut boundary = request.clone();
        boundary["lint_request"]["bindings"] = json!([]);
        let exact = change_line(full, &self.case.overflow, false)?;
        for (text, overflow) in [(exact.as_str(), false), (full, true)] {
            project.write_raw(self.source, text)?;
            let mut evidence = self.direct(&boundary)?;
            assert_eq!(rows(&evidence, "locations").len(), 32);
            assert_eq!(
                rows(&evidence, "limitations").contains(&json!(LIMIT)),
                overflow
            );
            assert_eq!(rows(&evidence, "records").len(), self.case.retained_records);
            let file = project.write("bounded-collector.json", &evidence)?;
            let supplied = project.configured(&["--evidence", &file], "valid")?;
            let installed = project.configured(
                &["--scan-target", self.target, "--source-file", self.source],
                "valid",
            )?;
            assert_eq!(
                self.projection(&installed, overflow),
                self.projection(&supplied, overflow),
                "collection/replay parity"
            );

            let locations = evidence["locations"].as_array_mut().unwrap();
            locations.push(locations[0].clone());
            self.schemas.rejects("evidence", &evidence);
            let invalid = project.write("over-bound-collector.json", &evidence)?;
            project.refusal(
                &["--config", &project.policy_path, "--evidence", &invalid],
                "ai-lint.input-invalid",
                "invalid",
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_wire_paths_keep_the_original_segment_constraints() -> Result<()> {
        let mut path = wire_resource(
            lekalo_contract_gates::repository(),
            "source",
            "target-protocol.schema.v0.6.4.json",
        )?;
        path.fragment = "#/$defs/Source/properties/path";
        let contracts = Contracts::compile(vec![path])?;
        for valid in ["source/file.txt", ".hidden/item-1", "a.b"] {
            contracts.validate("source", &json!(valid))?;
        }
        for invalid in [
            ".",
            "../file",
            "dir/./file",
            "dir./file",
            "file.",
            "a//b",
            "_file",
            "A",
        ] {
            contracts.rejects("source", &json!(invalid));
        }
        Ok(())
    }

    #[test]
    fn mutations_require_one_matching_line_and_preserve_other_bytes() {
        let input = "first\nsecond line\nlast\n";
        assert_eq!(
            change_line(input, "second", true).unwrap(),
            "first\n// second line\nlast\n"
        );
        assert_eq!(change_line(input, "line", false).unwrap(), "first\nlast\n");
        for marker in ["", "missing", "s"] {
            assert!(change_line(input, marker, false).is_err());
        }
    }

    #[test]
    fn declared_and_hidden_writes_have_distinct_owners() {
        let report = json!({"findings":[{"ruleId":OBSERVER,"semanticSymbol":{"value":FOCUS}}]});
        assert!(observer(&report, FOCUS));
        assert!(!observer(&report, EDIT));
    }
}
