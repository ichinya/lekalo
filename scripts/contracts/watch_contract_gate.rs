use crate::{protocol_predecessors, watch_schemas};
use lekalo_contract_gates::diagnostic_registry::{
    admit_family, entries, entries_mut, id, Registry,
};
use lekalo_contract_gates::{
    read_json, repository, separate_pattern_assertions, Contracts, Result, SchemaResource,
};
use serde_json::{json, Value};

const DIGEST: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";
const STATUSES: [&str; 6] = [
    "valid",
    "invalid",
    "denied",
    "unsupported",
    "unavailable",
    "unsupported-version",
];

struct Vectors {
    schemas: Contracts,
    positive: usize,
    negative: usize,
}

fn protocol_patterns(document: &mut Value) {
    let path = r"[a-z0-9.][a-z0-9._-]{0,63}(?:/[a-z0-9.][a-z0-9._-]{0,63})*";
    let prefix = r"^(?!(?:.*[/])?(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$))(?!(?:.*[/])?\.{1,2}(?:/|$))(?!.*\.(?:/|$))";
    let source_prefix = r"^(?!.*(?:^|/)\.{1,2}(?:/|$))(?!.*\.(?:/|$))";
    let reserved = r"(?:^|/)(?:con|prn|aux|nul|com[1-9]|lpt[1-9])(?:[./]|$)|\.(?:/|$)";
    let terminal_dot = r"\.(?:/|$)";
    let scoped_path = format!(r"{path}(?:/\*\*)?");
    separate_pattern_assertions(
        document,
        &[
            (&format!("{prefix}{path}$"), &format!("^{path}$"), reserved),
            (
                &format!("{prefix}{scoped_path}$"),
                &format!("^{scoped_path}$"),
                reserved,
            ),
            (
                &format!("{source_prefix}{path}$"),
                &format!("^{path}$"),
                terminal_dot,
            ),
        ],
    );
}

impl Vectors {
    fn new() -> Result<Self> {
        let resources = [
            ("result", "watch-result.schema.v0.8.14.json"),
            ("event", "watch-event.schema.v0.8.14.json"),
            ("previous-result", "watch-result.schema.v0.8.0.json"),
            ("previous-event", "watch-event.schema.v0.8.0.json"),
            ("protocol", "target-protocol.schema.v0.8.0.json"),
            ("protocol-0.3.2", "target-protocol.schema.v0.3.2.json"),
            ("protocol-0.6.4", "target-protocol.schema.v0.6.4.json"),
            ("impact", "impact.schema.v0.8.0.json"),
        ]
        .into_iter()
        .map(|(name, file)| {
            let mut resource = SchemaResource::read(
                repository(),
                name,
                file,
                Some(format!("https://dev.lekalo/{file}")),
            )?;
            if name.starts_with("protocol") {
                protocol_patterns(&mut resource.document);
            }
            Ok(resource)
        })
        .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            schemas: Contracts::compile(resources)?,
            positive: 0,
            negative: 0,
        })
    }

    fn valid(&mut self, schema: &str, value: &Value) -> Result<()> {
        self.schemas.validate(schema, value)?;
        self.positive += 1;
        Ok(())
    }

    fn invalid(&mut self, schema: &str, value: &Value) {
        self.schemas.rejects(schema, value);
        self.negative += 1;
    }

    fn refuse(&mut self, schema: &str, baseline: &Value, pointer: &str, value: Value) {
        let mut candidate = baseline.clone();
        *candidate
            .pointer_mut(pointer)
            .expect("negative witness field") = value;
        self.invalid(schema, &candidate);
    }
}

