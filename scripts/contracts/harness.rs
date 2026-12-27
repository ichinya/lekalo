//! Change fixtures with provisioned CLI and independent schema assertions.
use lekalo_contract_gates::{capture, checkout_binary, SchemaResource};
pub use lekalo_contract_gates::{
    check_status, read_json, repository, sha256, snapshot_files, Contracts, Result,
};
use serde_json::{json, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

pub const FIELD_VERTICAL: &str = "tests/fixtures/change/field-vertical";

pub fn load_contracts(root: &Path, names: &[&str]) -> Result<Contracts> {
    let mut resources = Vec::new();
    for name in names {
        let (file, fragment) = match *name {
            "legacy-model" => ("model.schema.v0.2.16.json".into(), ""),
            "legacy-diagnostic" => ("diagnostic.schema.v0.2.16.json".into(), ""),
            "effect" => ("effect-graph.schema.v0.8.0.json".into(), "#/$defs/effect"),
            name if crate::ownership_contracts::FAMILIES.contains(&name) => {
                (format!("{name}.schema.v1.0.0.json"), "")
            }
            _ => (format!("{name}.schema.v0.8.0.json"), ""),
        };
        let alias = (*name == "legacy-diagnostic").then(|| format!("https://dev.lekalo/{file}"));
        let mut resource = SchemaResource::read(root, name, &file, alias)?;
        resource.fragment = fragment;
        if crate::ownership_contracts::FAMILIES.contains(name) {
            crate::ownership_contracts::portable_patterns(&mut resource.document);
        }
        resources.push(resource);
    }
    Contracts::compile(resources)
}

pub struct Project {
    home: TempDir,
    binary: PathBuf,
    pub contracts: Contracts,
    pub calls: usize,
    no_cache: bool,
    services: Option<String>,
}

pub fn copy_source(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if entry.file_name() == ".lekalo" {
            continue;
        }
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir(&dest)?;
            copy_source(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

impl Project {
    pub fn field_vertical(names: &[&str], no_cache: bool) -> Result<Self> {
        Self::fixture(FIELD_VERTICAL, names, no_cache)
    }

    pub fn fixture(fixture: &str, names: &[&str], no_cache: bool) -> Result<Self> {
        Self::with_fixture(fixture, names, no_cache, tempfile::tempdir()?)
    }

    pub fn checkout_fixture(fixture: &str, names: &[&str], prefix: &str) -> Result<Self> {
        let target = repository().join("target");
        fs::create_dir_all(&target)?;
        Self::fixture_under(fixture, names, prefix, &target)
    }

    pub fn fixture_under(
        fixture: &str,
        names: &[&str],
        prefix: &str,
        parent: &Path,
    ) -> Result<Self> {
        let home = tempfile::Builder::new().prefix(prefix).tempdir_in(parent)?;
        Self::with_fixture(fixture, names, false, home)
    }

    fn with_fixture(fixture: &str, names: &[&str], no_cache: bool, home: TempDir) -> Result<Self> {
        let root = repository();
        let binary = checkout_binary()?;
        if !binary.is_file() {
            return Err(format!("Build the checkout CLI first: {}", binary.display()).into());
        }
        copy_source(&root.join(fixture), home.path())?;
        Ok(Self {
            home,
            binary,
            contracts: load_contracts(root, names)?,
            calls: 0,
            no_cache,
            services: None,
        })
    }

    pub fn use_managed_fixture(
        &mut self,
        provider: &lekalo_contract_gates::managed_fixture::Provider,
    ) {
        self.services = Some(provider.services().to_owned());
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    pub fn copy_fixture(&self, source: &str, destination: &str) -> Result<()> {
        let destination = self.path(destination);
        fs::create_dir_all(&destination)?;
        copy_source(&repository().join(source), &destination)?;
        Ok(())
    }

    pub fn read(&self, path: &str) -> io::Result<String> {
        fs::read_to_string(self.path(path))
    }

    pub fn write(&self, path: &str, content: impl AsRef<[u8]>) -> io::Result<()> {
        fs::write(self.path(path), content)
    }

    pub fn write_json(&self, path: &str, doc: &Value) -> Result<()> {
        self.write(path, serde_json::to_vec(doc)?)?;
        Ok(())
    }

    pub fn promote_with_crlf(&self, paths: &[&str]) -> Result<()> {
        self.promote(paths, true)
    }

    pub fn promote(&self, paths: &[&str], crlf: bool) -> Result<()> {
        for path in paths {
            let source = self.read(path)?.replace("0.2.16", "0.8.0");
            let source = if crlf {
                source.replace("\r\n", "\n").replace('\n', "\r\n")
            } else {
                source
            };
            self.write(path, source)?;
        }
        Ok(())
    }

    pub fn run(&mut self, args: &[&str], expected: i32) -> Result<Value> {
        self.run_at("", args, expected)
    }

    pub fn run_at(&mut self, path: &str, args: &[&str], expected: i32) -> Result<Value> {
        Ok(self.run_wire(path, args, expected)?.1)
    }

    pub fn run_wire(
        &mut self,
        path: &str,
        args: &[&str],
        expected: i32,
    ) -> Result<(String, Value)> {
        let marker = args
            .iter()
            .position(|arg| *arg == "--")
            .unwrap_or(args.len());
        let (command, trailing) = args.split_at(marker);
        let mut cli = command.to_vec();
        cli.extend(["--project", "."]);
        if self.no_cache {
            cli.push("--no-cache");
        }
        cli.push("--json");
        cli.extend_from_slice(trailing);
        let output = self.invoke(path, &cli)?;
        let primary = if output.stdout.iter().all(u8::is_ascii_whitespace) {
            &output.stderr
        } else {
            &output.stdout
        };
        check_status(&output, args, expected)?;
        let doc = serde_json::from_slice::<Value>(primary).map_err(|error| {
            format!(
                "CLI {} returned invalid JSON: {error}\n{}",
                args.join(" "),
                String::from_utf8_lossy(primary)
            )
        })?;
        if expected == 0 && args.first() == Some(&"change") {
            let schema = if doc["schemaVersion"]
                .as_str()
                .is_some_and(|version| version.contains("change-plan"))
            {
                "change-plan"
            } else {
                "change-receipt"
            };
            self.contracts.validate(schema, &doc)?;
        }
        Ok((String::from_utf8(primary.to_vec())?, doc))
    }

    pub fn invoke(&mut self, path: &str, args: &[&str]) -> Result<Output> {
        self.capture(&self.path(path), args, 1024 * 1024)
    }

    pub fn invoke_from_checkout(&mut self, args: &[&str]) -> Result<Output> {
        self.capture(repository(), args, 4 * 1024 * 1024)
    }

    fn capture(&mut self, cwd: &Path, args: &[&str], limit: u64) -> Result<Output> {
        self.calls += 1;
        let mut command = Command::new(&self.binary);
        command
            .args(args)
            .current_dir(cwd)
            .env_remove("LEKALO_PROJECT");
        if let Some(services) = &self.services {
            command.env("LEKALO_SERVICES", services);
        }
        capture(&mut command, limit)
    }

    pub fn request(&mut self, operations: Value, flags: &[&str], expected: i32) -> Result<Value> {
        let doc =
            json!({"schemaVersion": "lekalo/change-request/v0.8.0", "operations": operations});
        self.contracts.validate("change-request", &doc)?;
        self.send_request(&doc, flags, expected)
    }

    pub fn send_request(&mut self, doc: &Value, flags: &[&str], expected: i32) -> Result<Value> {
        self.write_json("request.json", doc)?;
        let mut args = vec!["change", "request", "--request", "request.json"];
        args.extend_from_slice(flags);
        self.run(&args, expected)
    }

    pub fn breaking_policy(&self) -> Result<()> {
        self.write_json(
            "policy.json",
            &json!({
                "schemaVersion": "lekalo/change-policy/v0.8.0",
                "identity": "dev.lekalo.change-policy@0.8.0",
                "allowBreakingClasses": ["data-loss-risk", "source-breaking"],
                "evidence": {"migrationPlanDigest": format!("sha256:{}", "a".repeat(64))}
            }),
        )
    }
}

pub fn load_digests(project: &mut Project) -> Result<(Value, String, String)> {
    let (model_wire, model) = project.run_wire("", &["load"], 0)?;
    let (ir_wire, ir) = project.run_wire("", &["load", "--ir"], 0)?;
    // Hash only after the fixture's canonical JSON round-trips exactly.
    assert_eq!(model_wire.trim_end(), model.to_string());
    assert_eq!(ir_wire.trim_end(), ir.to_string());
    let ir_digest = sha256(ir["ir"].to_string());
    Ok((ir, sha256(model_wire.trim_end()), ir_digest))
}

pub fn definition<'a>(document: &'a Value, id: &str) -> &'a Value {
    document["definitions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|definition| definition["id"] == id)
        .expect("expected definition")
}

pub fn has_change(plan: &Value, kind: &str) -> bool {
    plan["semanticDiff"]["changes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|change| change["kind"] == kind)
}
