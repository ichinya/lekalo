//! Independent, deliberately small process speaking the runtime wire format.
//! The first argument is a pinned data file so tests can change the entry
//! without overwriting a running binary (including on Windows).
mod hash;
use hash::digest;
use serde_json::{json, Value};
use std::fs;

fn assert_confined(private: &str) {
    assert!(fs::read(private).is_err());
    assert!(fs::OpenOptions::new().write(true).open(private).is_err());
}

// The workspace fixture lists "METHOD PATH" pairs. Other fixtures use
// prefixed route declarations or JSON endpoints.
fn check(input: &Value, reader: Option<&str>) -> Value {
    let mut routes = Vec::new();
    for file in input["files"].as_array().unwrap() {
        let content = file["content"].as_str().unwrap();
        assert_eq!(file["digest"], digest(content.as_bytes()));
        if reader == Some("json") {
            let doc: Value = serde_json::from_str(content).unwrap();
            for endpoint in doc["endpoints"].as_array().unwrap() {
                routes.push(json!({"method":endpoint["verb"],"path":endpoint["url"]}));
            }
            continue;
        }
        let (source, prefix) = match reader {
            Some("http") => (content.trim(), ""),
            _ => (content, "route "),
        };
        for route in source.lines().filter_map(|line| line.strip_prefix(prefix)) {
            let (method, path) = route.split_once(' ').unwrap();
            routes.push(json!({"method":method, "path":path}));
        }
    }
    // The exported HTTP contract is independent of declaration order.
    if reader == Some("http") {
        routes.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    }
    let mut facts = json!({});
    for pack in input["rules"].as_array().unwrap() {
        let rules = &pack["rules"];
        let tools = rules["requires"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "mcp.tools/v1");
        let id = pack["id"].as_str().unwrap();
        for check in rules["checks"].as_array().unwrap() {
            facts[id][check["id"].as_str().unwrap()] = if tools {
                json!({"tools":[{"name":"ping"}]})
            } else {
                json!({"routes":routes})
            };
        }
    }
    json!({"state":"complete","facts":facts})
}

fn compare_types(input: &Value) -> Value {
    if input["dialect"] == "mysql" {
        return json!({"error":{"kind":"unsupported","detail":"legacy-catalog-received"}});
    }
    assert_eq!(input["dialect"], "ledger-v2");
    let pairs = input["input"]["types"].as_array().unwrap();
    if pairs.is_empty() || pairs[0]["declared"] == "malformed" {
        return json!({"value":{"equal":[]}});
    }
    assert_eq!(pairs.len(), 2);
    assert_eq!(pairs[0]["declared"], "one");
    assert_eq!(pairs[0]["observed"], "other");
    assert_eq!(pairs[1]["declared"], "same");
    assert_eq!(pairs[1]["observed"], "same");
    // Deliberately disagree with string equality on both pairs.
    json!({"value":{"equal":[true,false]}})
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let entry = std::path::PathBuf::from(args.next().unwrap());
    let mut config: Value = serde_json::from_slice(&fs::read(&entry).unwrap()).unwrap();
    if let Some(code) = config["exit_code"].as_i64() {
        std::process::exit(i32::try_from(code).unwrap());
    }
    if let Some(path) = config["version_file"].as_str() {
        let version = fs::read_to_string(entry.parent().unwrap().join(path)).unwrap();
        config["description"]["version"] = json!(version.trim());
    }
    if let Some(path) = config["forbidden"].as_str() {
        assert_confined(path);
    }
    let request: Value = serde_json::from_reader(std::io::stdin().lock()).unwrap();
    let input = &request["input"];
    let result = match request["operation"].as_str().unwrap() {
        "describe" => config["description"].clone(),
        "check" => {
            if let Some(expected) = config.get("expected_rules") {
                assert_eq!(&input["rules"], expected);
            }
            check(input, config["reader"].as_str())
        }
        "discovery.describe" => json!({
            "schema":"lekalo/discovery/v1","files":["zen.project"],"reads":["zen.project"]
        }),
        "discovery.inspect" => {
            assert_confined(config["private"].as_str().unwrap());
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
            assert_eq!(input["sourceDigest"], digest(&bytes));
            assert_eq!(bytes[0], 255);
            match bytes[1] {
                0 => json!({"callable":true}),
                1 => json!({"callable":false}),
                2 => json!({}),
                3 => json!({"callable":true,"extra":true}),
                _ => panic!("unknown binding mode"),
            }
        }
        "sql.dispatch" if input["operation"] == "storage.compare-types" => compare_types(input),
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
    let mut reply =
        json!({"protocol":request["protocol"],"request_id":request["request_id"],"result":result});
    if request["operation"] == "check" {
        // Fault injection through a source line leaves the pinned provider unchanged.
        let mode = input["files"][0]["content"]
            .as_str()
            .and_then(|s| s.lines().find_map(|line| line.strip_prefix("MODE_")));
        match mode {
            Some("PARTIAL") => reply["result"]["state"] = json!("partial"),
            Some("MISSING") => reply["result"]["facts"] = json!({}),
            Some("WRONG_ID") => reply["request_id"] = json!("wrong"),
            Some("WRONG_VERSION") => reply["protocol"] = json!("lekalo/runtime/v99"),
            Some("EXTRA_ENVELOPE") => reply["extra"] = json!(true),
            Some("EXTRA_RESULT") => reply["result"]["extra"] = json!(true),
            Some("YAML") => return println!("protocol: invalid"),
            _ => {}
        }
    }
    println!("{reply}");
}
