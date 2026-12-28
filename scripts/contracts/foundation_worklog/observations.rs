//! Evaluate the native trace independently of the verdict reported by the backend.
use super::{field, rows, Result, Value};

fn equal_cell(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::String(text), Value::Number(n)) => text.parse::<f64>().ok() == n.as_f64(),
        (Value::Number(n), Value::String(text)) => n.to_string() == *text,
        _ => actual == expected,
    }
}

fn invocation(entry: &Value, action: &Value) -> bool {
    if entry["operation"] != action["operation"] {
        return false;
    }
    let (Some(input), Some(declared)) = (entry["input"].as_object(), action["input"].as_object())
    else {
        return action.get("input").is_none()
            && entry["input"].as_object().is_some_and(|v| v.is_empty());
    };
    input.len() == declared.len()
        && declared.iter().all(|(key, cell)| {
            input
                .get(key)
                .zip(cell.get("value"))
                .is_some_and(|(a, b)| equal_cell(a, b))
        })
}

fn entity(assertion: &Value, fact: &Value) -> Result<()> {
    if fact["entity"] != assertion["entity"] {
        return Err("entity-mismatch".into());
    }
    let selectors = rows(assertion, "where")?;
    let matched: Vec<_> = rows(fact, "rows")?
        .iter()
        .filter(|row| {
            selectors.iter().all(|s| {
                let Some(name) = s["field"].as_str() else {
                    return false;
                };
                row.get(name)
                    .zip(s["equals"].get("value"))
                    .is_some_and(|(a, b)| equal_cell(a, b))
            })
        })
        .collect();
    let expect = &assertion["expect"];
    if let Some(n) = expect.get("count") {
        if n.as_u64() != Some(matched.len() as u64) {
            return Err("count-mismatch".into());
        }
    } else if (expect.get("presence").is_none() || expect["presence"] == "exists")
        == matched.is_empty()
    {
        return Err("presence-mismatch".into());
    }
    if let Some(fields) = assertion["fields"].as_object() {
        for (key, cell) in fields {
            let value = cell["value"].get("value").ok_or("missing field value")?;
            if !matched
                .iter()
                .all(|r| r.get(key).is_some_and(|v| equal_cell(v, value)))
            {
                return Err(format!("field-mismatch: {key}").into());
            }
        }
    }
    Ok(())
}

fn evaluate(assertion: &Value, fact: &Value, allowlist: &[String]) -> Result<()> {
    if assertion["kind"] != fact["kind"] {
        return Err("fact-missing".into());
    }
    match field(assertion, "kind")? {
        "error" => {
            if fact["error"] != assertion["error"] {
                return Err("error-mismatch".into());
            }
            if let Some(payload) = assertion["payload"].as_object() {
                if payload
                    .iter()
                    .any(|(key, val)| fact["payload"].get(key) != Some(val))
                {
                    return Err("error-payload-mismatch".into());
                }
            }
        }
        "entity_state" => entity(assertion, fact)?,
        "idempotency" => {
            let duplicates = &assertion["duplicates"];
            let matches = if duplicates == "none" {
                fact["duplicates"] == 0
            } else {
                &fact["duplicates"] == duplicates
            };
            if !matches
                || fact["replay"] != assertion["replay"]
                || fact["equivalence"] != assertion["equivalence"]
            {
                return Err("idempotency-mismatch".into());
            }
        }
        "contract_match" => {
            if fact["contract"] != assertion["contract"] {
                return Err("contract-mismatch".into());
            }
            let projection = rows(fact, "projection")?;
            if !rows(assertion, "projection")?
                .iter()
                .all(|v| projection.contains(v))
            {
                return Err("projection-mismatch".into());
            }
            let mut names = projection
                .iter()
                .map(|p| p.as_str().ok_or("invalid projection"))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            names.sort_unstable();
            if names != allowlist {
                return Err("projection-not-allowlist".into());
            }
        }
        _ => return Err("assertion-kind-unbound".into()),
    }
    Ok(())
}

