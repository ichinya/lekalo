use crate::mcp_stdio_gate::{
    call, cancelled, inspect, request, rows, string, uri, Scope, Suite, COMMANDS, FOCUS, PLANNER,
};
use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::fs;

fn group_input(id: u64, tool: &str, members: Value) -> Value {
    let mut args = json!({"projectId":PLANNER,"groupId":"planner-review"});
    args.as_object_mut()
        .unwrap()
        .extend(members.as_object().unwrap().clone());
    call(id, tool, args)
}

fn list_resources(id: u64) -> Value {
    request(id, "resources/list", json!({}))
}

fn authorized_scope(suite: &Suite) -> Result<()> {
    let wire = suite.serve(
        Scope::Project,
        &[
            inspect(50, "evil", FOCUS),
            inspect(51, "../planner", "x"),
            uri(52, "resources/read", "file:///etc/passwd"),
            uri(53, "resources/read", "lekalo://evil/project-summary"),
        ],
    )?;
    let denied = suite.tool(&wire, 50);
    suite.check(denied["status"] == "denied", "Unregistered project denied");
    suite.check(
        denied["failure"]["failureClass"] == "scope-denied",
        "Denied tool failure class",
    );
    suite.check(
        wire.response(50)["result"]["isError"] == true,
        "Denial marks tool result as error",
    );
    suite.check(
        wire.code(51) == -32602,
        "Malformed project identifier refused",
    );
    suite.check(wire.code(52) == -32602, "File URI refused");
    suite.check(
        wire.message(53) == "mcp.scope-denied",
        "Unreadable resource denied",
    );
    suite.check(
        wire.response(53).get("result").is_none(),
        "Resource refusal uses the error channel",
    );
    suite.check(
        !wire.stdout.contains("/etc/passwd"),
        "Path remains undisclosed",
    );
    suite.check(
        !wire.stdout.contains("file://"),
        "Scheme remains undisclosed",
    );

    let group = suite.serve(
        Scope::Group,
        &[
            inspect(60, PLANNER, FOCUS),
            inspect(61, PLANNER, "notify.send_digest"),
        ],
    )?;
    suite.check(
        suite.tool(&group, 60)["status"] == "valid",
        "In-group tool succeeds",
    );
    let outside = suite.tool(&group, 61);
    suite.check(outside["status"] == "denied", "Out-of-group tool denied");
    suite.check(
        outside["failure"]["failureClass"] == "scope-denied",
        "Group denial class",
    );
    let group = suite.serve(
        Scope::Group,
        &[
            group_input(60, "inspect", json!({"symbol":FOCUS})),
            inspect(61, PLANNER, FOCUS),
        ],
    )?;
    suite.check(
        suite.tool(&group, 60)["status"] == "valid",
        "Launch group explicitly selected",
    );
    suite.check(
        suite.tool(&group, 61)["status"] == "valid",
        "Default uses launch group",
    );
    let group = suite.serve(
        Scope::Group,
        &[
            uri(
                70,
                "resources/read",
                "lekalo://planner/g/planner-review/symbol/notify.send_digest",
            ),
            uri(
                71,
                "resources/read",
                "lekalo://planner/symbol/notify.send_digest",
            ),
        ],
    )?;
    suite.check(
        group.message(70) == "mcp.scope-denied",
        "Qualified resource outside group denied",
    );
    suite.check(
        group.message(71) == "mcp.scope-denied",
        "Unqualified resource narrows to launch group",
    );
    suite.check(
        group.response(70).get("result").is_none() && group.response(71).get("result").is_none(),
        "Resource refusals omit tool results",
    );
    let subscription = suite.serve(
        Scope::Catalog,
        &[
            uri(80, "resources/subscribe", "lekalo://evil/project-summary"),
            uri(81, "resources/subscribe", "lekalo://planner/summary"),
            uri(82, "resources/unsubscribe", "lekalo://planner/summary"),
        ],
    )?;
    suite.check(
        subscription.code(80) == -32602,
        "Out-of-scope subscription refused",
    );
    for id in [81, 82] {
        let response = subscription.response(id);
        suite.check(
            response.get("result").is_some() && response.get("error").is_none(),
            "Readable resource admits subscription change",
        );
    }

    let group = suite.serve(
        Scope::Group,
        &[
            group_input(100, "inspect", json!({"symbol":"focus_task"})),
            group_input(
                101,
                "context",
                json!({"mode":"symbol","symbol":FOCUS,"budget":5000}),
            ),
            group_input(102, "graph", json!({"mode":"show","symbol":FOCUS})),
        ],
    )?;
    let short = suite.tool(&group, 100);
    suite.check(
        matches!(short["status"].as_str(), Some("denied" | "invalid")),
        "Short symbol name under group refused",
    );
    for id in [101, 102] {
        let output = suite.tool(&group, id);
        suite.check(
            output["status"] == "denied" && output["failure"]["failureClass"] == "scope-denied",
            "Tool with whole-project disclosure denied under group",
        );
    }
    let inside = suite.serve(
        Scope::Group,
        &[group_input(103, "inspect", json!({"symbol":FOCUS}))],
    )?;
    suite.check(
        suite.validated(&inside, 103, "inspect")?["status"] == "valid",
        "Grouped inspect returns valid schema",
    );

    let group = suite.serve(
        Scope::Group,
        &[
            list_resources(110),
            uri(111, "resources/read", "lekalo://planner/targets"),
            uri(112, "resources/read", "lekalo://planner/diagnostics"),
            uri(113, "resources/read", "lekalo://planner/symbol/focus_task"),
        ],
    )?;
    suite.check(
        rows(&group.response(110)["result"]["resources"])
            .iter()
            .all(|item| !string(&item["uri"]).contains("/g/")),
        "Group enumeration exposes no unreadable resources",
    );
    for id in [111, 112, 113] {
        suite.check(
            group.message(id) == "mcp.scope-denied",
            "Whole-project resource denied under group",
        );
        suite.check(
            group.response(id).get("result").is_none(),
            "Resource denial has no tool result",
        );
    }
    let all = suite.serve(Scope::Catalog, &[list_resources(120)])?;
    let entries = rows(&all.response(120)["result"]["resources"]);
    suite.check(
        entries.len() >= 4
            && entries
                .iter()
                .all(|item| !string(&item["uri"]).contains("/g/")),
        "Whole-project resource enumeration matches authorization",
    );
    Ok(())
}

