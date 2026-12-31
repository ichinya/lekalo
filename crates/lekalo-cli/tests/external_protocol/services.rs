use super::*;

#[test]
fn discovery_checks_scope_version_and_locked_entry() {
    let p = Project::new();
    assert_eq!(
        p.lock()["services"]["discovery/unknown"]["description"]["id"],
        "independent-zen-services"
    );
    ok(p.cli(LOCK).arg("--offline"));
    let adoption = ok(&mut p.cli(ADOPT)).to_string();
    assert!(adoption.contains("zen-example") && adoption.contains(r#""label":"zen""#));
    assert_eq!(fs::read(p.root.join(".private")).unwrap(), b"unchanged");
    for mode in ["forge", "version"] {
        save(&p.root.join("zen.project"), &json!({"mode":mode}));
        refused(&mut p.cli(ADOPT), "discovery-response");
    }
    fs::write(&p.entry, "tampered").unwrap();
    refused(&mut p.cli(ADOPT), "runtime-changed");
}

#[test]
fn missing_and_stale_locks_do_not_disable_discovery() {
    let mut p = Project::new();
    assert!(!run(&mut p.cli(ADOPT)).status.success());
    p.lock();
    p.config["services"]["discovery/unknown"]["command"]
        .as_array_mut()
        .unwrap()
        .push(json!("changed"));
    p.save();
    refused(&mut p.cli(ADOPT), "lock-stale");
}

#[test]
fn nested_adoption_respects_ancestor_selection_and_explicit_root() {
    let mut p = Project::new();
    let nested = p.root.join("src/nested");
    fs::create_dir_all(&nested).unwrap();
    p.lock();
    let args = ["init", "--adopt", "--dry-run"];
    let result = ok(p.cli(&args).current_dir(&nested));
    assert_eq!(result["detection"]["basis"], "manifest");
    assert_eq!(result["detection"]["candidates"], json!(["../.."]));
    assert_eq!(result["projectId"], "zen_example");
    assert!(!p.root.join("lekalo").exists() && !nested.join("lekalo").exists());
    save(&p.root.join("zen.project"), &json!({"mode":"workspace"}));
    let workspace = ok(p.cli(&args).current_dir(&nested));
    assert_eq!(workspace["detection"]["basis"], "workspace-root");
    assert_eq!(workspace["detection"]["candidates"], json!(["../.."]));
    let explicit = ok(p.cli(&args).current_dir(&nested).args(["--project", "."]));
    assert_eq!(explicit["detection"]["basis"], "explicit");
    assert_eq!(explicit["projectId"], "nested");
    p.config["services"]["discovery/unknown"]["command"]
        .as_array_mut()
        .unwrap()
        .push(json!("changed"));
    p.save();
    refused(p.cli(&args).current_dir(&nested), "lock-stale");
    assert!(!nested.join("lekalo").exists());
}

#[test]
fn requirements_cannot_read_outside_the_declared_root() {
    let mut p = Project::new();
    copy_tree(&fixture("requirements/planner"), &p.root);
    p.select("requirements");
    p.lock();
    refused(
        &mut p.cli(&[
            "requirements",
            "validate",
            "requirements.attachment.json",
            "--project",
            ".",
        ]),
        "provider-read-scope",
    );
}

#[test]
fn trace_results_must_cover_all_mappings() {
    let mut p = Project::new();
    p.select("trace");
    p.lock();
    refused(
        p.cli(&["trace", "assess"])
            .current_dir(p.dir.path())
            .arg(fixture("trace-assessment/trace.json"))
            .arg("--evidence")
            .arg(fixture("trace-assessment/input/ready.json"))
            .arg("--project")
            .arg(&p.root),
        "provider-response",
    );
}

#[test]
fn lock_checks_the_operations_required_by_each_role() {
    for (role, missing) in [
        ("discovery/zen", "discovery.inspect"),
        ("trace", "trace.mappings"),
        ("requirements", "requirements.snapshot"),
    ] {
        let mut p = Project::new();
        p.provider["description"]["operations"]
            .as_array_mut()
            .unwrap()
            .retain(|v| v != missing);
        p.select(role);
        assert_eq!(
            refused(&mut p.cli(LOCK), "service-operation-unsupported")
                .status
                .code(),
            Some(5)
        );
    }
}

#[test]
fn service_schemas_reject_unknown_fields_and_versions() {
    let mut schema: Value = serde_json::from_str(include_str!(
        "../../../../contracts/external-services.schema.v1.json"
    ))
    .unwrap();
    schema.as_object_mut().unwrap().remove("oneOf");
    for (kind, sample) in [
        (
            "discoveryDescriptor",
            json!({"schema":"lekalo/discovery/v1","files":["zen.project"],"reads":["zen.project"]}),
        ),
        (
            "requirementsResponse",
            json!({"schema":"lekalo/requirements-provider/v1","state":"read","requests":[{"kind":"file","path":"specs/one.md"}]}),
        ),
        (
            "RawTraceResult",
            json!({"schema":"lekalo/trace-mappings/v1","results":[{"id":"opaque","state":"valid"}]}),
        ),
    ] {
        schema["$ref"] = json!(format!("#/$defs/{kind}"));
        let validator = jsonschema::validator_for(&schema).unwrap();
        validator.validate(&sample).unwrap();
        let mut extra = sample.clone();
        extra["extra"] = json!(true);
        assert!(!validator.is_valid(&extra), "{kind}");
        let mut incompatible = sample;
        incompatible["schema"] = json!("unknown");
        assert!(!validator.is_valid(&incompatible), "{kind}");
    }
}

#[test]
fn expressions_use_the_selected_service_only() {
    let mut p = Project::new();
    p.provider["description"] = json!({"id":"community-writer","version":"1.0.0",
        "operations":["expressions.render"],"capabilities":[],"rules_api":[]});
    p.select("expressions/zen");
    p.lock();
    let render = |target: &str| {
        let mut cmd = p.cli(&["expressions", "render"]);
        cmd.arg(fixture("expressions/valid/planner.json"))
            .args(["--target", target]);
        cmd
    };
    let result = ok(render("zen").arg("--project").arg(&p.root));
    assert_eq!(result["expressionRender"]["target"], "zen");
    assert!(result["expressionRender"]["program"]
        .as_str()
        .unwrap()
        .contains("expr.planner/overdue-check"));
    refused(&mut render("unconfigured"), "service-selection-required");
}

#[test]
fn managed_checks_opaque_bytes_and_rejects_malformed_answers() {
    let mut p = Project::new();
    let planner = fixture("managed/planner");
    for folder in ["lekalo", "model"] {
        copy_tree(&planner.join(folder), &p.root.join(folder));
    }
    // Reuse the planner model, but pin a language-independent adapter entry.
    // The test provider inspects these bytes, it never executes the entry.
    let entry = "opaque.bin";
    let bytes = b"opaque adapter";
    fs::write(p.root.join(entry), bytes).unwrap();
    let digest = lekalo_core::runtime::digest(bytes);
    let mut lock = read(&planner.join("lekalo.lock"));
    let adapter = &mut lock["adapters"][0];
    adapter["id"] = json!("opaque");
    adapter["source"]["id"] = json!(entry);
    adapter["source"]["digest"] = json!(digest);
    adapter["digest"] = json!(digest);
    adapter["artifacts"][0]["digest"] = json!(digest);
    lock["generators"][0]["adapter"]["id"] = json!("opaque");
    // Coverage pins the compact lock payload, excluding the file's final LF.
    let lock = lock.to_string();
    fs::write(p.root.join("lekalo.lock"), format!("{lock}\n")).unwrap();
    p.provider["description"] = json!({"id":"opaque","version":"1.0.0","rules_api":[],"capabilities":[],
        "operations":["managed.layout","managed.render","managed.inspectAdapter","managed.inspectBinding"]});
    p.select("managed/opaque");
    p.lock();
    let ownership_path = p.root.join("ownership.json");
    let coverage_path = p.root.join("coverage.json");
    let binding = p.root.join("hooks.bin");
    let mut ownership = read(&planner.join("ownership.json"));
    let mut coverage = read(&planner.join("coverage.json"));
    coverage["authority"]["value"]["lock"] = json!(lekalo_core::runtime::digest(lock.as_bytes()));
    coverage["adapter"]["entry"] = json!(entry);
    coverage["adapter"]["packageDigest"] = json!(digest);
    ownership["modules"][0]["targets"][0]["target"] = json!("opaque");
    coverage["target"] = json!("opaque");
    let check = |reason: Option<&str>| {
        let output = run(&mut p.cli(&[
            "managed",
            "check",
            "--ownership",
            "ownership.json",
            "--coverage",
            "coverage.json",
        ]));
        assert_eq!(
            output.status.code(),
            Some(i32::from(reason.is_some())),
            "{output:?}"
        );
        if let Some(reason) = reason {
            let error: Value = serde_json::from_slice(&output.stderr).unwrap();
            assert_eq!(error["diagnostics"][0]["data"]["reason"], reason);
        }
    };
    for (mode, reason) in [
        (0, None),
        (1, Some("export")),
        (2, Some("binding-inspection")),
        (3, Some("binding-inspection")),
    ] {
        let bytes = [255, mode];
        let mut selection = json!({"symbol":"legacy_hook","binding":"hooks.bin",
            "contractDigest":format!("sha256:{}",lekalo_core::digest::sha256_hex(&bytes))});
        ownership["modules"][0]["targets"][0]["extensions"] = json!([selection]);
        selection["validated"] = json!(true);
        coverage["extensions"] = json!([selection]);
        fs::write(&binding, bytes).unwrap();
        save(&ownership_path, &ownership);
        save(&coverage_path, &coverage);
        check(reason);
    }
    fs::write(binding, [255, 0]).unwrap();
    check(Some("stale"));
}

#[test]
fn storage_selects_sql_by_component_and_respects_nested_roots() {
    let mut p = Project::new();
    let src = p.root.join("apps/api/src");
    let reports = p.root.join("apps/reports");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir(&reports).unwrap();
    p.provider["description"] = json!({"id":"portable-sql","version":"1.0.0","rules_api":["lekalo/contract-rules/v1"],
        "operations":["check","sql.dispatch"],"capabilities":["sql/v1/postgres/storage.matrix","sql/v1/other-db/storage.matrix"]});
    let runtime = |major: u32| json!({"command":[p.executable,p.entry,major.to_string()]});
    let legacy = runtime(99).to_string();
    p.config["services"] = json!({"sql/api":runtime(17),"sql/reports":runtime(18)});
    p.config["components"] = json!({
        "api":{"path":"apps/api","runtime":runtime(17),"sql":{"service":"sql/api","dialect":"postgres"}},
        "reports":{"path":"apps/reports","runtime":runtime(18),"sql":{"service":"sql/reports","dialect":"postgres"}}
    });
    p.save();
    p.lock();
    let profile = |p: &Project, dir: &Path, provider: &str| {
        let mut cmd = p.cli(&["storage", "profile", "--engine", "postgres"]);
        cmd.current_dir(dir)
            .env("LEKALO_STORAGE_PROVIDER", provider);
        cmd
    };
    let nested = src.join("legacy-project");
    fs::create_dir(&nested).unwrap();
    save(
        &nested.join("lekalo.yaml"),
        &json!({"schema":"lekalo/runtime-config/v1","components":{},"services":{}}),
    );
    for (dir, provider, major) in [
        (src.as_path(), "invalid", 17),
        (&reports, &legacy, 18),
        (p.dir.path(), &legacy, 99),
        (&nested, &legacy, 99),
    ] {
        assert_eq!(
            ok(&mut profile(&p, dir, provider))["rows"],
            json!([{"major":major,"capabilities":[]}])
        );
    }
    refused(&mut profile(&p, &p.root, &legacy), "sql-service-ambiguous");
    p.config["components"]["reports"]["sql"]["dialect"] = json!("other-db");
    p.save();
    p.lock();
    refused(&mut profile(&p, &reports, &legacy), "sql-dialect-mismatch");
    fs::write(&p.entry, "tampered").unwrap();
    refused(&mut profile(&p, &src, &legacy), "runtime-changed");
}

#[test]
fn catalog_check_uses_the_locked_dialect_and_preserves_opaque_coordinates() {
    let mut p = Project::empty("project");
    let nested = p.root.join("component");
    fs::create_dir(&nested).unwrap();
    p.provider = json!({"description":{
        "id":"independent-ledger","version":"1.0.0","rules_api":["lekalo/contract-rules/v1"],
        "capabilities":["sql/v1/ledger-v2/storage.compare-types","sql/v1/mysql/storage.compare-types"],
        "operations":["check","sql.dispatch"]
    }});
    let command = json!({"command":[p.executable,p.entry]});
    p.config = json!({
        "schema":"lekalo/runtime-config/v1",
        "services":{"sql/vendor":command},
        "components":{"app":{"path":"component","runtime":command,"sql":{"service":"sql/vendor","dialect":"ledger-v2"}}}
    });
    p.save();
    p.lock();

    let catalog = |first: &str| {
        json!({
            "schemaVersion":"lekalo/storage-catalog/v1.0.0","dialect":"ledger-v2",
            "tables":[{"namespace":"a.b","name":"c","columns":[
                {"name":"q/r","type":first,"nullable":false},
                {"name":"z","type":"same","nullable":true}
            ]},{"namespace":"a","name":"b.c","columns":[]}]
        })
    };
    let declared = nested.join("declared.json");
    let observed = nested.join("observed.json");
    save(&declared, &catalog("one"));
    save(&observed, &catalog("other"));
    let check = || {
        let mut cmd = p.cli(&[
            "storage",
            "catalog-check",
            "--declared",
            "declared.json",
            "--observed",
            "observed.json",
        ]);
        cmd.current_dir(&nested);
        cmd
    };
    let expected = json!({"equal":false,"drifts":[{"kind":"type-mismatch","table":{"namespace":"a.b","name":"c"},"column":"z"}]});
    assert_eq!(ok(&mut check())["catalogCheck"], expected);
    assert_eq!(
        ok(check()
            .arg("--project")
            .arg(&p.root)
            .args(["--component", "app"]))["catalogCheck"],
        expected
    );

    save(&declared, &catalog("malformed"));
    diagnostic(&mut check(), "provider-response", None);
    let mut other = catalog("other");
    other["dialect"] = json!("foreign");
    save(&observed, &other);
    diagnostic(&mut check(), "catalog-dialect-mismatch", None);

    let projection = fixture("storage-projection/valid/planner-storage.json");
    let evidence = fixture("storage-introspection/valid/mysql-8.0-planner.json");
    let legacy = [
        "storage",
        "introspect-check",
        "--projection",
        projection.to_str().unwrap(),
        "--evidence",
        evidence.to_str().unwrap(),
        "--namespace",
        "mysql",
    ];
    diagnostic(
        p.cli(&legacy).current_dir(&nested),
        "sql-dialect-mismatch",
        None,
    );
    diagnostic(&mut p.cli(&legacy), "legacy-catalog-received", None);
}
