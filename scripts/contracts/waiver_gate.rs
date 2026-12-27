use crate::ai_lint_fixture::{
    canonical, hash, known, read, rows, select, select_mut, unknown, Project,
};
use lekalo_contract_gates::{
    separate_pattern_assertions, sha256, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};
use std::cell::Cell;
use std::{env, fs};

const VERSION: &str = "0.6.5";
pub(super) const STORE: &str = "ai-lint-waivers";
pub(super) const FACTS: &str = "waiver-input";
pub(super) const AUDIT: &str = "waiver-audit";
pub(super) const NOW: &str = "2026-10-04T12:00:00Z";
pub(super) const EXPIRES: &str = "2026-11-01T12:00:00Z";
pub(super) const STORE_FILE: &str = "lekalo.waivers.json";
const FAMILIES: &[&str] = &[STORE, FACTS, AUDIT];

pub(super) fn verify(family: &str, write: bool) -> Result<Value> {
    if !FAMILIES.contains(&family) {
        return Err(format!("unknown waiver contract family {family}").into());
    }
    let root = env::current_dir()?;
    crate::lint_schemas::waivers(true)?;
    let binary = match env::var_os("LEKALO_BIN") {
        Some(path) => std::path::absolute(path)?,
        None => root
            .join("target/debug")
            .join(format!("lekalo{}", env::consts::EXE_SUFFIX)),
    };
    let project = Project::create(&root, &binary)?;
    let provenance = read(&root, "tests/fixtures/fixture-provenance.json")?;
    let mut schemas = Vec::new();
    for &name in FAMILIES {
        assert_eq!(
            select(&provenance["families"], "family", name)["origin"],
            "synthetic"
        );
        let mut resource =
            SchemaResource::read(&root, name, &format!("{name}.schema.v{VERSION}.json"), None)?;
        separate_pattern_assertions(
            &mut resource.document,
            &[(
                r"^(?!.*(?:^|/)\.{1,2}(?:/|$))[a-z0-9._-]{1,64}(?:/[a-z0-9._-]{1,64})*$",
                r"^[a-z0-9._-]{1,64}(?:/[a-z0-9._-]{1,64})*$",
                r"(?:^|/)\.{1,2}(?:/|$)",
            )],
        );
        schemas.push(resource);
    }
    let gate = Gate {
        project: &project,
        schemas: Contracts::compile(schemas)?,
        family,
        write,
        audits: Cell::new(0),
        registry: read(&root, "tests/fixtures/ai-lint-config/golden/config.json")?["registryRef"]
            .clone(),
    };
    gate.run()
}

pub(super) struct Gate<'a> {
    pub project: &'a Project<'a>,
    pub schemas: Contracts,
    family: &'a str,
    write: bool,
    audits: Cell<u32>,
    registry: Value,
}

pub(super) fn approve(entry: &mut Value) {
    let mut subject = entry.clone();
    let properties = subject.as_object_mut().unwrap();
    properties.shift_remove("approvalRef");
    properties.shift_remove("lifecycle");
    entry["approvalRef"]["subjectDigest"] = json!(hash(&subject));
}

pub(super) fn text(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or_else(|| panic!("expected a string, found {value}"))
}

pub(super) fn scope(kind: &str, id: &Value) -> Value {
    json!({"kind": kind, "id": id})
}

pub(super) fn entry(facts: &Value, fact: &Value, id: &str, scope: Value) -> Value {
    let mut value = json!({
        "id": id, "findingId": fact["id"], "factDigest": hash(fact),
        "selector": fact["selector"], "scope": scope, "subject": fact["subject"], "target": fact["target"],
        "profileRef": facts["profileRef"], "conditionDigest": fact["conditionDigest"],
        "owner": "fixture-owner", "approver": "fixture-reviewer",
        "approvalRef": {"id": "decision/88/approval", "subjectDigest": sha256("pending")},
        "reason": "Temporary synthetic capability risk with a tracked replacement.",
        "createdAt": NOW, "expiresAt": known(EXPIRES), "reviewAfter": unknown(),
        "sourceRef": {"kind": "issue", "id": "ichinya/lekalo#88", "digest": unknown()},
        "acceptedRisk": "correctness", "fingerprint": fact["fingerprint"], "lifecycle": "active",
        "supersedes": unknown(),
    });
    approve(&mut value);
    value
}

