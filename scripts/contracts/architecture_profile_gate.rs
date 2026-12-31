use crate::architecture_profile_schema::{
    artifacts, generate, hash, header, known, pretty, unknown, FAMILIES, VERSION,
};
use crate::module_api_fixtures::copy_tree;
use lekalo_contract_gates::{capture_for, check_status, sha256, Contracts, Result, SchemaResource};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs};
use tempfile::TempDir;

const PROFILE: &str = "architecture-profile";
const REPORT: &str = "architecture-profile-report";
const ADOPTION: &str = "architecture-adoption";
const GOLDENS: &str = "tests/fixtures/architecture-profile/golden";
const PREDECESSOR: &str = "contracts/diagnostic-registry.v0.6.4.json";
const PROVENANCE: &str = "tests/fixtures/fixture-provenance.json";

fn read(root: &Path, path: &str) -> Result<Value> {
    let path = root.join(path);
    let source = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(serde_json::from_slice(&source)?)
}

fn array<'a>(document: &'a Value, name: &str) -> &'a [Value] {
    document[name].as_array().unwrap()
}

fn find<'a>(rows: &'a Value, key: &str, value: &str) -> &'a Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row[key] == value)
        .unwrap_or_else(|| panic!("missing {key} {value}"))
}

fn find_mut<'a>(rows: &'a mut Value, key: &str, value: &str) -> &'a mut Value {
    rows.as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row[key] == value)
        .unwrap_or_else(|| panic!("missing {key} {value}"))
}

fn row_id<'a>(document: &'a Value, module: &str, measurement: &str) -> &'a Value {
    array(document, "rows")
        .iter()
        .find(|row| row["module"] == module && row["measurement"] == measurement)
        .unwrap()
}

fn sort_profiles(document: &mut Value) {
    document["profiles"]
        .as_array_mut()
        .unwrap()
        .sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
}

fn preflight(root: &Path, binary: &Path) -> Result<(Contracts, BTreeMap<String, String>)> {
    let mut resources = FAMILIES
        .iter()
        .map(|name| {
            let file = format!("{name}.schema.v{VERSION}.json");
            SchemaResource::read(root, name, &file, None)
                .map_err(|error| format!("{file}: {error}").into())
        })
        .collect::<Result<Vec<_>>>()?;
    if !binary.is_file() {
        return Err("binary-missing: cargo build --workspace --locked must precede gate".into());
    }
    assert_eq!(generate(root, true)?, 11);
    let old = read(root, PREDECESSOR)?;
    let registry = read(
        root,
        &format!("contracts/diagnostic-registry.v{VERSION}.json"),
    )?;
    let entries = array(&registry, "entries");
    let previous = array(&old, "entries");
    assert_eq!(
        entries.len(),
        previous.len() + 8,
        "successor must preserve the predecessor plus 8 diagnostics"
    );
    let by_id: BTreeMap<_, _> = entries
        .iter()
        .map(|row| (row["id"].as_str().unwrap(), row))
        .collect();
    for entry in previous {
        let id = entry["id"].as_str().unwrap();
        assert_eq!(by_id.get(id), Some(&entry), "{id}: predecessor drift");
    }
    let codes: BTreeSet<_> = entries
        .iter()
        .map(|row| row["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes.len(),
        entries.len(),
        "duplicate architecture registry code"
    );
    resources.push(SchemaResource::read(
        root,
        "registry",
        &format!("diagnostic-registry.schema.v{VERSION}.json"),
        None,
    )?);
    let schemas = Contracts::compile(resources)?;
    schemas.validate("registry", &registry)?;
    let provenance = read(root, PROVENANCE)?;
    assert_eq!(
        array(&provenance, "families")
            .iter()
            .filter(|row| row["family"] == PROFILE && row["origin"] == "synthetic")
            .count(),
        1
    );
    let rules = by_id
        .into_iter()
        .map(|(id, row)| (id.to_owned(), row["code"].as_str().unwrap().to_owned()))
        .collect();
    Ok((schemas, rules))
}

struct Reply {
    envelope: Value,
    value: Value,
    raw: String,
}

struct Gate<'a> {
    root: &'a Path,
    binary: PathBuf,
    work: TempDir,
    schemas: Contracts,
    registry: BTreeMap<String, String>,
    emitted: BTreeSet<String>,
    goldens: Vec<Value>,
    calls: usize,
    write: bool,
    multibyte: usize,
    unicode: usize,
    advisory: usize,
}

