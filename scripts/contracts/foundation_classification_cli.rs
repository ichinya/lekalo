use lekalo_contract_gates::{capture, check_status, checkout_binary, snapshot_files, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FIXTURES: &str = "tests/fixtures/classification";
const VALID: &str = "valid/planner";
const DECLASSIFIED: &str = "valid/declassified-export";
const UNKNOWN: &str = "invalid/unknown-subject";
const EXPIRED: &str = "invalid/expired-public-grant";
const CROSSING: &str = "invalid/tenant-crossing";
const SINK: &str = "invalid/secret-in-sink";
const SEALED: &str = "invalid/credential-declassified";
const UNCLOSED: &str = "invalid/unclosed-policy";
const ENDPOINT: &str = "invalid/public-endpoint-private-field";
const ATTACHMENTS: &[&str] = &[
    VALID,
    DECLASSIFIED,
    UNKNOWN,
    SEALED,
    UNCLOSED,
    CROSSING,
    SINK,
    ENDPOINT,
    EXPIRED,
];
const VALIDATE: [&str; 2] = ["classification", "validate"];
const INSPECT: [&str; 2] = ["classification", "inspect"];
const REPORT: [&str; 2] = ["dataflow", "report"];
const EXPOSURE: &str = "dataflow.exposed-private-field";
const BEFORE_EXPIRY: &str = "2019-01-01T00:00:00Z";
const SENTINEL: &[u8] = b"LEKALO-SENTINEL-SECRET-9f2c";

fn require(condition: bool, reason: &str) -> Result<()> {
    if !condition {
        return Err(
            json!({"ok": false, "gate": "classification-cli", "reason": reason})
                .to_string()
                .into(),
        );
    }
    Ok(())
}

fn has_sentinel(bytes: &[u8]) -> bool {
    bytes
        .windows(SENTINEL.len())
        .any(|window| window == SENTINEL)
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn count(items: &Value, key: &str, value: &str) -> usize {
    rows(items).iter().filter(|item| item[key] == value).count()
}

fn decode(output: &Output) -> Result<Value> {
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn contains_rule(output: &Output, rule: &str) -> bool {
    String::from_utf8_lossy(&output.stdout).contains(rule)
        || String::from_utf8_lossy(&output.stderr).contains(rule)
}

struct Gate {
    binary: PathBuf,
    fixtures: PathBuf,
}

impl Gate {
    fn command(&self, fixture: &str) -> Command {
        let mut command = Command::new(&self.binary);
        command.current_dir(self.fixtures.join(fixture));
        command
    }

    fn with_attachment(&self, fixture: &str, operation: [&str; 2]) -> Command {
        let mut command = self.command(fixture);
        let model = self.fixtures.join(fixture).join("lekalo");
        command
            .args(operation)
            .arg("--attachment")
            .arg(model.join("classification.json"))
            .arg("--policy")
            .arg(model.join("classification-policy.json"));
        command
    }

    fn run(&self, command: &mut Command, fixture: &str, expected: Option<i32>) -> Result<Output> {
        let output = capture(command, 4 * 1024 * 1024)?;
        // Check before reporting any failure diagnostic returned by the child.
        require(
            !has_sentinel(&output.stdout) && !has_sentinel(&output.stderr),
            &format!("sentinel in output for {fixture}"),
        )?;
        if let Some(code) = expected {
            check_status(&output, &[fixture], code)?;
        }
        Ok(output)
    }

    fn attached(
        &self,
        fixture: &str,
        operation: [&str; 2],
        args: &[&str],
        expected: i32,
    ) -> Result<Output> {
        self.run(
            self.with_attachment(fixture, operation).args(args),
            fixture,
            Some(expected),
        )
    }

    fn positive(&self) -> Result<()> {
        let inspect = decode(&self.attached(VALID, INSPECT, &["--json"], 0)?)?;
        require(
            count(&inspect["subjects"], "kind", "personal") == 2,
            "inspect personal subject count",
        )?;
        self.attached(VALID, VALIDATE, &[], 0)?;
        let report = self.attached(VALID, REPORT, &["--json"], 0)?;
        let payload = decode(&report)?;
        require(
            payload["report"]["verdict"] == "pass",
            "valid report verdict",
        )?;
        require(
            payload["report"]["schemaVersion"] == "lekalo/data-flow-report/v0.4.0",
            "dataflow report identity",
        )?;
        let text = std::str::from_utf8(&report.stdout)?;
        for forbidden in ["entities.yaml", "target/debug", r"C:\\\\Users", "/Users/"] {
            require(
                !text.contains(forbidden),
                "dataflow report exposed a source or host path",
            )?;
        }

        let inspect = decode(&self.attached(DECLASSIFIED, INSPECT, &["--json"], 0)?)?;
        verify_notify_kind(&inspect, "derived")?;
        self.attached(DECLASSIFIED, VALIDATE, &[], 0)?;
        Ok(())
    }

    fn refusals(&self) -> Result<()> {
        for (fixture, rule) in [
            (UNKNOWN, "classification.unknown-subject"),
            (SEALED, "classification.invalid-declassification"),
            (UNCLOSED, "classification.kind-rule-missing"),
        ] {
            let output = self.attached(fixture, VALIDATE, &[], 1)?;
            require(String::from_utf8_lossy(&output.stderr).contains(rule), rule)?;
        }
        for (fixture, rule) in [
            (CROSSING, "dataflow.tenant-crossing"),
            (SINK, "classification.sink-ceiling-exceeded"),
        ] {
            let output = self.attached(fixture, REPORT, &[], 3)?;
            require(contains_rule(&output, rule), rule)?;
        }

        let authenticated = self.attached(
            ENDPOINT,
            REPORT,
            &["--endpoint", "planner.api_focus:authenticated", "--json"],
            0,
        )?;
        require(
            decode(&authenticated)?["report"]["verdict"] == "pass",
            "authenticated endpoint verdict",
        )?;
        let public = self.attached(
            ENDPOINT,
            REPORT,
            &["--endpoint", "planner.api_focus:public", "--json"],
            3,
        )?;
        require(contains_rule(&public, EXPOSURE), EXPOSURE)?;
        let denied = decode(&public)?;
        require(denied["status"] == "denied", "public endpoint status")?;
        require(
            count(&denied["payload"]["report"]["findings"], "ruleId", EXPOSURE) == 1,
            "public endpoint finding",
        )?;
        require(
            count(&denied["diagnostics"], "id", EXPOSURE) > 0,
            "public endpoint diagnostic",
        )?;
        require(
            rows(&denied["reasonCodes"])
                .iter()
                .any(|rule| *rule == EXPOSURE),
            "public endpoint reason code",
        )?;

        let expired = decode(&self.attached(EXPIRED, INSPECT, &["--json"], 0)?)?;
        verify_notify_kind(&expired, "personal")
    }

    fn validate_profiles(&self) -> Result<()> {
        for (fixture, rule, strict, default) in [
            (UNKNOWN, Some("classification.unknown-subject"), 1, 1),
            (
                SEALED,
                Some("classification.invalid-declassification"),
                1,
                1,
            ),
            (UNCLOSED, Some("classification.kind-rule-missing"), 1, 0),
            (
                EXPIRED,
                Some("classification.expired-declassification"),
                1,
                0,
            ),
            (VALID, None, 3, 0),
        ] {
            for (flags, code) in [
                (&["validate", "--strict", "--json"][..], strict),
                (&["validate", "--json"][..], default),
            ] {
                let output = self.run(self.command(fixture).args(flags), fixture, Some(code))?;
                if let Some(rule) = rule {
                    require(contains_rule(&output, rule), rule)?;
                }
            }
        }
        Ok(())
    }

    fn dates(&self) -> Result<()> {
        for bad in [
            "!",
            "",
            "2026-13-01",
            "2026-01-01T99:00:00Z",
            "garbage",
            "2026-01-01T€xxxxxZ",
            "2026-01-é",
        ] {
            for operation in [VALIDATE, REPORT, INSPECT] {
                self.attached(EXPIRED, operation, &["--as-of", bad], 1)?;
            }
        }
        for (date, status) in [("garbage", 1), ("2019-01-01", 0)] {
            let mut command = self.with_attachment(EXPIRED, VALIDATE);
            command.env("LEKALO_AS_OF", date);
            self.run(&mut command, EXPIRED, Some(status))?;
        }
        self.attached(EXPIRED, VALIDATE, &["--as-of", BEFORE_EXPIRY], 0)?;

        let endpoint = ["--endpoint", "planner.api_focus:public", "--json"];
        let expired = decode(&self.attached(EXPIRED, REPORT, &endpoint, 3)?)?;
        let findings = rows(&expired["payload"]["report"]["findings"]);
        for rule in [EXPOSURE, "classification.expired-declassification"] {
            require(
                findings.iter().any(|finding| {
                    finding["ruleId"] == rule && finding["subject"] == "planner.focus_task"
                }),
                rule,
            )?;
        }
        let live_args = [&endpoint[..], &["--as-of", BEFORE_EXPIRY]].concat();
        let live = decode(&self.attached(EXPIRED, REPORT, &live_args, 0)?)?;
        require(
            live["report"]["verdict"] == "pass",
            "live grant did not suppress exposure",
        )
    }

    fn sentinel(&self) -> Result<()> {
        for (path, bytes) in snapshot_files(&self.fixtures)? {
            require(
                !has_sentinel(&bytes),
                &format!("sentinel in fixture {}", path.display()),
            )?;
        }
        for fixture in ATTACHMENTS {
            for (operation, flags) in [
                (VALIDATE, &[][..]),
                (INSPECT, &[][..]),
                (REPORT, &["--json"][..]),
            ] {
                self.run(
                    self.with_attachment(fixture, operation).args(flags),
                    fixture,
                    None,
                )?;
            }
        }
        Ok(())
    }
}

fn verify_notify_kind(document: &Value, expected: &str) -> Result<()> {
    let subject = rows(&document["subjects"])
        .iter()
        .find(|row| row["subject"] == "notify.user");
    require(
        subject.is_some_and(|row| row["kind"] == expected),
        &format!("notify.user classification was not {expected}"),
    )
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let binary = checkout_binary()?;
    require(
        binary.is_file(),
        "binary-missing: run cargo build -p lekalo-cli --locked",
    )?;
    let gate = Gate {
        binary,
        fixtures: root.join(FIXTURES),
    };
    gate.positive()?;
    gate.refusals()?;
    gate.validate_profiles()?;
    gate.dates()?;
    gate.sentinel()?;
    Ok(
        json!({"ok": true, "fixtures": {"valid":1, "declassified":1, "invalid":7}, "sentinelScanned":true}),
    )
}
