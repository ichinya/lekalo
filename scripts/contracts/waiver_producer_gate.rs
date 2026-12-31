use crate::ai_lint_fixture::{canonical, hash, known, rows, unknown};
use crate::waiver_gate::{
    add, capability_fact, common, decision, lint_args, profile_ref, scope, text, Gate, AUDIT,
    FACTS, NOW, STORE, STORE_FILE,
};
use lekalo_contract_gates::{sha256, Result};
use serde_json::{json, Value};

const STRING_RULE: &str = "hidden.string-reference";
const DEPTH_RULE: &str = "indirection.depth-exceeded";
const MODEL: &str = "model";

fn only_rule(gate: &Gate, rule: &str) -> Value {
    let mut policy = gate.project.policy.clone();
    for profile in policy["profiles"].as_array_mut().unwrap() {
        let enabled = profile["id"] != "off";
        for row in profile["rules"].as_array_mut().unwrap() {
            row["enabled"] = json!(enabled && row["id"] == rule);
        }
    }
    policy
}

fn native_lint<'a>(config: &'a str, evidence: &'a str) -> Vec<&'a str> {
    [lint_args(config).as_slice(), &["--evidence", evidence]].concat()
}

fn refuse_apply(gate: &Gate, add: &[&str], plan: &str) -> Result<()> {
    let bytes = gate.store_bytes()?;
    for extra in [[].as_slice(), &["--apply", plan]] {
        let rejected = gate.cli(&[add, extra].concat(), 1)?;
        assert!(canonical(&rejected).contains("waivers-ineligible-candidate"));
        assert_eq!(gate.store_bytes()?, bytes);
    }
    Ok(())
}

fn unavailable(audit: &Value, fact: &Value, exact_reasons: bool) {
    let entry = &audit["entries"][0];
    assert_eq!(entry["status"], "unverifiable");
    assert_eq!(entry["effective"], false);
    let limitation = json!("fingerprint-unverifiable");
    if exact_reasons {
        assert_eq!(entry["reasonCodes"], json!([limitation]));
    } else {
        assert!(rows(entry, "reasonCodes").contains(&limitation));
        assert_eq!(audit["findings"][0]["effectiveGate"], "denied");
    }
    assert_eq!(audit["summary"]["waived"], 0);
    assert_eq!(&audit["findings"][0]["fact"], fact);
}