impl Gate<'_> {
    fn file(&self, name: &str, value: &Value) -> Result<String> {
        self.raw_file(name, &pretty(value)?)
    }

    fn raw_file(&self, name: &str, source: &str) -> Result<String> {
        let file = self.work.path().join(name);
        fs::write(&file, source)?;
        Ok(file
            .into_os_string()
            .into_string()
            .map_err(|_| "fixture path is not UTF-8")?)
    }

    fn invoke(&mut self, args: &[&str], status: &str) -> Result<Reply> {
        let mut command = Command::new(&self.binary);
        command
            .current_dir(self.work.path())
            .args(["--json", "--no-cache", "architecture-profile"])
            .args(args);
        let output = capture_for(&mut command, 32 * 1024 * 1024, Duration::from_secs(60))?;
        let expected = match status {
            "valid" => 0,
            "invalid" => 1,
            "denied" => 3,
            "unsupported-version" => 5,
            _ => return Err(format!("unknown expected status {status}").into()),
        };
        check_status(&output, args, expected)?;
        let primary = if matches!(status, "invalid" | "unsupported-version") {
            assert!(
                output.stdout.is_empty(),
                "{}: diagnostics on stdout",
                args[0]
            );
            output.stderr
        } else {
            assert!(output.stderr.is_empty(), "{}: unexpected stderr", args[0]);
            output.stdout
        };
        let raw = String::from_utf8(primary)?.trim().to_owned();
        let envelope: Value =
            serde_json::from_str(&raw).map_err(|error| format!("{}: {error}", args.join(" ")))?;
        assert_eq!(envelope["status"], status, "{}: {raw}", args[0]);
        if let Some(diagnostics) = envelope["diagnostics"].as_array() {
            for diagnostic in diagnostics {
                let id = diagnostic["id"].as_str().unwrap();
                if id.starts_with("architecture-profile.") {
                    self.emitted.insert(id.to_owned());
                    assert_eq!(diagnostic["registry_version"], VERSION, "{id}");
                    assert_eq!(diagnostic["code"], self.registry[id], "{id}");
                }
            }
        }
        let value = envelope
            .get("architectureProfile")
            .or_else(|| envelope["payload"].get("architectureProfile"))
            .cloned()
            .unwrap_or(Value::Null);
        self.calls += 1;
        Ok(Reply {
            envelope,
            value,
            raw,
        })
    }

    fn valid(&mut self, args: &[&str]) -> Result<Value> {
        Ok(self.invoke(args, "valid")?.value)
    }

    fn reason(&mut self, args: &[&str], status: &str, reason: &str) -> Result<()> {
        let reply = self.invoke(args, status)?;
        assert!(
            array(&reply.envelope, "reasonCodes")
                .iter()
                .any(|id| id == reason),
            "missing reason {reason}: {}",
            reply.raw
        );
        Ok(())
    }

    fn rejected(
        &mut self,
        value: &Value,
        reason: &str,
        assess: bool,
        extra: &[&str],
    ) -> Result<()> {
        let path = self.file("bad.json", value)?;
        self.rejected_path(&path, reason, assess, extra)
    }

    fn rejected_path(
        &mut self,
        path: &str,
        reason: &str,
        assess: bool,
        extra: &[&str],
    ) -> Result<()> {
        let mut args = if assess {
            vec!["assess", "--all"]
        } else {
            vec!["resolve", "--architecture-profile", "ai-strict"]
        };
        args.extend(["--architecture-profiles", path]);
        args.extend_from_slice(extra);
        let status = if reason == "architecture-profile.version-unsupported" {
            "unsupported-version"
        } else {
            "invalid"
        };
        self.reason(&args, status, reason)
    }

    fn gold(&mut self, name: &str, family: &str, value: &Value) -> Result<()> {
        self.schemas.validate(family, value)?;
        self.goldens.push(json!({"name":name,"family":family}));
        let path = self.root.join(GOLDENS).join(format!("{name}.json"));
        let expected = pretty(value)?;
        if self.write {
            fs::write(path, expected)?;
        } else if fs::read(path)? != expected.as_bytes() {
            return Err(format!("golden drift {name}").into());
        }
        Ok(())
    }

    fn verify_token_estimate(&self, strict: &Value) -> Result<()> {
        let args = [
            "--json",
            "--no-cache",
            "context-budget",
            "--module",
            "planner",
            "--budget",
            "1000000",
        ];
        let output = capture_for(
            Command::new(&self.binary)
                .current_dir(self.work.path())
                .args(args),
            16 * 1024 * 1024,
            Duration::from_secs(60),
        )?;
        check_status(&output, &args, 0)?;
        let doc: Value = serde_json::from_slice(&output.stdout)?;
        let report = doc
            .get("contextBudget")
            .or_else(|| doc.get("report"))
            .unwrap_or(&doc);
        fn estimate(value: &Value, highest: &mut Option<u64>) {
            if let Some(fields) = value.as_object() {
                let fact = &value["minimumRequiredSemanticTokens"];
                if fact["state"] == "known" {
                    let tokens = fact["value"].as_u64().unwrap();
                    *highest = Some(highest.map_or(tokens, |prior| prior.max(tokens)));
                }
                for child in fields.values() {
                    estimate(child, highest);
                }
            } else if let Some(items) = value.as_array() {
                for child in items {
                    estimate(child, highest);
                }
            }
        }
        let mut highest = None;
        estimate(report, &mut highest);
        let expected = highest.ok_or("context-budget report lacks its token estimate")?;
        assert_eq!(
            row_id(strict, "planner", "minimumRequiredSemanticTokens")["value"]["value"],
            expected
        );
        Ok(())
    }
}