fn result() -> Value {
    json!({
        "schemaVersion": "lekalo/watch-result/v0.8.14", "identity": "dev.lekalo.watch-result@0.8.14",
        "status": "valid", "diagnosticsMode": "replace", "sourceRevision": DIGEST, "diagnostics": [],
        "stages": [{"stage": "validate", "state": "executed", "coverage": "complete"}], "changedInputs": [],
        "affected": {"scope": "full", "reason": "baseline", "modules": []}, "work": [],
        "counts": {"diagnostics": 0, "executedUnits": 0, "reusedUnits": 0, "changedFiles": 0},
        "capsuleInvalidations": [],
        "pins": {"modelVersion": "0.2.16", "registryVersion": "0.8.0", "versions": {
            "core": "0.8.0", "ir": "0.2.16", "graph": "0.2.16", "impact": "0.2.16",
            "validationProfile": "0.6.4", "diagnostic": "lekalo/diagnostic/v0.2.16",
            "artifactManifest": "lekalo/artifact-manifest/v0.2.16", "lock": "lekalo/lock/v0.3.2",
            "targetProtocol": "0.3.2", "targetCapabilities": "dev.lekalo.target-capabilities@0.6.4",
        }, "revisions": {}, "adapters": []},
        "pipelineCounts": {"decodedDocuments": 0, "reusedDocuments": 0, "decodedDefinitions": 0,
            "reusedDefinitions": 0, "emittedGraphUnits": 0, "reusedGraphUnits": 0,
            "assembledGraphNodes": 0, "assembledGraphEdges": 0, "graphCyclePasses": 0},
    })
}

fn events(result: &Value) -> [Value; 7] {
    [
        json!({"event": "session-started", "backend": "native", "fallback": false,
            "stages": ["validate"], "debounceMs": 150, "maxWaitMs": 1000}),
        json!({"event": "run-started", "runId": 1, "generation": 0, "sourceRevision": DIGEST,
            "changedFiles": 0, "fullRescan": true}),
        json!({"event": "run-completed", "runId": 1, "generation": 0, "sourceRevision": DIGEST,
            "diagnosticsMode": "replace", "status": "valid", "result": result}),
        json!({"event": "run-cancelled", "runId": 1, "generation": 0, "sourceRevision": DIGEST,
            "supersededByGeneration": 1, "committed": false}),
        json!({"event": "recovery-required", "cause": "overflow", "action": "full-rescan"}),
        json!({"event": "session-stopped", "reason": "interrupt", "runs": 1, "lastStatus": "valid"}),
        json!({"event": "recovery-required", "runId": 1, "generation": 0, "sourceRevision": DIGEST,
            "cause": "cancellation-incomplete", "action": "stop", "committed": false, "status": "unavailable",
            "diagnostics": [{"schema_version": "lekalo/diagnostic/v0.2.16", "registry_version": "0.8.0",
                "id": "watch.cancellation-incomplete", "code": "LEK-WATCH-007",
                "severity": "error", "category": "infrastructure", "message_id": "watch.cancellation-incomplete",
                "message": "Teardown unproven.", "data": {"stage": "worker"}, "related_locations": [],
                "causes": [], "fixes": [], "metadata": {}}]}),
    ]
    .map(|event| {
        let mut envelope = json!({
            "schemaVersion": "lekalo/watch-event/v0.8.14", "identity": "dev.lekalo.watch-event@0.8.14",
            "sequence": 1, "sessionId": "contract-test",
        });
        envelope.as_object_mut().unwrap().extend(event.as_object().unwrap().clone());
        envelope
    })
}

