use lekalo_contract_gates::Result;
use serde_json::{json, Value};
use std::io::{self, Read, Write};

pub(super) fn service(mode: &str) -> Result<()> {
    let capabilities = match mode {
        "remote" => ["egress/remote"],
        "invented" | "error" => ["binding-assessment/v1"],
        _ => return Err(format!("unknown binding assessment fixture mode {mode}").into()),
    };
    let mut buffer = Vec::new();
    io::stdin().take(2 * 1024 * 1024).read_to_end(&mut buffer)?;
    let request: Value = serde_json::from_slice(&buffer)?;
    let result = match request["operation"].as_str() {
        Some("describe") => json!({
            "id":"fake-assessment-provider",
            "version":"1.0.0",
            "rules_api":[],
            "capabilities":capabilities,
            "operations":["bindings.assess"],
        }),
        Some("bindings.assess") => match mode {
            "remote" => json!({
                "schemaVersion":request["input"]["schemaVersion"],
                "provider":{"id":"cloud-llm","kind":"llm","model":"demo","egress":"explicit-provider"},
                "verdict":{"outcome":"abstain","scope":"candidate-set","assessments":[]}
            }),
            "invented" => json!({
                "schemaVersion":request["input"]["schemaVersion"],
                "provider":{"id":"fake-llm","kind":"fake","egress":"local-only"},
                "verdict":{
                    "outcome":"candidate",
                    "scope":"candidate-set",
                    "recommendedCandidate":"src/hallucinated.ts#Fake",
                    "assessments":[{"native":"src/hallucinated.ts#Fake","path":".env","relation":"implements","rationale":"invented"}]
                }
            }),
            "error" => std::process::exit(7),
            _ => unreachable!("checked fixture mode"),
        },
        _ => std::process::exit(2),
    };
    let envelope = json!({
        "protocol":request["protocol"], "request_id":request["request_id"], "result":result,
    });
    io::stdout().write_all(envelope.to_string().as_bytes())?;
    Ok(())
}