fn verify_profiles(gate: &mut Gate<'_>) -> Result<(Value, Value, Value, Value, Value)> {
    let catalog = gate.valid(&["catalog"])?;
    let rules = array(&catalog, "rules");
    assert_eq!(rules.len(), 15);
    assert_eq!(
        rules
            .iter()
            .filter(|rule| rule["mandatory"] == true)
            .count(),
        1
    );
    let registry_bytes = fs::read(
        gate.root
            .join(format!("contracts/diagnostic-registry.v{VERSION}.json")),
    )?;
    assert_eq!(catalog["registryRef"]["digest"], sha256(registry_bytes));
    assert!(rules.iter().all(|rule| rule["owner"] == "lekalo-core"
        && !rule["rationale"].as_str().unwrap_or_default().is_empty()
        && !rule["alternative"].as_str().unwrap_or_default().is_empty()));
    assert_eq!(
        find(
            &catalog["rules"],
            "id",
            "architecture.deterministic-generation"
        )["blockingBasis"],
        "semantic"
    );
    for id in [
        "architecture.justified-abstractions",
        "architecture.immutable-defaults",
    ] {
        assert_eq!(
            find(&catalog["rules"], "id", id)["blockingBasis"],
            "advisory"
        );
    }
    let wire = serde_json::to_string(&catalog)?;
    for marker in ["PHP", "Laravel", "Mago"] {
        assert!(!wire.contains(marker), "target-specific catalog rule");
    }
    gate.gold("catalog", "architecture-rule-catalog", &catalog)?;
    let document = read(
        gate.root,
        &format!("contracts/architecture-profile.v{VERSION}.json"),
    )?;
    let ids = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&document["profiles"]),
        [
            "ai-strict",
            "contracted-standard",
            "legacy-observed",
            "managed-generated"
        ]
    );
    gate.gold("profiles", PROFILE, &document)?;
    let resolved = gate.valid(&["resolve", "--architecture-profile", "ai-strict"])?;
    assert_eq!(
        ids(&resolved["chain"]),
        ["legacy-observed", "contracted-standard", "ai-strict"]
    );
    let required = array(&resolved, "rules")
        .iter()
        .filter(|row| row["required"] == true)
        .map(|row| row["id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        required,
        [
            "architecture.bounded-context",
            "architecture.explicit-dependencies",
            "architecture.stable-semantic-ids"
        ]
    );
    gate.gold("resolved", "architecture-profile-resolved", &resolved)?;
    let lock = gate.valid(&["lock"])?;
    gate.gold("lock", "architecture-profile-lock", &lock)?;
    let path = gate.file("lock.json", &lock)?;
    let args = [
        "assess",
        "--all",
        "--architecture-profile",
        "ai-strict",
        "--check",
    ];
    let strict = gate.valid(&[&args[..], &["--architecture-lock", &path]].concat())?;
    assert_eq!(strict["assessment"], "enforced-core");
    let rows = array(&strict, "rows");
    assert_eq!(rows.len(), 30);
    let modules: Vec<_> = rows
        .iter()
        .map(|row| row["module"].as_str().unwrap())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    assert_eq!(modules, ["notify", "planner"]);
    let planner = row_id(&strict, "planner", "fanOutModules");
    assert_eq!(planner["value"], known(json!(1)));
    assert_eq!(planner["witnesses"], json!(["notify"]));
    assert_eq!(
        row_id(&strict, "notify", "fanOutModules")["value"],
        known(json!(0))
    );
    assert!(rows
        .iter()
        .filter(|row| row["measurement"] == "minimumRequiredSemanticTokens")
        .all(|row| row["coverage"] == "complete" && row["value"]["value"].as_u64().unwrap() > 0));
    gate.verify_token_estimate(&strict)?;
    gate.gold("report", REPORT, &strict)?;
    assert_eq!(
        gate.invoke(&args, "valid")?.raw,
        gate.invoke(&args, "valid")?.raw,
        "repeated CLI bytes"
    );
    let legacy = gate.valid(&["assess", "--all"])?;
    assert!(array(&legacy, "rows")
        .iter()
        .filter(|row| row["ruleId"] != "architecture.stable-semantic-ids")
        .all(|row| row["coverage"] == "disabled"));
    let standard = gate.invoke(
        &[
            "assess",
            "--module",
            "planner",
            "--architecture-profile",
            "contracted-standard",
            "--check",
        ],
        "valid",
    )?;
    assert_eq!(array(&standard.value, "rows").len(), 15);
    assert!(array(&standard.envelope, "reasonCodes")
        .contains(&json!("architecture-profile.evidence-incomplete")));
    let managed = gate
        .invoke(
            &[
                "assess",
                "--all",
                "--architecture-profile",
                "managed-generated",
                "--check",
            ],
            "denied",
        )?
        .value;
    assert!(array(&managed, "rows").iter().any(|row| row["ruleId"]
        == "architecture.deterministic-generation"
        && row["disposition"] == "evidence-gap"
        && row["coverage"] == "unsupported"));
    Ok((catalog, document, resolved, lock, strict))
}

struct Measured {
    document: Value,
    path: String,
    violation: Value,
    adoption: Value,
    adoption_path: String,
    baseline: String,
}

impl Measured {
    fn args(&self) -> [&str; 6] {
        [
            "assess",
            "--all",
            "--architecture-profile",
            "measured",
            "--architecture-profiles",
            &self.path,
        ]
    }

    fn adopt_args(&self, path: &str, date: &str) -> Vec<String> {
        self.args()
            .into_iter()
            .chain([
                "--check",
                "--baseline",
                &self.baseline,
                "--adoption",
                path,
                "--as-of",
                date,
            ])
            .map(str::to_owned)
            .collect()
    }
}

