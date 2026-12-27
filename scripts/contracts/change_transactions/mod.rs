mod journal;
mod ledger;
mod serialization;
use lekalo_contract_gates::unique_json;

use crate::{
    harness::{read_json, Project, Result},
    ENTITIES, HISTORY,
};
use serde_json::{json, Value};
use std::fs;

const SCHEMAS: &[&str] = &["change-receipt", "change-history"];
const WRITER_LOCK: &str = ".lekalo/cache/writer.lock";
const PENDING: &str = ".lekalo/pending-transactions.json";
const CUSTODY: &str = ".lekalo/change-history-pin.json";
const ZERO: &str = "sha256:0000000000000000000000000000000000000000000000000000000000000000";

fn fixture() -> Result<Project> {
    Project::field_vertical(SCHEMAS, false)
}

struct Reply {
    code: Option<i32>,
    stdout: String,
    stderr: String,
    json: Value,
}

impl Reply {
    fn expect(&self, code: i32) {
        assert_eq!(self.code, Some(code), "{}{}", self.stdout, self.stderr);
    }

    fn refused(&self) {
        assert_ne!(self.code, Some(0), "{}{}", self.stdout, self.stderr);
    }

    fn has_reason(&self, id: &str) -> bool {
        self.json["reasonCodes"]
            .as_array()
            .is_some_and(|codes| codes.iter().any(|entry| entry == id))
    }

    fn reason(&self, id: &str) {
        assert!(self.has_reason(id), "{id}: {}{}", self.stdout, self.stderr);
    }
}

fn run(project: &mut Project, args: &[&str]) -> Result<Reply> {
    let output = project.invoke("", args)?;
    let stdout = String::from_utf8(output.stdout)?;
    let stderr = String::from_utf8(output.stderr)?;
    let wire = if stdout.trim().is_empty() {
        &stderr
    } else {
        &stdout
    };
    let json = serde_json::from_str(wire).unwrap_or(Value::Null);
    Ok(Reply {
        code: output.status.code(),
        stdout,
        stderr,
        json,
    })
}

fn load(project: &mut Project) -> Result<Reply> {
    run(project, &["load", "--project", ".", "--json"])
}

fn recover(project: &mut Project, id: &str) -> Result<Reply> {
    run(
        project,
        &[
            "change",
            "recover",
            "--project",
            ".",
            "--transaction",
            id,
            "--json",
        ],
    )
}

fn request(project: &mut Project, path: &str, key: &str) -> Result<Reply> {
    run(
        project,
        &[
            "change",
            "request",
            "--project",
            ".",
            "--request",
            path,
            "--apply",
            "--idempotency-key",
            key,
            "--json",
        ],
    )
}

fn receipt(project: &mut Project, key: &str) -> Result<Reply> {
    run(
        project,
        &[
            "change",
            "receipt",
            "--project",
            ".",
            "--idempotency-key",
            key,
            "--json",
        ],
    )
}

fn field(project: &mut Project, name: &str, key: &str) -> Result<Reply> {
    run(
        project,
        &[
            "change",
            "entity-field:add",
            "--project",
            ".",
            "--entity",
            "tasks.task",
            "--name",
            name,
            "--type",
            "tasks.priority",
            "--apply",
            "--idempotency-key",
            key,
            "--json",
        ],
    )
}

fn history(project: &Project) -> Result<Value> {
    Ok(serde_json::from_str(&project.read(HISTORY)?)?)
}

fn request_fixture(project: &Project, name: &str, pretty: bool) -> Result<String> {
    let document = read_json("tests/fixtures/change/golden/request-add-field.json")?;
    let wire = if pretty {
        serde_json::to_string_pretty(&document)?
    } else {
        document.to_string()
    };
    project.write(name, wire + "\n")?;
    Ok(project
        .path(name)
        .to_str()
        .ok_or("Project fixture path must be UTF-8")?
        .to_owned())
}

fn write_line(project: &Project, path: &str, document: &Value) -> Result<()> {
    project.write(path, document.to_string() + "\n")?;
    Ok(())
}

fn write_journal(
    project: &Project,
    id: &str,
    edits: Value,
    state: &str,
    plan: &str,
    custody: bool,
) -> Result<String> {
    let dir = format!(".lekalo/cache/change/{id}");
    fs::create_dir_all(project.path(&dir))?;
    let mut journal = json!({
        "schemaVersion": "lekalo/change-journal/1", "transaction": id,
        "planId": plan, "state": state, "files": edits, "history": false,
    });
    write_line(project, &format!("{dir}/journal.json"), &journal)?;
    if custody {
        let mut records = if project.path(PENDING).is_file() {
            let existing: Value = serde_json::from_str(&project.read(PENDING)?)?;
            existing["records"].as_array().cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
        records.retain(|record| record["transaction"] != id);
        let object = journal.as_object_mut().unwrap();
        object.shift_remove("schemaVersion");
        let state = object.shift_remove("state").expect("journal state");
        object.insert("state".into(), state);
        records.push(journal);
        write_line(
            project,
            PENDING,
            &json!({"schemaVersion": "lekalo/change-pending/1", "records": records}),
        )?;
    }
    Ok(dir)
}

fn file_edit(path: &str, before: &str, after: &str, creation: bool) -> Value {
    json!({"path": path, "beforeDigest": before, "afterDigest": after, "creation": creation})
}

pub fn verify() -> Result<Value> {
    let mut calls = journal::paths()?;
    calls += journal::backups_and_lock()?;
    calls += journal::provenance()?;
    calls += journal::forged_history()?;
    calls += journal::rollback()?;
    calls += serialization::siblings()?;
    let (held_calls, held_flow) = serialization::live_lock()?;
    calls += held_calls;
    let (edited_calls, genuine) = ledger::edited_history()?;
    calls += edited_calls;
    calls += serialization::partial_adoption()?;
    let (audit_calls, noop, mixed) = ledger::live_audit()?;
    calls += audit_calls;
    calls += ledger::legacy_history()?;
    calls += ledger::malformed_prefix(&mixed)?;
    calls += ledger::history_capacity(&noop)?;
    calls += ledger::checkout_epoch(&genuine)?;
    Ok(json!({
        "ok": true, "gate": "test-change-transactions.mjs", "steps": calls,
        "flows": [
            "journal-escape-refused", "journal-absolute-refused",
            "corrupt-backup-refused-barrier-kept", "stale-lock-reclaimed",
            "staging-interrupt-aborts-cleanly", "forged-creation-refused-barrier-kept",
            "forged-journal-provenance-refused", "forged-ledger-refused", "dup-free-receipts",
            "pending-receipt-gated", "rollback-recovery-schema-valid", "cache-clear-custody",
            "shared-writer-serialization", "adoption-journal-barriers", "recomputed-ledger-custody-refusals",
            "two-record-tail-truncation", "two-file-partial-adoption-recovery",
            "cache-clear-preserves-writer-lock-and-custody", "live-noop-and-mixed-batch-history-schema",
            "genuine-r10-noop-upgrade-refuses-with-originals-and-typed-diagnostic",
            "schema-invalid-later-operation-arrays-never-adopted-or-republished",
            "near-cap-history-real-append-refuses-with-originals",
            "explicit-checkout-epoch-new-work-without-prefix-replay",
            "initialized-graft-never-laundered-by-local-append", held_flow
        ],
    }))
}