pub(super) fn common<'a>(facts: &'a str, config: &'a str) -> [&'a str; 8] {
    [
        "--facts",
        facts,
        "--profile-kind",
        "ai-lint",
        "--lint-config",
        config,
        "--profile",
        "ci",
    ]
}

pub(super) fn lint_args(config: &str) -> [&str; 8] {
    [
        "ai-lint",
        "--module",
        "planner",
        "--config",
        config,
        "--lint-profile",
        "ci",
        "--waiver-facts",
    ]
}

pub(super) fn add<'a>(
    fact: &'a Value,
    id: &'a str,
    common: &[&'a str],
    approval: &'a str,
    reason: &'a str,
    scoped: bool,
) -> Vec<&'a str> {
    let symbol = [
        "--symbol",
        fact["symbol"]["value"].as_str().unwrap_or_default(),
    ];
    let scope_flags = if scoped {
        symbol.as_slice()
    } else {
        &["--project-scope"]
    };
    [
        ["waivers", "add", text(&fact["selector"]["id"])].as_slice(),
        common,
        &["--id", id],
        scope_flags,
        &[
            "--subject",
            text(&fact["subject"]),
            "--target",
            text(&fact["target"]),
            "--owner",
            "fixture-owner",
            "--approver",
            "fixture-reviewer",
            "--approval-ref",
            approval,
            "--reason",
            reason,
            "--source-issue",
            "ichinya/lekalo#88",
            "--expires",
            EXPIRES,
        ],
    ]
    .concat()
}

