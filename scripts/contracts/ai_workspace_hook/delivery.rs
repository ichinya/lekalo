use super::{Options, Reply, IDENTITY, SOURCE, STDIO_LIMIT};
use crate::plan::Plan;
use lekalo_contract_gates::{capture_for, capture_with_input, Result};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::LazyLock;
use std::time::Duration;

const TITLE: &str = "Lekalo target contract change";
const WIDENING: [&str; 2] = [
    "AI_WORKSPACE_ALLOW_PROJECT_WIDE_TOOLS",
    "AI_WORKSPACE_ALLOW_PROJECT_FILE_WRITE",
];
const BODY_LIMIT: usize = 64 * 1024;
const OUTBOX_VERSION: u64 = 2;
static RECEIPT_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(id=([0-9]+)\)").unwrap());

struct Outbox {
    path: PathBuf,
    document: Value,
    index: usize,
}

fn outbox_file(path: &Path) -> Result<Value> {
    let document: Value = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            json!({"version":OUTBOX_VERSION,"entries":[]})
        }
        Err(error) => return Err(error.into()),
    };
    if document["version"].as_f64() != Some(OUTBOX_VERSION as f64)
        || !document["entries"].is_array()
    {
        return Err("Invalid AI Workspace outbox".into());
    }
    Ok(document)
}

fn index(document: &Value, event_key: &str) -> Option<usize> {
    document["entries"]
        .as_array()?
        .iter()
        .position(|entry| entry["eventKey"] == event_key)
}

impl Outbox {
    fn open(path: PathBuf, plan: &Plan) -> Result<Self> {
        let mut document = outbox_file(&path)?;
        let index = index(&document, plan.key()).unwrap_or_else(|| {
            let entries = document["entries"].as_array_mut().unwrap();
            entries.push(
                json!({"eventKey":plan.key(),"eventKind":plan.envelope["eventKind"],"states":[]}),
            );
            entries.len() - 1
        });
        Ok(Self {
            path,
            document,
            index,
        })
    }

    fn record(&mut self, row: Value) -> Result<()> {
        self.document["entries"][self.index]["states"]
            .as_array_mut()
            .ok_or("Invalid AI Workspace outbox entry")?
            .push(row);
        self.save()
    }

    fn save(&self) -> Result<()> {
        let parent = self.path.parent().unwrap();
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(file.as_file_mut(), &self.document)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }

    fn reload_entry(&mut self, plan: &Plan) -> Result<()> {
        let entry = self.document["entries"][self.index].clone();
        self.document = outbox_file(&self.path)?;
        if let Some(position) = index(&self.document, plan.key()) {
            self.index = position;
            self.document["entries"][position] = entry;
        } else {
            let entries = self.document["entries"].as_array_mut().unwrap();
            self.index = entries.len();
            entries.push(entry);
        }
        Ok(())
    }

    fn states(&self) -> Result<&[Value]> {
        self.document["entries"][self.index]["states"]
            .as_array()
            .map(Vec::as_slice)
            .ok_or_else(|| "Invalid AI Workspace outbox entry".into())
    }
}

