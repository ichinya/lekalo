use super::live::{authorize, observation, trial};
use super::*;
use lekalo_core::privacy::TrustedContext;
use rusqlite::{params, Connection};

struct Population {
    scope: String,
    input: Value,
    preview: Value,
    data: Value,
    path: String,
}

fn population(
    suite: &Suite,
    counter: &mut usize,
    name: &str,
    count: usize,
    mutate: impl Fn(&mut Value, usize, &str),
) -> Result<Population> {
    let scope = suite.scope()?;
    let mut rows = Vec::new();
    for i in 0..count * 2 {
        let arm = if i < count {
            "baseline"
        } else {
            "lekalo-assisted"
        };
        *counter += 1;
        let mut row = observation(suite, *counter, "pass");
        row["metrics"] = json!({"durationMs":{"state":"known","value":10},"filesRead":{"state":"known","value":0}});
        mutate(&mut row, i % count, arm);
        suite.record(&scope, &row)?;
        rows.push(trial(i % count + 1, arm, row["runId"].as_str().unwrap()));
    }
    let input = suite.evaluates(&rows);
    let path = format!("{name}.json");
    suite.write(&path, &input)?;
    let preview = suite.export(&path, &scope, &["--dry-run"])?;
    suite.valid(PENDING, &preview)?;
    let data = serde_json::from_str(preview["payload"].as_str().unwrap())?;
    suite.valid(PAYLOAD, &data)?;
    Ok(Population {
        scope,
        input,
        preview,
        data,
        path,
    })
}

#[cfg(unix)]
fn link_directory(target: &Path, link: &Path) -> Result<()> {
    Ok(std::os::unix::fs::symlink(target, link)?)
}

#[cfg(windows)]
fn link_directory(target: &Path, link: &Path) -> Result<()> {
    let output = Command::new("cmd.exe")
        .args(["/D", "/C", "mklink", "/J"])
        .arg(link.components().collect::<std::path::PathBuf>())
        .arg(target.components().collect::<std::path::PathBuf>())
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "Cannot create the fixture junction: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(())
}

fn refuse_link_and_stale_review(
    suite: &Suite,
    counter: &mut usize,
    neutral: &Population,
    uncertain: &Population,
    context: &TrustedContext,
) -> Result<()> {
    let current = suite.export(&neutral.path, &neutral.scope, &["--dry-run"])?;
    suite.write("neutral-auth.json", &authorize(&current, context, true))?;
    let reviewed = suite.export(
        &neutral.path,
        &neutral.scope,
        &["--dry-run", "--authorization", "neutral-auth.json"],
    )?;
    let outside = suite.project.join("outside");
    fs::create_dir(&outside)?;
    let digest = reviewed["previewDigest"].as_str().unwrap();
    let link = suite
        .project
        .join(".lekalo/privacy/aggregates")
        .join(&digest[7..]);
    link_directory(&outside, &link)?;
    suite.metrics(
        &neutral.path,
        &neutral.scope,
        &["--confirm", digest, "--authorization", "neutral-auth.json"],
        3,
    )?;
    assert!(fs::read_dir(outside)?.next().is_none());
    #[cfg(unix)]
    fs::remove_file(link)?;
    #[cfg(windows)]
    fs::remove_dir(link)?;

    let candidate = suite.export(&uncertain.path, &uncertain.scope, &["--dry-run"])?;
    suite.write("stale-auth.json", &authorize(&candidate, context, true))?;
    let ready = suite.export(
        &uncertain.path,
        &uncertain.scope,
        &["--dry-run", "--authorization", "stale-auth.json"],
    )?;
    *counter += 1;
    let mut row = suite.observation.clone();
    row["runId"] = json!(format!("{:032x}", *counter));
    suite.record(&uncertain.scope, &row)?;
    suite.metrics(
        &uncertain.path,
        &uncertain.scope,
        &[
            "--confirm",
            ready["previewDigest"].as_str().unwrap(),
            "--authorization",
            "stale-auth.json",
        ],
        3,
    )?;
    Ok(())
}

struct Source<'a> {
    suite: &'a Suite,
    population: &'a Population,
    db: Connection,
    run: String,
    recorded: Vec<u8>,
    record_digest: String,
    assertion_set: String,
    preview_digest: String,
    dependents: i64,
}

