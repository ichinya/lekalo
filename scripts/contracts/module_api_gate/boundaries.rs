use super::*;
use lekalo_contract_gates::snapshot_files;

const BEFORE: &str = "tests/fixtures/module-api/diff/golden-bundle-before.json";
pub(super) const BEFORE_SNAPSHOT: &str =
    "tests/fixtures/module-api/diff/golden-consumers-before.json";
pub(super) const AFTER_SNAPSHOT: &str =
    "tests/fixtures/module-api/diff/golden-consumers-after.json";
const MAPPING_LOCAL: &str = "tests/fixtures/module-api/mapping/in-process/mapping-evidence.json";
const MAPPING_SERVICE: &str = "tests/fixtures/module-api/mapping/service/mapping-evidence.json";

pub(super) fn check<'a>(project: &'a str, attachment: &'a str) -> [&'a str; 7] {
    [
        "module",
        "api",
        "check",
        "--project",
        project,
        "--api",
        attachment,
    ]
}

pub(super) fn export_args<'a>(
    project: &'a str,
    module: &'a str,
    attachment: &'a str,
) -> [&'a str; 8] {
    [
        "module",
        "api",
        "export",
        module,
        "--project",
        project,
        "--api",
        attachment,
    ]
}

pub(super) fn context_args<'a>(
    bundle: &'a str,
    consumer: &'a str,
    uses: &'a str,
    budget: &'a str,
) -> [&'a str; 10] {
    [
        "module",
        "api",
        "context",
        bundle,
        "--consumer",
        consumer,
        "--uses",
        uses,
        "--budget",
        budget,
    ]
}

pub(super) fn lock_args(project: &str) -> [&str; 11] {
    [
        "module",
        "api",
        "lock",
        "--project",
        project,
        "--api",
        "module-api.json",
        "--module",
        "tasks",
        "--consumer",
        "planner",
    ]
}

pub(super) fn diff_pair<'a>(bundle: &'a str, before: &'a str, after: &'a str) -> [&'a str; 9] {
    [
        "module",
        "api",
        "diff",
        BEFORE,
        bundle,
        "--consumers-before",
        before,
        "--consumers-after",
        after,
    ]
}

fn strict<const N: usize>(args: [&str; N]) -> Vec<&str> {
    args.into_iter().chain(["--strict"]).collect()
}