impl Gate<'_> {
    pub(super) fn store(&self, facts: &Value, entries: &[Value]) -> Value {
        json!({
            "schemaVersion": "lekalo/ai-lint-waivers/v0.6.5",
            "identity": "dev.lekalo.ai-lint-waivers@0.6.5",
            "projectId": facts["projectId"], "registryRef": self.registry, "entries": entries,
        })
    }

    pub(super) fn write(&self, name: &str, value: &Value) -> Result<()> {
        self.project.write(name, value)?;
        Ok(())
    }

    pub(super) fn cli(&self, args: &[&str], code: i32) -> Result<Value> {
        let with_time;
        let args = if matches!(args, ["waivers", "audit" | "add", ..]) && !args.contains(&"--as-of")
        {
            with_time = [args, &["--as-of", NOW]].concat();
            &with_time
        } else {
            args
        };
        let raw = self.project.raw(args, code)?;
        let mut envelope: Value = serde_json::from_str(&raw)
            .map_err(|error| format!("{error}: {}", raw.chars().take(1000).collect::<String>()))?;
        if let Some(payload) = envelope["payload"].as_object().cloned() {
            let status = envelope["status"].clone();
            envelope.as_object_mut().unwrap().extend(payload);
            envelope["status"] = status;
        }
        Ok(envelope)
    }

    pub(super) fn audit(&self, common: &[&str], flags: &[&str], code: i32) -> Result<Value> {
        let result = self.cli(
            &[["waivers", "audit"].as_slice(), common, flags].concat(),
            code,
        )?;
        let audit = result["audit"].clone();
        self.schemas.validate(AUDIT, &audit)?;
        Ok(audit)
    }

    pub(super) fn store_bytes(&self) -> Result<Vec<u8>> {
        Ok(fs::read(self.project.path().join(STORE_FILE))?)
    }

    fn golden(&self, family: &str, name: &str, value: &Value) -> Result<()> {
        if self.family != family {
            return Ok(());
        }
        self.schemas.validate(family, value)?;
        let directory = if family == STORE {
            "golden-v0.6.5"
        } else {
            "golden"
        };
        let path = self
            .project
            .root
            .join(format!("tests/fixtures/{family}/{directory}/{name}.json"));
        let bytes = canonical(value) + "\n";
        if self.write {
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, bytes)?;
        } else if fs::read(&path)? != bytes.as_bytes() {
            return Err(format!("fresh binary golden drift: {}", path.display()).into());
        }
        Ok(())
    }

    fn run(&self) -> Result<Value> {
        let lint = lint_args(&self.project.policy_path);
        let raw = self.cli(&lint, 0)?;
        let facts = &raw["waiverInput"];
        self.schemas.validate(FACTS, facts)?;
        let fact = rows(facts, "facts")
            .iter()
            .find(|f| f["symbol"]["state"] == "known" && f["target"] == "model")
            .ok_or("missing emitted model waiver fact")?;
        let flags = common("facts.json", "lint-config.json");
        self.write("facts.json", facts)?;
        let scoped = self.store(
            facts,
            &[entry(
                facts,
                fact,
                "waiver-depth",
                scope("symbol", &fact["symbol"]["value"]),
            )],
        );
        self.write(STORE_FILE, &scoped)?;
        self.schemas.validate(STORE, &scoped)?;
        self.golden(FACTS, "lint-facts", facts)?;
        self.golden(STORE, "scoped", &scoped)?;
        self.receipts(facts, fact, &scoped, &flags)?;
        self.profile_checks(facts, fact)?;
        let evidence = self.live(&lint, &raw, facts, &scoped)?;
        let native_pin_controls = crate::waiver_producer_gate::native_pins(self, &evidence)?;
        let producer_domain_controls =
            crate::waiver_producer_gate::domains(self, &evidence, &lint, facts)?;
        let model_shape_controls =
            crate::waiver_producer_gate::shapes(self, &evidence, &lint, facts)?;
        self.store_checks(facts, fact, &scoped, &flags)?;
        Ok(json!({
            "ok": true, "family": self.family, "version": VERSION, "validator": "boon",
            "live": true, "audits": self.audits.get(), "nativePinControls": native_pin_controls,
            "producerDomainControls": producer_domain_controls, "modelShapeControls": model_shape_controls,
        }))
    }

    fn receipts(&self, facts: &Value, fact: &Value, store: &Value, common: &[&str]) -> Result<()> {
        let audit = |store: &Value, input: &Value, time: &str, extra: &[&str]| {
            self.write(STORE_FILE, store)?;
            self.write("facts.json", input)?;
            let report = self.audit(common, &[["--as-of", time].as_slice(), extra].concat(), 0)?;
            self.audits.set(self.audits.get() + 1);
            Ok::<_, Box<dyn std::error::Error>>(report)
        };
        let active = audit(store, facts, NOW, &[])?;
        assert_eq!(active["summary"]["waived"], 1);
        assert_eq!(active["entries"][0]["status"], "active");
        let active_fact = decision(&active, fact);
        assert_eq!(&active_fact["fact"], fact);
        assert_eq!(active_fact["waiver"]["value"], "waiver-depth");
        self.golden(AUDIT, "active", &active)?;
        let at = audit(store, facts, EXPIRES, &[])?;
        assert_eq!(at["summary"]["waived"], 1);
        assert_eq!(at["entries"][0]["status"], "expiring");
        let expired = audit(store, facts, "2026-11-01T12:00:01Z", &[])?;
        assert_eq!(expired["summary"]["waived"], 0);
        assert_eq!(expired["entries"][0]["status"], "expired");
        self.golden(AUDIT, "expired", &expired)?;
        let mut after_review = store.clone();
        after_review["entries"][0]["reviewAfter"] = known(NOW);
        approve(&mut after_review["entries"][0]);
        assert_eq!(
            audit(&after_review, facts, "2026-10-04T12:00:01Z", &[])?["entries"][0]["status"],
            "expired"
        );
        assert_eq!(
            audit(store, facts, "2026-10-04T11:59:59Z", &[])?["entries"][0]["status"],
            "unverifiable"
        );

        for pin in ["adapter", "revision", "capabilities", "model", "ir"] {
            let mut changed = store.clone();
            changed["entries"][0]["fingerprint"][pin] = known(sha256(format!("changed-{pin}")));
            approve(&mut changed["entries"][0]);
            let current = audit(&changed, facts, NOW, &[])?;
            assert_eq!(current["entries"][0]["status"], "stale");
            if matches!(pin, "adapter" | "revision" | "capabilities") {
                assert!(rows(&current["entries"][0], "mismatchedPins").contains(&json!(pin)));
            }
            if pin == "revision" {
                self.golden(AUDIT, "stale", &current)?;
            }
        }
        let mut unknown_pin = store.clone();
        unknown_pin["entries"][0]["fingerprint"]["revision"] = unknown();
        approve(&mut unknown_pin["entries"][0]);
        assert_eq!(
            audit(&unknown_pin, facts, NOW, &[])?["entries"][0]["status"],
            "unverifiable"
        );

        for (kind, id) in [
            ("symbol", &fact["symbol"]["value"]),
            ("module", &fact["module"]["value"]),
            ("project", &facts["projectId"]),
            ("target", &fact["target"]),
            ("profile", &facts["profileRef"]["id"]),
        ] {
            let mut narrowed = self.store(
                facts,
                &[entry(
                    facts,
                    fact,
                    &format!("scope-{kind}"),
                    scope(kind, id),
                )],
            );
            assert_eq!(audit(&narrowed, facts, NOW, &[])?["summary"]["waived"], 1);
            narrowed["entries"][0]["scope"]["id"] = json!(if kind == "symbol" {
                "planner.unrelated"
            } else {
                "unrelated"
            });
            approve(&mut narrowed["entries"][0]);
            assert_eq!(audit(&narrowed, facts, NOW, &[])?["summary"]["waived"], 0);
        }
        let mut unrelated = facts.clone();
        let mut other = fact.clone();
        other["id"] = json!(sha256("unrelated-symbol"));
        other["symbol"] = known("planner.edit_task_cmd");
        other["subject"] = json!("planner.edit_task_cmd");
        unrelated["facts"]
            .as_array_mut()
            .unwrap()
            .push(other.clone());
        let report = audit(store, &unrelated, NOW, &[])?;
        assert_eq!(report["summary"]["waived"], 1);
        assert_eq!(decision(&report, &other)["waiver"]["state"], "unknown");
        let mut orphan = facts.clone();
        orphan["facts"] = json!([]);
        orphan["complete"] = json!(true);
        assert_eq!(
            audit(store, &orphan, NOW, &[])?["entries"][0]["status"],
            "orphan"
        );
        orphan["complete"] = json!(false);
        assert_eq!(
            audit(store, &orphan, NOW, &[])?["entries"][0]["status"],
            "unexamined"
        );

        let broad = self.store(
            facts,
            &[entry(
                facts,
                fact,
                "project-occurrence",
                scope("project", &facts["projectId"]),
            )],
        );
        let mut replacement = facts.clone();
        let mut sample = fact.clone();
        sample["id"] = json!(sha256("replaced-occurrence"));
        sample["symbol"] = known("planner.edit_task_cmd");
        replacement["facts"] = json!([sample]);
        assert_eq!(
            audit(&broad, &replacement, NOW, &[])?["summary"]["waived"],
            0
        );
        replacement["facts"][0]["id"] = fact["id"].clone();
        let collision = audit(&broad, &replacement, NOW, &[])?;
        assert_eq!(collision["summary"]["waived"], 0);
        assert_eq!(collision["entries"][0]["status"], "stale");
        assert!(rows(&collision["entries"][0], "mismatchedPins").contains(&json!("fact")));
        let mut revoked = store.clone();
        revoked["entries"][0]["lifecycle"] = json!("revoked");
        assert_eq!(audit(&revoked, facts, NOW, &[])?["summary"]["waived"], 0);
        let mut superseded = store.clone();
        superseded["entries"][0]["lifecycle"] = json!("superseded");
        let mut replacement = entry(
            facts,
            fact,
            "replacement",
            scope("symbol", &fact["symbol"]["value"]),
        );
        replacement["supersedes"] = known("waiver-depth");
        approve(&mut replacement);
        superseded["entries"]
            .as_array_mut()
            .unwrap()
            .push(replacement);
        let lineage = audit(&superseded, facts, NOW, &[])?;
        assert_eq!(lineage["summary"]["waived"], 1);
        assert_eq!(lineage["summary"]["superseded"], 1);

        let invalid: &[fn(&mut Value)] = &[
            |v| v["entries"][0]["scope"]["id"] = json!("*"),
            |v| v["entries"][0]["scope"]["id"] = json!("planner.*"),
            |v| v["entries"][0]["reason"] = json!(" "),
            |v| v["entries"][0]["expiresAt"] = unknown(),
            |v| v["entries"][0]["owner"] = v["entries"][0]["approver"].clone(),
            |v| v["entries"][0]["createdAt"] = json!("2026-02-30T00:00:00Z"),
            |v| {
                let first = v["entries"][0].clone();
                v["entries"].as_array_mut().unwrap().push(first);
            },
            |v| v["entries"][0]["supersedes"] = known("missing"),
        ];
        for mutate in invalid {
            let mut bad = store.clone();
            mutate(&mut bad);
            bad["entries"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .for_each(approve);
            self.write(STORE_FILE, &bad)?;
            self.write("facts.json", facts)?;
            self.cli(&[["waivers", "audit"].as_slice(), common].concat(), 1)?;
            self.audits.set(self.audits.get() + 1);
        }

        let mut forged = store.clone();
        forged["entries"][0]["reason"] = json!("Unreviewed change");
        self.write(STORE_FILE, &forged)?;
        self.cli(&["waivers", "list"], 1)?;
        let source = canonical(store);
        self.project.write_raw(
            STORE_FILE,
            source.replacen("\"entries\":", "\"entries\":[],\"entries\":", 1),
        )?;
        self.cli(&["waivers", "list"], 1)?;
        self.write(STORE_FILE, store)?;
        self.project.write_raw(
            STORE_FILE,
            source.replacen("\"entries\":", "\"entr\\u0069es\":[],\"entries\":", 1),
        )?;
        self.cli(&["waivers", "list"], 1)?;

        for (family, sample) in [(STORE, store), (FACTS, facts), (AUDIT, &active)] {
            let mut invalid = sample.clone();
            invalid["unexpected"] = json!(true);
            self.schemas.rejects(family, &invalid);
        }
        self.write(STORE_FILE, store)?;
        self.write("facts.json", facts)?;
        let listed = self.cli(&["waivers", "list"], 0)?;
        assert_eq!(listed["effectiveness"], "unexamined");
        assert_eq!(listed["storeDigest"], hash(store));

        self.write("base.json", store)?;
        let mut changed = store.clone();
        changed["entries"][0]["reason"] = json!(format!(
            "{} Reviewed update.",
            text(&changed["entries"][0]["reason"])
        ));
        approve(&mut changed["entries"][0]);
        let diff = audit(&changed, facts, NOW, &["--base", "base.json"])?;
        assert_eq!(diff["changes"][0]["kind"], "changed");
        assert_ne!(diff["doneDigest"], active["doneDigest"]);
        self.golden(AUDIT, "review-diff", &diff)?;
        let done = ["--done", text(&active["doneDigest"])];
        audit(store, facts, NOW, &done)?;
        self.write(STORE_FILE, &changed)?;
        self.cli(
            &[["waivers", "audit"].as_slice(), common, &done].concat(),
            1,
        )?;
        self.audits.set(self.audits.get() + 1);
        Ok(())
    }

    fn profile_checks(&self, facts: &Value, fact: &Value) -> Result<()> {
        let validation = read(
            self.project.root,
            "contracts/validation-profile.default.v0.6.4.json",
        )?;
        self.write("validation-profile.json", &validation)?;
        let selected = "semantic.public-output-private-type";
        let registry = read(
            self.project.root,
            "contracts/diagnostic-registry.v0.6.4.json",
        )?;
        assert_eq!(
            select(&registry["entries"], "id", selected)["default_severity"],
            "error"
        );
        select(&validation["rules"], "id", selected);

        let mut security = facts.clone();
        security["profileRef"] = json!({"id": validation["profile_id"], "version": validation["version"], "digest": hash(&validation)});
        let mut critical = fact.clone();
        critical["selector"] = json!({"kind": "rule", "id": selected});
        critical["sourceOutcome"] = json!("warning");
        critical["sourceSeverity"] = known("warning");
        security["facts"] = json!([critical]);
        let store = self.store(
            &security,
            &[entry(
                &security,
                &critical,
                "security",
                scope("symbol", &critical["symbol"]["value"]),
            )],
        );
        self.write(STORE_FILE, &store)?;
        self.write("security-facts.json", &security)?;
        let audit = self.audit(
            &[
                "--facts",
                "security-facts.json",
                "--profile-file",
                "validation-profile.json",
                "--profile",
                "default",
            ],
            &["--as-of", NOW, "--check"],
            3,
        )?;
        assert_eq!(audit["summary"]["nonWaivable"], 1);
        assert_eq!(audit["findings"][0]["severity"]["value"], "error");
        assert_eq!(
            audit["findings"][0]["fact"]["sourceSeverity"]["value"],
            "warning"
        );
        assert_eq!(audit["findings"][0]["effectiveGate"], "denied");
        self.golden(AUDIT, "security-critical", &audit)?;

        let mut required = self.project.policy.clone();
        select_mut(&mut required["profiles"], "id", "ci")["gate"]["requiredCoverage"] =
            json!([fact["selector"]["id"]]);
        self.write("required-config.json", &required)?;
        let mut required_facts = facts.clone();
        required_facts["profileRef"]["digest"] = json!(hash(&required));
        let store = self.store(
            &required_facts,
            &[entry(
                &required_facts,
                fact,
                "waiver-depth",
                scope("symbol", &fact["symbol"]["value"]),
            )],
        );
        self.write(STORE_FILE, &store)?;
        self.write("required-facts.json", &required_facts)?;
        let audit = self.cli(
            &[
                ["waivers", "audit"].as_slice(),
                &common("required-facts.json", "required-config.json"),
                &["--as-of", NOW],
            ]
            .concat(),
            0,
        )?;
        assert_eq!(audit["audit"]["summary"]["nonWaivable"], 1);

        let (target, resolved) = self.target_profile()?;
        self.write("target-profile.json", &target)?;
        let mut cap_facts = facts.clone();
        cap_facts["profileRef"] = profile_ref(&resolved);
        let capability = capability_fact(fact.clone());
        cap_facts["facts"] = json!([capability]);
        let store = self.store(
            &cap_facts,
            &[entry(
                &cap_facts,
                &capability,
                "capability-gap",
                scope("symbol", &capability["symbol"]["value"]),
            )],
        );
        self.write("capability-facts.json", &cap_facts)?;
        self.write(STORE_FILE, &store)?;
        let audit = self.audit(
            &[
                "--facts",
                "capability-facts.json",
                "--profile-kind",
                "target",
                "--profile-file",
                "target-profile.json",
                "--profile",
                text(&resolved["id"]),
            ],
            &["--as-of", NOW],
            0,
        )?;
        assert_eq!(audit["summary"]["waived"], 1);
        assert_eq!(audit["findings"][0]["fact"]["sourceOutcome"], "unsupported");
        assert_eq!(audit["findings"][0]["effectiveGate"], "accepted-risk");
        self.golden(FACTS, "capability-facts", &cap_facts)?;
        self.golden(AUDIT, "capability-gap", &audit)?;
        Ok(())
    }

    pub(super) fn target_profile(&self) -> Result<(Value, Value)> {
        Ok((
            read(
                self.project.root,
                "tests/fixtures/target-profile/valid/node.json",
            )?,
            read(
                self.project.root,
                "tests/fixtures/target-profile/valid/resolved/node-postgres-http.expect.json",
            )?,
        ))
    }

    fn live(&self, lint: &[&str], raw: &Value, facts: &Value, store: &Value) -> Result<Value> {
        self.write(STORE_FILE, store)?;
        let store_path = self.project.path().join(STORE_FILE);
        let store_path = store_path
            .to_str()
            .ok_or("waiver store path is not UTF-8")?;
        let live = self.cli(
            &[lint, &["--waivers", store_path, "--as-of", NOW]].concat(),
            0,
        )?;
        assert_eq!(
            live["report"]["summary"]["raw"],
            raw["report"]["summary"]["raw"]
        );
        assert_eq!(live["report"]["summary"]["waived"], 1);
        for finding in rows(&live["report"], "findings") {
            let old = select(&raw["report"]["findings"], "id", text(&finding["id"]));
            let immutable = |value: &Value| {
                let mut value = value.clone();
                let fields = value.as_object_mut().unwrap();
                fields.shift_remove("disposition");
                fields.shift_remove("waiver");
                value
            };
            assert_eq!(immutable(finding), immutable(old));
        }
        self.schemas.validate(AUDIT, &live["waiverAudit"])?;
        let all: Vec<_> = rows(facts, "facts")
            .iter()
            .enumerate()
            .map(|(index, fact)| {
                entry(
                    facts,
                    fact,
                    &format!("all-{index}"),
                    scope("project", &facts["projectId"]),
                )
            })
            .collect();
        let all_file = self
            .project
            .write("all-waivers.json", &self.store(facts, &all))?;
        let all = self.cli(
            &[lint, &["--waivers", &all_file, "--as-of", NOW, "--check"]].concat(),
            0,
        )?;
        assert_eq!(all["report"]["summary"]["active"], 0);
        self.cli(
            &[
                lint,
                &[
                    "--waivers",
                    &all_file,
                    "--as-of",
                    "2026-11-01T12:00:01Z",
                    "--check",
                ],
            ]
            .concat(),
            3,
        )?;

        let mut evidence = self.project.all_evidence("node-typescript")?;
        evidence["pins"]["capabilities"] = known(sha256("synthetic-capability-map"));
        let input = self.project.write("native.json", &evidence)?;
        let native_args = [lint, &["--evidence", &input]].concat();
        let native = self.cli(&native_args, 0)?;
        let native_facts = &native["waiverInput"];
        let native_fact = rows(native_facts, "facts")
            .iter()
            .find(|f| f["target"] == evidence["target"] && f["path"]["state"] == "known")
            .ok_or("missing native fact with a path")?;
        let store = self.store(
            native_facts,
            &[entry(
                native_facts,
                native_fact,
                "path-waiver",
                scope("path", &native_fact["path"]["value"]),
            )],
        );
        let path_store = self.project.write("path-store.json", &store)?;
        let result = self.cli(
            &[
                native_args.as_slice(),
                &["--waivers", &path_store, "--as-of", NOW],
            ]
            .concat(),
            0,
        )?;
        assert_eq!(result["report"]["summary"]["waived"], 1);
        self.golden(FACTS, "native-facts", native_facts)?;

        let mut newer = evidence.clone();
        newer["producer"]["version"] = json!(VERSION);
        let file = self.project.write("new-adapter.json", &newer)?;
        let stale = self.cli(
            &[
                lint,
                &[
                    "--evidence",
                    &file,
                    "--waivers",
                    &path_store,
                    "--as-of",
                    NOW,
                ],
            ]
            .concat(),
            0,
        )?;
        assert_eq!(stale["waiverAudit"]["entries"][0]["status"], "stale");
        assert!(
            rows(&stale["waiverAudit"]["entries"][0], "mismatchedPins").contains(&json!("adapter"))
        );
        let mut new_revision = evidence.clone();
        new_revision["pins"]["revision"] = known("b".repeat(40));
        let file = self.project.write("new-revision.json", &new_revision)?;
        let stale = self.cli(
            &[
                lint,
                &[
                    "--evidence",
                    &file,
                    "--waivers",
                    &path_store,
                    "--as-of",
                    NOW,
                ],
            ]
            .concat(),
            0,
        )?;
        assert_eq!(stale["waiverAudit"]["entries"][0]["status"], "stale");
        assert!(rows(&stale["waiverAudit"]["entries"][0], "mismatchedPins")
            .contains(&json!("revision")));
        Ok(evidence)
    }

    fn store_checks(
        &self,
        facts: &Value,
        fact: &Value,
        store: &Value,
        common: &[&str],
    ) -> Result<()> {
        self.write(STORE_FILE, &self.store(facts, &[]))?;
        self.write("facts.json", facts)?;
        let add = add(
            fact,
            "added",
            common,
            "decision/88/add",
            "Reviewed temporary synthetic risk.",
            true,
        );
        let before = self.store_bytes()?;
        let preview = self.cli(&add, 0)?;
        self.schemas.validate(STORE, &preview["candidate"])?;
        assert_eq!(preview["applied"], false);
        assert_eq!(self.store_bytes()?, before);
        self.cli(
            &[add.as_slice(), &["--apply", &sha256("wrong-plan")]].concat(),
            1,
        )?;
        assert_eq!(self.store_bytes()?, before);
        let apply = [add.as_slice(), &["--apply", text(&preview["planId"])]].concat();
        let applied = self.cli(&apply, 0)?;
        assert_eq!(applied["applied"], true);
        assert_eq!(
            self.store_bytes()?,
            (canonical(&applied["candidate"]) + "\n").as_bytes()
        );
        self.cli(&apply, 1)?;
        for home in [
            "package.json",
            "../outside.json",
            ".lekalo/cache.sqlite",
            "lekalo/project.yaml",
        ] {
            self.cli(&["waivers", "list", "--store", home], 1)?;
        }
        let linked = self.project.path().join("hardlink.json");
        fs::hard_link(self.project.path().join(STORE_FILE), &linked)?;
        self.cli(&["waivers", "list"], 1)?;
        fs::remove_file(linked)?;

        self.cli(&["lock"], 0)?;
        let lock = sha256(fs::read_to_string(self.project.path().join("lekalo.lock"))?.trim_end());
        let mut locked_facts = facts.clone();
        locked_facts["lockRef"] = known(lock.clone());
        self.write(STORE_FILE, store)?;
        self.write("facts.json", &locked_facts)?;
        let args = [["waivers", "audit"].as_slice(), common, &["--locked"]].concat();
        let result = self.cli(&args, 0)?;
        assert_eq!(result["audit"]["lockRef"]["value"], lock);
        locked_facts["lockRef"] = known(sha256("other-lock"));
        self.write("facts.json", &locked_facts)?;
        self.cli(&args, 1)?;
        Ok(())
    }
}

pub(super) fn decision<'a>(audit: &'a Value, fact: &Value) -> &'a Value {
    rows(audit, "findings")
        .iter()
        .find(|row| row["fact"]["id"] == fact["id"])
        .unwrap()
}

pub(super) fn profile_ref(resolved: &Value) -> Value {
    json!({"id": resolved["id"], "version": resolved["version"], "digest": hash(resolved)})
}

pub(super) fn capability_fact(mut fact: Value) -> Value {
    fact["selector"] = json!({"kind": "capability", "id": "transport.streaming"});
    fact["sourceOutcome"] = json!("unsupported");
    fact
}
