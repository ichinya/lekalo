use crate::{foundation_format, schema_names};
use lekalo_contract_gates::{
    capture_for, capture_with_input, check_status, checkout_binary, read_json, repository,
    snapshot_files, Contracts, Result,
};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const GOLDEN: [&str; 5] = [
    "lekalo/project.yaml",
    "lekalo/modules/planner/module.yaml",
    "lekalo/modules/planner/entities.yaml",
    "lekalo/modules/planner/scenarios.yaml",
    "lekalo/modules/scheduling/module.yaml",
];
const MODULE: &str = "lekalo/modules/scheduling/module.yaml";
const ENTITIES: &str = "lekalo/modules/planner/entities.yaml";

struct Suite {
    binary: PathBuf,
    schemas: Contracts,
    fixtures: PathBuf,
    scratch: tempfile::TempDir,
}

impl Suite {
    fn new() -> Result<Self> {
        let binary = checkout_binary()?;
        if !binary.is_file() {
            return Err(format!("binary-missing: {}", binary.display()).into());
        }
        Ok(Self {
            binary,
            schemas: schema_names(&[("report", "format-report.schema.v0.8.0.json")])?,
            fixtures: repository().join("tests/fixtures/format"),
            scratch: tempfile::Builder::new()
                .prefix("lekalo-format-cli-")
                .tempdir()?,
        })
    }

    fn seed(&self, name: &str, family: &str) -> Result<PathBuf> {
        let root = self.scratch.path().join(name);
        foundation_format::copy_fixture(&self.fixtures.join(family), &root)?;
        Ok(root)
    }

    fn invoke(&self, project: &Path, args: &[&str], input: Option<&[u8]>) -> Result<Output> {
        let mut command = Command::new(&self.binary);
        command.current_dir(project).args(args);
        let limit = 64 * 1024 * 1024;
        let timeout = Duration::from_secs(120);
        match input {
            Some(bytes) => capture_with_input(&mut command, bytes, limit, timeout),
            None => capture_for(&mut command, limit, timeout),
        }
    }

    fn run(&self, project: &Path, args: &[&str], exit: i32) -> Result<Output> {
        let output = self.invoke(project, args, None)?;
        check_status(&output, args, exit)?;
        Ok(output)
    }

    fn editor(&self, project: &Path, input: &[u8], exit: i32) -> Result<Value> {
        let args = ["--json", "format", "--stdin", "--stdin-filepath", MODULE];
        let output = self.invoke(project, &args, Some(input))?;
        check_status(&output, &args, exit)?;
        receipt(&output)
    }

    fn golden(&self, project: &Path) -> Result<()> {
        let expected = self.fixtures.join("planner-canonical");
        for file in GOLDEN {
            assert!(
                fs::read(project.join(file))? == fs::read(expected.join(file))?,
                "canonical bytes drifted for {file}"
            );
        }
        Ok(())
    }
}

fn receipt(output: &Output) -> Result<Value> {
    let owned = if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    };
    Ok(serde_json::from_slice(owned)?)
}

fn read_only(project: &Path) -> Result<()> {
    for entry in project.read_dir()? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            assert!(
                !entry.file_name().to_string_lossy().starts_with(".lekalo"),
                "no runtime tree exists"
            );
            read_only(&entry.path())?;
        }
    }
    Ok(())
}