fn event_reply(code: u8, state: &str, plan: &Plan, reason: &str) -> Reply {
    let members = if state == "unknown-delivery" {
        json!({"eventKey": plan.key(), "reason": reason})
    } else {
        json!({"reason": reason, "eventKey": plan.key()})
    };
    Reply::new(code, state, members)
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn render_body(plan: &Plan) -> String {
    let event = &plan.envelope;
    let source = &event["source"];
    let manifest = &event["manifest"];
    let mut lines = vec![
        format!("eventKey={}", plan.key()),
        format!("eventKind={}", text(&event["eventKind"])),
        format!("schema={IDENTITY}"),
        format!(
            "source={SOURCE} {}..{}",
            text(&source["base"]),
            text(&source["head"])
        ),
        format!(
            "manifest={} {}",
            text(&manifest["manifestVersion"]),
            text(&manifest["digest"])
        ),
    ];
    for artifact in event["artifacts"].as_array().unwrap() {
        let old = &artifact["old"];
        let new = &artifact["new"];
        lines.push(format!(
            "artifact={}:{} {}@{} {} -> {}@{} {}",
            text(&artifact["change"]),
            text(&artifact["path"]),
            text(&old["name"]),
            text(&old["version"]),
            text(&old["digest"]),
            text(&new["name"]),
            text(&new["version"]),
            text(&new["digest"])
        ));
    }
    let impact = &event["impact"];
    let roles = impact["affectedRoles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|role| text(&role["role"]))
        .collect::<Vec<_>>();
    let limitations = impact["limitations"]
        .as_array()
        .unwrap()
        .iter()
        .map(text)
        .collect::<Vec<_>>();
    let authority = &event["policy"]["authorityRef"];
    lines.extend([
        format!("affectedRoles={}", roles.join(",")),
        format!("complete={}", text(&impact["complete"])),
        format!("limitations={}", limitations.join(",")),
        format!(
            "policy={}@{} {}",
            text(&authority["contractId"]),
            text(&authority["version"]),
            text(&authority["digest"])
        ),
    ]);
    lines.join("\n")
}

fn upstream(args: &Options) -> Command {
    let mut command = Command::new(&args.upstream);
    if !args.config.as_os_str().is_empty() {
        command.arg("--config").arg(&args.config);
    }
    command.env("AI_WORKSPACE_DB", &args.db);
    for name in WIDENING {
        command.env(name, "0");
    }
    command
}

struct Readback {
    details: Option<Value>,
    details_error: &'static str,
    graph: Vec<Value>,
    events: Vec<Value>,
}

impl Readback {
    fn linked(&self) -> BTreeSet<&str> {
        self.graph
            .iter()
            .filter(|link| link["to"] == SOURCE)
            .filter_map(|link| link["from"].as_str())
            .collect()
    }

    fn existing_id(&self, key: &str) -> Option<u64> {
        let marker = format!("eventKey={key}");
        self.events
            .iter()
            .filter(|event| text(&event["body"]).contains(&marker))
            .find_map(|event| event["id"].as_u64())
    }
}

fn readback(args: &Options, event_id: u64) -> std::result::Result<Readback, &'static str> {
    let request = |id, name, arguments| json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}});
    let wire = [
        request(1, "workspace_event_details", json!({"event_id":event_id})),
        request(2, "workspace_service_graph", json!({})),
        request(3, "workspace_events", json!({"source":SOURCE})),
    ]
    .iter()
    .map(|frame| frame.to_string() + "\n")
    .collect::<String>();
    let output = capture_with_input(
        upstream(args).args(["serve", "--group", &args.group]),
        wire.as_bytes(),
        STDIO_LIMIT,
        Duration::from_secs(30),
    )
    .map_err(|_| "readback-unavailable")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let frames = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect::<Vec<_>>();
    let response = |id| frames.iter().find(|frame| frame["id"] == id);
    let content = |id| {
        let frame = response(id)?;
        if !frame["error"].is_null() {
            return None;
        }
        let block = frame["result"]["content"]
            .as_array()?
            .iter()
            .find(|value| value["type"] == "text")?;
        serde_json::from_str::<Value>(block["text"].as_str()?).ok()
    };
    let graph = content(2)
        .and_then(|value| value["links"].as_array().cloned())
        .ok_or("readback-graph-unavailable")?;
    let events = content(3)
        .and_then(|value| match value {
            Value::Array(events) => Some(events),
            _ => None,
        })
        .ok_or("readback-events-unavailable")?;
    let details_error = if response(1).is_some_and(|frame| !frame["error"].is_null()) {
        "readback-denied"
    } else {
        "readback-no-response"
    };
    Ok(Readback {
        details: content(1).filter(|value| !value.is_null()),
        details_error,
        graph,
        events,
    })
}

