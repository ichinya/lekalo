use crate::{structure_contract_test, structure_reference};
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, sha256, snapshot_files, Result,
};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const PROMPT: &str = ".agents/lekalo.md";
const AGENTS: &str = "AGENTS.md";
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_OUTPUT: u64 = 8_000_000;

struct Suite<'a> {
    repo: &'a Path,
    binary: PathBuf,
    work: tempfile::TempDir,
}

impl Suite<'_> {
    fn fixture(&self, name: &str) -> Result<PathBuf> {
        let project = self.work.path().join(name);
        fs::create_dir(&project)?;
        Ok(project)
    }

    fn prompt(&self, project: &Path, args: &[&str], code: i32) -> Result<Value> {
        let mut command = Command::new(&self.binary);
        command
            .current_dir(self.repo)
            .args(["--json", "install", "prompt", "--project"])
            .arg(project)
            .args(args);
        let output = capture_for(&mut command, MAX_OUTPUT, TIMEOUT)?;
        check_status(&output, args, code)?;
        Ok(serde_json::from_slice(if output.stdout.is_empty() {
            &output.stderr
        } else {
            &output.stdout
        })?)
    }

    fn refused(&self, project: &Path, args: &[&str], reason: &str) -> Result<()> {
        let before = inventory(project)?;
        let report = self.prompt(project, args, 1)?;
        let diagnostics = report["diagnostics"]
            .as_array()
            .ok_or("install prompt diagnostics")?;
        assert!(
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic["data"]["reason"] == reason),
            "{report}"
        );
        assert_eq!(
            inventory(project)?,
            before,
            "{reason}: fixture changed after refusal"
        );
        Ok(())
    }
}

fn append(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    fs::OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(bytes.as_ref())?;
    Ok(())
}

fn inventory(root: &Path) -> Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    fn collect(
        root: &Path,
        dir: &Path,
        files: &mut BTreeMap<PathBuf, Option<Vec<u8>>>,
    ) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let metadata = fs::symlink_metadata(&path)?;
            if structure_reference::linked(&metadata) {
                files.insert(path.strip_prefix(root)?.to_owned(), None);
            } else if metadata.is_dir() {
                collect(root, &path, files)?;
            } else {
                files.insert(path.strip_prefix(root)?.to_owned(), Some(fs::read(&path)?));
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    collect(root, root, &mut files)?;
    Ok(files)
}

fn changes(report: &Value) -> usize {
    report["changes"].as_array().expect("prompt changes").len()
}

fn empty(suite: &Suite<'_>) -> Result<()> {
    let project = suite.fixture("empty")?;
    let preview = suite.prompt(&project, &["--dry-run"], 0)?;
    assert_eq!(preview["state"], "planned");
    assert_eq!(changes(&preview), 1);
    assert!(preview["changes"][0]["diff"]
        .as_str()
        .expect("prompt diff")
        .contains("Work with Lekalo"));
    assert!(inventory(&project)?.is_empty());
    suite.refused(&project, &["--check"], "prompt-stale")?;
    assert_eq!(suite.prompt(&project, &[], 0)?["state"], "updated");
    assert!(!project.join(AGENTS).try_exists()?);
    let files = inventory(&project)?;
    let prompt = project.join(PROMPT);
    let modified = fs::metadata(&prompt)?.modified()?;
    assert_eq!(suite.prompt(&project, &[], 0)?["state"], "current");
    assert_eq!(inventory(&project)?, files);
    assert_eq!(fs::metadata(prompt)?.modified()?, modified);
    assert_eq!(suite.prompt(&project, &["--check"], 0)?["state"], "current");
    Ok(())
}

