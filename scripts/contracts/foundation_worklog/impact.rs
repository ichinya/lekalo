//! Independent graph and transitive impact checks on isolated model edits.
use super::*;
use std::collections::BTreeSet;

type Subjects = BTreeSet<String>;

#[derive(Debug, PartialEq, Eq)]
struct Closure {
    graph: Subjects,
    impact: Subjects,
}

fn closure(host: &Host, oracle: &Value, model: &str) -> Result<Closure> {
    let subject = field(oracle, "subject")?;
    let graph = host.run(&[
        "graph",
        "callers",
        subject,
        "--transitive",
        "--project",
        model,
    ])?;
    let depth = oracle["depthLimit"]
        .as_u64()
        .ok_or("missing depth")?
        .to_string();
    let impact = host.run(&["impact", subject, "--depth", &depth, "--project", model])?;
    assert_eq!(graph["status"], "valid");
    assert_eq!(impact["status"], "valid");
    let transitive = &impact["impact"]["transitive"];
    assert_eq!(transitive["complete"], true);
    assert_eq!(transitive["omitted"], 0);
    let select = |list: &[Value], key: &str| -> Result<Subjects> {
        list.iter().map(|r| Ok(field(r, key)?.to_owned())).collect()
    };
    Ok(Closure {
        graph: select(rows(&graph["graph"], "callers")?, "from")?,
        // An empty transitive closure omits the optional items array.
        impact: match transitive.get("items") {
            None => Subjects::new(),
            Some(_) => select(rows(transitive, "items")?, "subject")?,
        },
    })
}

fn camel(field: &str) -> String {
    let mut result = String::new();
    let mut capital = false;
    for c in field.chars() {
        if c == '_' {
            capital = true;
        } else {
            result.push(if capital { c.to_ascii_uppercase() } else { c });
            capital = false;
        }
    }
    result
}

fn projection(pilot: &Value, schema: &Value, optional: Option<&str>) -> Result<()> {
    let entry = &schema["properties"]["entry"];
    assert_eq!(entry["type"], "object");
    let allow = &pilot["publicAllowlist"];
    let mut fields = Subjects::new();
    for row in rows(allow, "fields")? {
        let field = field(row, "name")?;
        assert!(fields.insert(camel(field)), "duplicate wire field: {field}");
    }
    let properties = entry["properties"]
        .as_object()
        .ok_or("missing entry properties")?;
    assert_eq!(
        fields,
        properties.keys().cloned().collect(),
        "public projection drift"
    );
    // Exclusions refer to private sources. A reviewed snapshot may expose
    // a field with the same name. Exact projection above rules out all extras.
    if let Some(key) = optional {
        assert!(fields.remove(key));
    }
    let required = rows(entry, "required")?
        .iter()
        .map(|f| Ok(f.as_str().ok_or("invalid required field")?.to_owned()))
        .collect::<Result<Subjects>>()?;
    assert_eq!(fields, required, "required public fields");
    Ok(())
}

