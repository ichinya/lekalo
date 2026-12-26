//! Independent, deliberately small process speaking the runtime wire format.
//! The first argument is a pinned data file so tests can change the entry
//! without overwriting a running binary (including on Windows).
use serde_json::{json, Value};
use std::fs;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let entry = fs::read(args.next().unwrap()).unwrap();
    let config: Value = serde_json::from_slice(&entry).unwrap();
    let request: Value = serde_json::from_reader(std::io::stdin().lock()).unwrap();
    let input = &request["input"];
    let result = match request["operation"].as_str().unwrap() {
        "describe" => config["description"].clone(),
        "check" => {
            for file in input["files"].as_array().unwrap() {
                let bytes = file["content"].as_str().unwrap().as_bytes();
                assert_eq!(file["digest"], lekalo_core::runtime::digest(bytes));
            }
            assert_eq!(input["rules"], json!([]));
            json!({"state":"complete","facts":{}})
        }
        "discovery.describe" => json!({
            "schema":"lekalo/discovery/v1","files":["zen.project"],"reads":["zen.project"]
        }),
        "discovery.inspect" => {
            let private = config["private"].as_str().unwrap();
            assert!(fs::read(private).is_err());
            assert!(fs::OpenOptions::new().write(true).open(private).is_err());
            let file = &input["files"][0];
            let mode = &file["value"]["mode"];
            let path = if mode == "forge" {
                "../outside"
            } else {
                file["path"].as_str().unwrap()
            };
            let mut answer = json!({
                "schema":"lekalo/discovery/v1",
                "manifests":[{"path":path,"detail":"zen"}],"managers":[],
                "hints":[{"path":path,"label":"zen","kind":"language","field":null,"confidence":"high"}],
                "workspaces":[],"tools":[],"gates":[],"modules":[],
                "names":[{"path":path,"name":"zen-example","source":"zen.project#name","priority":0}],
                "refused":[]
            });
            if mode == "version" {
                answer["schema"] = json!("lekalo/discovery/v99");
            }
            if mode == "workspace" {
                answer["workspaces"] =
                    json!([{"path":".","ecosystem":"zen","members":["src/*"],"confidence":"high"}]);
            }
            answer
        }
        "requirements.snapshot" => {
            json!({"schema":"lekalo/requirements-provider/v1","state":"read",
            "requests":[{"kind":"file","path":"../outside"}]})
        }
        "trace.mappings" => json!({"schema":"lekalo/trace-mappings/v1","results":[]}),
        "expressions.render" => {
            assert_eq!(input["schema"], "lekalo/expression-projection/v1");
            let records = input["records"].as_array().unwrap();
            let program = records
                .iter()
                .map(|r| r["id"].as_str().unwrap())
                .collect::<Vec<_>>()
                .join("\n");
            json!({"schema":"lekalo/expression-program/v1","program":program})
        }
        "managed.inspectAdapter" => {
            json!({"operations":["describe","validate","verify","generate"],"protocolVersion":true})
        }
        "managed.inspectBinding" => {
            assert_eq!(input["sourceFile"], "lekalo-source");
            assert_eq!(input["path"], "hooks.bin");
            assert_eq!(input["symbol"], "legacy_hook");
            assert_eq!(input.get("exportName"), Some(&Value::Null));
            assert!(!std::path::Path::new("hooks.bin").exists());
            let bytes = fs::read("lekalo-source").unwrap();
            assert_eq!(
                input["sourceDigest"],
                format!("sha256:{}", lekalo_core::digest::sha256_hex(&bytes))
            );
            assert_eq!(bytes[0], 255);
            match bytes[1] {
                0 => json!({"callable":true}),
                1 => json!({"callable":false}),
                2 => json!({}),
                3 => json!({"callable":true,"extra":true}),
                _ => panic!("unknown binding mode"),
            }
        }
        "sql.dispatch" => {
            assert_eq!(input["dialect"], "postgres");
            assert_eq!(input["operation"], "storage.matrix");
            assert_eq!(input["input"], json!({}));
            let major: u32 = args.next().unwrap().into_string().unwrap().parse().unwrap();
            json!({"value":{"rows":[{"major":major,"answers":[]}]}})
        }
        "storage.matrix" => json!({"value":{"rows":[{"major":99,"answers":[]}]}}),
        operation => panic!("unexpected operation {operation}"),
    };
    println!(
        "{}",
        json!({"protocol":request["protocol"],"request_id":request["request_id"],"result":result})
    );
}