fn existing(suite: &Suite<'_>) -> Result<()> {
    let project = suite.fixture("existing-agents")?;
    let agents = project.join(AGENTS);
    let prompt = project.join(PROMPT);
    let prefix = "\u{feff}# Project instructions\r\nPreserve this line.\r\n";
    fs::write(&agents, prefix)?;
    suite.prompt(&project, &[], 0)?;
    let text = fs::read_to_string(&agents)?;
    assert!(text.starts_with(prefix) && text.contains("<!-- lekalo:begin -->\r\n"));
    assert!(!text.replace("\r\n", "").contains('\n'));
    let suffix = "\r\n## Other instructions\r\nKeep the existing terminal workflow.\r\n";
    append(&agents, suffix)?;
    let files = inventory(&project)?;
    assert_eq!(suite.prompt(&project, &[], 0)?["state"], "current");
    assert_eq!(inventory(&project)?, files);

    append(&prompt, "Manual edit\n")?;
    suite.refused(&project, &[], "prompt-content-conflict")?;
    suite.prompt(&project, &["--force"], 0)?;
    let changed = fs::read_to_string(&agents)?.replacen(
        "Read [.agents/lekalo.md]",
        "Manually changed [.agents/lekalo.md]",
        1,
    );
    fs::write(&agents, changed)?;
    suite.refused(&project, &[], "prompt-section-conflict")?;
    suite.prompt(&project, &["--force"], 0)?;
    let text = fs::read_to_string(&agents)?;
    assert!(text.starts_with(prefix) && text.ends_with(suffix));

    let product = Regex::new(r"product=[0-9.]+")?;
    let registry = Regex::new(r"registry=sha256:[a-f0-9]{64}")?;
    let zeros = format!("registry=sha256:{}", "0".repeat(64));
    for path in [&agents, &prompt] {
        let text = fs::read_to_string(path)?;
        let text = product.replace(&text, "product=0.0.1");
        fs::write(path, registry.replace(&text, zeros.as_str()).as_bytes())?;
    }
    suite.refused(&project, &["--check"], "prompt-stale")?;
    assert_eq!(changes(&suite.prompt(&project, &["--dry-run"], 0)?), 2);
    suite.prompt(&project, &[], 0)?;
    assert_eq!(suite.prompt(&project, &["--check"], 0)?["state"], "current");
    append(&agents, "<!-- lekalo:begin -->\n")?;
    suite.refused(&project, &["--force"], "prompt-markers-ambiguous")
}

fn previous_template(suite: &Suite<'_>) -> Result<()> {
    let create = suite.fixture("explicit-create")?;
    assert_eq!(
        changes(&suite.prompt(&create, &["--create-agents-md", "--dry-run"], 0)?),
        2
    );
    assert!(inventory(&create)?.is_empty());
    suite.prompt(&create, &["--create-agents-md"], 0)?;
    assert!(create.join(AGENTS).is_file());

    let legacy = suite.fixture("previous-template")?;
    let body = fs::read_to_string(
        suite
            .repo
            .join("tests/fixtures/agent-instructions/prompt-v1.md"),
    )?
    .replace("\r\n", "\n");
    let digest = sha256(&body);
    let header = format!(
        "<!-- lekalo:prompt v1 product=1.0.0 registry=sha256:{} content={digest} -->\n",
        "0".repeat(64)
    );
    fs::create_dir(legacy.join(".agents"))?;
    fs::write(legacy.join(PROMPT), format!("{header}{body}"))?;
    let instructions = fs::read_to_string(create.join(AGENTS))?;
    let prompt_header = Regex::new(r"<!-- lekalo:prompt [^\n]+-->")?;
    let section = prompt_header.replace(&instructions, header.trim_end());
    fs::write(
        legacy.join(AGENTS),
        format!("Keep prefix\n{section}Keep suffix\n"),
    )?;
    suite.refused(&legacy, &["--check"], "prompt-stale")?;
    assert_eq!(changes(&suite.prompt(&legacy, &["--dry-run"], 0)?), 2);
    assert_eq!(suite.prompt(&legacy, &[], 0)?["state"], "updated");
    assert_eq!(suite.prompt(&legacy, &["--check"], 0)?["state"], "current");
    let upgraded = fs::read_to_string(legacy.join(AGENTS))?;
    assert!(upgraded.starts_with("Keep prefix\n") && upgraded.ends_with("Keep suffix\n"));

    let manual = suite.fixture("previous-manual-edit")?;
    fs::create_dir(manual.join(".agents"))?;
    let prompt = manual.join(PROMPT);
    fs::write(&prompt, format!("{header}{body}Manual change\n"))?;
    suite.refused(&manual, &[], "prompt-content-conflict")?;
    let changed = format!("{body}Unrecognized body\n");
    fs::write(
        prompt,
        format!(
            "{}{changed}",
            header.replacen(&digest, &sha256(&changed), 1)
        ),
    )?;
    suite.refused(&manual, &[], "prompt-content-conflict")
}

