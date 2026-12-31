//! Shared wire fields of the observed-index and conformance controls.
use lekalo_fake_adapter::digest;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;

pub fn sha(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{}", digest(bytes))
}

pub fn envelope(request: &Value, adapter: &Value) -> Value {
    json!({
        "protocol":request["protocol"], "protocol_version":request["protocol_version"],
        "request_id":request["request_id"], "operation":request["operation"],
        "status":"ok","evidence":{"adapter":adapter}
    })
}

pub fn capabilities(adapter: &Value, version: &str, ir: [&str; 2], targets: &[&str]) -> Value {
    json!({
        "adapter":adapter,"protocol_versions":["0.3.2",version],"ir_versions":ir,
        "operations":["describe","scan"],"transports":["stdin"], "targets":targets,
        "read_scopes":["src/**"],"capabilities":{"scan.symbols":"full"}
    })
}

// The detail travels as an opaque string, including the field order.
#[derive(Serialize)]
struct Detail<'a> {
    s: &'a str,
    n: &'a str,
    l: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    q: Option<&'a str>,
}

pub fn entry(
    path: &str,
    symbol: &str,
    kind: &str,
    family: &str,
    native: &str,
    quality: Option<&str>,
) -> Value {
    let source = sha(fs::read(path).expect("owned evidence source"));
    let detail = Detail {
        s: symbol,
        n: native,
        l: 1,
        q: quality,
    };
    json!({
        "kind":kind,"path":path,"detail":serde_json::to_string(&detail).unwrap(),
        "evidence":{
            "source_digest":source,"signature":source,
            "native_symbols":[{
                "native":native,"qualified_name":native,"family":family,"path":path,
                "line":1,"end_line":1,"slot":"static","declaration_only":true,"signature":source
            }]
        }
    })
}
