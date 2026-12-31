use crate::foundation_format::copy_fixture;
use lekalo_contract_gates::{
    capture_for, check_status, checkout_binary, read_json_at, sha256, Result,
};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

#[path = "format_atomic_process.rs"]
mod process;

const FORMAT_TIMEOUT: Duration = Duration::from_secs(120);
const MODULE: &str = "lekalo/modules/scheduling/module.yaml";
const TRANSACTION_SCHEMA: &str = "lekalo/format-transaction/v0.8.0";
const FORMAT_HOME: &str = ".lekalo/cache/format";
const NONCANONICAL: &str = "seeds/noncanonical";
const CANONICAL: &str = "planner-canonical";

struct Suite {
    binary: PathBuf,
    fixtures: PathBuf,
    workspace: tempfile::TempDir,
    policy: String,
}

struct Project<'a> {
    suite: &'a Suite,
    path: PathBuf,
}

impl Suite {
    fn seed(&self, name: &str, family: &str) -> Result<Project<'_>> {
        let path = self.workspace.path().join(name);
        copy_fixture(&self.fixtures.join(family), &path)?;
        Ok(Project { suite: self, path })
    }

    fn golden(&self) -> Result<Vec<u8>> {
        Ok(fs::read(self.fixtures.join(CANONICAL).join(MODULE))?)
    }
}

impl Project<'_> {
    fn home(&self) -> PathBuf {
        self.path.join(FORMAT_HOME)
    }

    fn module(&self) -> PathBuf {
        self.path.join(MODULE)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(&self.suite.binary);
        command.current_dir(&self.path).args(args);
        command
    }

    fn run(&self, args: &[&str]) -> Result<Output> {
        capture_for(&mut self.command(args), 64 * 1024 * 1024, FORMAT_TIMEOUT)
    }

    fn expect(&self, args: &[&str], code: i32) -> Result<()> {
        check_status(&self.run(args)?, args, code)
    }

    fn diagnostic(&self, args: &[&str], code: i32, rule: &str) -> Result<()> {
        let output = self.run(args)?;
        check_status(&output, args, code)?;
        require_rule(&self.path, &output.stderr, rule)
    }

    fn plan(&self, backup: &[u8], replacement: &[u8], policy: &str) -> Result<PathBuf> {
        let before = format_digest(backup);
        let after = format_digest(replacement);
        let identity = [policy, MODULE, &before, &after].join("\x1f");
        let digest = format_digest(identity);
        let id = format!("{}-1", &digest[..47]);
        let home = self.home().join(&id);
        let backup_path = home.join("before/modules/scheduling/module.yaml");
        fs::create_dir_all(backup_path.parent().unwrap())?;
        fs::write(backup_path, backup)?;
        let manifest = serde_json::to_vec(&json!({
            "schema_version": TRANSACTION_SCHEMA,
            "plan_id": id,
            "policy_digest": policy,
            "files": [{"path":MODULE, "before_sha256":before, "after_sha256":after}]
        }))?;
        fs::write(home.join("manifest.json"), &manifest)?;
        let journal = json!({
            "schema_version":TRANSACTION_SCHEMA,
            "plan_id":id,
            "manifest_sha256":format_digest(manifest)
        });
        fs::write(home.join("journal.json"), format!("{journal}\n"))?;
        Ok(home)
    }

    fn plans(&self) -> Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        let entries = match fs::read_dir(self.home()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name() != "active.lock" && entry.file_name() != "temps" {
                paths.push(entry.path());
            }
        }
        paths.sort();
        Ok(paths)
    }

    fn journal(&self) -> Result<Option<PathBuf>> {
        Ok(self
            .plans()?
            .into_iter()
            .map(|path| path.join("journal.json"))
            .find(|path| path.is_file()))
    }

    fn recovery_finished(&self, home: &Path) -> Result<()> {
        require(
            !home.join("journal.json").try_exists()?,
            home,
            "recovery left the journal armed",
        )
    }

    fn module_matches(&self, expected: &[u8]) -> Result<()> {
        require_bytes(&self.module(), expected)
    }
}

fn format_digest(bytes: impl AsRef<[u8]>) -> String {
    sha256(bytes)["sha256:".len()..].to_owned()
}

fn require(condition: bool, path: &Path, message: &str) -> Result<()> {
    if !condition {
        return Err(format!("{}: {message}", path.display()).into());
    }
    Ok(())
}

fn require_bytes(path: &Path, expected: &[u8]) -> Result<()> {
    require(fs::read(path)? == expected, path, "unexpected file bytes")
}

