//! Handshake over stdin, subsequent exchanges through --lekalo-request-file.
use lekalo_fake_adapter::{arg, request_bytes};
use serde_json::{json, Value};
use std::{env, process};

fn main() {
    let bytes = request_bytes().expect("read test request");
    let Ok(request) = serde_json::from_slice::<Value>(&bytes) else {
        eprintln!("file-exchange fixture: undecodable request document");
        process::exit(1);
    };
    let describe = request["operation"] == "describe";
    // The original control accepts either channel. Check the client's actual
    // choice as well when the integration test explicitly requests it.
    if env::args().any(|arg| arg == "--check-channel") {
        assert_eq!(arg("--lekalo-request-file").is_some(), !describe);
    }
    let adapter = json!({
        "digest":format!("sha256:{}", "5f".repeat(32)),
        "id":"file-exchange-fixture","version":"0.1.0"
    });
    let mut response = json!({
        "evidence":{"adapter":adapter},"operation":request["operation"],
        "protocol":"lekalo.target/v1","protocol_version":request["protocol_version"],
        "request_id":request["request_id"],"status":"ok"
    });
    if describe {
        response["capabilities"] = json!({
            "adapter":adapter,"capabilities":{"scan.symbols":"full"},
            "ir_versions":[],"operations":["describe","scan"],"progress":false,
            "protocol_versions":["0.3.2"],"read_scopes":["src/**"],
            "targets":["file-exchange-fixture"],"transports":["file"],"write_scopes":[]
        });
    } else {
        response["result"] = json!({
            "entries":[{"kind":"source","path":"src/main.ts"}],"truncated":false
        });
    }
    print!("{response}");
}