fn native_pin_add<'a>(fact: &'a Value, flags: &[&'a str]) -> Vec<&'a str> {
    add(
        fact,
        "native-pin-control",
        flags,
        "decision/88/native-pin",
        "Synthetic native provenance admission control.",
        true,
    )
}

pub(super) fn native_pins(gate: &Gate, evidence: &Value) -> Result<usize> {
    let config_file = "native-pin-config.json";
    let evidence_file = "native-pin-evidence.json";
    let fact_file = "native-pin-facts.json";
    gate.write(config_file, &only_rule(gate, STRING_RULE))?;
    let args = native_lint(config_file, evidence_file);
    let common = common(fact_file, config_file);
    let produce = |evidence: &Value| {
        gate.write(evidence_file, evidence)?;
        let result = gate.cli(&[args.as_slice(), &["--check"]].concat(), 3)?;
        let facts = &result["waiverInput"];
        gate.schemas.validate(FACTS, facts)?;
        assert_eq!(result["report"]["summary"]["raw"], 1);
        assert_eq!(facts["facts"][0]["target"], evidence["target"]);
        gate.write(fact_file, facts)?;
        Ok::<_, Box<dyn std::error::Error>>(result)
    };
    let emitted = produce(evidence)?;
    let facts = &emitted["waiverInput"];
    gate.write(STORE_FILE, &gate.store(facts, &[]))?;
    let args_add = native_pin_add(&facts["facts"][0], &common);
    let preview = gate.cli(&args_add, 0)?;
    gate.schemas.validate(STORE, &preview["candidate"])?;
    let plan = text(&preview["planId"]);
    let applied = gate.cli(&[args_add.as_slice(), &["--apply", plan]].concat(), 0)?;
    assert_eq!(applied["applied"], true);
    let path = gate.project.path().join(STORE_FILE);
    let path = path.to_str().ok_or("waiver store path is not UTF-8")?;
    let live_args = [
        args.as_slice(),
        &["--waivers", path, "--as-of", NOW, "--check"],
    ]
    .concat();
    let known = gate.cli(&live_args, 0)?;
    assert_eq!(known["report"]["summary"]["waived"], 1);
    assert_eq!(known["report"]["summary"]["active"], 0);

    let mut controls = 0;
    for pin in ["capabilities", "revision"] {
        for state in ["unsupported", "unknown", "withheld"] {
            let mut missing = evidence.clone();
            missing["pins"][pin] = json!({"state": state});
            let emitted = produce(&missing)?;
            let facts = &emitted["waiverInput"];
            let fact = &facts["facts"][0];
            assert_eq!(fact["fingerprint"][pin]["state"], state);
            gate.write(STORE_FILE, &gate.store(facts, &[]))?;
            refuse_apply(gate, &native_pin_add(fact, &common), plan)?;
            let matching = gate.store(
                facts,
                &[crate::waiver_gate::entry(
                    facts,
                    fact,
                    "missing-native-pin",
                    scope("symbol", &fact["symbol"]["value"]),
                )],
            );
            gate.schemas.validate(STORE, &matching)?;
            gate.write(STORE_FILE, &matching)?;
            unavailable(&gate.audit(&common, &["--check"], 3)?, fact, false);
            let live = gate.cli(&live_args, 3)?;
            gate.schemas.validate(AUDIT, &live["waiverAudit"])?;
            assert_eq!(live["report"]["findings"], emitted["report"]["findings"]);
            assert_eq!(live["report"]["summary"]["waived"], 0);
            assert_eq!(live["report"]["summary"]["active"], 1);
            assert_eq!(live["waiverAudit"]["entries"][0]["status"], "unverifiable");
            controls += 1;
        }
    }
    let mut disguised = evidence.clone();
    disguised["target"] = json!(MODEL);
    for row in disguised["coverage"].as_array_mut().unwrap() {
        row["target"] = json!(MODEL);
    }
    gate.write(evidence_file, &disguised)?;
    gate.cli(&args, 1)?;
    Ok(controls + 1)
}

pub(super) fn domains(
    gate: &Gate,
    evidence: &Value,
    lint: &[&str],
    model_facts: &Value,
) -> Result<usize> {
    use crate::waiver_gate::entry;
    let config_file = "domain-config.json";
    let evidence_file = "domain-evidence.json";
    let fact_file = "domain-facts.json";
    gate.write(config_file, &only_rule(gate, STRING_RULE))?;
    let native_args = native_lint(config_file, evidence_file);
    let domain = common(fact_file, config_file);
    let model_args = common(fact_file, "lint-config.json");
    let model = rows(model_facts, "facts")
        .iter()
        .find(|f| f["target"] == MODEL && f["symbol"]["state"] == "known")
        .ok_or("missing genuine model fact")?;
    gate.write(fact_file, model_facts)?;
    gate.write(STORE_FILE, &gate.store(model_facts, &[]))?;
    let add_model = add(
        model,
        "domain-model-positive",
        &model_args,
        "decision/88/domain",
        "Synthetic reserved producer-domain admission control.",
        true,
    );
    let positive = gate.cli(&add_model, 0)?;
    gate.schemas.validate(STORE, &positive["candidate"])?;
    let plan = text(&positive["planId"]);
    let applied = gate.cli(&[add_model.as_slice(), &["--apply", plan]].concat(), 0)?;
    assert_eq!(applied["applied"], true);
    assert_eq!(
        gate.audit(&model_args, &["--check"], 0)?["summary"]["waived"],
        1
    );

    let mut controls = 1;
    for name in [
        "capabilities",
        "adapter",
        "both",
        "known",
        "native-id-rewrite",
        "model-binding-native-selector",
    ] {
        let mut sample = evidence.clone();
        if matches!(name, "capabilities" | "both") {
            sample["pins"]["capabilities"] = json!({"state": "unsupported"});
        }
        gate.write(evidence_file, &sample)?;
        let mut facts =
            gate.cli(&[native_args.as_slice(), &["--check"]].concat(), 3)?["waiverInput"].clone();
        assert_eq!(rows(&facts, "facts").len(), 1);
        let fact = &mut facts["facts"][0];
        fact["target"] = json!(MODEL);
        if matches!(name, "adapter" | "both") {
            fact["fingerprint"]["adapter"] = json!({"state": "unsupported"});
        }
        if name == "native-id-rewrite" {
            fact["id"] = json!(hash(&json!([
                fact["selector"]["id"],
                fact["subject"],
                MODEL,
                fact["symbol"]
            ])));
        }
        if name == "model-binding-native-selector" {
            fact["id"] = json!(hash(&json!([
                model["selector"]["id"],
                fact["subject"],
                MODEL,
                fact["symbol"]
            ])));
            fact["fingerprint"]["revision"] = known(hash(&json!([
                fact["fingerprint"]["model"]["value"],
                fact["fingerprint"]["ir"]["value"]
            ])));
            fact["fingerprint"]["adapter"] = json!({"state": "unsupported"});
            fact["fingerprint"]["capabilities"] = json!({"state": "unsupported"});
            fact["path"] = unknown();
        }
        let fact = &facts["facts"][0];
        gate.schemas.validate(FACTS, &facts)?;
        gate.write(fact_file, &facts)?;
        gate.write(STORE_FILE, &gate.store(&facts, &[]))?;
        let id = format!("domain-{name}");
        let args = add(
            fact,
            &id,
            &domain,
            "decision/88/domain",
            "Synthetic reserved producer-domain admission control.",
            true,
        );
        refuse_apply(gate, &args, plan)?;
        let stored = gate.store(
            &facts,
            &[entry(
                &facts,
                fact,
                &format!("stored-domain-{name}"),
                scope("symbol", &fact["symbol"]["value"]),
            )],
        );
        gate.schemas.validate(STORE, &stored)?;
        gate.write(STORE_FILE, &stored)?;
        unavailable(&gate.audit(&domain, &["--check"], 3)?, fact, false);
        controls += 1;
    }

    let mut mixed_evidence = evidence.clone();
    mixed_evidence["pins"]["capabilities"] = json!({"state": "unsupported"});
    gate.write("domain-mixed-evidence.json", &mixed_evidence)?;
    let mixed = gate.cli(
        &[lint, &["--evidence", "domain-mixed-evidence.json"]].concat(),
        0,
    )?["waiverInput"]
        .clone();
    let model = rows(&mixed, "facts")
        .iter()
        .find(|f| f["target"] == MODEL)
        .ok_or("missing mixed model fact")?;
    let native = rows(&mixed, "facts")
        .iter()
        .find(|f| f["selector"]["id"] == STRING_RULE && f["target"] != MODEL)
        .ok_or("missing mixed native fact")?;
    for reverse in [false, true] {
        let mut input = mixed.clone();
        let mut changed = native.clone();
        changed["target"] = json!(MODEL);
        set_pair(&mut input, model, changed, reverse);
        gate.schemas.validate(FACTS, &input)?;
        gate.write(fact_file, &input)?;
        let entries: Vec<_> = rows(&input, "facts")
            .iter()
            .enumerate()
            .map(|(index, fact)| {
                entry(
                    &input,
                    fact,
                    &format!("domain-mixed-{index}"),
                    scope("symbol", &fact["symbol"]["value"]),
                )
            })
            .collect();
        let matching = gate.store(&input, &entries);
        gate.schemas.validate(STORE, &matching)?;
        gate.write(STORE_FILE, &matching)?;
        let audit = gate.audit(&model_args, &["--check"], 3)?;
        assert_eq!(audit["summary"]["waived"], 1);
        assert_eq!(decision(&audit, native)["waiver"]["state"], "unknown");
        controls += 1;
    }
    Ok(controls)
}

fn set_pair(input: &mut Value, model: &Value, changed: Value, reverse: bool) {
    input["facts"] = if reverse {
        json!([changed, model])
    } else {
        json!([model, changed])
    };
}

fn model_shape(mut fact: Value) -> Value {
    fact["target"] = json!(MODEL);
    fact["id"] = json!(hash(&json!([
        DEPTH_RULE,
        fact["subject"],
        MODEL,
        fact["symbol"]
    ])));
    fact["fingerprint"]["revision"] = known(hash(&json!([
        fact["fingerprint"]["model"]["value"],
        fact["fingerprint"]["ir"]["value"],
    ])));
    fact["fingerprint"]["adapter"] = json!({"state": "unsupported"});
    fact["fingerprint"]["capabilities"] = json!({"state": "unsupported"});
    fact["path"] = unknown();
    fact
}

pub(super) fn shapes(
    gate: &Gate,
    evidence: &Value,
    lint: &[&str],
    model_facts: &Value,
) -> Result<usize> {
    use crate::waiver_gate::entry;
    let config_file = "shape-config.json";
    let evidence_file = "shape-evidence.json";
    let fact_file = "shape-facts.json";
    let mut config = only_rule(gate, DEPTH_RULE);
    for profile in config["profiles"].as_array_mut().unwrap() {
        profile["thresholds"]["semanticDependencyDepth"] = known(100);
    }
    gate.write(config_file, &config)?;
    let mut evidence = evidence.clone();
    evidence["pins"]["capabilities"] = json!({"state": "unsupported"});
    gate.write(evidence_file, &evidence)?;
    let args = native_lint(config_file, evidence_file);
    let native_facts =
        gate.cli(&[args.as_slice(), &["--check"]].concat(), 3)?["waiverInput"].clone();
    gate.schemas.validate(FACTS, &native_facts)?;
    assert_eq!(rows(&native_facts, "facts").len(), 1);
    let native = &native_facts["facts"][0];
    assert_eq!(native["selector"]["id"], DEPTH_RULE);
    assert_eq!(native["target"], evidence["target"]);
    assert_eq!(native["symbol"]["state"], "unknown");
    assert!(text(&native["subject"]).starts_with("sha256:"));

    let mut controls = 0;
    let mut refuse =
        |facts: &Value, fact: &Value, id: &str, args: &[&str], flags: &[&str], code| {
            let mut input = facts.clone();
            input["facts"] = json!([fact]);
            gate.schemas.validate(FACTS, &input)?;
            gate.write(fact_file, &input)?;
            gate.write(STORE_FILE, &gate.store(&input, &[]))?;
            let add_args = add(
                fact,
                id,
                args,
                "decision/88/shape",
                "Synthetic emitted Model producer shape control.",
                false,
            );
            refuse_apply(
                gate,
                &[add_args.as_slice(), flags].concat(),
                &sha256("old-forged-plan"),
            )?;
            let stored = gate.store(
                &input,
                &[entry(
                    &input,
                    fact,
                    &format!("stored-{id}"),
                    scope("project", &input["projectId"]),
                )],
            );
            gate.schemas.validate(STORE, &stored)?;
            gate.write(STORE_FILE, &stored)?;
            unavailable(&gate.audit(args, &["--check"], code)?, fact, true);
            controls += 1;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
    let shape_args = common(fact_file, config_file);
    let model_args = common(fact_file, "lint-config.json");
    refuse(
        &native_facts,
        &model_shape(native.clone()),
        "shape-native-depth",
        &shape_args,
        &[],
        3,
    )?;
    let mut claimed = native.clone();
    claimed["symbol"] = known("planner.focus_task");
    claimed["module"] = known("planner");
    claimed["sourceConfidence"] = known("exact");
    let claimed = model_shape(claimed);
    refuse(
        &native_facts,
        &claimed,
        "shape-native-subject",
        &shape_args,
        &[],
        3,
    )?;

    let model = rows(model_facts, "facts")
        .iter()
        .find(|f| f["target"] == MODEL)
        .ok_or("missing model fact")?;
    type ShapeMutation = (&'static str, fn(&mut Value));
    let mutations: &[ShapeMutation] = &[
        ("unknown-symbol", |f| f["symbol"] = unknown()),
        ("withheld-symbol", |f| {
            f["symbol"] = json!({"state": "withheld"})
        }),
        ("unsupported-symbol", |f| {
            f["symbol"] = json!({"state": "unsupported"})
        }),
        ("unrelated-subject", |f| {
            f["subject"] = json!("planner.focus_task");
            assert_ne!(f["subject"], f["symbol"]["value"]);
        }),
        ("unknown-module", |f| f["module"] = unknown()),
        ("high-confidence", |f| f["sourceConfidence"] = known("high")),
        ("unknown-confidence", |f| f["sourceConfidence"] = unknown()),
        ("withheld-confidence", |f| {
            f["sourceConfidence"] = json!({"state": "withheld"})
        }),
    ];
    for (name, mutate) in mutations {
        let mut fact = model.clone();
        mutate(&mut fact);
        refuse(
            model_facts,
            &model_shape(fact),
            &format!("shape-{name}"),
            &model_args,
            &[],
            3,
        )?;
    }

    let (target, resolved) = gate.target_profile()?;
    gate.write("shape-target.json", &target)?;
    let target_args = [
        "--facts",
        fact_file,
        "--profile-kind",
        "target",
        "--profile-file",
        "shape-target.json",
        "--profile",
        text(&resolved["id"]),
    ];
    for (name, source) in [
        ("depth", model_shape(native.clone())),
        ("native-subject", claimed),
    ] {
        let mut capability = native_facts.clone();
        capability["profileRef"] = profile_ref(&resolved);
        refuse(
            &capability,
            &capability_fact(source),
            &format!("shape-capability-{name}"),
            &target_args,
            &["--capability", "--risk", "capability-gap"],
            0,
        )?;
    }

    let mixed =
        gate.cli(&[lint, &["--evidence", evidence_file]].concat(), 0)?["waiverInput"].clone();
    let real_model = rows(&mixed, "facts")
        .iter()
        .find(|f| f["target"] == MODEL)
        .ok_or("missing mixed model fact")?;
    let depth = rows(&mixed, "facts")
        .iter()
        .find(|f| f["target"] == evidence["target"] && f["selector"]["id"] == DEPTH_RULE)
        .ok_or("missing mixed native depth fact")?;
    for reverse in [false, true] {
        let mut input = mixed.clone();
        set_pair(&mut input, real_model, model_shape(depth.clone()), reverse);
        gate.schemas.validate(FACTS, &input)?;
        gate.write(fact_file, &input)?;
        let entries: Vec<_> = rows(&input, "facts")
            .iter()
            .enumerate()
            .map(|(index, fact)| {
                entry(
                    &input,
                    fact,
                    &format!("shape-mixed-{index}"),
                    scope("project", &input["projectId"]),
                )
            })
            .collect();
        let decisions = gate.store(&input, &entries);
        gate.schemas.validate(STORE, &decisions)?;
        gate.write(STORE_FILE, &decisions)?;
        let audit = gate.audit(&model_args, &["--check"], 3)?;
        assert_eq!(audit["summary"]["waived"], 1);
        assert_eq!(
            rows(&audit, "entries")
                .iter()
                .filter(|row| row["status"] == "unverifiable")
                .count(),
            1
        );
        let declined = rows(&audit, "findings")
            .iter()
            .find(|f| f["fact"]["id"] != real_model["id"])
            .unwrap();
        assert_eq!(declined["effectiveGate"], "denied");
        controls += 1;
    }
    Ok(controls)
}