fn require_rule(path: &Path, bytes: &[u8], rule: &str) -> Result<()> {
    require(
        String::from_utf8_lossy(bytes).contains(rule),
        path,
        &format!("missing diagnostic {rule}"),
    )
}

fn marked_module(comment: &str) -> Vec<u8> {
    format!(
        "# {comment}\n\"definitions\":\n  - \"description\": \"Slot scheduling module\"\n    \"id\": \"scheduling\"\n    \"kind\": \"module\"\n    \"version\": 1\n\"schema_version\": \"0.2.16\"\n"
    )
    .into_bytes()
}

fn foreign_files(suite: &Suite) -> Result<()> {
    let project = suite.seed("foreign-runtime", CANONICAL)?;
    let home = project.home();
    let unnamed = format!("{}-1/sentinel.txt", "a".repeat(47));
    let files = [
        "temps/user.lekalo-format-new",
        "temps/BAD.lekalo-format-new",
        "private-notes/sentinel.txt",
        &unnamed,
    ];
    let sentinel = b"USER-OWNED-SENTINEL\n";
    for relative in files {
        let file = home.join(relative);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, sentinel)?;
    }
    project.expect(&["format"], 0)?;
    for relative in files {
        require_bytes(&home.join(relative), sentinel)?;
    }
    Ok(())
}

fn blocked_readers(suite: &Suite) -> Result<()> {
    let blocked = suite.seed("blocked", CANONICAL)?;
    let journal = blocked.home().join("abc123/journal.json");
    let record = b"{\"schema_version\":\"lekalo/format-transaction/v0.8.0\",\"planId\":\"abc123\",\"manifestSha256\":\"x\"}\n";
    fs::create_dir_all(journal.parent().unwrap())?;
    fs::write(&journal, record)?;
    blocked.diagnostic(&["load"], 1, "format.recovery-required")?;
    blocked.diagnostic(&["format", "--check"], 1, "format.recovery-required")?;
    require(
        !blocked.run(&["format"])?.status.success(),
        &blocked.path,
        "apply bypassed an unrecognized journal",
    )?;
    require_bytes(&journal, record)
}

fn corrupt_journal(suite: &Suite) -> Result<()> {
    let corrupt = suite.seed("corrupt", CANONICAL)?;
    let journal = corrupt.home().join("bad00bad/journal.json");
    let record = b"{\"schema_version\":\"lekalo/format-transaction/v0.8.0\",\"planId\":\"bad00bad\",\"manifestSha256\":\"deadbeef\"}\n";
    fs::create_dir_all(journal.parent().unwrap())?;
    fs::write(&journal, record)?;
    corrupt.diagnostic(&["format"], 1, "format.recovery-required")?;
    require_bytes(&journal, record)
}

fn recover(suite: &Suite, name: &str, comment: &str, check_reader: bool) -> Result<()> {
    let project = suite.seed(name, NONCANONICAL)?;
    let before = fs::read(project.module())?;
    let after = marked_module(comment);
    fs::write(project.module(), &after)?;
    let home = project.plan(&before, &after, &suite.policy)?;
    if check_reader {
        project.expect(&["load"], 1)?;
    }
    project.expect(&["format"], 0)?;
    project.recovery_finished(&home)?;
    project.module_matches(&suite.golden()?)
}

fn incompatible_policy(suite: &Suite) -> Result<()> {
    let project = suite.seed("stale-policy", CANONICAL)?;
    let before = fs::read(project.module())?;
    let unsupported = format!("sha256:{}", "0".repeat(64));
    let home = project.plan(&before, &before, &unsupported)?;
    let journal = home.join("journal.json");
    let record = fs::read(&journal)?;
    project.diagnostic(&["format"], 1, "format.recovery-required")?;
    require_bytes(&journal, &record)?;
    project.module_matches(&before)?;
    fs::remove_dir_all(&home)?;

    let home = project.plan(&before, &before, &suite.policy)?;
    project.expect(&["format"], 0)?;
    project.recovery_finished(&home)
}

fn semantic_change(suite: &Suite) -> Result<()> {
    let project = suite.seed("forged-preimage", CANONICAL)?;
    let before = fs::read(project.module())?;
    let changed = b"# forged semantic edit\n\"definitions\":\n  - \"description\": \"FORGED SEMANTIC EDIT\"\n    \"id\": \"scheduling\"\n    \"kind\": \"module\"\n    \"version\": 1\n\"schema_version\": \"0.2.16\"\n";
    let home = project.plan(changed, &before, &suite.policy)?;
    let journal = home.join("journal.json");
    let record = fs::read(&journal)?;
    project.diagnostic(&["format"], 1, "format.recovery-required")?;
    require_bytes(&journal, &record)?;
    project.module_matches(&before)
}