fn transport_and_refusals(suite: &Suite) -> Result<()> {
    let too_large = format!(
        "{}{}",
        "x".repeat(256 * 1024 + 1),
        json!({"jsonrpc":"2.0","id":130,"method":"ping"})
    );
    let drained = suite.raw_after_init(
        Scope::Project,
        &[
            too_large,
            json!({"jsonrpc":"2.0","id":131,"method":"ping"}).to_string(),
        ],
    )?;
    suite.check(
        drained.has_error("mcp.request-limit"),
        "Oversized line refused",
    );
    suite.check(
        drained.response(131).get("result").is_some(),
        "Next legitimate frame survives oversized line",
    );
    suite.check(
        drained.response(130).is_null(),
        "Oversized suffix does not execute",
    );

    let wire = suite.serve(Scope::Catalog, &[
        inspect(140, "evil", FOCUS), inspect(142, PLANNER, "planner.missing_symbol"),
        group_input(141, "context", json!({"mode":"changed","changedSymbols":["planner.focus_task,notify.send_digest"],"budget":1})),
    ])?;
    const FAILURE_CLASSES: &[&str] = &[
        "invalid-input",
        "scope-denied",
        "sensitive-output",
        "request-limit",
        "output-limit",
        "timeout",
        "cancelled",
        "contract-unsupported",
        "snapshot-stale",
        "backend-unavailable",
        "result-invalid",
        "domain-invalid",
        "domain-denied",
        "domain-unavailable",
        "domain-unsupported",
        "domain-unsupported-version",
    ];
    let mut cases = 0;
    for response in &wire.frames {
        let output = &response["result"]["structuredContent"];
        if let Some(failure) = output.get("failure") {
            suite.check(
                FAILURE_CLASSES.contains(&string(&failure["failureClass"])),
                "Failure class belongs to the closed vocabulary",
            );
            if let Some(slug) = output["schemaVersion"]
                .as_str()
                .and_then(|pin| pin.strip_prefix("lekalo/mcp-tool-"))
                .and_then(|pin| pin.strip_suffix("-output/v0.8.0"))
            {
                suite.check(
                    [
                        "inspect",
                        "impact",
                        "context",
                        "graph",
                        "validate",
                        "target-status",
                        "trace-export",
                    ]
                    .contains(&slug),
                    "Known refusal schema",
                );
                suite.schema(&format!("mcp-tool-{slug}-output"), output)?;
                cases += 1;
            }
        }
    }
    suite.check(cases >= 2, "Independent schema validates refusal envelopes");
    let boolean = suite.serve(
        Scope::Catalog,
        &[
            call(
                150,
                "validate",
                json!({"projectId":PLANNER,"strict":"true"}),
            ),
            call(151, "validate", json!({"projectId":PLANNER})),
        ],
    )?;
    suite.check(boolean.code(150) == -32602, "Malformed boolean refuses");
    suite.check(
        suite.tool(&boolean, 151)["status"] == "valid",
        "Missing boolean uses defaults",
    );
    let comma = suite.serve(Scope::Catalog, &[
        group_input(96, "context", json!({"mode":"changed","changedSymbols":["planner.focus_task,notify.send_digest"],"budget":5000})),
    ])?;
    suite.check(
        comma.code(96) == -32602,
        "Delimiter in atomic list member refuses",
    );

    let reused = suite.serve(
        Scope::Catalog,
        &[
            inspect(180, PLANNER, FOCUS),
            cancelled(180),
            inspect(180, PLANNER, FOCUS),
        ],
    )?;
    let answers: Vec<_> = reused
        .frames
        .iter()
        .filter(|frame| frame["id"] == 180)
        .collect();
    suite.check(
        answers.len() == 1,
        "Request ID reuse after cancellation answers once",
    );
    suite.check(
        answers[0]["result"]["structuredContent"]["status"] == "valid",
        "Retry after cancellation succeeds",
    );
    let cases = [inspect(70, PLANNER, FOCUS)];
    let first = suite.serve(Scope::Catalog, &cases)?;
    let second = suite.serve(Scope::Catalog, &cases)?;
    suite.check(
        first.stdout == second.stdout,
        "Repeated sessions produce identical bytes",
    );
    Ok(())
}

