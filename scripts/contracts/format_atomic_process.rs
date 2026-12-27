use super::{require, Project, Suite, FORMAT_TIMEOUT, NONCANONICAL};
use lekalo_contract_gates::Result;
use std::fs::{self, File};
use std::path::Path;
use std::process::{Child, Stdio};
use std::thread;
use std::time::{Duration, Instant};

struct Formatting {
    child: Child,
}

impl Formatting {
    fn start(project: &Project<'_>, output: Option<&File>) -> Result<Self> {
        let mut command = project.command(&["format"]);
        command.stdin(Stdio::null());
        if let Some(output) = output {
            command
                .stdout(output.try_clone()?)
                .stderr(output.try_clone()?);
        } else {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
        Ok(Self {
            child: command.spawn()?,
        })
    }

    fn observe_replacement(
        &mut self,
        project: &Project<'_>,
        module: &Path,
        original: &[u8],
    ) -> Result<()> {
        let deadline = Instant::now() + FORMAT_TIMEOUT;
        while Instant::now() < deadline {
            if self.child.try_wait()?.is_some() {
                return Err(
                    format!("{}: formatter exited before the probe", module.display()).into(),
                );
            }
            if fs::read(module)? != original && project.journal()?.is_some() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err(format!(
            "{}: timed out waiting for the replaced prefix",
            module.display()
        )
        .into())
    }

    fn interrupt(&mut self) -> Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }

    #[cfg(unix)]
    fn expect_conflict(&mut self, project: &Project<'_>, mut output: File) -> Result<()> {
        use super::require_rule;
        use std::io::{Read, Seek};
        use wait_timeout::ChildExt;

        let status = self.child.wait_timeout(FORMAT_TIMEOUT)?;
        output.rewind()?;
        let mut bytes = Vec::new();
        output.take(64 * 1024 * 1024).read_to_end(&mut bytes)?;
        require(
            status.and_then(|status| status.code()) == Some(3),
            &project.path,
            &format!(
                "expected source conflict (exit 3), got {status:?}\n{}",
                String::from_utf8_lossy(&bytes)
            ),
        )?;
        require_rule(&project.path, &bytes, "format.source-changed")
    }
}

impl Drop for Formatting {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn seed_modules(
    project: &Project<'_>,
    count: usize,
    describe: impl Fn(usize) -> (String, String, String),
) -> Result<()> {
    for index in 0..count {
        let (directory, id, description) = describe(index);
        let module = project.path.join("lekalo/modules").join(directory);
        fs::create_dir_all(&module)?;
        fs::write(
            module.join("module.yaml"),
            format!("schema_version: '0.2.16'\ndefinitions:\n  - id: {id}\n    kind: module\n    version: 1\n    description: {description}\n"),
        )?;
    }
    Ok(())
}

#[cfg(unix)]
mod rollback {
    use super::{seed_modules, Formatting, Project, Suite, NONCANONICAL};
    use crate::foundation_format_atomic::{require, require_bytes, MODULE};
    use lekalo_contract_gates::Result;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    const PLANNER: &str = "lekalo/modules/planner/module.yaml";
    const SCHEDULING: &str = "lekalo/modules/scheduling";

    struct PermissionGuard {
        path: PathBuf,
        original: fs::Permissions,
    }

    impl PermissionGuard {
        fn restrict(path: &Path, mode: u32) -> Result<Self> {
            let original = fs::metadata(path)?.permissions();
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
            Ok(Self {
                path: path.to_owned(),
                original,
            })
        }

        fn restore(&self) -> Result<()> {
            fs::set_permissions(&self.path, self.original.clone())?;
            Ok(())
        }
    }

    impl Drop for PermissionGuard {
        fn drop(&mut self) {
            let _ = self.restore();
        }
    }

    fn transactional_window(project: &Project<'_>) -> Result<()> {
        // These files sort between the planner replacement and scheduling.
        seed_modules(project, 200, |index| {
            let id = format!("q{index:03}");
            (id.clone(), id.clone(), format!("window module {id}"))
        })
    }

    fn retained_journal(project: &Project<'_>) -> Result<PathBuf> {
        let plans = project.plans()?;
        let [plan] = plans.as_slice() else {
            return Err(
                format!("{}: expected one interrupted plan", project.path.display()).into(),
            );
        };
        let journal = plan.join("journal.json");
        require(journal.is_file(), &journal, "rollback cleared the journal")?;
        project.expect(&["load"], 1)?;
        Ok(plan.clone())
    }