pub(super) fn verify(host: &Host) -> Result<Value> {
    let base = host.fixture();
    let oracle = read(&base.join(ORACLE))?;
    let witnesses = rows(&oracle, "expectedConsumers")?;
    let mut expected = Closure {
        graph: Subjects::new(),
        impact: Subjects::new(),
    };
    for row in witnesses {
        let name = field(row, "witness")?;
        let root = if name.starts_with("lekalo/") {
            host.root.join(MODEL)
        } else {
            base.clone()
        };
        assert!(root.join(name).is_file(), "witness-missing: {name}");
        let consumer = field(row, "consumer")?;
        match field(row, "kind")? {
            "query" => {
                expected.graph.insert(format!("operation:{consumer}"));
            }
            kind @ ("endpoint" | "scenario") => {
                let name = format!("{kind}:{consumer}");
                expected.impact.insert(name.clone());
                expected.graph.insert(name);
            }
            "composition" | "public-schema" => {}
            kind => return Err(format!("unknown witness: {kind}").into()),
        }
    }
    let mut pilot = read(&host.root.join(PILOT))?;
    let mut public = read(&base.join(PUBLIC))?;
    assert_eq!(pilot["publicAllowlist"]["dto"], oracle["subject"]);
    projection(&pilot, &public, None)?;
    host.validate()?;
    assert_eq!(closure(host, &oracle, MODEL)?, expected, "baseline");

    let target = host.root.join("target");
    fs::create_dir_all(&target)?;
    let tmp = tempfile::Builder::new()
        .prefix("worklog-impact-")
        .tempdir_in(target)?;
    let stage = |name: &str| -> Result<(PathBuf, String)> {
        let dir = tmp.path().join(name).join("fixture");
        copy_fixture(&base, &dir)?;
        let model = path(dir.strip_prefix(&host.root)?)?.replace('\\', "/") + "/model";
        Ok((dir, model))
    };
    let (dir, model) = stage("additive")?;
    let file = dir.join("model/lekalo/modules/changelog/entities.yaml");
    let mut entities = read(&file)?;
    let dto = entities["definitions"]
        .as_array_mut()
        .ok_or("missing definitions")?
        .iter_mut()
        .find(|r| r["id"] == oracle["subject"])
        .ok_or("missing changelog DTO")?;
    dto["fields"]
        .as_array_mut()
        .ok_or("missing DTO fields")?
        .push(json!({"name":"source_worklog_id","type":{"optional":{"ref":"worklog.task_id"}}}));
    write(&file, &entities)?;
    public["properties"]["entry"]["properties"]["sourceWorklogId"] = json!({"type":"string","format":"uuid","description":"The optional source worklog reference."});
    write(&dir.join(PUBLIC), &public)?;
    pilot["publicAllowlist"]["fields"]
        .as_array_mut()
        .ok_or("missing allowlist")?
        .push(json!({"name":"source_worklog_id","source":"snapshot","type":"worklog.task_id"}));
    write(&dir.join("attachments/pilot.json"), &pilot)?;
    projection(&pilot, &public, Some("sourceWorklogId"))?;
    assert_eq!(closure(host, &oracle, &model)?, expected, "additive change");

    let (dir, model) = stage("breaking")?;
    let file = dir.join("model/lekalo/modules/changelog/queries.yaml");
    let mut queries = read(&file)?;
    let mut removed = 0;
    for def in queries["definitions"]
        .as_array_mut()
        .ok_or("missing query definitions")?
    {
        if def["kind"] == "query"
            && def
                .as_object_mut()
                .unwrap()
                .shift_remove("returns")
                .is_some()
        {
            removed += 1;
        }
    }
    assert!(removed > 0, "breaking mutation vacuous");
    write(&file, &queries)?;
    let breaking = closure(host, &oracle, &model)?;
    let probes = rows(&oracle, "mutationProbes")?;
    let probe = probes
        .iter()
        .find(|p| p["breaking"] == true)
        .ok_or("missing breaking probe")?;
    let delta = rows(probe, "expectedDelta")?
        .iter()
        .map(|v| Ok(v.as_str().ok_or("invalid subject")?.to_owned()))
        .collect::<Result<Subjects>>()?;
    assert!(
        !delta.is_empty() && delta.is_subset(&expected.graph),
        "invalid lost subjects"
    );
    assert_eq!(
        breaking.graph,
        &expected.graph - &delta,
        "breaking graph delta"
    );
    assert_eq!(
        breaking.impact,
        &expected.impact - &delta,
        "breaking impact delta"
    );
    Ok(
        json!({"ok":true,"gate":"test-worklog-changelog-impact","graphConsumers":expected.graph.len(),
    "impactConsumers":expected.impact.len(),"depth":oracle["depthLimit"],"complete":true,
    "witnesses":witnesses.len(),"mutationProbes":probes.len(),"mutationsExecuted":2}),
    )
}