fn resolve_delivery(
    reply: std::result::Result<Readback, &'static str>,
    plan: &Plan,
    body: &str,
    outbox: &mut Outbox,
) -> Result<Reply> {
    outbox.reload_entry(plan)?;
    let read = match reply {
        Ok(reply) if reply.details.is_some() => reply,
        Ok(reply) => return record_reply(outbox, 4, "unknown-delivery", plan, reply.details_error),
        Err(reason) => return record_reply(outbox, 4, "unknown-delivery", plan, reason),
    };
    let linked = read.linked();
    let expected = plan
        .consumers
        .iter()
        .filter(|slug| linked.contains(slug.as_str()))
        .map(String::as_str)
        .collect::<Vec<_>>();
    let details = read.details.as_ref().unwrap();
    let delivered = details["affected_services"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["relation_kind"] == "linked_service")
        .filter_map(|target| target["project"].as_str())
        .collect::<BTreeSet<_>>();
    if details["event"]["kind"] != "service_changed"
        || details["event"]["title"] != TITLE
        || details["event"]["body"] != body
        || !body.contains(&format!("eventKey={}", plan.key()))
        || delivered.len() != expected.len()
        || !expected.iter().all(|slug| delivered.contains(slug))
    {
        return record_reply(
            outbox,
            4,
            "unknown-delivery",
            plan,
            "readback-targets-mismatch",
        );
    }
    let roles = plan.envelope["impact"]["affectedRoles"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|role| role["role"].as_str().filter(|name| expected.contains(name)))
        .collect::<Vec<_>>();
    let missing = plan.consumers.len() - expected.len();
    outbox.record(json!({"state":"delivered","override":"explicit-unadmitted","verifiedTargets":expected.len(),"unverifiedDeclaredRoutes":missing}))?;
    Ok(Reply::new(
        0,
        "delivered",
        json!({"eventKey":plan.key(),"eventKind":plan.envelope["eventKind"],"affectedRoles":roles,
        "unverifiedDeclaredRoutes":missing,"policyAdmitted":false}),
    ))
}

fn record_reply(
    outbox: &mut Outbox,
    code: u8,
    state: &str,
    plan: &Plan,
    reason: &str,
) -> Result<Reply> {
    outbox.record(json!({"state":state,"reason":reason}))?;
    Ok(event_reply(code, state, plan, reason))
}

