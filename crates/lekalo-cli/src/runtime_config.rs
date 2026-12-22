//! Thin CLI over the language-neutral runtime configuration service.
use clap::Subcommand;
use lekalo_core::runtime::{self, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Restore immutable package snapshots and verify the selected local executables.
    Restore {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },

    /// Create lekalo.yaml without executing or installing packages.
    Init {
        #[arg(long, default_value = "app")]
        component: String,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long, requires = "runtime")]
        target_version: Option<String>,
        #[arg(long = "rules")]
        rules: Vec<String>,
        #[arg(long, default_value = ".")]
        path: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Add one component to an existing or new lekalo.yaml without overwriting existing components.
    Add {
        /// Unique component name in lekalo.yaml.
        name: String,
        /// Source folder owned by this component, relative to the project root.
        #[arg(long)]
        path: String,
        /// Runtime package coordinate or exec:PROGRAM.
        #[arg(long)]
        runtime: String,
        /// Target language version negotiated with the selected runtime.
        #[arg(long)]
        target_version: Option<String>,
        /// Independently selected external contract-rules packages.
        #[arg(long = "rules")]
        rules: Vec<String>,
        /// Named SQL service declared under services in lekalo.yaml.
        #[arg(long, requires = "sql_dialect")]
        sql_service: Option<String>,
        /// SQL dialect bound to this component.
        #[arg(long, requires = "sql_service")]
        sql_dialect: Option<String>,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Inspect lekalo.yaml and lekalo.runtime.lock read-only without executing runtimes.
    Status {
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Resolve sources, negotiate APIs, and pin the selected composition.
    Lock {
        #[arg(long)]
        offline: bool,
        /// Add this host's OS and architecture to a shared platform lock.
        #[arg(long, conflicts_with = "offline")]
        platform: bool,
        /// Preview the resolved lock and dependency/permission diff without writing lekalo.runtime.lock.
        #[arg(long, conflicts_with = "offline")]
        dry_run: bool,
        /// Permit lock updates that widen runtime capabilities, operations, or transitive dependencies.
        #[arg(long, conflicts_with = "offline")]
        allow_escalation: bool,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Export a certified public fact to stdout for a dependent project.
    Export {
        #[arg(long)]
        component: String,
        #[arg(long)]
        package: String,
        #[arg(long)]
        rule: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Check source contracts with the locked runtime and rules, offline.
    Check {
        #[arg(long)]
        component: Option<String>,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
}

pub fn emit(result: Result<Value>, json_output: bool) -> u8 {
    crate::emit(runtime::outcome(result), json_output)
}

pub fn configured(project: Option<&str>) -> bool {
    let root = Path::new(project.unwrap_or("."));
    if std::fs::symlink_metadata(root.join(runtime::config::CONFIG)).is_err() {
        return false;
    }
    // A greenfield model has an empty editable component declaration until selection.
    !(root.join("lekalo/project.yaml").is_file()
        && runtime::load(root).is_ok_and(|c| c.components.is_empty() && c.services.is_empty()))
}

pub fn is_runtime_only(project: Option<&str>) -> bool {
    let root = Path::new(project.unwrap_or("."));
    std::fs::symlink_metadata(root.join("lekalo/project.yaml")).is_err()
        && std::fs::symlink_metadata(root.join(runtime::config::CONFIG)).is_ok()
}

pub fn status_report(prefix: &str, project: Option<&str>) -> lekalo_core::DomainResult {
    let root = match resolve_root(Path::new(project.unwrap_or("."))) {
        Ok(root) => root,
        Err(error) => return runtime::outcome(Err(error)),
    };
    let report = runtime::status(&root);
    let verdict = report["verdict"].as_str().unwrap_or("blocked");
    let lock_state = report["lockState"].as_str().unwrap_or("invalid");
    let components = report["components"]
        .as_array()
        .map_or(0, std::vec::Vec::len);
    let services = report["services"].as_array().map_or(0, std::vec::Vec::len);
    let human = format!(
        "{prefix} {verdict} : runtime lock {lock_state} ({components} components, {services} services)"
    );
    lekalo_core::DomainResult::receipt(
        serde_json::to_string_pretty(&report).expect("runtime status serializes"),
        human,
    )
}

pub(crate) fn resolve_root(project: &Path) -> Result<PathBuf> {
    std::fs::canonicalize(project).map_err(|_| runtime::error("project-missing"))
}

pub fn run(command: Command, json_output: bool) -> u8 {
    let project = match &command {
        Command::Restore { project }
        | Command::Init { project, .. }
        | Command::Add { project, .. }
        | Command::Status { project }
        | Command::Lock { project, .. }
        | Command::Export { project, .. }
        | Command::Check { project, .. } => project,
    };
    if let Command::Status { .. } = &command {
        return crate::emit(
            status_report("runtime status", project.to_str()),
            json_output,
        );
    }
    let root = match resolve_root(project) {
        Ok(root) => root,
        Err(error) => return emit(Err(error), json_output),
    };
    let result = match command {
        Command::Restore { .. } => {
            runtime::restore(&root).map(|lock| json!({"status":"valid","lock":lock}))
        }
        Command::Init {
            component,
            runtime: source,
            target_version,
            rules,
            path,
            ..
        } => runtime::init(&root, component, source, target_version, rules, path),
        Command::Add {
            name,
            path,
            runtime: source,
            target_version,
            rules,
            sql_service,
            sql_dialect,
            ..
        } => runtime::add_component(
            &root,
            name,
            path,
            source,
            target_version,
            rules,
            sql_service,
            sql_dialect,
        ),
        Command::Status { .. } => unreachable!(),
        Command::Lock {
            offline,
            platform,
            dry_run,
            allow_escalation,
            ..
        } => runtime::lock_with_options(
            &root,
            runtime::LockOptions {
                offline,
                per_platform: platform,
                dry_run,
                allow_escalation,
            },
        )
        .map(|outcome| {
            let mut report = json!({"status":"valid","lock":outcome.lock});
            if let Some(diff) = outcome.diff {
                report["diff"] = serde_json::to_value(diff).expect("lock diff serializes");
            }
            if dry_run {
                report["dryRun"] = json!(true);
            }
            report
        }),
        Command::Export {
            component,
            package,
            rule,
            ..
        } => runtime::export(&root, &component, &package, &rule),
        Command::Check { component, .. } => runtime::check(&root, component.as_deref()),
    };
    emit(result, json_output)
}
