use super::boundaries::{
    check, context_args, detail, diff_pair, export_args, lock_args, AFTER_SNAPSHOT, BEFORE_SNAPSHOT,
};
use super::*;

const DEPENDENCIES: &str = "tests/fixtures/module-api/public-dependencies";
const CLOSED: &str = "closed-shape";

fn context(gate: &Gate, name: &str, doc: &Value, uses: &str, expected: i32) -> Result<Run> {
    let path_name = gate.temp(name, doc)?;
    gate.run(
        &context_args(path(&path_name), "planner", uses, "4000"),
        expected,
    )
}

fn lock_check(gate: &Gate, project: &str, name: &str, expected: i32) -> Result<Run> {
    let mut args = lock_args(project).to_vec();
    args.extend(["--check", "--lock", name]);
    gate.in_project(&args, expected)
}

pub(super) fn admission_policy(gate: &Gate) -> Result<()> {
    for case in 0..5 {
        let mut snapshot = gate.fixture("diff/golden-consumers-before.json")?;
        let consumer = &mut snapshot["consumers"][0];
        match case {
            0 => consumer["consumer"] = json!("BAD ID"),
            1 => consumer["uses"][0]["origin"] = json!("divined"),
            2 => consumer["policy"] = json!({"type": "exact-version", "version": "garbage"}),
            3 => array_mut(consumer, "uses").push(json!({
                "export": "tasks.nonexistent", "member": null, "origin": "declared",
                "sensitivity": "whole-shape", "transitive": false, "edges": [],
            })),
            _ => {}
        }
        seal(&mut snapshot, "lekalo/module-api-consumers/1");
        let file = gate.temp("snapshot-forged.json", &snapshot)?;
        gate.run(
            &diff_pair(AFTER, path(&file), AFTER_SNAPSHOT),
            i32::from(case != 4),
        )?;
    }

    let standalone = gate.read(BUNDLE)?;
    let mut no_facts = standalone.clone();
    for export in array_mut(&mut no_facts, "exports")
        .iter_mut()
        .filter(|export| export["kind"] == "query")
    {
        for key in ["cardinality", "consistency", "pagination"] {
            export.as_object_mut().unwrap().shift_remove(key);
        }
    }
    let mut no_union = standalone.clone();
    for export in array_mut(&mut no_union, "exports")
        .iter_mut()
        .filter(|export| matches!(export["kind"].as_str(), Some("command" | "query")))
    {
        export.as_object_mut().unwrap().shift_remove("errors");
    }
    for (name, mut variant) in [
        ("bundle-no-query-facts.json", no_facts),
        ("bundle-no-union.json", no_union),
    ] {
        seal_bundle(&mut variant);
        gate.schemas.rejects("module-public-contract", &variant);
        context(gate, name, &variant, "tasks.get_task", 1)?;
    }
    let mut bad_project = standalone;
    bad_project["producer"]["project"] = json!("!!!");
    seal_bundle(&mut bad_project);
    context(
        gate,
        "bundle-bad-project.json",
        &bad_project,
        "tasks.get_task",
        1,
    )?;

    gate.project(REFERENCE, "grammar")?;
    for (name, pointer, input) in [
        ("bad-port-id", "/modules/0/ports/0/port", "!"),
        (
            "bad-capability-id",
            "/modules/0/capabilities/0/capability",
            "!nope",
        ),
        (
            "bad-capability-version",
            "/modules/0/capabilities/0/version",
            "garbage",
        ),
        (
            "bad-consumer-id",
            "/modules/0/consumers/0/consumer",
            "BAD ID",
        ),
    ] {
        let mut hostile = gate.fixture("reference/tasks/module-api.json")?;
        *hostile
            .pointer_mut(pointer)
            .ok_or("missing fixture control")? = json!(input);
        let file = format!("{name}.json");
        gate.attachment("grammar", &file, &hostile)?;
        assert!(gate
            .in_project(&check("grammar", &file), 1)?
            .code("LEK-MODULE-001"));
    }
    gate.in_project(&check("grammar", "module-api.json"), 0)?;
    let mut downgrade = gate.fixture("diff/golden-bundle-after.json")?;
    downgrade["apiVersion"] = json!("0.1.0");
    seal_bundle(&mut downgrade);
    let mut snapshot = gate.fixture("diff/golden-consumers-after.json")?;
    snapshot["pins"]["apiDigest"] = downgrade["digest"].clone();
    seal(&mut snapshot, "lekalo/module-api-consumers/1");
    let downgrade = gate.temp("bundle-downgrade.json", &downgrade)?;
    let snapshot = gate.temp("snapshot-downgrade.json", &snapshot)?;
    let args = diff_pair(path(&downgrade), BEFORE_SNAPSHOT, path(&snapshot));
    let result = gate.run(&args, 0)?;
    let policy = &result.payload("moduleApiDiff")["versionPolicy"];
    assert_eq!(policy["decision"], "violation");
    assert_eq!(policy["detail"], "version-moved-backwards");
    let args = args.into_iter().chain(["--strict"]).collect::<Vec<_>>();
    assert!(gate.run(&args, 3)?.code("LEK-MODULE-010"));
    for selector in ["!", "Bad_ID", ""] {
        gate.run(
            &context_args(BUNDLE, selector, "tasks.task_view", "4000"),
            1,
        )?;
    }
    Ok(())
}