fn verify_measurement(
    gate: &mut Gate<'_>,
    document: &Value,
    resolved: &Value,
    strict: &Value,
) -> Result<Measured> {
    let mut measured = document.clone();
    measured["profiles"].as_array_mut().unwrap().push(json!({
        "id":"measured","version":"1","extends":unknown(),"rules":resolved["rules"],
    }));
    sort_profiles(&mut measured);
    let change_limit = |input: &mut Value, value| {
        let profile = find_mut(&mut input["profiles"], "id", "measured");
        let dependency = find_mut(
            &mut profile["rules"],
            "id",
            "architecture.explicit-dependencies",
        );
        dependency["limit"] =
            known(json!({"maximum":value,"calibrationRef":"synthetic/fan-out-equality"}));
    };
    change_limit(&mut measured, 1);
    let equality = gate.file("equal.json", &measured)?;
    gate.valid(&[
        "assess",
        "--all",
        "--architecture-profile",
        "measured",
        "--architecture-profiles",
        &equality,
        "--check",
    ])?;
    change_limit(&mut measured, 0);
    let path = gate.file("measured.json", &measured)?;
    let args = [
        "assess",
        "--all",
        "--architecture-profile",
        "measured",
        "--architecture-profiles",
        &path,
    ];
    let violation = gate
        .invoke(&[&args[..], &["--check"]].concat(), "denied")?
        .value;
    assert_eq!(violation["modelRef"], strict["modelRef"]);
    assert_eq!(violation["irRef"], strict["irRef"]);
    let denied = array(&violation, "rows")
        .iter()
        .filter(|row| row["disposition"] == "violation")
        .collect::<Vec<_>>();
    assert_eq!(denied.len(), 1);
    let debt = denied[0];
    assert_eq!(debt["severity"], "warning");
    assert!(!debt["rationale"].as_str().unwrap_or_default().is_empty());
    assert!(!debt["alternative"].as_str().unwrap_or_default().is_empty());
    assert_eq!(debt["witnesses"], json!(["notify"]));
    gate.gold("violation", REPORT, &violation)?;

    let base = gate.file("base.json", document)?;
    let diff = gate.valid(&[
        "diff",
        "--base-profiles",
        &base,
        "--candidate-profiles",
        &path,
    ])?;
    assert!(array(&diff, "changes")
        .iter()
        .any(|change| change["member"] == "membership"));
    gate.gold("diff", "architecture-profile-diff", &diff)?;
    let no_diff = gate.valid(&[
        "diff",
        "--base-profiles",
        &equality,
        "--candidate-profiles",
        &path,
    ])?;
    assert!(array(&no_diff, "changes")
        .iter()
        .any(|change| change["member"] == "limit" && change["strength"] == "strengthened"));
    let baseline = gate.file("baseline.json", &violation)?;
    let mut adoption = header(ADOPTION);
    adoption["snapshotRef"] = violation["snapshotRef"].clone();
    adoption["baselineRef"] = json!(hash(&violation));
    adoption["entries"] = json!([{
        "ruleId":debt["ruleId"],"module":debt["module"],"conditionDigest":debt["conditionDigest"],
        "owner":"synthetic-owner","reason":"Adopt existing synthetic module fan-out while retaining its exact condition.",
        "reviewRef":"synthetic/review-84","expiresOn":"2026-10-05",
    }]);
    gate.gold("adoption", ADOPTION, &adoption)?;
    let adoption_path = gate.file("adoption.json", &adoption)?;
    let measured = Measured {
        document: measured,
        path,
        violation: violation.clone(),
        adoption,
        adoption_path,
        baseline,
    };
    let adapt = measured.adopt_args(&measured.adoption_path, "2026-10-04");
    let adopted = gate.valid(&adapt.iter().map(String::as_str).collect::<Vec<_>>())?;
    assert_eq!(adopted["assessment"], "adopting");
    assert_eq!(
        find(&adopted["rows"], "disposition", "adopted")["value"],
        debt["value"]
    );
    gate.gold("adopted", REPORT, &adopted)?;
    gate.invoke(
        &[
            &measured.args()[..],
            &["--check", "--baseline", &measured.baseline],
        ]
        .concat(),
        "denied",
    )?;
    let expired = measured.adopt_args(&measured.adoption_path, "2026-10-06");
    gate.invoke(
        &expired.iter().map(String::as_str).collect::<Vec<_>>(),
        "denied",
    )?;
    let module = [
        "assess",
        "--module",
        "planner",
        "--architecture-profile",
        "measured",
        "--architecture-profiles",
        &measured.path,
    ];
    let module_baseline = gate
        .invoke(&[&module[..], &["--check"]].concat(), "denied")?
        .value;
    let mut module_ledger = measured.adoption.clone();
    module_ledger["baselineRef"] = json!(hash(&module_baseline));
    let module_file = gate.file("module-baseline.json", &module_baseline)?;
    let module_adoption = gate.file("module-adoption.json", &module_ledger)?;
    let module_adopt = [
        &module[..],
        &[
            "--check",
            "--baseline",
            &module_file,
            "--adoption",
            &module_adoption,
            "--as-of",
            "2026-10-04",
        ],
    ]
    .concat();
    assert_eq!(gate.valid(&module_adopt)?["assessment"], "adopting");

    let imports = gate.work.path().join("lekalo/modules/planner/module.yaml");
    let saved = fs::read_to_string(&imports)?;
    let extra = gate.work.path().join("lekalo/modules/alerts");
    fs::create_dir(&extra)?;
    fs::write(extra.join("module.yaml"),"schema_version: \"0.2.16\"\ndefinitions:\n  - id: alerts\n    kind: module\n    version: 1\n")?;
    fs::write(
        &imports,
        saved.replacen("      - notify", "      - notify\n      - alerts", 1),
    )?;
    let worse = gate.invoke(&module_adopt, "denied")?.value;
    let dependencies = find(
        &worse["rows"],
        "ruleId",
        "architecture.explicit-dependencies",
    );
    assert_eq!(dependencies["value"]["value"], 2);
    assert_ne!(dependencies["conditionDigest"], debt["conditionDigest"]);
    fs::write(imports, saved)?;
    fs::remove_dir_all(extra)?;

    let baseline_before = fs::read(&measured.baseline)?;
    let adoption_before = fs::read(&measured.adoption_path)?;
    let mut broken = measured.adoption.clone();
    broken["entries"][0]["conditionDigest"] = json!(format!("sha256:{}", "0".repeat(64)));
    let broken_path = gate.file("broken-adoption.json", &broken)?;
    let invalid = measured.adopt_args(&broken_path, "2026-10-04");
    gate.reason(
        &invalid.iter().map(String::as_str).collect::<Vec<_>>(),
        "invalid",
        "architecture-profile.adoption-invalid",
    )?;
    assert_eq!(fs::read(&measured.baseline)?, baseline_before);
    assert_eq!(fs::read(&measured.adoption_path)?, adoption_before);

    let mut other_scope = measured.violation.clone();
    other_scope["scope"]["id"] = json!("another");
    let other_path = gate.file("other-scope.json", &other_scope)?;
    gate.reason(
        &[&measured.args()[..], &["--baseline", &other_path]].concat(),
        "invalid",
        "architecture-profile.baseline-incomparable",
    )?;
    let alter: [fn(&mut Value); 5] = [
        |report| {
            report["rows"].as_array_mut().unwrap().pop();
        },
        |report| {
            find_mut(&mut report["rows"], "coverage", "unsupported")["coverage"] = json!("complete")
        },
        |report| report["rows"][0]["conditionDigest"] = json!(format!("sha256:{}", "0".repeat(64))),
        |report| {
            report["profiles"][0]["rules"].as_array_mut().unwrap().pop();
        },
        |report| {
            find_mut(&mut report["rows"], "disposition", "violation")["disposition"] =
                json!("observed")
        },
    ];
    for change in alter {
        let mut malformed = measured.violation.clone();
        change(&mut malformed);
        let path = gate.file("forged.json", &malformed)?;
        gate.invoke(
            &[&measured.args()[..], &["--baseline", &path]].concat(),
            "invalid",
        )?;
    }
    Ok(measured)
}