fn watch_vectors(vectors: &mut Vectors, result: &Value) -> Result<()> {
    vectors.valid("result", result)?;
    let events = events(result);
    let mut previous = result.clone();
    previous["schemaVersion"] = json!("lekalo/watch-result/v0.8.0");
    previous["identity"] = json!("dev.lekalo.watch-result@0.8.0");
    vectors.valid("previous-result", &previous)?;
    vectors.refuse(
        "previous-result",
        &previous,
        "/pins/versions/core",
        json!("0.8.14"),
    );

    let mut previous_event = events[2].clone();
    previous_event["schemaVersion"] = json!("lekalo/watch-event/v0.8.0");
    previous_event["identity"] = json!("dev.lekalo.watch-event@0.8.0");
    previous_event["result"] = previous;
    vectors.valid("previous-event", &previous_event)?;
    vectors.refuse(
        "previous-event",
        &previous_event,
        "/result/pins/versions/core",
        json!("0.8.14"),
    );

    for core in ["0.8.14", "0.9.0", "1.0.0-rc.1"] {
        let mut result = result.clone();
        result["pins"]["versions"]["core"] = json!(core);
        vectors.valid("result", &result)?;
    }
    for core in ["", "00.8.14", "0.8.14\n", "C:/private", &"1".repeat(65)] {
        vectors.refuse("result", result, "/pins/versions/core", json!(core));
    }
    for event in &events {
        vectors.valid("event", event)?;
        let mut unknown = event.clone();
        unknown["unknown"] = json!(true);
        vectors.invalid("event", &unknown);
        vectors.refuse(
            "event",
            event,
            "/schemaVersion",
            json!("lekalo/watch-event/v0.7.0"),
        );
        vectors.refuse("event", event, "/sequence", json!(0));
    }
    for status in STATUSES {
        let mut result = result.clone();
        result["status"] = json!(status);
        vectors.valid("result", &result)?;
    }
    for size in [json!(-1), json!(1.5), json!(9_007_199_254_740_992_u64)] {
        vectors.refuse("result", result, "/counts/diagnostics", size);
    }
    for (model, registry) in [("0.2.16", "0.6.4"), ("0.1.0", "0.8.0"), ("0.3.0", "0.8.0")] {
        vectors.refuse(
            "result",
            result,
            "/pins",
            json!({"modelVersion": model, "registryVersion": registry}),
        );
    }
    let mut unknown_pipeline = result.clone();
    unknown_pipeline["pipelineCounts"]["filteredGraphUnits"] = json!(1);
    vectors.invalid("result", &unknown_pipeline);
    for (pointer, value) in [
        ("/pipelineCounts", json!({"decodedDocuments": 0})),
        ("/sourceRevision", json!("sha256:bad")),
        ("/diagnosticsMode", json!("append")),
        ("/pins/versions/ir", json!("0.8.0")),
        ("/pins/revisions", json!({"modelDigest": "bad"})),
    ] {
        vectors.refuse("result", result, pointer, value);
    }
    let mut adapter = json!({
        "target": "demo", "id": "demo", "version": "1x0x0", "digest": DIGEST,
        "declaredDigest": DIGEST, "entryDigest": DIGEST, "capabilityDigest": DIGEST, "protocolVersion": "0.3.2",
    });
    vectors.refuse("result", result, "/pins/adapters", json!([adapter]));
    for path in [
        "/absolute",
        "../escape",
        "lekalo/../escape",
        "C:/secret",
        r"lekalo/path\escape",
    ] {
        vectors.refuse(
            "result",
            result,
            "/changedInputs",
            json!([{"path": path, "kind": "created", "class": "semantic", "newSha256": DIGEST}]),
        );
    }
    vectors.refuse(
        "result",
        result,
        "/work",
        json!([{"module": "planner", "sha256": DIGEST, "state": "filtered"}]),
    );
    vectors.refuse(
        "result",
        result,
        "/stages",
        json!([{"stage": "generate", "state": "executed", "coverage": "complete"}]),
    );
    vectors.refuse(
        "result",
        result,
        "/capsuleInvalidations",
        json!(vec!["planner.task"; 129]),
    );
    let mut with_adapter = result.clone();
    adapter["version"] = json!("0.8.0");
    with_adapter["pins"]["adapters"] = json!([adapter]);
    vectors.valid("result", &with_adapter)?;

    vectors.refuse("event", &events[6], "/action", json!("full-rescan"));
    vectors.refuse("event", &events[6], "/committed", json!(true));
    vectors.refuse("event", &events[3], "/committed", json!(true));
    let mut no_revision = events[3].clone();
    no_revision
        .as_object_mut()
        .unwrap()
        .shift_remove("sourceRevision");
    vectors.invalid("event", &no_revision);
    let mut source = events[2].clone();
    source["result"]["rawSource"] = json!("secret");
    vectors.invalid("event", &source);
    Ok(())
}