pub(super) fn provenance(gate: &Gate) -> Result<()> {
    let original = gate.read(BUNDLE)?;
    for revision in [
        json!({"state": "unknown"}),
        json!({"state": "known", "value": "deadbeefdeadbeef"}),
    ] {
        let mut probe = original.clone();
        probe["pins"]["sourceRevision"] = revision;
        gate.validate("module-public-contract", &probe)?;
        let result = context(
            gate,
            "bundle-valid-state.json",
            &probe,
            "tasks.task_view",
            0,
        )?;
        assert_eq!(
            result.payload("moduleConsumerContext")["producerDigest"],
            original["digest"]
        );
    }
    for revision in [
        json!({"state": "unknown", "value": "deadbeefdeadbeef"}),
        json!({"state": "unknown", "value": null}),
        json!({"state": "unknown", "extra": 1}),
        json!({"state": "known", "value": "deadbeefdeadbeef", "extra": 1}),
    ] {
        let mut probe = original.clone();
        probe["pins"]["sourceRevision"] = revision;
        gate.schemas.rejects("module-public-contract", &probe);
        assert!(detail(
            &context(
                gate,
                "bundle-smuggled-state.json",
                &probe,
                "tasks.task_view",
                1
            )?,
            "LEK-MODULE-001",
            CLOSED
        ));
    }
    Ok(())
}

pub(super) fn public_dependencies(gate: &Gate) -> Result<()> {
    let project = "public-dependencies";
    let args = check(DEPENDENCIES, "module-api.json")
        .into_iter()
        .chain(["--strict"])
        .collect::<Vec<_>>();
    gate.run(&args, 0)?;
    let bundle = gate.run(&export_args(DEPENDENCIES, "tasks", "module-api.json"), 0)?;
    let bundle = bundle.payload("modulePublicContract");
    assert_eq!(
        bundle,
        &gate.fixture("public-dependencies/golden-bundle.json")?
    );
    let shared = gate.run(&export_args(DEPENDENCIES, "shared", "module-api.json"), 0)?;
    let shared = shared.payload("modulePublicContract");
    assert_eq!(
        shared,
        &gate.fixture("public-dependencies/golden-bundle-shared.json")?
    );
    assert_eq!(
        bundle["publicDependencies"],
        json!([{
            "moduleId": "shared", "digest": shared["digest"], "apiVersion": "1.0.0", "exports": ["shared.task_id"],
        }])
    );
    gate.project(DEPENDENCIES, project)?;
    let lock = gate.in_project(&lock_args(project), 0)?;
    let lock = lock.payload("moduleApiLock");
    assert_eq!(lock, &gate.fixture("public-dependencies/golden-lock.json")?);
    assert_eq!(lock["publicDependencies"], bundle["publicDependencies"]);
    lock_check(gate, project, "golden-lock.json", 0)?;

    let mut malformed = lock.clone();
    malformed["publicDependencies"][0]
        .as_object_mut()
        .unwrap()
        .shift_remove("exports");
    gate.schemas.rejects("module-api-lock", &malformed);
    gate.attachment(project, "pin-without-exports.json", &malformed)?;
    let refused = lock_check(gate, project, "pin-without-exports.json", 1)?;
    assert!(detail(
        &refused,
        "LEK-MODULE-001",
        "required-member-missing"
    ));
    let mut stale = lock.clone();
    stale["publicDependencies"][0]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    let mut missing = lock.clone();
    missing["publicDependencies"] = json!([]);
    for (name, mutated, reason) in [
        ("stale-pin.json", stale, "lock-dependency-digest"),
        ("missing-pin.json", missing, "lock-dependency-missing"),
    ] {
        gate.attachment(project, name, &mutated)?;
        let denied = lock_check(gate, project, name, 3)?;
        assert!(denied.code("LEK-MODULE-014"));
        assert!(detail(&denied, "LEK-MODULE-013", reason));
    }

    let scalar = gate
        .projects
        .join(project)
        .join("lekalo/modules/shared/entities.yaml");
    let old_scalar = fs::read_to_string(&scalar)?;
    assert!(old_scalar.contains("base: uuid"));
    fs::write(scalar, old_scalar.replacen("base: uuid", "base: string", 1))?;
    let after = gate.in_project(&export_args(project, "tasks", "module-api.json"), 0)?;
    let after = after.payload("modulePublicContract");
    assert_eq!(after["apiVersion"], bundle["apiVersion"]);
    assert_ne!(after["publicDependencies"][0]["digest"], shared["digest"]);
    assert!(detail(
        &lock_check(gate, project, "golden-lock.json", 3)?,
        "LEK-MODULE-013",
        "lock-dependency-digest"
    ));
    let file = gate.temp("dependency-bundle-after.json", after)?;
    let diff = gate.run(
        &[
            "module",
            "api",
            "diff",
            "tests/fixtures/module-api/public-dependencies/golden-bundle.json",
            path(&file),
        ],
        0,
    )?;
    assert_eq!(diff.payload("moduleApiDiff")["verdict"], "breaking");

    let isolated = gate.scratch.join("dependency-no-provider");
    fs::create_dir(&isolated)?;
    let file = isolated.join("bundle.json");
    fs::write(&file, bundle.to_string())?;
    let result = gate.at(
        &isolated,
        &context_args(path(&file), "planner", "tasks.task_envelope", "4000"),
        0,
    )?;
    let capsule = result.payload("moduleConsumerContext");
    assert_eq!(
        capsule,
        &gate.fixture("public-dependencies/golden-context.json")?
    );
    assert_eq!(capsule["dependencies"], bundle["publicDependencies"]);
    let exports = array(capsule, "exports")?
        .iter()
        .map(|export| &export["export"])
        .collect::<Vec<_>>();
    assert_eq!(
        exports,
        [&json!("tasks.task_envelope"), &json!("tasks.task_view")]
    );
    assert_eq!(
        capsule["gaps"],
        json!(["foreign-signature-not-materialized"])
    );
    assert_eq!(
        capsule["omissions"],
        json!([{"subject": "shared.task_id", "reason": "dependency-signature-not-in-bundle"}])
    );
    Ok(())
}

