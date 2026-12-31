//! Synthetic containment probe for the real, confined TargetClient (issue #89).
use lekalo_fake_adapter::{arg, digest, request_bytes};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{self, Command, Stdio};
use std::time::Duration;
use std::{env, fs};

const RECORD: &str = "out/probe.json";

fn planned_body(fault: &str) -> String {
    if fault != "env-dump" {
        return json!({"fault": fault}).to_string();
    }
    // Per-exchange staging paths and shell state differ between plan and apply.
    // Keep every other name visible so unexpected grants fail the test.
    let platform = [
        "APPDATA",
        "LOCALAPPDATA",
        "SystemDrive",
        "SystemRoot",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "windir",
        "_",
        "HOME",
        "HOSTNAME",
        "LOGNAME",
        "OLDPWD",
        "PATH",
        "PWD",
        "SHELL",
        "SHLVL",
        "TMPDIR",
        "USER",
    ];
    let grants: BTreeMap<_, _> = env::vars()
        .filter(|(key, _)| !platform.contains(&key.as_str()))
        .collect();
    json!({"env": grants}).to_string()
}

fn escape() -> String {
    let Err(err) = fs::write("escape.txt", "breach") else {
        return "landed=true".into();
    };
    let kind = match err.kind() {
        #[cfg(unix)]
        _ if err.raw_os_error() == Some(libc::EPERM) => "EPERM",
        io::ErrorKind::PermissionDenied => "EACCES",
        io::ErrorKind::ReadOnlyFilesystem => "EROFS",
        other => return format!("landed=false kind={other:?}"),
    };
    format!("landed=false kind={kind}")
}

fn dial() -> io::Result<String> {
    let port = arg("--lekalo-dial-port")
        .filter(|s| !s.is_empty())
        .map_or(Ok(9), |s| s.parse())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let outcome = match TcpStream::connect_timeout(&address, Duration::from_millis(1500)) {
        Ok(_) => "connected",
        Err(e) if e.kind() == io::ErrorKind::TimedOut => "timeout",
        Err(_) => "refused",
    };
    Ok(format!("dial={outcome}"))
}

fn probe_task_bound() -> io::Result<String> {
    // Keep the fixed attempts concurrent until the sandbox refuses new tasks.
    // Children perform no work and never spawn further processes.
    const ATTEMPTS: usize = 200;
    #[cfg(windows)]
    let (program, arg) = (env::current_exe()?, "--child");
    #[cfg(not(windows))]
    let (program, arg) = ("/bin/sleep", "2");
    let mut command = Command::new(program);
    command
        .arg(arg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut children = Vec::new();
    for _ in 0..ATTEMPTS {
        if let Ok(child) = command.spawn() {
            children.push(child);
        }
    }
    let mut spawned = 0;
    for mut child in children {
        if child.wait()?.success() {
            spawned += 1;
        }
    }
    Ok(format!("attempts={ATTEMPTS} spawned={spawned}"))
}

fn generate(req: &Value, response: &mut Value, fault: &str) -> io::Result<()> {
    let body = planned_body(fault);
    let write = |path: &str, content: &str| json!({"path": path, "action": "create", "sha256": format!("sha256:{}", digest(content))});
    let traversal = fault == "traversal";
    let writes = if traversal {
        json!([
            write("../escape.txt", "breach"),
            write("/tmp/lekalo-escape.txt", "breach")
        ])
    } else {
        json!([write(RECORD, &body)])
    };

    if traversal || req["dry_run"] == true {
        // serde_json's sorted object keys give the compact canonical wire bytes.
        response["evidence"]["plan_id"] = json!(format!("plan-{}", digest(writes.to_string())));
    } else {
        let detail = match fault {
            "escape" => escape(),
            "network" => dial()?,
            "fork-bomb" => probe_task_bound()?,
            _ => format!("fault={fault}"),
        };
        fs::create_dir_all("out")?;
        fs::write(RECORD, body)?;
        response["evidence"]["plan_id"] = if req["plan_id"].is_null() {
            json!("")
        } else {
            req["plan_id"].clone()
        };
        let detail: String = detail.trim().chars().take(128).collect();
        response["progress"] = json!([{"step": "fault", "state": "done", "detail": detail}]);
    }
    response["writes"] = writes;
    Ok(())
}

fn main() -> io::Result<()> {
    #[cfg(windows)]
    if env::args().nth(1).as_deref() == Some("--child") {
        return Ok(());
    }
    let req: Value = serde_json::from_slice(&request_bytes()?)?;
    let fault = arg("--lekalo-security-fault")
        .filter(|s| !s.is_empty())
        .or_else(|| {
            env::var("LEKALO_SECURITY_FAULT")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "none".into());
    match fault.as_str() {
        "crash" => process::exit(7),
        "flood" => {
            let chunk = vec![b'x'; 1024 * 1024];
            let mut out = io::stdout().lock();
            for _ in 0..200 {
                out.write_all(&chunk)?;
            }
            return Ok(());
        }
        _ => {}
    }

    let adapter = json!({
        "id": "security-probe", "version": "0.3.2",
        "digest": format!("sha256:{}", digest("lekalo adversarial security fixture v1")),
    });
    let mut response = json!({
        "protocol": "lekalo.target/v1", "status": "ok", "evidence": {"adapter": adapter},
    });
    for key in ["protocol_version", "operation", "request_id"] {
        if let Some(value) = req.get(key) {
            response[key] = value.clone();
        }
    }
    match req["operation"].as_str() {
        Some("describe") => {
            response["capabilities"] = json!({
                "adapter": adapter, "protocol_versions": ["0.3.2"], "ir_versions": ["0.2.16"],
                "operations": ["describe", "generate", "scan", "verify"],
                "targets": ["node-typescript"], "profiles": ["default"],
                "read_scopes": [".lekalo/ir/**", ".lekalo/cache/ir/**"],
                "write_scopes": ["out/**"], "transports": ["stdin"], "progress": true,
            })
        }
        Some("scan") => {
            response["result"] = json!({
                "entries": [{"path":"src/main.ts","kind":"source"}], "truncated": false,
            })
        }
        Some("verify") => response["result"] = json!({"ok":true,"findings":[]}),
        Some("generate") => generate(&req, &mut response, &fault)?,
        _ => process::exit(7),
    }
    serde_json::to_writer(io::stdout(), &response)?;
    Ok(())
}
