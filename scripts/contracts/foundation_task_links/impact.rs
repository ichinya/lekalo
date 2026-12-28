//! Independent verification of provider changes, consumer paths and missing witnesses.
use super::{copy_fixture, fs, json, Path, Result, Suite, Value, ATTACHMENT, PROJECT};
use lekalo_contract_gates::{read_json_at, sha256, task_links_revision::revision};

const ROLES: &[&str] = &[
    "binding",
    "action-policy",
    "command",
    "worker",
    "target-binding",
    "verification",
];

fn includes(rows: &Value, key: &str, values: &[&str]) {
    let rows = rows.as_array().unwrap();
    for &value in values {
        assert!(
            rows.iter().any(|r| r[key] == value),
            "missing {key} {value}"
        );
    }
}

fn consumers(base: &Value, candidate: &Value, pin: &Value) {
    for k in ["consumers", "memberPaths"] {
        assert_eq!(
            base[k].to_string(),
            candidate[k].to_string(),
            "{k} moved with a provider-only change"
        );
    }
    assert_eq!(candidate["upstreamPin"], *pin);
    assert_eq!(candidate["coverage"]["complete"], true);
    let list = &candidate["consumers"];
    includes(
        list,
        "symbol",
        &[
            "tasklinks.request_action",
            "tasklinks.policy.ap.request_action",
            "tasklinks.effect.write_outbox",
            "tasklinks.scenario.two_providers",
        ],
    );
    includes(
        list,
        "role",
        &["binding", "action-policy", "command", "effect", "scenario"],
    );
    let mut request = false;
    for path in candidate["memberPaths"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["resolved"] == true)
    {
        let rows = &path["consumers"];
        if path["kind"] == "request" {
            request = true;
            includes(rows, "role", ROLES);
            includes(rows, "symbol", &["tasklinks.dispatch_outbox"]);
            assert!(rows
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["role"] == "target-binding"
                    && r["symbol"] == "tasklinks.binding_port"
                    && r["target"] == "php-laravel-maintained"));
        } else if path["kind"] == "response" {
            includes(rows, "role", &["worker", "verification"]);
        }
    }
    assert!(request, "missing request member paths");
}

fn impact(suite: &Suite<'_>, id: &str, project: &str, attachment: &Path) -> Result<Value> {
    let mut result = suite.run(
        0,
        &[
            "task-links",
            "impact",
            id,
            "--project",
            project,
            "--attachment",
            attachment.to_str().ok_or("invalid attachment path")?,
        ],
    )?;
    Ok(result["taskLinks"].take())
}

fn probe(
    suite: &Suite<'_>,
    work: &Path,
    id: &str,
    label: &str,
    file: &str,
    field: Option<(&str, &str)>,
) -> Result<Value> {
    let dir = work.join(label);
    copy_fixture(&suite.root.join(PROJECT), &dir)?;
    let source = dir.join("lekalo/modules/tasklinks").join(file);
    if let Some((kind, field)) = field {
        let before = fs::read_to_string(&source)?;
        let marker = format!("id: tasklinks.primary_{kind}");
        let (head, tail) = before.split_once(&marker).ok_or("missing type")?;
        let changed = tail.replacen("name: payload", &format!("name: {field}"), 1);
        assert_ne!(changed, tail, "no-op probe: {kind}");
        fs::write(source, format!("{head}{marker}{changed}"))?;
    } else {
        fs::remove_file(source)?;
    }
    let project = dir
        .strip_prefix(suite.root)?
        .to_str()
        .ok_or("invalid probe path")?
        .replace('\\', "/");
    let loaded = suite.run(0, &["load", "--project", &project, "--ir"])?;
    let digest = sha256(crate::canonical(&loaded["ir"]));
    let mut contract = read_json_at(suite.root, ATTACHMENT)?;
    contract["irRef"]["digest"] = json!(digest);
    contract["modelRef"]["irDigest"] = json!(digest);
    contract["attachmentRevision"] = json!(revision(&contract).ok_or("incomplete probe contract")?);
    let attachment = work.join(format!("{label}-attachment.json"));
    fs::write(&attachment, serde_json::to_vec(&contract)?)?;
    impact(suite, id, &project, &attachment)
}