fn watch_protocol(vectors: &mut Vectors, result: &Value) -> Result<()> {
    let request = json!({
        "protocol": "lekalo.target/v1", "protocol_version": "0.8.0", "operation": "scan",
        "request_id": format!("req-{}", "0".repeat(64)), "project_root": ".", "target": "demo", "ir_path": "ir/project.json",
        "watch_request": {"source_revision": DIGEST, "pins": {"model_version": "0.2.16",
            "ir_version": "0.2.16", "ir_digest": DIGEST}, "scope": "module", "module": "planner",
            "symbols": ["planner.title"], "changed_paths": ["lekalo/modules/planner/entities.yaml"]},
    });
    vectors.valid("protocol", &request)?;
    let mut global = request.clone();
    global["watch_request"]["scope"] = json!("global");
    global["watch_request"]["symbols"] = json!([]);
    global["watch_request"]
        .as_object_mut()
        .unwrap()
        .shift_remove("module");
    vectors.valid("protocol", &global)?;

    for (pointer, value) in [
        ("/protocol_version", json!("0.3.2")),
        ("/operation", json!("describe")),
        ("/watch_request/source_revision", json!("bad")),
        ("/watch_request/changed_paths", json!(["../escape"])),
        ("/watch_request/scope", json!("global")),
        ("/watch_request/module", Value::Null),
        ("/watch_request/pins/model_version", json!("0.8.1")),
        ("/watch_request/pins/ir_version", json!("0.8.0")),
        ("/watch_request/pins/ir_digest", json!("unknown")),
        ("/watch_request/pins/ir_digest", Value::Null),
    ] {
        vectors.refuse("protocol", &request, pointer, value);
    }
    for (pointer, key) in [("", "target"), ("", "ir_path"), ("/watch_request", "pins")] {
        let mut candidate = request.clone();
        candidate
            .pointer_mut(pointer)
            .unwrap()
            .as_object_mut()
            .unwrap()
            .shift_remove(key);
        vectors.invalid("protocol", &candidate);
    }
    for pointer in ["/watch_request", "/watch_request/pins"] {
        let mut candidate = request.clone();
        candidate.pointer_mut(pointer).unwrap()["unknown"] = json!(true);
        vectors.invalid("protocol", &candidate);
    }

    let mut successor = request.clone();
    successor["watch_request"]["pins"]["model_version"] = json!("0.8.0");
    successor["watch_request"]["pins"]["ir_version"] = json!("0.8.0");
    vectors.valid("protocol", &successor)?;
    let refusal = read_json("tests/fixtures/watch/golden/pin-refusals.json")?;
    for row in refusal["cases"].as_array().expect("pin refusal witnesses") {
        let mut candidate = successor.clone();
        let pins = &mut candidate["watch_request"]["pins"];
        match row["case"].as_str().unwrap() {
            "unknown" => pins["model_version"] = json!("0.8.1"),
            "mixed" => pins["ir_version"] = json!("0.2.16"),
            "stale" => pins["ir_digest"] = json!(format!("sha256:{}", "1".repeat(64))),
            "legacy" => candidate["protocol_version"] = json!("0.3.2"),
            _ => {}
        }
        if row["schema"] == "valid" {
            vectors.valid("protocol", &candidate)?;
        } else {
            vectors.invalid("protocol", &candidate);
        }
        assert_eq!(row["spawned"], false);
    }
    let adapter = json!({"id": "fixture", "version": "0.8.0", "digest": DIGEST});
    let described = json!({
        "protocol": request["protocol"], "protocol_version": "0.8.0", "operation": "describe",
        "request_id": request["request_id"], "status": "ok", "evidence": {"adapter": adapter},
        "capabilities": {"adapter": adapter, "protocol_versions": ["0.3.2", "0.8.0"],
            "operations": ["describe", "scan", "validate"], "transports": ["stdin"], "ir_versions": ["0.2.16", "0.8.0"],
            "watch": {"selection": true, "model_versions": ["0.2.16", "0.8.0"]}},
    });
    vectors.valid("protocol", &described)?;
    for versions in [json!([]), json!(["0.8.1"]), json!(["0.8.0", "0.8.0"])] {
        vectors.refuse(
            "protocol",
            &described,
            "/capabilities/watch/model_versions",
            versions,
        );
    }

    let mut successor_result = result.clone();
    successor_result["pins"]["modelVersion"] = json!("0.8.0");
    for family in ["ir", "graph", "impact"] {
        successor_result["pins"]["versions"][family] = json!("0.8.0");
    }
    vectors.valid("result", &successor_result)?;
    for family in ["ir", "graph", "impact"] {
        vectors.refuse(
            "result",
            &successor_result,
            &format!("/pins/versions/{family}"),
            json!("0.2.16"),
        );
    }
    for version in ["0.3.2", "0.6.4"] {
        let mut frozen = request.clone();
        frozen["protocol_version"] = json!(version);
        vectors.invalid(&format!("protocol-{version}"), &frozen);
    }
    let golden = read_json("tests/fixtures/watch/golden/successor-result.json")?;
    vectors.valid("result", &golden)?;
    vectors.valid("impact", &golden["impact"])?;
    for pointer in [
        "/pins/modelVersion",
        "/pins/versions/ir",
        "/pins/versions/graph",
        "/pins/versions/impact",
    ] {
        vectors.refuse("result", &golden, pointer, json!("0.2.16"));
    }
    Ok(())
}