fn target_panels(suite: &Suite) -> Result<()> {
    let target = suite.serve(
        Scope::Catalog,
        &[call(95, "target-status", json!({"projectId":PLANNER}))],
    )?;
    let target = suite.tool(&target, 95);
    suite.check(
        target["status"] == "valid",
        "Target status runs with Git denied",
    );
    suite.check(
        target["result"]["doctor"]["checks"].is_array(),
        "Target status exposes Doctor checks",
    );
    let panels = [
        (161, "lock"),
        (162, "profiles"),
        (163, "not-a-panel"),
        (164, "inventory"),
        (165, "trust"),
    ];
    let mut calls = vec![call(160, "target-status", json!({"projectId":PLANNER}))];
    calls.extend(panels.into_iter().map(|(id, panel)| {
        call(
            id,
            "target-status",
            json!({"projectId":PLANNER,"targetId":panel}),
        )
    }));
    let wire = suite.serve(Scope::Catalog, &calls)?;
    let full = suite.validated(&wire, 160, "target-status")?;
    let lock = suite.validated(&wire, 161, "target-status")?;
    let profiles = suite.validated(&wire, 162, "target-status")?;
    let inventory = suite.validated(&wire, 164, "target-status")?;
    let trust = suite.validated(&wire, 165, "target-status")?;
    fn checks(panel: &Value) -> &[Value] {
        rows(&panel["result"]["doctor"]["checks"])
    }
    for (panel, required) in [
        (inventory, "adapters.inventory"),
        (trust, "adapters.trust"),
        (profiles, "capabilities.profiles"),
    ] {
        suite.check(
            checks(panel).iter().any(|entry| entry["id"] == required),
            "Selected panel includes its check",
        );
    }
    for panel in [full, lock, profiles] {
        suite.check(panel["status"] == "valid", "Selected panel is valid");
    }
    suite.check(
        checks(lock).iter().all(|entry| {
            matches!(
                entry["id"].as_str(),
                Some("lock.freshness" | "artifacts.drift")
            )
        }),
        "Lock check projection",
    );
    suite.check(
        checks(profiles)
            .iter()
            .all(|entry| entry["id"] == "capabilities.profiles"),
        "Profiles check projection",
    );
    suite.check(
        checks(lock) != checks(profiles),
        "Panel selections are distinct",
    );
    let unknown = suite.tool(&wire, 163);
    suite.check(
        unknown["status"] == "invalid"
            && matches!(
                unknown["failure"]["failureClass"].as_str(),
                Some("domain-invalid" | "invalid-input")
            ),
        "Unknown panel is refused",
    );
    Ok(())
}