const INVALID: &str = "architecture-profile.input-invalid";
const WEAKENING: &str = "architecture-profile.weakening-unacknowledged";

fn policy_controls(
    gate: &mut Gate<'_>,
    document: &Value,
    resolved: &Value,
    lock: &Value,
    measured: &Measured,
) -> Result<()> {
    let mut module_scope = document.clone();
    module_scope["assignments"] =
        json!([{"scope":{"kind":"module","id":"planner"},"profileRef":resolved["profileRef"]}]);
    let path = gate.file("scopes.json", &module_scope)?;
    let scoped = gate.valid(&["assess", "--all", "--architecture-profiles", &path])?;
    assert_eq!(
        row_id(&scoped, "planner", "fanOutModules")["coverage"],
        "complete"
    );
    assert_eq!(
        row_id(&scoped, "notify", "fanOutModules")["coverage"],
        "disabled"
    );
    let mut project_scope = document.clone();
    project_scope["assignments"] =
        json!([{"scope":{"kind":"project","id":"planner"},"profileRef":resolved["profileRef"]}]);
    let project_path = gate.file("project-scope.json", &project_scope)?;
    let opts = ["assess", "--all", "--architecture-profiles", &project_path];
    assert_eq!(
        gate.valid(&[&opts[..], &["--check"]].concat())?["profiles"][0]["profileRef"]["id"],
        "ai-strict"
    );
    gate.invoke(
        &[&opts[..], &["--architecture-profile", "legacy-observed"]].concat(),
        "invalid",
    )?;
    module_scope["assignments"][0]["scope"]["id"] = json!("foreign");
    gate.rejected(&module_scope, INVALID, true, &[])?;
    module_scope["assignments"][0]["scope"]["id"] = json!("planner");
    module_scope["assignments"][0]["profileRef"] = array(lock, "profiles")
        .iter()
        .find(|row| row["profileRef"]["id"] == "legacy-observed")
        .unwrap()["profileRef"]
        .clone();
    gate.rejected(
        &module_scope,
        WEAKENING,
        true,
        &["--architecture-profile", "ai-strict"],
    )?;
    for kind in ["path", "recursive", "project:*"] {
        let mut malformed = project_scope.clone();
        malformed["assignments"][0]["scope"]["kind"] = json!(kind);
        gate.rejected(&malformed, INVALID, false, &[])?;
        gate.schemas.rejects(PROFILE, &malformed);
    }
    let mut wildcard = project_scope;
    wildcard["assignments"][0]["scope"]["id"] = json!("*");
    gate.rejected(&wildcard, INVALID, false, &[])?;
    gate.schemas.rejects(PROFILE, &wildcard);
    let mut bad_lock = lock.clone();
    bad_lock["profiles"][0]["rules"]
        .as_array_mut()
        .unwrap()
        .pop();
    let path = gate.file("bad-lock.json", &bad_lock)?;
    gate.invoke(
        &[
            "assess",
            "--all",
            "--architecture-profile",
            "ai-strict",
            "--check",
            "--architecture-lock",
            &path,
        ],
        "invalid",
    )?;

    for (field, value) in [
        ("enabled", json!(false)),
        ("required", json!(false)),
        ("severity", json!("info")),
    ] {
        let mut malformed = document.clone();
        let mut rule = find(&resolved["rules"], "id", "architecture.stable-semantic-ids").clone();
        rule[field] = value;
        let rules = find_mut(&mut malformed["profiles"], "id", "contracted-standard")["rules"]
            .as_array_mut()
            .unwrap();
        rules.push(rule);
        rules.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
        gate.rejected(&malformed, INVALID, false, &[])?;
    }
    let mut weaker = document.clone();
    let rule = &mut find_mut(&mut weaker["profiles"], "id", "ai-strict")["rules"][0];
    rule["enabled"] = json!(false);
    rule["required"] = json!(false);
    gate.rejected(&weaker, WEAKENING, false, &[])?;
    let mut cycle = document.clone();
    find_mut(&mut cycle["profiles"], "id", "legacy-observed")["extends"] =
        known(resolved["profileRef"].clone());
    gate.rejected(
        &cycle,
        "architecture-profile.inheritance-invalid",
        false,
        &[],
    )?;
    let mut missing = document.clone();
    missing["profiles"][0]["extends"]["value"]["id"] = json!("missing");
    gate.rejected(
        &missing,
        "architecture-profile.inheritance-invalid",
        false,
        &[],
    )?;
    let mut versioned = document.clone();
    versioned["schemaVersion"] = json!("lekalo/architecture-profile/v99.0.0");
    gate.rejected(
        &versioned,
        "architecture-profile.version-unsupported",
        false,
        &[],
    )?;
    let mut foreign = document.clone();
    foreign["catalogRef"]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    gate.rejected(&foreign, INVALID, false, &[])?;
    let mut extension = document.clone();
    extension["profiles"][0]["rules"][0]["extension"] = json!(true);
    gate.rejected(&extension, INVALID, false, &[])?;
    gate.schemas.rejects(PROFILE, &extension);

    let duplicate = pretty(document)?.replacen(
        "\"assignments\": []",
        "\"assignments\": [], \"assignments\": []",
        1,
    );
    let path = gate.raw_file("bad.json", &duplicate)?;
    gate.rejected_path(&path, INVALID, false, &[])?;
    for limit in [
        known(json!({"maximum":-1,"calibrationRef":"fixture"})),
        known(json!({"maximum":0,"calibrationRef":""})),
        json!({"state":"known"}),
    ] {
        let mut malformed = measured.document.clone();
        let profile = find_mut(&mut malformed["profiles"], "id", "measured");
        find_mut(
            &mut profile["rules"],
            "id",
            "architecture.explicit-dependencies",
        )["limit"] = limit;
        gate.rejected(&malformed, INVALID, false, &[])?;
        gate.schemas.rejects(PROFILE, &malformed);
    }
    let mut subjective = measured.document.clone();
    let profile = find_mut(&mut subjective["profiles"], "id", "measured");
    find_mut(
        &mut profile["rules"],
        "id",
        "architecture.justified-abstractions",
    )["limit"] = known(json!({"maximum":0,"calibrationRef":"fixture/style"}));
    gate.rejected(&subjective, INVALID, false, &[])?;
    Ok(())
}