fn registry_controls() -> Result<usize> {
    let registry = Registry::load()?;
    let admit = |draft: &Value| admit_family(&registry.predecessor, draft, "watch.", 7);
    admit(&registry.successor)?;

    let predecessor = id(&entries(&registry.predecessor)[0]);
    let mut draft = registry.successor.clone();
    entries_mut(&mut draft).retain(|entry| id(entry) != predecessor);
    assert!(admit(&draft)
        .unwrap_err()
        .to_string()
        .starts_with("registry-predecessor-missing"));

    let mut draft = registry.successor.clone();
    let revision = entries_mut(&mut draft)
        .iter_mut()
        .find(|entry| id(entry) == predecessor)
        .unwrap();
    revision["default_message"] = json!("changed");
    assert!(admit(&draft)
        .unwrap_err()
        .to_string()
        .starts_with("registry-predecessor-entry-drift"));

    let mut draft = registry.successor.clone();
    let mut foreign = entries(&draft)[0].clone();
    foreign["id"] = json!("foreign.input-invalid");
    foreign["code"] = json!("LEK-FOREIGN-001");
    let rows = entries_mut(&mut draft);
    rows.push(foreign);
    rows.sort_by(|left, right| id(left).cmp(id(right)));
    assert!(admit(&draft)
        .unwrap_err()
        .to_string()
        .starts_with("foreign-family"));

    let mut draft = registry.successor.clone();
    entries_mut(&mut draft).retain(|entry| id(entry) != "watch.adapter-recovery");
    assert!(admit(&draft)
        .unwrap_err()
        .to_string()
        .starts_with("own-family"));

    let mut draft = registry.successor;
    let duplicate = entries(&draft)[0].clone();
    let size = entries(&draft).len();
    entries_mut(&mut draft).insert(1, duplicate);
    assert!(admit(&draft)
        .unwrap_err()
        .to_string()
        .starts_with("registry-order"));
    Ok(size)
}

fn qualification() -> Result<()> {
    let report = read_json("tests/fixtures/watch/golden/platform-qualification.json")?;
    for (path, expected) in [
        ("/decision", json!("declared-runtime-evidence-boundary")),
        ("/crossCompilationIsRuntimeEvidence", json!(false)),
        ("/windowsTestsAreMacosEvidence", json!(false)),
        (
            "/deliveryEvidence/macos",
            json!("native-runtime-unavailable-no-macos-host"),
        ),
        (
            "/deliveryEvidence/linux",
            json!("qualified-full-pass-later-wsl-revalidation-blocked"),
        ),
        ("/linuxRevalidation/fullWatchGatePass", json!(true)),
        (
            "/linuxRevalidation/disposition",
            json!("retain-qualified-evidence-no-blanket-stable-host-claim"),
        ),
        (
            "/linuxRevalidation/subsequentBounds",
            json!([
                "clean-validate-and-watch-oracle-30s-deadlines",
                "wsl-exec-unresponsive-before-shell-start"
            ]),
        ),
        (
            "/macosPolicy/memory",
            json!("sampled-resident-supervision-degraded-not-hard-ceiling"),
        ),
        (
            "/macosPolicy/missingEnforcement",
            json!("refuse-no-ambient-fallback"),
        ),
    ] {
        assert_eq!(report.pointer(path), Some(&expected), "{path}");
    }
    Ok(())
}

pub fn verify() -> Result<Value> {
    let mut vectors = Vectors::new()?;
    let result = result();
    watch_vectors(&mut vectors, &result)?;
    let entries = registry_controls()?;
    watch_protocol(&mut vectors, &result)?;
    qualification()?;
    protocol_predecessors::watch(true)?;
    watch_schemas::generate(true)?;
    Ok(json!({
        "ok": true, "positive": vectors.positive, "negative": vectors.negative,
        "registryEntries": entries, "watchRules": 7, "registryControls": 5,
    }))
}