impl<'a> Source<'a> {
    fn open(
        suite: &'a Suite,
        population: &'a Population,
        context: &TrustedContext,
    ) -> Result<Self> {
        let run = population.input["trials"][0]["runId"]
            .as_str()
            .unwrap()
            .to_owned();
        let db = Connection::open(suite.project.join(STORE))?;
        let (recorded, record_digest, assertion_set): (Vec<u8>, String, String) = db.query_row(
            "SELECT record_bytes,record_digest,assertion_set_id FROM runs WHERE run_id=?1",
            [&run],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let candidate = suite.export(&population.path, &population.scope, &["--dry-run"])?;
        suite.write("schema-auth.json", &authorize(&candidate, context, true))?;
        let ready = suite.export(
            &population.path,
            &population.scope,
            &["--dry-run", "--authorization", "schema-auth.json"],
        )?;
        assert_eq!(ready["status"], "ready");
        let dependents = Self::count(&db, &population.scope)?;
        let preview_digest = ready["previewDigest"].as_str().unwrap().to_owned();
        Ok(Self {
            suite,
            population,
            db,
            run,
            recorded,
            record_digest,
            assertion_set,
            preview_digest,
            dependents,
        })
    }

    fn count(db: &Connection, scope: &str) -> Result<i64> {
        Ok(db.query_row(
            "SELECT COUNT(*) FROM dependents WHERE tenant_scope_id=?1",
            [scope],
            |row| row.get(0),
        )?)
    }

    fn replace(&self, bytes: &[u8], digest: &str) -> Result<()> {
        self.db.execute(
            "UPDATE runs SET record_bytes=?1,record_digest=?2 WHERE run_id=?3",
            params![bytes, digest, self.run],
        )?;
        Ok(())
    }

    fn replace_assertions(&self, bytes: &[u8], digest: &str) -> Result<()> {
        self.db.execute(
            "UPDATE assertion_sets SET bytes=?1,digest=?2 WHERE set_id=?3",
            params![bytes, digest, self.assertion_set],
        )?;
        Ok(())
    }

    fn restore(&self) -> Result<()> {
        self.replace(&self.recorded, &self.record_digest)
    }

    fn refuse(&self, extra: &[&str]) -> Result<Output> {
        self.suite
            .metrics(&self.population.path, &self.population.scope, extra, 3)
    }

    fn refuse_source(&self) -> Result<()> {
        for extra in [
            &["--dry-run"][..],
            &[
                "--confirm",
                &self.preview_digest,
                "--authorization",
                "schema-auth.json",
            ][..],
        ] {
            let output = self.refuse(extra)?;
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(text.contains("metrics-export.source-invalidated"), "{text}");
            assert!(!text.contains("private-prompt-canary"));
        }
        assert_eq!(
            Self::count(&self.db, &self.population.scope)?,
            self.dependents
        );
        Ok(())
    }
}

fn set(pointer: &str, changed: &mut Value, value: Value) {
    let (parent, field) = pointer.rsplit_once('/').unwrap();
    changed.pointer_mut(parent).expect("source mutation parent")[field] = value;
}

fn record_mutations(source: &Source<'_>, record: &Value) -> Result<()> {
    source.replace(b"{}\n", &source.record_digest)?;
    source.refuse(&["--dry-run"])?;
    source.restore()?;
    let mut wrong_policy = record.clone();
    wrong_policy["privacy"]["policyRef"]["version"] = json!("9.9.9");
    let bytes = canonical_line(&wrong_policy);
    source.replace(bytes.as_bytes(), &sha(&bytes))?;
    source.refuse(&["--dry-run"])?;
    for (pointer, value) in [
        ("/scope/repositoryRole", json!("private_native_symbol")),
        ("/pilot/mode", json!("private_native_symbol")),
        ("/privacy/classificationContractRef/version", json!("9.9.9")),
        ("/prompt", json!(UNSAFE_INPUT)),
        ("/metrics/durationMs", json!({"state":"unknown","value":0})),
        ("/recordedAt", json!("invalid-not-a-timestamp")),
        ("/timestamp", json!("invalid-not-a-timestamp")),
        ("/operation/prompt", json!("private-prompt-canary")),
        ("/operation/affectedSemanticIds", json!(["bad/id"])),
        (
            "/measurementSources",
            json!([{"prompt":"private-prompt-canary"}]),
        ),
        (
            "/testGateSummaries",
            json!([{"prompt":"private-prompt-canary"}]),
        ),
        ("/diagnostics", json!([{"prompt":"private-prompt-canary"}])),
        ("/privacy/provenance/prompt", json!("private-prompt-canary")),
        ("/repeat", json!({"prompt":"private-prompt-canary"})),
    ] {
        let mut changed = record.clone();
        set(pointer, &mut changed, value);
        source.suite.reject("run-record", &changed);
        let bytes = canonical_line(&changed);
        source.replace(bytes.as_bytes(), &sha(&bytes))?;
        source.refuse_source()?;
    }
    source.restore()
}

fn assertion_mutations(source: &Source<'_>, record: &Value) -> Result<()> {
    let (bytes, digest): (Vec<u8>, String) = source.db.query_row(
        "SELECT bytes,digest FROM assertion_sets WHERE set_id=?1",
        [&source.assertion_set],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let original = serde_json::from_slice::<Value>(&bytes)?;
    source.suite.valid("run-assertions", &original)?;
    let result = (|| {
        for (pointer, value) in [
            ("/prompt", Some(json!("private-prompt-canary"))),
            ("/scope/prompt", Some(json!("private-prompt-canary"))),
            ("/exportDisposition", None),
            ("/rows/0/evidenceRef", Some(json!("invalid-evidence"))),
            ("/rows/0/subjectSemanticId", Some(json!("bad/id"))),
            ("/rows/0/assertionId", Some(json!("a".repeat(129)))),
        ] {
            let mut changed = original.clone();
            if let Some(value) = value {
                set(pointer, &mut changed, value);
            } else {
                changed.as_object_mut().unwrap().remove("exportDisposition");
            }
            source.suite.reject("run-assertions", &changed);
            let bytes = canonical_line(&changed);
            let digest = sha(&bytes);
            source.replace_assertions(bytes.as_bytes(), &digest)?;
            let mut rebound = record.clone();
            rebound["assertionsRef"]["digest"] = json!(digest);
            source.suite.valid("run-record", &rebound)?;
            let parent = canonical_line(&rebound);
            source.replace(parent.as_bytes(), &sha(&parent))?;
            source.refuse_source()?;
        }
        Ok(())
    })();
    let restored = source.replace_assertions(&bytes, &digest);
    result.and(restored)
}

fn live_source_mutations(
    suite: &Suite,
    native: &Population,
    context: &TrustedContext,
) -> Result<()> {
    let source = Source::open(suite, native, context)?;
    let record = serde_json::from_slice(&source.recorded)?;
    suite.valid("run-record", &record)?;
    let result =
        record_mutations(&source, &record).and_then(|_| assertion_mutations(&source, &record));
    let restored = source.restore();
    result.and(restored)?;
    let ready = suite.export(
        &native.path,
        &native.scope,
        &["--dry-run", "--authorization", "schema-auth.json"],
    )?;
    assert_eq!(ready["status"], "ready");
    Ok(())
}

fn invalidation(suite: &Suite, counter: &mut usize, context: &TrustedContext) -> Result<()> {
    for mode in ["clear", "prune", "retention"] {
        let policy = population(
            suite,
            counter,
            &format!("lifecycle-{mode}"),
            5,
            |_, _, _| {},
        )?;
        suite.write(
            "lifecycle-auth.json",
            &authorize(&policy.preview, context, true),
        )?;
        let plan = suite.export(
            &policy.path,
            &policy.scope,
            &["--dry-run", "--authorization", "lifecycle-auth.json"],
        )?;
        let release = suite.export(
            &policy.path,
            &policy.scope,
            &[
                "--confirm",
                plan["previewDigest"].as_str().unwrap(),
                "--authorization",
                "lifecycle-auth.json",
            ],
        )?;
        match mode {
            "clear" => {
                suite.call(&["history", "clear", "--scope", &policy.scope, "--apply"])?;
            }
            _ => {
                let db = Connection::open(suite.project.join(STORE))?;
                db.execute(
                    "UPDATE runs SET recorded_at='2000-01-01T00:00:00Z' WHERE tenant_scope_id=?1",
                    [&policy.scope],
                )?;
                drop(db);
                if mode == "prune" {
                    suite.call(&["history", "prune", "--scope", &policy.scope, "--apply"])?;
                } else {
                    *counter += 1;
                    let mut row = suite.observation.clone();
                    row["runId"] = json!(format!("{:032x}", *counter));
                    suite.record(&policy.scope, &row)?;
                }
            }
        }
        let args = &[
            "metrics",
            "status",
            release["exportId"].as_str().unwrap(),
            "--scope",
            &policy.scope,
        ];
        let status =
            suite.call(&[args.as_slice(), &["--authorization", "lifecycle-auth.json"]].concat())?;
        suite.valid(MANIFEST, &status)?;
        assert_eq!(status["status"], "invalidated", "{mode}");
        suite.call(&["history", "recover"])?;
        assert_eq!(
            suite.call(args)?["status"],
            "invalidated",
            "recovery cannot revive release"
        );
    }
    Ok(())
}

pub(super) fn verify(suite: &Suite) -> Result<()> {
    let context = TrustedContext::embedded()?;
    let mut next = 100;
    let neutral = population(suite, &mut next, "neutral", 6, |_, _, _| {})?;
    assert_eq!(neutral.data["cohorts"][0]["sample"]["value"], 6);
    assert_eq!(
        neutral.data["comparisons"][0]["successLift"]["value"]["numerator"],
        "0"
    );
    let uncertain = population(suite, &mut next, "uncertain", 5, |row, _, _| {
        row["metrics"]["durationMs"] = json!({"state":"withheld"});
        row["metrics"]["filesRead"] = json!({"state":"unsupported"});
        row["provenance"]["harness"]["modelRevision"] = json!({"state":"unknown"});
    })?;
    for cohort in uncertain.data["cohorts"].as_array().unwrap() {
        assert_eq!(cohort["metrics"]["durationMs"]["sum"]["state"], "withheld");
        assert_eq!(
            cohort["metrics"]["filesRead"]["sum"]["state"],
            "unsupported"
        );
        assert_eq!(cohort["metrics"]["toolCalls"]["sum"]["state"], "unknown");
    }
    assert_eq!(
        uncertain.data["comparisons"][0]["successLift"]["state"],
        "unknown"
    );
    let cells = population(suite, &mut next, "cells", 6, |row, i, _| {
        if i == 0 {
            row["status"]["outcome"] = json!("fail");
            row["assertions"]["rows"][0]["outcome"] = json!("fail");
        }
    })?;
    for cohort in cells.data["cohorts"].as_array().unwrap() {
        assert_eq!(cohort["outcomes"]["state"], "withheld");
        assert_eq!(cohort["metrics"]["durationMs"]["sum"]["state"], "withheld");
        assert_eq!(cohort["verifiedSuccess"]["state"], "withheld");
    }
    let outages = population(suite, &mut next, "outages", 5, |row, _, arm| {
        let outcome = if arm == "baseline" {
            "unsupported"
        } else {
            "infrastructure"
        };
        row["status"]["outcome"] = json!(outcome);
        row["assertions"]["rows"][0]["outcome"] = json!(outcome);
    })?;
    assert_eq!(
        outages.data["cohorts"][0]["outcomes"]["value"]["unsupported"],
        5
    );
    assert_eq!(
        outages.data["cohorts"][1]["outcomes"]["value"]["infrastructure"],
        5
    );
    assert!(outages.data["cohorts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|cohort| cohort["verifiedSuccess"]["state"] == "unknown"));
    let native = population(suite, &mut next, "aliases", 5, |row, _, _| {
        row["provenance"]["profile"]["id"] =
            json!({"state":"known","value":"private_native_symbol"});
    })?;
    assert!(!native.preview["payload"]
        .as_str()
        .unwrap()
        .contains("private_native_symbol"));
    suite.metrics(&neutral.path, &uncertain.scope, &["--dry-run"], 3)?;
    suite.write("loose.json", &suite.observation)?;
    suite.metrics("loose.json", &neutral.scope, &["--dry-run"], 1)?;
    let mut recipe = suite.definition.clone();
    recipe["minimumSamples"] = json!(1);
    suite.write("recipe.json", &recipe)?;
    suite.metrics(
        &neutral.path,
        &neutral.scope,
        &["--dry-run", "--recipe", "recipe.json"],
        1,
    )?;
    suite.metrics("../escape.json", &neutral.scope, &["--dry-run"], 3)?;
    refuse_link_and_stale_review(suite, &mut next, &neutral, &uncertain, context)?;
    live_source_mutations(suite, &native, context)?;
    invalidation(suite, &mut next, context)
}