fn with_profile(document: &Value, id: &str, parent: Value, rules: Value) -> Value {
    let mut child = document.clone();
    child["profiles"].as_array_mut().unwrap().push(json!({
        "id":id,"version":"1","extends":parent,"rules":rules,
    }));
    sort_profiles(&mut child);
    child
}

fn advisory_controls(
    gate: &mut Gate<'_>,
    catalog: &Value,
    document: &Value,
    lock: &Value,
) -> Result<()> {
    let parent = array(lock, "profiles")
        .iter()
        .find(|row| row["profileRef"]["id"] == "contracted-standard")
        .unwrap();
    for advisory in array(catalog, "rules")
        .iter()
        .filter(|rule| rule["blockingBasis"] == "advisory")
    {
        let id = advisory["id"].as_str().unwrap();
        let mut selection = find(&parent["rules"], "id", id).clone();
        selection["required"] = json!(true);
        let child = with_profile(
            document,
            "required-advisory",
            known(parent["profileRef"].clone()),
            json!([selection]),
        );
        gate.schemas.validate(PROFILE, &child)?;
        let path = gate.file("required-advisory.json", &child)?;
        let root_rules = array(parent, "rules")
            .iter()
            .map(|rule| {
                if rule["id"] == id {
                    selection.clone()
                } else {
                    rule.clone()
                }
            })
            .collect::<Vec<_>>();
        let mut root = document.clone();
        root["assignments"] = json!([]);
        root["profiles"] =
            json!([{"id":"required-root","version":"1","extends":unknown(),"rules":root_rules}]);
        gate.schemas.validate(PROFILE, &root)?;
        let root_path = gate.file("required-root.json", &root)?;
        for args in [
            &[
                "resolve",
                "--architecture-profile",
                "required-advisory",
                "--architecture-profiles",
                &path,
            ][..],
            &[
                "assess",
                "--module",
                "planner",
                "--architecture-profile",
                "required-advisory",
                "--architecture-profiles",
                &path,
                "--check",
            ][..],
            &[
                "resolve",
                "--architecture-profile",
                "required-root",
                "--architecture-profiles",
                &root_path,
            ][..],
        ] {
            gate.reason(args, "invalid", INVALID)?;
            gate.advisory += 1;
        }
        if id == "architecture.justified-abstractions" {
            let base = gate.file("advisory-base.json", document)?;
            for args in [
                &["lock", "--architecture-profiles", &path][..],
                &[
                    "diff",
                    "--base-profiles",
                    &base,
                    "--candidate-profiles",
                    &path,
                ][..],
                &[
                    "assess",
                    "--module",
                    "planner",
                    "--architecture-profile",
                    "required-advisory",
                    "--architecture-profiles",
                    &path,
                ][..],
            ] {
                gate.reason(args, "invalid", INVALID)?;
                gate.advisory += 1;
            }
        }
    }
    Ok(())
}