fn shipped(suite: &Suite<'_>, label: &str, eol: &str) -> Result<()> {
    let authored = suite.repo.join("tests/fixtures/install-prompt/v1.3.1");
    let bytes = |name| -> Result<String> {
        Ok(fs::read_to_string(authored.join(name))?
            .replace("\r\n", "\n")
            .replace('\n', eol))
    };
    let project = suite.fixture(&format!("released-1.3.1-{label}"))?;
    fs::create_dir(project.join(".agents"))?;
    let prompt = project.join(PROMPT);
    let agents = project.join(AGENTS);
    let original = bytes("prompt.txt")?;
    let block = bytes("agents.txt")?;
    let outside = format!("# Local instructions{eol}");
    let instructions = format!("{outside}{block}{outside}");
    fs::write(&prompt, &original)?;
    fs::write(&agents, &instructions)?;

    suite.refused(&project, &["--check"], "prompt-stale")?;
    append(&prompt, format!("A local note.{eol}"))?;
    suite.refused(&project, &[], "prompt-content-conflict")?;
    fs::write(&prompt, &original)?;
    fs::write(
        &agents,
        format!(
            "{outside}{}{outside}",
            block.replacen("Read [", "Local edit [", 1)
        ),
    )?;
    suite.refused(&project, &[], "prompt-section-conflict")?;
    fs::write(&agents, instructions)?;
    assert_eq!(suite.prompt(&project, &[], 0)?["state"], "updated");
    assert_eq!(suite.prompt(&project, &["--check"], 0)?["state"], "current");
    assert_eq!(suite.prompt(&project, &[], 0)?["state"], "current");
    let text = fs::read_to_string(agents)?;
    assert!(text.starts_with(&outside) && text.ends_with(&outside));
    assert!(!text.replace(eol, "").contains('\n'));
    Ok(())
}

fn custody(suite: &Suite<'_>) -> Result<()> {
    let linked = suite.fixture("linked-home")?;
    let outside = suite.fixture("outside")?;
    let sentinel = outside.join("sentinel");
    fs::write(&sentinel, "unchanged")?;
    structure_contract_test::link_dir(&outside, &linked.join(".agents"))?;
    suite.refused(&linked, &["--force"], "prompt-path-unconfined")?;
    assert_eq!(fs::read_to_string(&sentinel)?, "unchanged");
    let hard = suite.fixture("hardlink")?;
    fs::hard_link(&sentinel, hard.join(AGENTS))?;
    suite.refused(&hard, &["--force"], "prompt-path-unconfined")?;
    assert_eq!(fs::read_to_string(&sentinel)?, "unchanged");

    let staging = suite.fixture("staging-collision")?;
    fs::write(staging.join(AGENTS), "Existing instructions\n")?;
    fs::write(staging.join("AGENTS.md.stage"), "unrelated stage bytes")?;
    suite.refused(&staging, &[], "prompt-stage-conflict")
}

fn public_commands(suite: &Suite<'_>) -> Result<()> {
    let project = suite.fixture("agent-project")?;
    for (path, bytes) in snapshot_files(&suite.repo.join("tests/fixtures/validation/valid/base"))? {
        let file = project.join(path);
        fs::create_dir_all(file.parent().expect("fixture file parent"))?;
        fs::write(file, bytes)?;
    }
    suite.prompt(&project, &["--create-agents-md"], 0)?;
    let body = fs::read_to_string(project.join(PROMPT))?;
    assert!((100..=150).contains(&body.split('\n').count()));
    for args in [
        &["load", "--ir"][..],
        &["validate", "--strict"],
        &["inspect", "planner.task"],
        &["impact", "planner.task"],
        &["context", "planner.task", "--budget", "4000"],
        &["status"],
    ] {
        let output = capture_for(
            Command::new(&suite.binary)
                .current_dir(&project)
                .arg("--json")
                .args(args)
                .args(["--project", "."]),
            MAX_OUTPUT,
            TIMEOUT,
        )?;
        check_status(&output, args, 0)?;
        let _: Value = serde_json::from_slice(&output.stdout)?;
    }
    let relative = project
        .strip_prefix(suite.repo)?
        .iter()
        .map(|part| part.to_str().ok_or("non-UTF-8 prompt fixture path"))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .join("/");
    let structure = structure_contract_test::call(suite.repo, &["--project", &relative], None)?;
    structure_contract_test::outcome(&structure, "valid", None)?;
    Ok(())
}

pub(super) fn verify(repo: &Path) -> Result<Value> {
    let target = repo.join("target");
    fs::create_dir_all(&target)?;
    let suite = Suite {
        repo,
        binary: checkout_binary()?,
        work: tempfile::Builder::new()
            .prefix("prompt-acceptance-")
            .tempdir_in(target)?,
    };
    empty(&suite)?;
    existing(&suite)?;
    previous_template(&suite)?;
    shipped(&suite, "lf", "\n")?;
    shipped(&suite, "crlf", "\r\n")?;
    custody(&suite)?;
    public_commands(&suite)?;
    Ok(json!({"ok":true,"gate":"install-prompt","cases":[
        "empty-dry-run-idempotent-check","outside-bytes-and-crlf-preserved","manual-conflicts-force-preserves-outside",
        "version-and-registry-staleness","ambiguous-markers-never-overwritten","explicit-agents-create",
        "previous-template-upgrade-and-manual-edit-custody","release-1.3.1-upgrade-and-conflicts-lf",
        "release-1.3.1-upgrade-and-conflicts-crlf","linked-home-refused","hardlink-refused",
        "unowned-stage-preserved","installed-prompt-public-command-smoke"
    ]}))
}
