//! Run a selected target and retain unsupported evidence in both profiles.
use super::*;
use lekalo_contract_gates::{Contracts, SchemaResource};

#[derive(Default)]
struct Options<'a> {
    target: &'a str,
    profile: &'a str,
    case: &'a str,
    denied: bool,
}

fn options(args: &[String]) -> Result<Options<'_>> {
    let mut opts = Options {
        case: "all",
        ..Default::default()
    };
    let mut args = args.iter().map(String::as_str);
    while let Some(flag) = args.next() {
        match flag {
            "--target" => opts.target = args.next().ok_or("missing target")?,
            "--profile" => opts.profile = args.next().ok_or("missing profile")?,
            "--case" => opts.case = args.next().ok_or("missing scenario")?,
            "--expect-denied" => opts.denied = true,
            _ => return Err(format!("unknown option: {flag}").into()),
        }
    }
    if !matches!(opts.target, "php" | "go") {
        return Err("--target must be php or go".into());
    }
    if !matches!(opts.profile, "strict" | "permissive") {
        return Err("--profile must be strict or permissive".into());
    }
    if opts.case.is_empty() {
        return Err("--case must be all or a scenario id".into());
    }
    Ok(opts)
}

pub(super) fn command(args: &[String]) -> ExitCode {
    let opts = match options(args) {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!(
                "{:#}",
                json!({"ok":false,"reason":"usage","detail":e.to_string()})
            );
            return ExitCode::from(2);
        }
    };
    match Host::new().and_then(|host| run(&host, &opts)) {
        Ok((report, verdict)) => {
            println!("{report:#}");
            eprintln!("{verdict:#}");
            if verdict["ok"] == true {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            let mut error = json!({"ok":false,"reason":e.to_string()});
            if error["reason"] == "scenario-missing" {
                error["scenario"] = json!(opts.case);
            }
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

fn effects(host: &Host, docs: &[&Value]) -> Result<(usize, usize)> {
    let (mut checks, mut runtime) = (0, 0);
    for doc in docs {
        for step in rows(doc, "then")? {
            if step["assertion"]["kind"] != "forbidden_effect" {
                continue;
            }
            let observed = rows(doc, "when")?
                .iter()
                .find(|row| row["stepId"] == step["observes"])
                .ok_or("unobserved effect")?;
            let operation = field(&observed["action"], "operation")?;
            let projection = host.run(&["effects", "show", operation, "--project", MODEL])?;
            if projection["status"] != "valid" {
                return Err("projection-invalid".into());
            }
            let forbidden = format!("effect:{}", field(&step["assertion"], "effect")?);
            checks += 1;
            if rows(&projection["effects"], "edges")?
                .iter()
                .any(|e| e["effect"] == forbidden)
            {
                runtime += 1;
            }
        }
    }
    Ok((checks, runtime))
}

pub(super) fn bind_lane(evidence: &mut Value, lane: &Value) -> Result<()> {
    let row = evidence["targets"]
        .as_array_mut()
        .ok_or("missing targets")?
        .iter_mut()
        .find(|r| r["target"] == "php")
        .ok_or("target-missing: php")?;
    row["execution"] = json!("executed");
    row["backend"] = lane["backend"].clone();
    row["capabilities"] = lane["capabilities"].clone();
    row["assertions"] = Value::Array(
        rows(lane, "assertions")?
            .iter()
            .map(|r| json!({"scenario":r["scenario"],"status":r["status"]}))
            .collect(),
    );
    row["blocking"] = json!([]);
    Ok(())
}

fn public_schema(host: &Host) -> Result<Contracts> {
    let mut document = read(&host.fixture().join(PUBLIC))?;
    let uri = field(&document, "$id")?.to_owned();
    // The pilot requires a versioned RFC UUID with a standard variant.
    // Generic JSON Schema format validation also accepts other bit layouts.
    let id = &mut document["properties"]["entry"]["properties"]["entryId"];
    if id["format"] != "uuid" {
        return Err("entryId must declare uuid".into());
    }
    id.as_object_mut().ok_or("invalid entryId schema")?
        .entry("allOf").or_insert_with(||json!([]))
        .as_array_mut().ok_or("invalid entryId allOf")?
        .push(json!({"pattern":"^[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[1-8][0-9A-Fa-f]{3}-[89aAbB][0-9A-Fa-f]{3}-[0-9A-Fa-f]{12}$"}));
    Contracts::compile(vec![SchemaResource {
        name: "entry",
        uri,
        fragment: "",
        document,
    }])
}

fn native(
    host: &Host,
    docs: &[Value],
    selected: &[&Value],
    schema: &Contracts,
    evidence: &mut Value,
) -> Result<usize> {
    let lane = php_json(
        &php()?,
        &host.root,
        &host.fixture().join("php/run.php"),
        &[],
    )?;
    if lane["target"] != "php" || lane["execution"] != "executed" {
        return Err("native-lane-not-executed".into());
    }
    let assertions = rows(&lane, "assertions")?;
    let mut actual = vec![];
    for row in assertions {
        actual.push(field(row, "scenario")?);
        if row["status"] == "fail" {
            return Err(format!("native-assertions-failed: {}", row["scenario"]).into());
        }
    }
    actual.sort_unstable();
    if !actual
        .into_iter()
        .eq(docs.iter().map(|d| d["scenarioId"].as_str().unwrap()))
    {
        return Err("native-lane-corpus-drift".into());
    }
    let pins = host.pins()?;
    let pilot = read(&host.root.join(PILOT))?;
    let mut allowlist = rows(&pilot["publicAllowlist"], "fields")?
        .iter()
        .map(|r| Ok(field(r, "name")?.to_owned()))
        .collect::<Result<Vec<_>>>()?;
    allowlist.sort();
    for doc in selected {
        check_pins(doc, &pins)?;
        observations::check(&lane, doc, &allowlist)?;
    }
    schema.validate("entry", &lane["publicEntry"])?;
    bind_lane(evidence, &lane)?;
    let count = assertions.len();
    eprintln!(
        "{}",
        json!({"nativeLane":"php","assertions":count,"allPassed":true})
    );
    Ok(count)
}

fn run(host: &Host, opts: &Options<'_>) -> Result<(Value, Value)> {
    let composition = host.validate()?;
    let docs = host.scenarios()?;
    let selected = |doc: &&Value| opts.case == "all" || doc["scenarioId"] == opts.case;
    let cases: Vec<_> = docs.iter().filter(selected).collect();
    let (checks, runtime) = effects(host, &cases)?;
    let schemas = crate::schema_names_at(&host.root, &[("evidence", EVIDENCE_SCHEMA)])?;
    let mut evidence = read(&host.fixture().join(EVIDENCE))?;
    schemas.validate("evidence", &evidence)?;
    let mut bytes = b"lekalo/worklog-changelog-pilot/".to_vec();
    bytes.extend(fs::read(host.root.join(PILOT))?);
    if evidence["compositionRef"]["digest"] != sha256(bytes) {
        return Err("composition-pin-drift".into());
    }
    let public = public_schema(host)?;
    let count = if opts.target == "php" {
        Some(native(host, &docs, &cases, &public, &mut evidence)?)
    } else {
        None
    };

    // Admission always sees the full battery. Case selection filters the emitted report only.
    let temp = tempfile::tempdir()?;
    let report = temp.path().join("evidence.json");
    write(&report, &evidence)?;
    let (exit, receipt) = host.admit(&report, &host.root.join(PILOT), opts.profile)?;
    let admission = field(&receipt, "verdict")?;
    if (admission == "unsupported") != (exit == 4) {
        return Err("admission-exit-contract".into());
    }
    let execution = field(target(&evidence, opts.target)?, "execution")?.to_owned();
    let verdict = field(target(&receipt, opts.target)?, "verdict")?;
    evidence["profiles"] = if opts.profile == "strict" {
        json!(["strict"])
    } else {
        json!(["strict", "permissive"])
    };
    if opts.case != "all" {
        let list = evidence["scenarios"]
            .as_array_mut()
            .ok_or("missing scenarios")?;
        list.retain(|row| row["scenario"] == opts.case);
        if list.is_empty() || cases.is_empty() {
            return Err("scenario-missing".into());
        }
        for row in evidence["targets"]
            .as_array_mut()
            .ok_or("missing targets")?
        {
            row["assertions"]
                .as_array_mut()
                .ok_or("missing assertions")?
                .retain(|a| a["scenario"] == opts.case);
        }
    }
    schemas.validate("evidence", &evidence)?;
    let pass = opts.profile == "permissive" || (admission != "unknown" && verdict == "pass");
    let mut summary = json!({"ok":pass!=opts.denied,"gate":"test-worklog-changelog-pilot","target":opts.target,
        "profile":opts.profile,"case":opts.case,"staticChecks":checks,
        "staticProven":checks-runtime,"runtimeRetained":runtime,"targetVerdict":execution,"receiptVerdict":verdict,
        "admissionVerdict":admission,"admissionExit":exit,"expectedDenied":opts.denied});
    if let Some(id) = composition.get("pilot") {
        summary["composition"] = id.clone();
    }
    if let Some(assertions) = count {
        summary["nativeLane"] = json!({"assertions":assertions,"executed":true});
    }
    if opts.denied {
        summary["denialConfirmed"] = json!(!pass);
    }
    if pass == opts.denied {
        summary["reason"] = json!(if pass {
            "expected-denied-but-passed"
        } else {
            "required-evidence-unsupported"
        });
    }
    Ok((evidence, summary))
}