fn mutations(suite: &Suite) -> Result<()> {
    let snapshot = || -> Result<Value> {
        let wire = suite.serve(Scope::Catalog, &[inspect(170, PLANNER, FOCUS)])?;
        Ok(suite.tool(&wire, 170)["snapshotRef"].clone())
    };
    let lock = suite.stage.join("planner/lekalo.lock");
    fs::write(&lock, "revision: one\n")?;
    let before = snapshot()?;
    fs::write(&lock, "revision: two\n")?;
    let after = snapshot()?;
    fs::remove_file(lock)?;
    suite.check(
        before.is_string() && after.is_string() && before != after,
        "Snapshot pins the admitted lock inputs",
    );
    let source = suite.stage.join("planner/lekalo/error-registry.json");
    let before = snapshot()?;
    fs::write(&source, "{}\n")?;
    let present = snapshot()?;
    fs::write(&source, "{}\n\n")?;
    let changed = snapshot()?;
    fs::remove_file(source)?;
    suite.check(
        [&before, &present, &changed]
            .into_iter()
            .all(Value::is_string)
            && before != present
            && present != changed,
        "Snapshot pins exact error-registry bytes plus absence",
    );

    let source = suite.stage.join("planner/lekalo/modules/planner");
    let entities = source.join("entities.yaml");
    let queries = source.join("queries.yaml");
    let original_entities = fs::read_to_string(&entities)?;
    let original_queries = fs::read_to_string(&queries)?;
    fs::write(
        &entities,
        original_entities.replacen(
            "    identity:\n      - task_id",
            "    identity:\n      - missing_field",
            1,
        ),
    )?;
    fs::write(&queries, original_queries.replacen(
        "  - id: planner.count_focused",
        "  - id: planner.broken_probe\n    kind: query\n    version: 1\n    description: Probe\n    reads:\n      - planner.no_such_thing\n    returns:\n      list:\n        ref: planner.task\n  - id: planner.count_focused",
        1,
    ))?;
    let multi = suite.serve(
        Scope::Catalog,
        &[call(190, "validate", json!({"projectId":PLANNER}))],
    )?;
    fs::write(entities, original_entities)?;
    fs::write(queries, original_queries)?;
    let output = suite.validated(&multi, 190, "validate")?;
    suite.check(
        output["status"] == "invalid",
        "Domain reads refuse with both diagnostics",
    );
    let detail = string(&output["failure"]["detail"]);
    suite.check(
        detail.contains("semantic.entity-identity-field-missing")
            && detail.contains("semantic.query-read-unresolved"),
        "Failure detail preserves all diagnostic codes",
    );
    let diagnostics = rows(&output["diagnostics"]);
    suite.check(
        diagnostics.len() >= 2
            && diagnostics
                .iter()
                .all(|item| item["id"].is_string() && item["registry_version"].is_string()),
        "Diagnostic envelopes preserve every diagnostic identity",
    );
    Ok(())
}

