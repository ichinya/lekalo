//! Plan and qualify AI Workspace events for committed Lekalo artifacts.
#[path = "ai_workspace_hook/delivery.rs"]
mod delivery;
#[path = "ai_workspace_hook/plan.rs"]
mod plan;

use lekalo_contract_gates::{repository, Result};
use serde_json::{json, Value};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const HOOK_VERSION: &str = "0.6.3";
const SCHEMA_VERSION: &str = "lekalo/ai-workspace-event/v0.6.3";
const IDENTITY: &str = "dev.lekalo.ai-workspace-event@0.6.3";
const SOURCE: &str = "lekalo-core";
const STDIO_LIMIT: u64 = 1024 * 1024;

struct Options {
    base: String,
    head: String,
    manifest: PathBuf,
    send: bool,
    outbox: PathBuf,
    upstream: PathBuf,
    config: PathBuf,
    db: PathBuf,
    group: String,
    allow_unadmitted: bool,
    quiet: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            base: String::new(),
            head: String::new(),
            manifest: PathBuf::new(),
            send: false,
            outbox: PathBuf::new(),
            upstream: PathBuf::from("ai-workspace"),
            config: PathBuf::new(),
            db: PathBuf::new(),
            group: "lekalo-dev".into(),
            allow_unadmitted: false,
            quiet: false,
        }
    }
}

struct Reply {
    code: u8,
    document: Value,
}

impl Reply {
    fn new(code: u8, state: &str, members: Value) -> Self {
        let mut document = json!({"ok":code == 0,"hook":"ai-workspace-hook","state":state});
        if let Value::Object(members) = members {
            document.as_object_mut().unwrap().extend(members);
        }
        Self { code, document }
    }

    fn usage(detail: &str) -> Self {
        Self::new(2, "refused", json!({"reason":"usage","detail":detail}))
    }

    fn refuse(reason: &str) -> Self {
        Self::new(3, "refused", json!({"reason":reason}))
    }
}

impl Options {
    fn parse(
        &mut self,
        args: impl Iterator<Item = std::ffi::OsString>,
    ) -> std::result::Result<(), Reply> {
        let mut args = args;
        while let Some(arg) = args.next() {
            let flag = arg.to_str().unwrap_or_default();
            let mut value = || args.next().ok_or_else(|| Reply::usage(flag));
            match flag {
                "--base" => self.base = value()?.to_string_lossy().into_owned(),
                "--head" => self.head = value()?.to_string_lossy().into_owned(),
                "--manifest" => self.manifest = value()?.into(),
                "--send" => self.send = true,
                "--outbox" => self.outbox = value()?.into(),
                "--upstream" => self.upstream = value()?.into(),
                "--config" => self.config = value()?.into(),
                "--db" => self.db = value()?.into(),
                "--group" => self.group = value()?.to_string_lossy().into_owned(),
                "--allow-unadmitted-send" => self.allow_unadmitted = true,
                "--quiet" => self.quiet = true,
                _ => {
                    return Err(Reply::usage(if flag.starts_with("--") {
                        "unknown-option"
                    } else {
                        "unexpected-positional"
                    }))
                }
            }
        }
        Ok(())
    }
}

fn run(args: &Options) -> Result<Reply> {
    if args.manifest.as_os_str().is_empty() && !args.send {
        return Ok(Reply::new(
            0,
            "disabled",
            json!({"reason":"no-manifest-configured"}),
        ));
    }
    if args.base.is_empty() {
        return Ok(Reply::usage("--base"));
    }
    if args.send && (args.outbox.as_os_str().is_empty() || args.db.as_os_str().is_empty()) {
        return Ok(Reply::usage("--send-requires-outbox-and-db"));
    }
    let plan = match plan::prepare(repository(), args) {
        Ok(plan) => plan,
        Err(reply) => return Ok(reply),
    };
    if args.send {
        delivery::send(args, &plan)
    } else {
        Ok(Reply::new(
            0,
            "planned",
            json!({"eventKey":plan.key(),"envelope":plan.envelope}),
        ))
    }
}

fn main() -> ExitCode {
    let mut args = Options::default();
    // The only public process output is the closed result. Unanticipated
    // errors must not copy child output, path names, or operator arguments.
    std::panic::set_hook(Box::new(|_| {}));
    let response = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        match args.parse(std::env::args_os().skip(1)) {
            Ok(()) => run(&args),
            Err(reply) => Ok(reply),
        }
    }));
    let response = match response {
        Ok(Ok(reply)) => reply,
        _ => Reply::refuse("internal-error"),
    };
    if !args.quiet {
        let mut stdout = io::stdout().lock();
        if serde_json::to_writer_pretty(&mut stdout, &response.document).is_ok() {
            let _ = stdout.write_all(b"\n");
        }
    }
    ExitCode::from(response.code)
}