    pub(crate) fn readonly_rollback(suite: &Suite) -> Result<()> {
        let project = suite.seed("readonly", NONCANONICAL)?;
        let sources = [
            MODULE,
            PLANNER,
            "lekalo/modules/planner/entities.yaml",
            "lekalo/modules/planner/scenarios.yaml",
            "lekalo/project.yaml",
        ];
        let original = sources
            .iter()
            .map(|path| fs::read(project.path.join(path)))
            .collect::<std::io::Result<Vec<_>>>()?;
        project.expect(&["format", "--check", "--json"], 3)?;
        let _readonly = PermissionGuard::restrict(&project.path.join(SCHEDULING), 0o555)?;
        project.diagnostic(&["format"], 1, "format.write-failed")?;
        for (path, expected) in sources.iter().zip(original) {
            require_bytes(&project.path.join(path), &expected)?;
        }
        project.expect(&["load"], 0)
    }

    pub(crate) fn concurrent_edit(suite: &Suite) -> Result<()> {
        let project = suite.seed("race-edit", NONCANONICAL)?;
        transactional_window(&project)?;
        let planner = project.path.join(PLANNER);
        let original = fs::read(&planner)?;
        let _readonly = PermissionGuard::restrict(&project.path.join(SCHEDULING), 0o555)?;
        let output = tempfile::tempfile()?;
        let mut formatter = Formatting::start(&project, Some(&output))?;
        formatter.observe_replacement(&project, &planner, &original)?;
        let edit = b"USER EDIT DURING TRANSACTION\n";
        fs::write(&planner, edit)?;
        formatter.expect_conflict(&project, output)?;
        require_bytes(&planner, edit)?;
        retained_journal(&project)?;
        Ok(())
    }

    pub(crate) fn unreadable_source(suite: &Suite) -> Result<()> {
        let project = suite.seed("phase4-unreadable", NONCANONICAL)?;
        transactional_window(&project)?;
        let planner = project.path.join(PLANNER);
        let original_planner = fs::read(&planner)?;
        let original_scheduling = fs::read(project.module())?;
        let output = tempfile::tempfile()?;
        // Restore source permissions before the disposable tree is removed, even
        // if the child exits early or the conflict check fails.
        let mut formatter = Formatting::start(&project, Some(&output))?;
        formatter.observe_replacement(&project, &planner, &original_planner)?;
        let edit = b"USER EDIT UNDER UNREADABLE\n";
        fs::write(project.module(), edit)?;
        let unreadable = PermissionGuard::restrict(&project.module(), 0o000)?;
        formatter.expect_conflict(&project, output)?;
        unreadable.restore()?;
        project.module_matches(edit)?;
        require_bytes(&planner, &original_planner)?;
        let home = retained_journal(&project)?;
        fs::write(project.module(), original_scheduling)?;
        project.expect(&["format"], 0)?;
        project.recovery_finished(&home)?;
        project.module_matches(&suite.golden()?)?;
        project.expect(&["format", "--check"], 0)
    }
}

#[cfg(unix)]
pub(super) use rollback::{concurrent_edit, readonly_rollback, unreadable_source};

pub(super) fn interrupted_boundary_plan(suite: &Suite) -> Result<()> {
    let project = suite.seed("boundary-crash", NONCANONICAL)?;
    let long_tail = "x".repeat(60);
    seed_modules(&project, 950, |index| {
        (
            format!("g{index:03}{long_tail}"),
            format!("m{index:04}"),
            "boundary module".into(),
        )
    })?;
    project.expect(&["format", "--check", "--json"], 3)?;
    let module = project
        .path
        .join(format!("lekalo/modules/g000{long_tail}/module.yaml"));
    let original = fs::read(&module)?;
    let mut formatter = Formatting::start(&project, None)?;
    formatter.observe_replacement(&project, &module, &original)?;
    formatter.interrupt()?;
    let journal = project
        .journal()?
        .ok_or("the interrupted formatter left no journal")?;
    let manifest = journal.with_file_name("manifest.json");
    let limit = 256 * 1024;
    require(
        fs::metadata(&manifest)?.len() <= limit,
        &manifest,
        "interrupted manifest exceeds the reader bound",
    )?;
    project.expect(&["load"], 1)?;
    project.expect(&["format"], 0)?;
    require(
        project.journal()?.is_none(),
        &journal,
        "journal survived recovery",
    )?;
    project.expect(&["format", "--check"], 0)?;
    for plan in project.plans()? {
        let manifest = plan.join("manifest.json");
        if manifest.try_exists()? {
            require(
                fs::metadata(&manifest)?.len() <= limit,
                &manifest,
                "emitted manifest exceeds the reader bound",
            )?;
        }
    }
    Ok(())
}