fn disclosure(suite: &Suite) -> Result<()> {
    let commands = suite.stage.join(COMMANDS);
    let original = fs::read_to_string(&commands)?;
    let text = original.replacen(
        "Focus one task",
        "GATE_CANARY_33 password=0123456789abcdef0123456789",
        1,
    );
    fs::write(&commands, text)?;
    let wire = suite.serve(Scope::Catalog, &[inspect(90, PLANNER, FOCUS)])?;
    fs::write(&commands, &original)?;
    let denied = suite.tool(&wire, 90);
    suite.check(denied["status"] == "denied", "Sensitive output denied");
    suite.check(
        denied["failure"]["failureClass"] == "sensitive-output",
        "Sensitive output failure class",
    );
    suite.check(
        !wire.stdout.contains("0123456789abcdef"),
        "Sensitive output is not echoed",
    );

    let canaries = [
        (
            "GATE_SPACED_33 password = 0123456789abcdef0123456789",
            "spaced-assignment",
        ),
        (
            "GATE_PATH_33 see C:/Users/PrivateReview/private.txt",
            "private-path",
        ),
        (r#"password=["GATE_R6_CANARY"]"#, "structured-array"),
        (r#"password={hash:"GATE_R6_CANARY"}"#, "structured-object"),
        ("secrets=GATE_R6_CANARY", "plural-secret"),
        ("tokens=GATE_R6_CANARY", "plural-token"),
        ("mysecret=GATE_R6_CANARY", "unlisted-compound"),
        ("secret_value=GATE_R6_CANARY", "compound-tail"),
        ("client-key=GATE_R6_CANARY", "kebab-key"),
        ("license_key=GATE_R6_CANARY", "snake-key"),
        ("masterKey=GATE_R6_CANARY", "camel-key"),
        ("masterkey=GATE_R6_CANARY", "unseparated-key"),
        ("aws_access_key_id=GATE_R6_CANARY", "aws-key-id"),
        (r"see \\fileserver\hr\GATE_R6_CANARY.txt", "unc-path"),
        ("//server/share/GATE_R6_CANARY.txt", "slash-unc"),
        ("/var/log/GATE_R6_CANARY.log", "unlisted-posix-path"),
        ("/opt/credentials.json GATE_R6_CANARY", "private-file"),
        ("~/private/GATE_R6_CANARY.txt", "home-relative"),
        (".env.production GATE_R6_CANARY", "dotenv"),
        (".ssh/id_rsa GATE_R6_CANARY", "ssh-dotfile"),
        (".aws/credentials GATE_R6_CANARY", "aws-dotfile"),
        ("pаssword=GATE_R6_CANARY", "homoglyph-key"),
        ("Bearer GATE_R6_CANARY", "bare-bearer"),
    ];
    for (canary, description) in canaries {
        let edited = original.replacen(
            &json!("Focus one task").to_string(),
            &json!(canary).to_string(),
            1,
        );
        fs::write(&commands, edited)?;
        let wire = suite.serve(Scope::Catalog, &[inspect(191, PLANNER, FOCUS)])?;
        let denied = suite.tool(&wire, 191);
        suite.check(
            denied["status"] == "denied" && denied["failure"]["failureClass"] == "sensitive-output",
            description,
        );
        suite.check(
            !wire.stdout.contains("0123456789abcdef") && !wire.stdout.contains("GATE_R6_CANARY"),
            "Canary remains undisclosed",
        );
    }
    fs::write(commands, original)?;
    let clean = suite.serve(Scope::Catalog, &[inspect(192, PLANNER, FOCUS)])?;
    suite.check(
        suite.tool(&clean, 192)["status"] == "valid",
        "Clean disclosure control serves",
    );
    Ok(())
}

fn grammar(suite: &Suite) -> Result<()> {
    let mut invalid = vec![
        (
            200,
            "context",
            json!({"projectId":PLANNER,"mode":"symbol","symbol":FOCUS,"budget":5000,"changedSymbolCount":0}),
        ),
        (
            201,
            "context",
            json!({"projectId":PLANNER,"mode":"symbol","symbol":FOCUS,"budget":1000001}),
        ),
        (
            202,
            "context",
            json!({"projectId":PLANNER,"mode":"symbol","symbol":"planner.focus/task","budget":5000}),
        ),
        (
            203,
            "impact",
            json!({"projectId":PLANNER,"mode":"symbol","symbol":FOCUS,"relations":["bad/relation"]}),
        ),
        (
            204,
            "impact",
            json!({"projectId":PLANNER,"mode":"symbol","symbol":FOCUS,"profile":"UPPER"}),
        ),
        (
            205,
            "graph",
            json!({"projectId":PLANNER,"mode":"show","symbol":"planner.focus/task"}),
        ),
    ];
    let identifiers = [
        ("inspect", "projectId", json!({"symbol":FOCUS})),
        ("inspect", "groupId", json!({"symbol":FOCUS})),
        ("impact", "module", json!({"mode":"symbol","symbol":FOCUS})),
        ("impact", "target", json!({"mode":"symbol","symbol":FOCUS})),
        ("validate", "module", json!({})),
        ("target-status", "targetId", json!({})),
        ("target-status", "profileId", json!({})),
        ("trace-export", "manifestRef", json!({})),
    ];
    let mut admitted = Vec::new();
    for (index, (slug, field, rest)) in identifiers.into_iter().enumerate() {
        let id = index as u64;
        let mut args = json!({"projectId":PLANNER});
        args.as_object_mut()
            .unwrap()
            .extend(rest.as_object().unwrap().clone());
        args[field] = json!("a".repeat(64));
        invalid.push((210 + id, slug, args.clone()));
        args[field] = json!("a".repeat(63));
        admitted.push((230 + id, slug, args));
    }
    for (index, field) in ["baseRef", "headRef"].into_iter().enumerate() {
        let mut args = json!({"projectId":PLANNER,"mode":"changed","baseRef":"x"});
        args[field] = json!("é".repeat(129));
        invalid.push((220 + index as u64, "impact", args));
    }
    let semantic = json!({"projectId":PLANNER,"mode":"export","symbol":FOCUS});
    let mut calls: Vec<_> = invalid
        .iter()
        .map(|(id, slug, args)| call(*id, slug, args.clone()))
        .collect();
    calls.push(call(206, "graph", semantic.clone()));
    let wire = suite.serve(Scope::Catalog, &calls)?;
    for (id, slug, args) in invalid {
        suite.reject_schema(&format!("mcp-tool-{slug}-input"), &args);
        suite.check(
            wire.code(id) == -32602,
            "Wire refuses the same structural error class",
        );
    }
    suite.schema("mcp-tool-graph-input", &semantic)?;
    suite.check(
        suite.tool(&wire, 206)["failure"]["failureClass"] == "invalid-input",
        "Graph exclusivity remains a typed semantic refusal",
    );
    for (index, text) in ["é".repeat(65), "é".repeat(128), "😀".repeat(128)]
        .into_iter()
        .enumerate()
    {
        let id = index as u64;
        admitted.push((
            240 + id,
            "impact",
            json!({"projectId":PLANNER,"mode":"changed","baseRef":text,"worktree":true}),
        ));
        admitted.push((
            250 + id,
            "impact",
            json!({"projectId":PLANNER,"mode":"changed","baseRef":"x","headRef":text}),
        ));
    }
    let calls: Vec<_> = admitted
        .iter()
        .map(|(id, slug, args)| call(*id, slug, args.clone()))
        .collect();
    let wire = suite.serve(Scope::Catalog, &calls)?;
    for (id, slug, args) in admitted {
        suite.schema(&format!("mcp-tool-{slug}-input"), &args)?;
        suite.check(
            !wire.response(id).is_null()
                && wire.code(id) != -32602
                && wire.response(id)["result"]
                    .get("structuredContent")
                    .is_some(),
            "Wire admits the same identifier and Unicode boundary",
        );
    }
    Ok(())
}

pub(super) fn verify(suite: &Suite) -> Result<()> {
    authorized_scope(suite)?;
    transport_and_refusals(suite)?;
    target_panels(suite)?;
    mutations(suite)?;
    disclosure(suite)?;
    grammar(suite)?;
    Ok(())
}