fn dispositions(suite: &Suite) -> Result<usize> {
    let noncanonical = suite.seed("gate-check", "seeds/noncanonical")?;
    let denied = suite.run(&noncanonical, &["--json", "format", "--check"], 3)?;
    assert!(
        denied.stderr.is_empty(),
        "a format difference writes stdout"
    );
    let envelope = receipt(&denied)?;
    assert_eq!(envelope["status"], "denied");
    assert!(envelope["reasonCodes"]
        .as_array()
        .unwrap()
        .contains(&json!("format.diff")));
    let report = &envelope["payload"];
    assert_eq!(report["mode"], "check");
    suite.schemas.validate("report", report)?;
    assert_eq!(report["summary"]["applied"], 0);
    let files = report["files"].as_array().unwrap();
    let unchanged = files
        .iter()
        .filter(|row| row["action"] == "unchanged")
        .count();
    let expected = report["summary"]["changed"].as_u64().unwrap() + unchanged as u64;
    assert_eq!(report["summary"]["selected"], expected);
    let paths: Vec<_> = files
        .iter()
        .map(|row| row["path"].as_str().unwrap())
        .collect();
    assert!(
        paths.windows(2).all(|pair| pair[0] < pair[1]),
        "rows are byte-sorted and unique"
    );
    let policy = read_json("contracts/format-policy.v0.8.0.json")?;
    assert_eq!(report["policy"]["digest"], policy["policyDigest"]);
    for row in files {
        assert!(row.get("replacement").is_none());
        assert_eq!(row["equal"], true);
    }
    read_only(&noncanonical)?;
    let before = snapshot_files(&noncanonical)?;
    suite.run(&noncanonical, &["format", "--check"], 3)?;
    read_only(&noncanonical)?;
    assert!(
        snapshot_files(&noncanonical)? == before,
        "check must preserve the project"
    );

    let canonical = suite.seed("gate-canonical", "planner-canonical")?;
    let receipt = receipt(&suite.run(&canonical, &["--json", "format", "--check"], 0)?)?;
    assert_eq!(receipt["format"]["summary"]["changed"], 0);
    suite.schemas.validate("report", &receipt["format"])?;
    for (name, family, exit, reason) in [
        (
            "gate-parse",
            "seeds/invalid-parse",
            1,
            "loader.yaml-unsupported",
        ),
        (
            "gate-version",
            "seeds/unsupported-version",
            5,
            "versioning.unsupported-version",
        ),
    ] {
        let project = suite.seed(name, family)?;
        let result = suite.run(&project, &["format", "--check"], exit)?;
        assert!(std::str::from_utf8(&result.stderr)?.contains(reason));
    }
    Ok(4)
}

fn canonical_apply(suite: &Suite) -> Result<()> {
    let source = suite.seed("diff-before", "seeds/noncanonical")?;
    let project = suite.seed("diff-after", "seeds/noncanonical")?;
    suite.run(&project, &["format"], 0)?;
    let entities = project.join(ENTITIES);
    let bytes = fs::read(&entities)?;
    let modified = fs::metadata(&entities)?.modified()?;
    suite.run(&project, &["format"], 0)?;
    assert!(
        fs::read(&entities)? == bytes,
        "second format changed the canonical file"
    );
    assert_eq!(
        fs::metadata(&entities)?.modified()?,
        modified,
        "no-op apply touched files"
    );
    suite.run(&project, &["format", "--check"], 0)?;
    suite.golden(&project)?;
    let before = source.file_name().unwrap().to_str().unwrap();
    let after = project.file_name().unwrap().to_str().unwrap();
    let diff = suite.run(
        suite.scratch.path(),
        &["diff", before, after, "--format", "json", "--json"],
        0,
    )?;
    assert_eq!(receipt(&diff)?["diff"]["changes"], json!([]));
    Ok(())
}

fn no_partial_write(suite: &Suite) -> Result<()> {
    let project = suite.seed("partial", "seeds/noncanonical")?;
    let document = project.join(ENTITIES);
    let module = project.join("lekalo/modules/planner/module.yaml");
    let (entities, original_module) = (fs::read(&document)?, fs::read(&module)?);
    fs::write(
        project.join("lekalo/modules/planner/scenarios.yaml"),
        b"definitions: [\n  broken\n",
    )?;
    suite.run(&project, &["format"], 1)?;
    assert!(fs::read(document)? == entities, "no earlier file rewritten");
    assert!(
        fs::read(module)? == original_module,
        "no partial application"
    );
    Ok(())
}