fn weakening_controls(gate: &mut Gate<'_>, measured: &Measured) -> Result<()> {
    let parent = find(&measured.document["profiles"], "id", "measured");
    let reference = known(json!({"id":parent["id"],"version":"1","digest":hash(&parent["rules"])}));
    let dependency = find(&parent["rules"], "id", "architecture.explicit-dependencies");
    let overrides = [
        json!({"limit":unknown()}),
        json!({"limit":known(json!({"maximum":1,"calibrationRef":"fixture/relax"}))}),
        json!({"severity":"info"}),
        json!({"required":false}),
        json!({"enabled":false,"required":false,"limit":unknown()}),
    ];
    for fields in overrides {
        let mut child = dependency.clone();
        child
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        let policy = with_profile(
            &measured.document,
            "child-measured",
            reference.clone(),
            json!([child]),
        );
        gate.rejected(&policy, WEAKENING, false, &[])?;
    }
    let mut missing_calibration = measured.document.clone();
    let profile = find_mut(&mut missing_calibration["profiles"], "id", "measured");
    let rule = find_mut(
        &mut profile["rules"],
        "id",
        "architecture.explicit-dependencies",
    );
    rule["limit"]["value"]
        .as_object_mut()
        .unwrap()
        .shift_remove("calibrationRef");
    gate.rejected(&missing_calibration, INVALID, false, &[])?;
    gate.schemas.rejects(PROFILE, &missing_calibration);
    Ok(())
}