pub(super) fn check(lane: &Value, doc: &Value, allowlist: &[String]) -> Result<()> {
    let id = field(doc, "scenarioId")?;
    let arranged = &lane["arrangements"][id];
    if arranged["verified"] != true || arranged["given"] != doc["given"] {
        return Err(format!("scenario-arrange-mismatch: {id}").into());
    }
    let record = rows(lane, "assertions")?
        .iter()
        .find(|r| r["scenario"] == id)
        .ok_or("missing scenario result")?;
    let mut log = rows(record, "invocations")?.iter();
    for step in rows(doc, "when")? {
        if !log.any(|entry| invocation(entry, &step["action"])) {
            return Err(format!("scenario-invocation-mismatch: {id} {}", step["stepId"]).into());
        }
    }
    for step in rows(doc, "then")? {
        let assertion = &step["assertion"];
        if assertion["kind"] == "forbidden_effect" {
            continue;
        }
        let key = field(step, "stepId")?;
        evaluate(assertion, &record["observations"][key], allowlist)
            .map_err(|e| format!("scenario-observation-mismatch: {id} {key} {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invocation_requires_exact_keys_and_values() {
        let action = json!({"operation":"x","input":{"n":{"value":3}}});
        assert!(invocation(
            &json!({"operation":"x","input":{"n":"3"}}),
            &action
        ));
        for wrong in [json!({"n":4}), json!({"n":3,"other":0}), json!({})] {
            assert!(!invocation(
                &json!({"operation":"x","input":wrong}),
                &action
            ));
        }
    }

    #[test]
    fn extra_or_duplicate_public_fields_are_refused() {
        let assertion = json!({"kind":"contract_match","contract":"x","projection":["name"]});
        for projection in [json!(["name", "private"]), json!(["name", "name"])] {
            let fact = json!({"kind":"contract_match","contract":"x","projection":projection});
            assert!(evaluate(&assertion, &fact, &["name".into()]).is_err());
        }
    }

    #[test]
    fn state_matches_only_selected_rows_and_requires_all_fields() {
        let assertion = json!({
            "kind":"entity_state","entity":"entry","expect":{"count":1},
            "where":[{"field":"id","equals":{"value":"a"}}],
            "fields":{"revision":{"value":{"value":2}}}
        });
        let mut fact = json!({"kind":"entity_state","entity":"entry",
            "rows":[{"id":"a","revision":2},{"id":"b","revision":1}]});
        evaluate(&assertion, &fact, &[]).unwrap();
        fact["rows"][0]["revision"] = json!(1);
        assert!(evaluate(&assertion, &fact, &[]).is_err());
        fact["rows"][0]["revision"] = json!(2);
        fact["rows"][1]["id"] = json!("a");
        assert!(evaluate(&assertion, &fact, &[]).is_err());
    }

    #[test]
    fn consumed_invocations_cannot_be_reordered_or_reused() {
        let entry = |name| json!({"operation":name,"input":{}});
        let doc = json!({"scenarioId":"s","given":[],"when":[
            {"action":entry("create")},{"action":entry("publish")}
        ],"then":[]});
        for (log, expected) in [
            (
                json!([entry("create"), entry("extra"), entry("publish")]),
                true,
            ),
            (json!([entry("publish"), entry("create")]), false),
            (json!([entry("create")]), false),
        ] {
            let lane = json!({"arrangements":{"s":{"verified":true,"given":[]}},
                "assertions":[{"scenario":"s","invocations":log}]});
            assert_eq!(check(&lane, &doc, &[]).is_ok(), expected);
        }
    }

    #[test]
    fn a_matching_error_code_or_replay_flag_alone_is_insufficient() {
        let failure = json!({"kind":"error","error":"forbidden","payload":{"op":"publish"}});
        let mut wrong = failure.clone();
        wrong["payload"]["op"] = json!("other");
        assert!(evaluate(&failure, &wrong, &[]).is_err());
        let replay = json!({"kind":"idempotency","replay":"replay","duplicates":"none","equivalence":"identical"});
        let mut fact = replay.clone();
        fact["duplicates"] = json!(0);
        evaluate(&replay, &fact, &[]).unwrap();
        fact["duplicates"] = json!(1);
        assert!(evaluate(&replay, &fact, &[]).is_err());
    }
}