fn mutate_project(suite: &Suite<'_>, work: &Path, id: &str) -> Result<()> {
    for kind in ["request", "response", "error"] {
        let field = format!("changed_{kind}_payload");
        let view = probe(
            suite,
            work,
            id,
            &format!("member-{kind}"),
            "entities.yaml",
            Some((kind, &field)),
        )?;
        let paths = view["memberPaths"].as_array().unwrap();
        let member = paths
            .iter()
            .find(|row| row["kind"] == kind && row["field"] == field)
            .ok_or_else(|| format!("missing changed {kind} field"))?;
        assert!(!paths
            .iter()
            .any(|row| row["kind"] == kind && row["field"] == "payload"));
        includes(&member["consumers"], "role", ROLES);
        assert_eq!(view["coverage"]["complete"], true);
        assert_eq!(view["coverage"]["boundary"], "declared-schema-consumers");
        assert_eq!(view["coverage"]["executionVerified"], false);
    }
    for (label, file, gap) in [
        ("missing-targets", "bindings.yaml", "native-binding"),
        (
            "missing-verification",
            "scenarios.yaml",
            "verification-check",
        ),
    ] {
        let view = probe(suite, work, id, label, file, None)?;
        assert_eq!(view["coverage"]["complete"], false);
        includes(&view["coverage"]["gaps"], "consumer", &[gap]);
    }
    Ok(())
}

pub(super) fn check(suite: &Suite<'_>) -> Result<()> {
    let pair = read_json_at(
        suite.root,
        "tests/fixtures/task-external-links/impact/provider-change-pair.json",
    )?;
    let id = pair["changed"]["contractId"]
        .as_str()
        .ok_or("missing contract id")?;
    let pin = &pair["changed"]["upstreamPin"];
    let mut contract = read_json_at(suite.root, ATTACHMENT)?;
    assert_eq!(contract["attachmentRevision"], pair["baseRevisionToken"]);
    let provider = contract["providerContracts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|row| row["contractId"] == id)
        .ok_or("missing provider")?;
    assert_eq!(provider["upstreamPin"], pair["base"]["upstreamPin"]);
    assert_ne!(provider["upstreamPin"], *pin);
    provider["upstreamPin"] = pin.clone();
    let changed_revision = revision(&contract).ok_or("incomplete contract")?;
    assert_eq!(pair["changedRevision"], changed_revision);
    contract["attachmentRevision"] = json!(changed_revision);
    let work = tempfile::Builder::new()
        .prefix("tasklinks-impact-")
        .tempdir_in(suite.root.join("target"))?;
    let changed = work.path().join("changed-attachment.json");
    fs::write(&changed, serde_json::to_vec_pretty(&contract)?)?;
    let path = changed.to_str().ok_or("invalid changed path")?;
    let base = suite.portability(0, ATTACHMENT, false, "permissive")?;
    let candidate = suite.portability(0, path, false, "permissive")?;
    let old = &base["taskLinks"];
    let new = &candidate["taskLinks"];
    assert_eq!(
        old["coreSemantics"].to_string(),
        new["coreSemantics"].to_string()
    );
    assert_ne!(old["providerAdapters"], new["providerAdapters"]);
    assert!(new["providerAdapters"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["pin"] == *pin));
    assert_eq!(new["attachmentRevision"], pair["changedRevision"]);
    suite.validate(0, path)?;
    consumers(
        &impact(suite, id, PROJECT, Path::new(ATTACHMENT))?,
        &impact(suite, id, PROJECT, &changed)?,
        pin,
    );
    suite.run(
        1,
        &[
            "task-links",
            "impact",
            "tasklinks.provider_contract.ghost",
            "--project",
            PROJECT,
            "--attachment",
            ATTACHMENT,
        ],
    )?;
    mutate_project(suite, work.path(), id)?;
    for witness in ["consumers", "attachmentLevelConsumers"]
        .into_iter()
        .flat_map(|k| pair[k].as_array().unwrap())
    {
        let symbol = witness["symbol"].as_str().ok_or("missing witness")?;
        if symbol.starts_with("tasklinks.cap.")
            || symbol.starts_with("tasklinks.policy.")
            || symbol == "tasklinks.provider_contract.primary"
        {
            continue;
        }
        let result = suite.run(
            0,
            &[
                "inspect",
                symbol,
                "--project",
                PROJECT,
                "--include",
                "bindings,scenarios",
            ],
        )?;
        assert_eq!(result["status"], "valid");
        assert!(result.to_string().contains(symbol));
    }
    // Both sides must refuse strict admission without native guarantees.
    for attachment in [ATTACHMENT, path] {
        let strict = suite.portability(1, attachment, false, "strict")?;
        assert!(strict["reasonCodes"]
            .as_array()
            .unwrap()
            .contains(&json!("tasklink.required-guarantee-unsupported")));
    }
    Ok(())
}