fn process_failure(error: &(dyn std::error::Error + 'static)) -> &'static str {
    if let Some(error) = error.downcast_ref::<io::Error>() {
        match error.kind() {
            io::ErrorKind::NotFound => "upstream-ENOENT",
            io::ErrorKind::PermissionDenied => "upstream-EACCES",
            io::ErrorKind::TimedOut => "upstream-ETIMEDOUT",
            _ => "upstream-spawn-error",
        }
    } else if error.to_string().starts_with("CLI timed out:") {
        "upstream-ETIMEDOUT"
    } else {
        "upstream-failed"
    }
}

fn publish(args: &Options, body: &str) -> Result<Output> {
    capture_for(
        upstream(args).args([
            "event",
            "create",
            "--kind",
            "service_changed",
            "--source",
            SOURCE,
            "--severity",
            "warning",
            "--title",
            TITLE,
            "--body",
            body,
        ]),
        STDIO_LIMIT,
        Duration::from_secs(60),
    )
}

pub(super) fn send(args: &Options, plan: &Plan) -> Result<Reply> {
    if WIDENING
        .iter()
        .any(|name| std::env::var(name).as_deref() == Ok("1"))
    {
        return Ok(event_reply(3, "refused", plan, "widening-flags-enabled"));
    }
    if fs::create_dir_all(&args.outbox).is_err() {
        return Ok(event_reply(3, "refused", plan, "outbox-unavailable"));
    }
    let mut outbox = match Outbox::open(args.outbox.join("outbox.json"), plan) {
        Ok(outbox) => outbox,
        Err(_) => return Ok(event_reply(3, "refused", plan, "outbox-corrupt")),
    };
    let states = outbox.states()?;
    if states.iter().any(|row| row["state"] == "delivered") {
        return Ok(Reply::new(
            0,
            "delivered",
            json!({"eventKey":plan.key(),"note":"already-delivered"}),
        ));
    }
    let unverified = states
        .iter()
        .any(|row| matches!(row["state"].as_str(), Some("unknown-delivery" | "sending")));
    outbox.record(json!({"state":"planned"}))?;
    if !args.allow_unadmitted {
        outbox.record(json!({"state":"refused","reason":"policy-not-admitted"}))?;
        return Ok(Reply::new(
            3,
            "refused",
            json!({"reason":"policy-not-admitted","eventKey":plan.key(),"envelope":plan.envelope,"outbox":"recorded"}),
        ));
    }
    let probe = capture_for(
        Command::new(&args.upstream).arg("--version"),
        STDIO_LIMIT,
        Duration::from_secs(15),
    );
    let availability = match probe {
        Ok(output) if output.status.success() => None,
        Ok(_) => Some("upstream-probe-nonzero"),
        Err(_) => Some("upstream-binary-missing"),
    };
    if let Some(reason) = availability {
        return record_reply(&mut outbox, 0, "unavailable", plan, reason);
    }
    let body = render_body(plan);
    if body.len() > BODY_LIMIT {
        return Ok(event_reply(3, "refused", plan, "body-limit-exceeded"));
    }
    if unverified {
        let prior = match readback(args, 0) {
            Ok(prior) => prior,
            Err(_) => {
                return record_reply(
                    &mut outbox,
                    4,
                    "unknown-delivery",
                    plan,
                    "reconciliation-readback-denied",
                )
            }
        };
        if let Some(existing) = prior.existing_id(plan.key()) {
            return resolve_delivery(readback(args, existing), plan, &body, &mut outbox);
        }
        outbox.record(json!({"state":"reconciled","outcome":"not-found"}))?;
    }
    let preflight = match readback(args, 0) {
        Ok(preflight) => preflight,
        Err(_) => {
            return record_reply(
                &mut outbox,
                3,
                "refused",
                plan,
                "recipient-preflight-unavailable",
            )
        }
    };
    let linked = preflight.linked();
    let unreviewed = linked
        .iter()
        .filter(|slug| !plan.consumers.iter().any(|consumer| consumer == **slug))
        .count();
    if unreviewed != 0 {
        outbox.record(json!({"state":"refused","reason":"unreviewed-recipients-present"}))?;
        return Ok(Reply::new(
            3,
            "refused",
            json!({"reason":"unreviewed-recipients-present","eventKey":plan.key(),"detail":{"unreviewedLinkedConsumers":unreviewed}}),
        ));
    }
    if linked.is_empty() {
        return record_reply(
            &mut outbox,
            3,
            "refused",
            plan,
            "no-declared-consumer-linked",
        );
    }
    outbox.record(json!({"state":"sending"}))?;
    let output = match publish(args, &body) {
        Ok(output) if output.status.success() => output,
        Ok(_) => return record_reply(&mut outbox, 4, "unknown-delivery", plan, "upstream-nonzero"),
        Err(error) => {
            outbox.record(
                json!({"state":"unknown-delivery","reason":process_failure(error.as_ref())}),
            )?;
            return Ok(event_reply(
                4,
                "unknown-delivery",
                plan,
                "upstream-spawn-failed",
            ));
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(event_id) = RECEIPT_ID
        .captures(&stdout)
        .and_then(|caps| caps[1].parse().ok())
    else {
        return record_reply(
            &mut outbox,
            4,
            "unknown-delivery",
            plan,
            "upstream-receipt-unparseable",
        );
    };
    resolve_delivery(readback(args, event_id), plan, &body, &mut outbox)
}