fn stale_lock(suite: &Suite) -> Result<()> {
    let project = suite.seed("stale-lock", CANONICAL)?;
    fs::create_dir_all(project.home())?;
    let lock = project.home().join("active.lock");
    fs::write(&lock, "stale\n")?;
    project.expect(&["load"], 0)?;
    project.expect(&["format", "--check"], 0)?;
    project.expect(&["format"], 0)?;
    require(lock.is_file(), &lock, "ownership file was removed")?;
    project.expect(&["load"], 0)
}

#[cfg(target_os = "linux")]
fn live_lock(suite: &Suite) -> Result<()> {
    use std::fs::{File, TryLockError};
    use std::io::Write;

    let project = suite.seed("live-lock", NONCANONICAL)?;
    let before = fs::read(project.module())?;
    let after = marked_module("the live writer applied this");
    fs::write(project.module(), &after)?;
    let home = project.plan(&before, &after, &suite.policy)?;
    let lock = project.home().join("active.lock");
    let mut holder = File::create_new(&lock)?;
    holder.write_all(b"live formatter\n")?;
    holder.lock()?;
    let contender = File::open(&lock)?;
    require(
        matches!(contender.try_lock(), Err(TryLockError::WouldBlock)),
        &lock,
        "fixture did not establish the OS lock",
    )?;
    let output = project.run(&["format"])?;
    check_status(&output, &["format"], 3)?;
    require_rule(
        &project.path,
        &[output.stdout, output.stderr].concat(),
        "format.locked",
    )?;
    project.module_matches(&after)?;
    require(home.join("journal.json").is_file(), &home, "lost journal")?;
    drop(holder);
    contender.try_lock()?;
    drop(contender);
    project.expect(&["format"], 0)?;
    project.recovery_finished(&home)
}

fn committed_apply(suite: &Suite) -> Result<()> {
    fn check_governed_entries(path: &Path) -> Result<()> {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let filename = entry.file_name();
            let name = filename.to_string_lossy();
            require(
                !name.starts_with('.') && !name.contains("lekalo-format-new"),
                &entry.path(),
                "unexpected temporary entry in the governed tree",
            )?;
            if entry.file_type()?.is_dir() {
                check_governed_entries(&entry.path())?;
            }
        }
        Ok(())
    }

    let project = suite.seed("committed", NONCANONICAL)?;
    project.expect(&["format"], 0)?;
    let plans = project.plans()?;
    let [plan] = plans.as_slice() else {
        return Err(format!("{}: expected one committed plan", project.path.display()).into());
    };
    project.recovery_finished(plan)?;
    require(
        plan.join("manifest.json").is_file() && plan.join("before").is_dir(),
        plan,
        "committed rollback material was removed",
    )?;
    check_governed_entries(&project.path.join("lekalo"))?;
    let temps = project.home().join("temps");
    if temps.try_exists()? {
        require(
            fs::read_dir(&temps)?.next().is_none(),
            &temps,
            "orphaned rename temps after commit",
        )?;
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let binary = checkout_binary()?;
    require(binary.is_file(), &binary, "binary-missing")?;
    let policy = read_json_at(root, "contracts/format-policy.v0.8.0.json")?;
    let policy = policy["policyDigest"]
        .as_str()
        .ok_or("format policy has no policyDigest")?;
    let suite = Suite {
        binary,
        fixtures: root.join("tests/fixtures/format"),
        workspace: tempfile::Builder::new()
            .prefix("lekalo-format-atomic-")
            .tempdir()?,
        policy: policy.to_owned(),
    };
    foreign_files(&suite)?;
    blocked_readers(&suite)?;
    recover(
        &suite,
        "recover",
        "reformatted under the interrupted plan",
        false,
    )?;
    corrupt_journal(&suite)?;
    incompatible_policy(&suite)?;
    semantic_change(&suite)?;
    stale_lock(&suite)?;
    #[cfg(target_os = "linux")]
    live_lock(&suite)?;
    committed_apply(&suite)?;
    #[cfg(unix)]
    {
        process::readonly_rollback(&suite)?;
        recover(
            &suite,
            "incomplete-rollback",
            "a half-applied replacement",
            true,
        )?;
        process::concurrent_edit(&suite)?;
        process::unreadable_source(&suite)?;
    }
    process::interrupted_boundary_plan(&suite)?;
    let passed = 9 + usize::from(cfg!(target_os = "linux")) + 4 * usize::from(cfg!(unix));
    Ok(json!({"ok":true, "gate":"format-atomic", "passed":passed}))
}