fn append<'a>(args: &'a [&'a str], extra: &'a [&'a str]) -> Vec<&'a str> {
    args.iter().chain(extra).copied().collect()
}

pub(super) fn reference(gate: &Gate) -> Result<()> {
    let args = check(REFERENCE, "module-api.json");
    let first = gate.run(&args, 0)?;
    let second = gate.run(&args, 0)?;
    assert_eq!(first.stdout, second.stdout);
    let report = first.payload("moduleApiReport");
    assert_eq!(report, &gate.fixture("valid/golden-report.json")?);
    assert_eq!(report["assessment"], "pass");
    assert_eq!(report["complete"], true);
    assert_eq!(report["pins"]["registryVersion"], "0.8.0");
    assert!(regex::Regex::new(r"^sha256:[0-9a-f]{64}$")?
        .is_match(report["pins"]["irDigest"].as_str().unwrap_or_default()));
    Ok(())
}

pub(super) fn visibility(gate: &Gate) -> Result<()> {
    let args = check("tests/fixtures/module-api/visibility", "module-api.json");
    let denied = gate.run(&strict(args), 1)?;
    assert!(denied.code("LEK-MODULE-003"));
    assert!(denied.code("LEK-MODULE-005"));
    assert!(!denied.stderr.is_empty());
    let advisory = gate.run(&args, 0)?;
    assert_eq!(advisory.doc["status"], "valid");
    let report = advisory.payload("moduleApiReport");
    assert_eq!(report["assessment"], "fail");
    let findings = array(report, "findings")?;
    assert!(findings
        .iter()
        .any(|f| f["code"] == "LEK-MODULE-003" && f["export"] == "tasks.task_state"));
    assert!(findings.iter().any(
        |f| f["code"] == "LEK-MODULE-005" && f["path"].to_string().contains("tasks.task_view")
    ));
    assert!(!findings
        .iter()
        .any(|f| f["subject"].to_string().contains("planner.internal_note")));
    Ok(())
}

pub(super) fn writes(gate: &Gate) -> Result<()> {
    gate.project("tests/fixtures/module-api/writes", "writes")?;
    let args = check("writes", "module-api.json");
    assert!(gate.in_project(&strict(args), 1)?.code("LEK-MODULE-007"));
    let advisory = gate.in_project(&args, 0)?;
    let finding = row(
        advisory.payload("moduleApiReport"),
        "findings",
        "code",
        "LEK-MODULE-007",
    );
    assert_eq!(finding["producer"], "tasks");
    assert_eq!(finding["consumer"], "planner");
    let mut grant = gate.fixture("writes/module-api.json")?;
    row_mut(&mut grant, "modules", "moduleId", "tasks")["grants"] = json!([{
        "grant": "planner-narrow-update", "consumer": "planner", "aggregate": "tasks.task",
        "operations": ["update"], "fields": ["*"], "rationale": "planner owns the scheduling state of the shared aggregate",
    }]);
    gate.attachment("writes", "writes-narrow.json", &grant)?;
    let allowed = gate.in_project(&strict(check("writes", "writes-narrow.json")), 0)?;
    assert_eq!(allowed.payload("moduleApiReport")["assessment"], "pass");
    let mut field = grant.clone();
    row_mut(&mut field, "modules", "moduleId", "tasks")["grants"][0]["fields"] = json!(["title"]);
    gate.attachment("writes", "writes-field.json", &field)?;
    assert!(gate
        .in_project(&strict(check("writes", "writes-field.json")), 1)?
        .code("LEK-MODULE-007"));
    row_mut(&mut grant, "modules", "moduleId", "tasks")["grants"][0]["invariant"] =
        json!("tasks.nonexistent_invariant");
    gate.attachment("writes", "writes-invariant.json", &grant)?;
    assert!(gate
        .in_project(&check("writes", "writes-invariant.json"), 1)?
        .code("LEK-MODULE-001"));
    Ok(())
}

pub(super) fn portability(gate: &Gate) -> Result<()> {
    let project = "tests/fixtures/module-api/portability";
    assert!(gate
        .run(&strict(check(project, "module-api.json")), 1)?
        .code("LEK-MODULE-006"));
    assert!(gate
        .run(&export_args(project, "tasks", "module-api.json"), 1)?
        .code("LEK-MODULE-006"));
    Ok(())
}

pub(super) fn cycles(gate: &Gate) -> Result<()> {
    assert!(gate
        .run(
            &["validate", "--project", "tests/fixtures/module-api/cycles"],
            1
        )?
        .code("LEK-LOAD-008"));
    Ok(())
}

pub(super) fn export(gate: &Gate) -> Result<()> {
    let args = export_args(REFERENCE, "tasks", "module-api.json");
    let first = gate.run(&args, 0)?;
    let again = gate.run(&args, 0)?;
    assert_eq!(first.stdout, again.stdout);
    let bundle = first.payload("modulePublicContract");
    assert_eq!(
        bundle["digest"],
        gate.fixture("standalone/golden-bundle.json")?["digest"]
    );
    assert_eq!(bundle["apiVersion"], "1.2.0");
    let exports = array(bundle, "exports")?;
    assert_eq!(exports.len(), 9);
    assert!(exports
        .iter()
        .all(|export| export["export"] != "tasks.task"));
    assert!(!bundle.to_string().contains("internal_note"));

    gate.project(REFERENCE, "reordered")?;
    let mut reformatted = gate.fixture("reference/tasks/module-api.json")?;
    array_mut(&mut reformatted, "modules").reverse();
    gate.attachment("reordered", "attachment-reordered.json", &reformatted)?;
    let same = gate.in_project(
        &export_args("reordered", "tasks", "attachment-reordered.json"),
        0,
    )?;
    assert_eq!(
        same.payload("modulePublicContract")["digest"],
        bundle["digest"]
    );

    gate.project(REFERENCE, "resealed")?;
    let mut mutated = bundle.clone();
    mutated["exports"][0]["kind"] = json!("made-up");
    gate.attachment("resealed", "bundle-resealed.json", &mutated)?;
    let file = gate.projects.join("resealed/bundle-resealed.json");
    gate.run(
        &context_args(path(&file), "planner", "tasks.task_id", "4000"),
        1,
    )?;
    Ok(())
}

pub(super) fn consumers(gate: &Gate) -> Result<()> {
    let snapshot = gate.run(
        &[
            "module",
            "api",
            "consumers",
            "tasks",
            "--project",
            REFERENCE,
            "--api",
            "module-api.json",
        ],
        0,
    )?;
    let snapshot = &snapshot.doc["moduleApiConsumers"];
    let planner = row(snapshot, "consumers", "consumer", "planner");
    assert_eq!(planner["declared"], true);
    assert_eq!(planner["policy"]["type"], "version-range");
    let uses = array(planner, "uses")?;
    assert!(uses
        .iter()
        .any(|use_| use_["origin"] == "declared" && use_["export"] == "tasks.task_view"));
    assert!(uses.iter().any(|use_| use_["origin"] == "resolved"));
    assert_eq!(snapshot["complete"], false);
    Ok(())
}

pub(super) fn lock(gate: &Gate) -> Result<()> {
    let root = "tests/fixtures/module-api/lock";
    gate.project(root, "lock")?;
    let before = snapshot_files(&gate.root.join(root))?;
    let candidate = gate.in_project(&lock_args("lock"), 0)?;
    assert_eq!(
        candidate.payload("moduleApiLock"),
        &gate.fixture("lock/golden-lock.json")?
    );
    assert_eq!(snapshot_files(&gate.root.join(root))?, before);
    let args = lock_args("lock");
    gate.in_project(
        &append(&args, &["--check", "--lock", "golden-lock.json"]),
        0,
    )?;
    let mut stale = gate.fixture("lock/module-api.json")?;
    row_mut(&mut stale, "modules", "moduleId", "tasks")["apiVersion"] = json!("1.3.0");
    gate.attachment("lock", "lock-stale-attachment.json", &stale)?;
    let mut stale_args = args;
    stale_args[6] = "lock-stale-attachment.json";
    let denied = gate.in_project(
        &append(&stale_args, &["--check", "--lock", "golden-lock.json"]),
        3,
    )?;
    assert!(denied.code("LEK-MODULE-013") && denied.code("LEK-MODULE-014"));
    assert!(!denied.payload("moduleApiLock").is_null());
    gate.in_project(&append(&args, &["--lock", "golden-lock.json"]), 1)?;
    let check_args = check("lock", "module-api.json");
    gate.in_project(&append(&check_args, &["--lock", "golden-lock.json"]), 1)?;
    gate.in_project(
        &append(
            &check_args,
            &["--check-lock", "--lock", "nonexistent-lock.json"],
        ),
        1,
    )?;
    Ok(())
}

pub(super) fn diff(gate: &Gate) -> Result<()> {
    let args = diff_pair(AFTER, BEFORE_SNAPSHOT, AFTER_SNAPSHOT);
    let result = gate.run(&args, 0)?;
    let report = result.payload("moduleApiDiff");
    assert_eq!(
        report,
        &gate.fixture("diff/golden-diff.json")?["moduleApiDiff"]
    );
    assert_eq!(report["verdict"], "breaking");
    let removed = row(report, "changes", "reason", "field-removed");
    assert_eq!(removed["export"], "tasks.task_view");
    assert_eq!(removed["member"], "state");
    assert_eq!(removed["class"], "source-breaking");
    let planner = row(report, "consumers", "consumer", "planner");
    assert_eq!(planner["reason"], "policy-accepted");
    assert_eq!(planner["status"], "affected");
    assert!(array(planner, "changes")?.contains(&json!("tasks.task_view")));
    assert_eq!(
        row(report, "consumers", "consumer", "provider")["status"],
        "unaffected"
    );
    assert_eq!(report["coverage"]["known"], 1);
    assert_eq!(
        report["coverage"]["unknownReasons"],
        json!(["external-callers-unknown"])
    );
    assert_eq!(report["versionPolicy"]["decision"], "violation");
    assert_eq!(report["versionPolicy"]["expected"], "major");
    assert!(gate.run(&strict(args), 3)?.code("LEK-MODULE-014"));
    assert!(gate
        .run(&["module", "api", "diff", BEFORE, AFTER, "--strict"], 4)?
        .code("LEK-MODULE-012"));
    let mut changed = gate.fixture("diff/golden-bundle-after.json")?;
    row_mut(&mut changed, "exports", "export", "tasks.get_task")["reads"] = json!([]);
    let changed = gate.temp("bundle-tampered.json", &changed)?;
    gate.run(&["module", "api", "diff", BEFORE, path(&changed)], 1)?;
    Ok(())
}

pub(super) fn context(gate: &Gate) -> Result<()> {
    let isolated = tempfile::Builder::new()
        .prefix("lekalo-module-api-no-provider-")
        .tempdir()?;
    let cwd = physical_project_path(isolated.path())?;
    let bundle = cwd.join("golden-bundle.json");
    fs::copy(gate.root.join(BUNDLE), &bundle)?;
    let matching = context_args(
        path(&bundle),
        "planner",
        "tasks.task_view,tasks.get_task",
        "4000",
    );
    let result = gate.at(&cwd, &matching, 0)?;
    let capsule = result.payload("moduleConsumerContext");
    assert_eq!(capsule, &gate.fixture("standalone/golden-context.json")?);
    assert_eq!(capsule["fits"], true);
    assert_eq!(
        capsule["estimator"],
        json!({"id": "module-context-estimator", "recipe": "public-facts-chars4/1", "version": "1"})
    );
    assert!(array(capsule, "exports")?
        .iter()
        .any(|export| export["export"] == "tasks.task_view"));
    let mut tiny = matching;
    tiny[9] = "16";
    let result = gate.at(&cwd, &tiny, 0)?;
    let capsule = result.payload("moduleConsumerContext");
    assert_eq!(capsule["fits"], false);
    assert_eq!(capsule["gaps"], json!(["budget-exceeded"]));
    for (uses, budget) in [
        ("tasks.task_view,tasks.task_view", "4000"),
        ("tasks.task_view", "0"),
        ("tasks.task", "4000"),
        ("core.uuid", "4000"),
    ] {
        gate.run(&context_args(path(&bundle), "planner", uses, budget), 1)?;
    }
    Ok(())
}

fn mapping_args<'a>(local: &'a str, service: &'a str) -> [&'a str; 8] {
    [
        "module",
        "api",
        "mapping",
        BUNDLE,
        "--in-process",
        local,
        "--service",
        service,
    ]
}

pub(super) fn detail(result: &Run, code: &str, detail: &str) -> bool {
    result.doc["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|d| d["code"] == code && d["data"]["detail"] == detail)
}

pub(super) fn mapping(gate: &Gate) -> Result<()> {
    let bundle = gate.read(BUNDLE)?;
    let capsule = gate.fixture("standalone/golden-context.json")?;
    assert_eq!(bundle["digest"], capsule["producerDigest"]);
    let local = gate.read(MAPPING_LOCAL)?;
    let service = gate.read(MAPPING_SERVICE)?;
    assert_eq!(local["implementation"], "in-process");
    assert_eq!(service["implementation"], "extracted-service");
    assert_eq!(local["port"], "tasks.inprocess");
    assert_eq!(service["port"], "tasks.api");
    assert_ne!(local["digest"], service["digest"]);
    assert_eq!(local["publicDigest"], service["publicDigest"]);
    let done = gate.run(&mapping_args(MAPPING_LOCAL, MAPPING_SERVICE), 0)?;
    let conformance = done.payload("moduleMappingConformance");
    assert_eq!(conformance["conforms"], true);
    assert_eq!(conformance["observations"], 4);
    assert_eq!(conformance["publicDigest"], bundle["digest"]);

    let mut divergent = service.clone();
    row_mut(
        &mut divergent,
        "observations",
        "operation",
        "tasks.get_task",
    )["errors"] = json!(["tasks.public_error"]);
    let mut unsupported = service.clone();
    unsupported["unsupported"] = json!(["http"]);
    let mut malformed = service.clone();
    malformed["implementation"] = json!("frankenstein");
    for (name, mut variant, exit) in [
        ("divergent", divergent, 4),
        ("unsupported", unsupported, 4),
        ("malformed", malformed, 1),
    ] {
        seal(&mut variant, "lekalo/module-mapping-evidence/1");
        let file = gate.temp(&format!("mapping-{name}.json"), &variant)?;
        let refused = gate.run(&mapping_args(MAPPING_LOCAL, path(&file)), exit)?;
        if exit == 4 {
            assert!(refused.code("LEK-MODULE-012"));
        }
    }
    assert!(gate
        .run(&mapping_args(MAPPING_SERVICE, MAPPING_LOCAL), 1)?
        .code("LEK-MODULE-001"));
    let mut shared_local = service.clone();
    shared_local["port"] = local["port"].clone();
    let mut shared_service = local.clone();
    shared_service["port"] = service["port"].clone();
    for (case, mut local, mut service) in [
        ("service-on-local", local.clone(), shared_local),
        ("local-on-service", shared_service, service),
    ] {
        seal(&mut local, "lekalo/module-mapping-evidence/1");
        seal(&mut service, "lekalo/module-mapping-evidence/1");
        gate.validate("module-mapping-evidence", &local)?;
        gate.validate("module-mapping-evidence", &service)?;
        let local = gate.temp(&format!("{case}-local.json"), &local)?;
        let service = gate.temp(&format!("{case}-service.json"), &service)?;
        assert!(detail(
            &gate.run(&mapping_args(path(&local), path(&service)), 1)?,
            "LEK-MODULE-001",
            "mapping-port-distinct"
        ));
    }

    gate.project(REFERENCE, "mapping")?;
    for (filename, symbol) in [
        ("bad-port.json", "tasks.task_view"),
        ("leak-port.json", "tasks.task"),
    ] {
        let mut attachment = gate.fixture("reference/tasks/module-api.json")?;
        row_mut(&mut attachment, "modules", "moduleId", "tasks")["ports"] =
            json!([{"port": "tasks.api", "operations": [symbol]}]);
        gate.attachment("mapping", filename, &attachment)?;
        let refused = gate.in_project(&export_args("mapping", "tasks", filename), 1)?;
        if filename == "bad-port.json" {
            assert!(refused.code("LEK-MODULE-001") || refused.code("LEK-MODULE-003"));
        }
    }
    Ok(())
}

pub(super) fn attachment_boundary(gate: &Gate) -> Result<()> {
    gate.project(REFERENCE, "hostile")?;
    let attachment = fs::read_to_string(gate.root.join(REFERENCE).join("module-api.json"))?;
    let duplicated = attachment.replacen(
        "\"schemaVersion\":",
        "\"schemaVersion\": \"lekalo/module-api/v0.8.0\", \"identity\": \"dev.lekalo.module-api@0.8.0\", \"schemaVersion\":",
        1,
    );
    let project = gate.projects.join("hostile");
    fs::write(project.join("attachment-duplicate.json"), duplicated)?;
    gate.in_project(&check("hostile", "attachment-duplicate.json"), 1)?;
    let future = serde_json::from_str(&attachment.replacen("v0.8.0", "v9.9.9", 1))?;
    gate.attachment("hostile", "attachment-future.json", &future)?;
    assert!(gate
        .in_project(&check("hostile", "attachment-future.json"), 5)?
        .code("LEK-MODULE-002"));
    gate.in_project(&check("hostile", path(&project.join("module-api.json"))), 1)?;
    gate.in_project(&check("hostile", "../module-api.json"), 1)?;
    let outside = gate.scratch.join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("escaped-api.json"), attachment)?;
    let escape = project.join("escape");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &escape)?;
    #[cfg(windows)]
    {
        let result = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&escape)
            .arg(&outside)
            .output()?;
        check_status(&result, &["mklink"], 0)?;
    }
    let escaped = gate.in_project(&check("hostile", "escape/escaped-api.json"), 1)?;
    assert!(!array(&escaped.doc, "diagnostics")?.is_empty());
    #[cfg(unix)]
    fs::remove_file(escape)?;
    #[cfg(windows)]
    fs::remove_dir(escape)?;
    Ok(())
}