fn input_controls(
    gate: &mut Gate<'_>,
    document: &Value,
    lock: &Value,
    measured: &Measured,
) -> Result<()> {
    gate.invoke(
        &[
            "resolve",
            "--architecture-profile",
            "ai-strict",
            "--profile-version",
            "2",
        ],
        "unsupported-version",
    )?;
    gate.invoke(&["assess", "--module", "unknown"], "invalid")?;
    let bad_date = measured.adopt_args(&measured.adoption_path, "2026-02-30");
    gate.reason(
        &bad_date.iter().map(String::as_str).collect::<Vec<_>>(),
        "invalid",
        "architecture-profile.adoption-invalid",
    )?;
    let empty = gate.raw_file("empty.json", "")?;
    gate.rejected_path(&empty, INVALID, false, &[])?;
    let huge = gate.raw_file("huge.json", &" ".repeat(8 * 1024 * 1024 + 1))?;
    gate.rejected_path(&huge, INVALID, false, &[])?;

    let control = gate.file("utf8-control-profiles.json", document)?;
    for variant in ["bare", "ascii-prefix", "bom"] {
        for (name, value) in [
            ("resolve", document),
            ("lock", document),
            ("diff-base", document),
            ("diff-candidate", document),
            ("assess-profiles", document),
            ("assess-lock", lock),
            ("assess-baseline", &measured.violation),
            ("assess-adoption", &measured.adoption),
        ] {
            let bytes = match variant {
                "bare" => "é".to_owned(),
                "ascii-prefix" => "{\"x\":é}".to_owned(),
                _ => format!("\u{feff}{}", pretty(value)?),
            };
            let path = gate.raw_file(&format!("malformed-{variant}-{name}.json"), &bytes)?;
            let adopt = measured.adopt_args(&path, "2026-10-04");
            let args = match name {
                "resolve" => vec![
                    "resolve",
                    "--architecture-profile",
                    "ai-strict",
                    "--architecture-profiles",
                    &path,
                ],
                "lock" => vec!["lock", "--architecture-profiles", &path],
                "diff-base" => vec![
                    "diff",
                    "--base-profiles",
                    &path,
                    "--candidate-profiles",
                    &control,
                ],
                "diff-candidate" => vec![
                    "diff",
                    "--base-profiles",
                    &control,
                    "--candidate-profiles",
                    &path,
                ],
                "assess-profiles" => vec!["assess", "--all", "--architecture-profiles", &path],
                "assess-lock" => vec!["assess", "--all", "--architecture-lock", &path],
                "assess-baseline" => [&measured.args()[..], &["--baseline", &path]].concat(),
                _ => adopt.iter().map(String::as_str).collect(),
            };
            let reply = gate.invoke(&args, "invalid")?;
            assert!(array(&reply.envelope, "reasonCodes").contains(&json!(INVALID)));
            assert!(reply.raw.len() <= 4096, "unbounded decoder refusal");
            gate.multibyte += 1;
        }
    }

    let mut ledger = measured.adoption.clone();
    ledger["entries"][0]["reason"] = json!("Reviewed é / 漢 / 😀 debt.");
    gate.schemas.validate(ADOPTION, &ledger)?;
    let literal = pretty(&ledger)?;
    let escaped = literal
        .replace('é', r"\u00e9")
        .replace('漢', r"\u6f22")
        .replace('😀', r"\ud83d\ude00");
    for bytes in [literal, escaped] {
        let path = gate.raw_file("legal-unicode-adoption.json", &bytes)?;
        let args = measured.adopt_args(&path, "2026-10-04");
        let adopted = gate.valid(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
        assert_eq!(adopted["assessment"], "adopting");
        gate.unicode += 1;
    }

    let commands = gate.work.path().join("lekalo/modules/notify/commands.yaml");
    let saved = fs::read_to_string(&commands)?;
    fs::write(
        &commands,
        saved.replacen("notify.rename_user\"", "notify.missing_effect\"", 1),
    )?;
    let failure = gate.invoke(
        &[
            "assess",
            "--module",
            "planner",
            "--architecture-profile",
            "legacy-observed",
        ],
        "invalid",
    )?;
    assert!(array(&failure.envelope, "reasonCodes")
        .iter()
        .any(|id| !id.as_str().unwrap().starts_with("architecture-profile.")));
    fs::write(commands, saved)?;
    Ok(())
}

fn artifact_faults(root: &Path) -> Result<usize> {
    let scratch = tempfile::tempdir()?;
    let home = scratch.path();
    fs::create_dir(home.join("contracts"))?;
    let predecessor_schema = "contracts/diagnostic-registry.schema.v0.6.4.json";
    let paths = artifacts(root)?;
    for path in paths
        .keys()
        .map(String::as_str)
        .chain([PREDECESSOR, predecessor_schema])
    {
        fs::copy(root.join(path), home.join(path))?;
    }
    let binary = home
        .join("target/debug")
        .join(format!("lekalo{}", env::consts::EXE_SUFFIX));
    let refuses = |needle: &str| {
        let error = preflight(home, &binary)
            .err()
            .expect("preflight accepted missing input");
        assert!(error.to_string().contains(needle), "{error}");
    };
    refuses("binary-missing");
    let schema = format!("contracts/architecture-profile-report.schema.v{VERSION}.json");
    fs::remove_file(home.join(&schema))?;
    refuses("architecture-profile-report.schema");
    fs::copy(root.join(&schema), home.join(&schema))?;
    fs::create_dir_all(binary.parent().unwrap())?;
    fs::write(&binary, "synthetic preflight placeholder")?;
    let catalog = format!("contracts/architecture-rule-catalog.v{VERSION}.json");
    fs::remove_file(home.join(&catalog))?;
    refuses("architecture-rule-catalog");
    fs::copy(root.join(&catalog), home.join(&catalog))?;
    refuses("fixture-provenance.json");
    Ok(4)
}

pub(super) fn verify(root: &Path, write: bool) -> Result<Value> {
    let binary = match env::var_os("LEKALO_BIN") {
        Some(path) => std::path::absolute(path)?,
        None => root
            .join("target/debug")
            .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
    };
    let (schemas, registry) = preflight(root, &binary)?;
    let work = tempfile::Builder::new()
        .prefix("lekalo-issue-84-")
        .tempdir()?;
    copy_tree(
        &root.join("tests/fixtures/context-budget/planner"),
        work.path(),
    )?;
    if write {
        fs::create_dir_all(root.join(GOLDENS))?;
    }
    let mut gate = Gate {
        root,
        binary,
        work,
        schemas,
        registry,
        write,
        emitted: BTreeSet::new(),
        goldens: Vec::new(),
        calls: 0,
        multibyte: 0,
        unicode: 0,
        advisory: 0,
    };
    let (catalog, document, resolved, lock, strict) = verify_profiles(&mut gate)?;
    let measured = verify_measurement(&mut gate, &document, &resolved, &strict)?;
    policy_controls(&mut gate, &document, &resolved, &lock, &measured)?;
    advisory_controls(&mut gate, &catalog, &document, &lock)?;
    weakening_controls(&mut gate, &measured)?;
    input_controls(&mut gate, &document, &lock, &measured)?;

    let mut seen = BTreeSet::new();
    for golden in &gate.goldens {
        let name = golden["name"].as_str().unwrap();
        let family = golden["family"].as_str().unwrap();
        let mut value = read(root, &format!("{GOLDENS}/{name}.json"))?;
        gate.schemas.validate(family, &value)?;
        value["extension"] = json!(true);
        gate.schemas.rejects(family, &value);
        seen.insert(family);
    }
    assert_eq!(seen, FAMILIES.iter().copied().collect());
    let expected: BTreeSet<_> = gate
        .registry
        .keys()
        .filter(|id| id.starts_with("architecture-profile."))
        .cloned()
        .collect();
    assert_eq!(gate.emitted, expected);
    let faults = artifact_faults(root)?;
    let index = format!("{GOLDENS}/index.json");
    if write {
        fs::write(root.join(index), pretty(&json!(gate.goldens))?)?;
    } else {
        assert_eq!(read(root, &index)?, json!(gate.goldens));
    }
    assert_eq!((gate.multibyte, gate.unicode, gate.advisory), (24, 2, 36));
    Ok(json!({
        "ok":true,"product":VERSION,"validator":"boon","families":FAMILIES.len(),
        "goldens":gate.goldens.len(),"registryEntries":gate.registry.len(),"diagnostics":gate.emitted.len(),
        "liveProbes":gate.calls,"artifactFaults":faults,
        "fixProbes":{"multibyteRefusals":gate.multibyte,"unicodeSuccesses":gate.unicode,"advisoryRequiredRefusals":gate.advisory},
        "mode":if write {"authoring"} else {"read-only"},
    }))
}