pub(super) fn lock_grammar(gate: &Gate) -> Result<()> {
    let project = "lock-admission-r6";
    gate.project(DEPENDENCIES, project)?;
    let result = gate.in_project(&lock_args(project), 0)?;
    let lock = result.payload("moduleApiLock");
    for (name, field, value, reason) in [
        (
            "duplicate-pin-exports",
            "exports",
            json!(["shared.task_id", "shared.task_id"]),
            "lock-dependency-exports",
        ),
        (
            "empty-pin-exports",
            "exports",
            json!([]),
            "lock-dependency-exports",
        ),
        (
            "bad-pin-api-version",
            "apiVersion",
            json!("1.x"),
            "lock-dependency-api-version",
        ),
        (
            "oversized-pin-export",
            "exports",
            json!([format!("shared.{}", "x".repeat(400))]),
            "lock-dependency-exports",
        ),
    ] {
        let mut hostile = lock.clone();
        hostile["publicDependencies"][0][field] = value;
        gate.schemas.rejects("module-api-lock", &hostile);
        let file = format!("{name}.json");
        gate.attachment(project, &file, &hostile)?;
        assert!(detail(
            &lock_check(gate, project, &file, 1)?,
            "LEK-MODULE-001",
            reason
        ));
    }
    let mut masked = lock.clone();
    masked["publicDependencies"][0]["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    array_mut(&mut masked, "publicDependencies").push(lock["publicDependencies"][0].clone());
    gate.validate("module-api-lock", &masked)?;
    gate.attachment(project, "duplicate-moduleid.json", &masked)?;
    assert!(detail(
        &lock_check(gate, project, "duplicate-moduleid.json", 1)?,
        "LEK-MODULE-001",
        "duplicate-lock-dependency"
    ));
    Ok(())
}

pub(super) fn nullable_admission(gate: &Gate) -> Result<()> {
    let project = "nullable-r7";
    gate.project(DEPENDENCIES, project)?;
    let result = gate.in_project(&lock_args(project), 0)?;
    let lock = result.payload("moduleApiLock");
    gate.validate("module-api-lock", lock)?;
    lock_check(gate, project, "golden-lock.json", 0)?;
    let mut null_policy = gate.fixture("public-dependencies/module-api.json")?;
    row_mut(&mut null_policy, "modules", "moduleId", "tasks")["consumers"][0]["policy"] =
        Value::Null;
    gate.schemas.rejects("module-api", &null_policy);
    gate.attachment(project, "null-policy.json", &null_policy)?;
    let rejected = gate.in_project(&check(project, "null-policy.json"), 1)?;
    assert!(detail(&rejected, "LEK-MODULE-001", CLOSED));
    let mut args = lock_args(project);
    args[6] = "null-policy.json";
    assert!(detail(
        &gate.in_project(&args, 1)?,
        "LEK-MODULE-001",
        CLOSED
    ));
    let mut null_lock = lock.clone();
    null_lock["policy"] = Value::Null;
    gate.schemas.rejects("module-api-lock", &null_lock);
    gate.attachment(project, "null-lock-policy.json", &null_lock)?;
    assert!(detail(
        &lock_check(gate, project, "null-lock-policy.json", 1)?,
        "LEK-MODULE-001",
        CLOSED
    ));
    let args = check(project, "module-api.json")
        .into_iter()
        .chain(["--check-lock", "--lock", "null-lock-policy.json"])
        .collect::<Vec<_>>();
    assert!(detail(
        &gate.in_project(&args, 1)?,
        "LEK-MODULE-001",
        CLOSED
    ));

    let mut original = gate.read(BUNDLE)?;
    let pin = original["digest"].clone();
    seal_bundle(&mut original);
    assert_eq!(original["digest"], pin);
    array_mut(&mut original, "exports").push(json!({
        "export": "tasks.failed", "kind": "error", "version": 1, "code": "TASK_FAILED", "retryable": false,
    }));
    seal_bundle(&mut original);
    gate.validate("module-public-contract", &original)?;
    let capsule =
        |doc: &Value, exit| context(gate, "nonnull-bundle.json", doc, "tasks.task_view", exit);
    capsule(&original, 0)?;

    for (kind, member, optional) in [
        ("query", "returns", true),
        ("error", "code", true),
        ("error", "retryable", true),
        ("command", "input", true),
        ("query", "cardinality", false),
        ("query", "consistency", false),
        ("query", "pagination", false),
    ] {
        let mut hostile = original.clone();
        row_mut(&mut hostile, "exports", "kind", kind)[member] = Value::Null;
        seal_bundle(&mut hostile);
        assert_eq!(
            row(&hostile, "exports", "kind", kind).get(member),
            Some(&Value::Null)
        );
        gate.schemas.rejects("module-public-contract", &hostile);
        assert!(detail(&capsule(&hostile, 1)?, "LEK-MODULE-001", CLOSED));
        if optional {
            let mut absent = original.clone();
            row_mut(&mut absent, "exports", "kind", kind)
                .as_object_mut()
                .unwrap()
                .shift_remove(member);
            seal_bundle(&mut absent);
            gate.validate("module-public-contract", &absent)?;
            capsule(&absent, 0)?;
        }
    }

    let mut no_facts = original.clone();
    let query = row_mut(&mut no_facts, "exports", "kind", "query");
    for key in ["cardinality", "consistency", "pagination"] {
        query[key] = Value::Null;
    }
    seal_bundle(&mut no_facts);
    gate.schemas.rejects("module-public-contract", &no_facts);
    assert!(detail(&capsule(&no_facts, 1)?, "LEK-MODULE-001", CLOSED));
    let mut nullable = original;
    let scalar = row_mut(&mut nullable, "exports", "kind", "scalar");
    for key in ["base", "aliasOf", "since"] {
        scalar[key] = Value::Null;
    }
    nullable["apiVersion"] = Value::Null;
    seal_bundle(&mut nullable);
    gate.validate("module-public-contract", &nullable)?;
    capsule(&nullable, 0)?;

    let project = "grant-nullable-r7";
    gate.project("tests/fixtures/module-api/writes", project)?;
    let mut api = gate.fixture("writes/module-api.json")?;
    api["modules"][0]["grants"] = json!([{
        "grant": "shared-update", "consumer": "planner", "aggregate": "tasks.task",
        "operations": ["update"], "fields": ["*"], "rationale": "shared scheduling",
    }]);
    gate.validate("module-api", &api)?;
    gate.attachment(project, "grant.json", &api)?;
    gate.in_project(&check(project, "grant.json"), 0)?;
    for input in [json!(""), Value::Null] {
        let mut hostile = api.clone();
        hostile["modules"][0]["grants"][0]["invariant"] = input;
        gate.schemas.rejects("module-api", &hostile);
        gate.attachment(project, "grant.json", &hostile)?;
        let result = gate.in_project(&check(project, "grant.json"), 1)?;
        assert!(detail(&result, "LEK-MODULE-001", CLOSED));
    }
    Ok(())
}