pub(super) fn validate_seam(gate: &Gate) -> Result<()> {
    gate.run(&["validate", "--project", REFERENCE], 0)?;
    let seam = gate.run(
        &[
            "validate",
            "--project",
            REFERENCE,
            "--module-api",
            "module-api.json",
        ],
        0,
    )?;
    assert_eq!(seam.doc["status"], "valid");
    let refused = gate.run(
        &[
            "validate",
            "--project",
            "tests/fixtures/module-api/visibility",
            "--strict",
            "--module-api",
            "module-api.json",
        ],
        1,
    )?;
    assert!(refused.code("LEK-MODULE-003"));
    gate.project("tests/fixtures/module-api/lock", "lock-seam")?;
    let mut stale = gate.fixture("lock/module-api.json")?;
    row_mut(&mut stale, "modules", "moduleId", "tasks")["apiVersion"] = json!("1.3.0");
    gate.attachment("lock-seam", "seam-stale-attachment.json", &stale)?;
    let denied = gate.in_project(
        &[
            "validate",
            "--project",
            "lock-seam",
            "--module-api",
            "seam-stale-attachment.json",
            "--module-api-lock",
            "golden-lock.json",
        ],
        3,
    )?;
    assert!(denied.code("LEK-MODULE-013"));
    Ok(())
}

pub(super) fn read_only(gate: &Gate) -> Result<()> {
    let projects = [
        "reference/tasks",
        "visibility",
        "writes",
        "lock",
        "cycles",
        "portability",
        "diff/before",
        "diff/after",
        "public-dependencies",
    ];
    let projects = projects.map(|name| gate.root.join(FIXTURE).join(name));
    let inventory = || {
        projects
            .iter()
            .map(|directory| snapshot_files(directory))
            .collect::<Result<Vec<_>>>()
    };
    let before = inventory()?;
    gate.run(&check(REFERENCE, "module-api.json"), 0)?;
    gate.run(&export_args(REFERENCE, "tasks", "module-api.json"), 0)?;
    assert_eq!(before, inventory()?);
    for project in projects {
        assert!(!project.join(".lekalo").exists());
    }
    Ok(())
}