fn selectors(suite: &Suite) -> Result<()> {
    let project = suite.seed("scope", "seeds/noncanonical")?;
    let scoped = suite.run(
        &project,
        &["format", "--check", "lekalo/modules/scheduling", "--json"],
        3,
    )?;
    let envelope = receipt(&scoped)?;
    let files = envelope["payload"]["files"].as_array().unwrap();
    let paths: Vec<_> = files
        .iter()
        .map(|row| row["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, [MODULE]);
    suite.run(&project, &["format", "--check", MODULE], 3)?;
    let unknown = suite.run(&project, &["format", "--check", "lekalo/absent.yaml"], 1)?;
    assert!(std::str::from_utf8(&unknown.stderr)?.contains("format.selection-invalid"));
    Ok(())
}

fn comments(suite: &Suite) -> Result<()> {
    let project = suite.seed("loss", "seeds/comment-loss")?;
    let blocked = suite.run(&project, &["--json", "format"], 3)?;
    assert!(receipt(&blocked)?["reasonCodes"]
        .as_array()
        .unwrap()
        .contains(&json!("format.comments-loss")));
    let lossy = suite.run(&project, &["--json", "format", "--allow-lossy-comments"], 0)?;
    let count: usize = receipt(&lossy)?["format"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["loss"].as_array())
        .map(Vec::len)
        .sum();
    assert_eq!(count, 1);
    suite.run(&project, &["format", "--check"], 0)?;
    Ok(())
}

fn editor(suite: &Suite) -> Result<()> {
    let project = suite.seed("stdin", "planner-canonical")?;
    let module = project.join(MODULE);
    let before = fs::read(&module)?;
    for args in [
        &["format", "--stdin", "--stdin-filepath", "x", "--check"][..],
        &[
            "format",
            "--stdin",
            "--stdin-filepath",
            "x",
            "lekalo/project.yaml",
        ][..],
        &["format", "--stdin"][..],
    ] {
        let conflict = suite.invoke(&project, args, Some(b""))?;
        assert!(!conflict.status.success(), "usage conflict must refuse");
    }
    let input = b"schema_version: \"0.2.16\"\ndefinitions:\n- id: scheduling\n  kind: module\n  version: 1\n  description: Slot scheduling module\n";
    let success = suite.editor(&project, input, 0)?;
    let report = &success["format"];
    suite.schemas.validate("report", report)?;
    let replacement = report["files"][0]["replacement"]
        .as_str()
        .expect("editor replacement");
    assert!(replacement.starts_with("\"definitions\":"));
    assert!(
        fs::read(&module)? == before,
        "stdin mode must preserve the source file"
    );

    // A denied editor receipt withholds replacement text entirely.
    let input = b"schema_version: \"0.2.16\"\ndefinitions:\n- id: scheduling\n  kind: module\n  version: 1\n  description: Slot scheduling\n    module # this trailing comment has no owner line\n";
    let refused = suite.editor(&project, input, 3)?;
    assert_eq!(refused["status"], "denied");
    assert!(refused.get("format").is_none());
    assert!(refused["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == "format.stdin-loss"));
    assert!(
        fs::read(&module)? == before,
        "stdin refusal must preserve the source file"
    );
    Ok(())
}

fn module_path(suite: &Suite) -> Result<()> {
    let project = suite.seed("digit-module", "planner-canonical")?;
    let modules = project.join("lekalo/modules");
    fs::rename(modules.join("scheduling"), modules.join("1scheduling"))?;
    let output = suite.run(&project, &["format", "--check", "--json"], 0)?;
    let envelope = receipt(&output)?;
    let report = &envelope["format"];
    let rows = report["files"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|row| row["path"] == "lekalo/modules/1scheduling/module.yaml"));
    suite.schemas.validate("report", report)
}

fn planner_golden(suite: &Suite) -> Result<()> {
    let project = suite.seed("planner-golden", "planner-canonical")?;
    suite.run(&project, &["format", "--check"], 0)?;
    suite.run(&project, &["format"], 0)?;
    suite.golden(&project)?;
    foundation_format::pinned_bytes()
}

fn preserve_unowned_temps(suite: &Suite) -> Result<()> {
    let hidden = suite.seed("sweep-hidden", "planner-canonical")?;
    let directory = hidden.join("lekalo/modules/.evil");
    fs::create_dir(&directory)?;
    let file = directory.join(".module.yaml.lekalo-format-new");
    let bytes = b"USER FILE\n";
    fs::write(&file, bytes)?;
    suite.run(&hidden, &["format"], 1)?;
    assert_eq!(fs::read(file)?, bytes);

    let absent = suite.seed("sweep-absent", "planner-canonical")?;
    let file = absent.join("lekalo/modules/scheduling/.entities.yaml.lekalo-format-new");
    fs::write(&file, bytes)?;
    suite.run(&absent, &["format"], 1)?;
    assert_eq!(fs::read(file)?, bytes);
    Ok(())
}

pub fn verify() -> Result<Value> {
    let suite = Suite::new()?;
    let mut passed = dispositions(&suite)?;
    let cases: [fn(&Suite) -> Result<()>; 8] = [
        canonical_apply,
        no_partial_write,
        selectors,
        comments,
        editor,
        module_path,
        planner_golden,
        preserve_unowned_temps,
    ];
    for case in cases {
        case(&suite)?;
        passed += 1;
    }
    Ok(json!({"ok": true, "gate": "format-cli", "passed": passed}))
}
