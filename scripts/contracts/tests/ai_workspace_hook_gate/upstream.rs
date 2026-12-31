use super::{
    repository, save, Result, Suite, CONSUMER, DOC, GROUP, LIMIT, PROJECT_WIDE, SIBLING, SOURCE,
    WRITE,
};
use lekalo_contract_gates::{capture, capture_with_input, check_status};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

const CONFIG: &str = ".ai-workspace.local.json";
const SCHEMA: &str = "contracts/target-protocol.schema.v0.3.2.json";
const STRANGER: &str = "unrelated-project";
const OUTSIDE: &str = "outside-project";
const SENSITIVE_NAMES: &[&str] = &["README", "package.json", "secrets.md"];
static READ_DENIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "(?i)Access denied|not shared|requires explicit opt-in|Invalid shared item|not found",
    )
    .unwrap()
});
static WRITE_DENIAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("(?i)denied|disabled|not (found|available)|unknown tool").unwrap());

struct Workspace<'a> {
    upstream: &'a Path,
    db: PathBuf,
    area: PathBuf,
    producer: PathBuf,
    consumer: PathBuf,
    sibling: PathBuf,
    stranger: PathBuf,
}

fn role(parent: &Path, slug: &str) -> Result<PathBuf> {
    let project = parent.join(slug);
    fs::create_dir(&project)?;
    save(
        &project.join(CONFIG),
        &json!({"ai_workspace_config_version":1,"name":slug,"slug":slug,
        "groups":[GROUP],"share":[],"notes":[]}),
    )?;
    fs::write(
        project.join("README.md"),
        format!("{slug} AUTO-SENTINEL must-stay-unshared\n"),
    )?;
    fs::write(
        project.join("package.json"),
        json!({"name":format!("@sentinel/{slug}"),"private":true}).to_string() + "\n",
    )?;
    fs::create_dir(project.join("private"))?;
    fs::write(
        project.join("private/secrets.md"),
        format!("{slug} PRIVATE-SENTINEL token=deadbeef\n"),
    )?;
    Ok(project)
}

struct Frame {
    value: Value,
}

impl Frame {
    fn error(&self) -> bool {
        !self.value["error"].is_null() || self.value["result"]["isError"] == true
    }

    fn text(&self) -> &str {
        self.value["result"]["content"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["type"] == "text")
            .and_then(|entry| entry["text"].as_str())
            .unwrap_or_default()
    }

    fn document(&self) -> Value {
        serde_json::from_str(self.text()).unwrap_or(Value::Null)
    }
}

impl<'a> Workspace<'a> {
    fn new(suite: &Suite, upstream: &'a Path) -> Result<Self> {
        let area = suite.area("upstream")?;
        let producer = role(&area, SOURCE)?;
        for file in [
            SCHEMA,
            DOC,
            "docs/adr/0025-target-protocol.md",
            "contracts/trace-manifest.schema.v0.2.16.json",
        ] {
            let dest = producer.join(file);
            fs::create_dir_all(dest.parent().unwrap())?;
            fs::copy(repository().join(file), dest)?;
        }
        let consumer = role(&area, CONSUMER)?;
        let sibling = role(&area, SIBLING)?;
        let stranger = role(&area, STRANGER)?;
        let db = area.join("workspace.db");
        let workspace = Self {
            upstream,
            db,
            area,
            producer,
            consumer,
            sibling,
            stranger,
        };
        for (root, slug) in [
            (&workspace.consumer, CONSUMER),
            (&workspace.sibling, SIBLING),
            (&workspace.stranger, STRANGER),
            (&workspace.producer, SOURCE),
        ] {
            workspace.init(root, slug, GROUP)?;
        }
        Ok(workspace)
    }

    fn command(&self, root: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(self.upstream);
        command
            .args(args)
            .current_dir(root)
            .env("AI_WORKSPACE_DB", &self.db)
            .env(PROJECT_WIDE, "0")
            .env(WRITE, "0");
        command
    }

    fn cli(&self, root: &Path, args: &[&str]) -> Result<()> {
        check_status(&capture(&mut self.command(root, args), LIMIT)?, args, 0)
    }

    fn init(&self, root: &Path, slug: &str, group: &str) -> Result<()> {
        self.cli(
            root,
            &[
                "--config", CONFIG, "init", "--name", slug, "--slug", slug, "--group", group,
            ],
        )
    }

    fn mcp(
        &self,
        root: &Path,
        scope: &str,
        value: &str,
        calls: &[(&str, Value)],
    ) -> Result<Vec<Frame>> {
        let wire = calls.iter().enumerate().map(|(index,(name,args))| {
            json!({"jsonrpc":"2.0","id":index+1,"method":"tools/call","params":{"name":name,"arguments":args}}).to_string()+"\n"
        }).collect::<String>();
        let output = capture_with_input(
            &mut self.command(root, &["serve", scope, value]),
            wire.as_bytes(),
            LIMIT,
            Duration::from_secs(30),
        )?;
        if output.stdout.is_empty() {
            check_status(&output, &["AI Workspace MCP"], 0)?;
        }
        let values = String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect::<Vec<_>>();
        calls
            .iter()
            .enumerate()
            .map(|(index, (name, _))| {
                values
                    .iter()
                    .find(|frame| frame["id"] == index + 1)
                    .cloned()
                    .map(|value| Frame { value })
                    .ok_or_else(|| format!("No MCP response for {name}").into())
            })
            .collect()
    }

    fn grouping(&self, calls: &[(&str, Value)]) -> Result<Vec<Frame>> {
        self.mcp(&self.consumer, "--group", GROUP, calls)
    }
}

fn no_sentinel_names(text: &str) {
    for name in SENSITIVE_NAMES {
        assert!(
            !text.contains(name),
            "private or unshared fixture name visible: {name}"
        );
    }
}

fn sharing(workspace: &Workspace<'_>) -> Result<Value> {
    let initial = workspace.grouping(&[
        ("workspace_context", json!({})),
        ("workspace_search", json!({"query":"AUTO-SENTINEL"})),
    ])?;
    assert!(!initial[0].error());
    no_sentinel_names(initial[0].text());
    assert!(initial[1].document().as_array().is_none_or(Vec::is_empty));
    workspace.cli(
        &workspace.producer,
        &[
            "--config",
            CONFIG,
            "share",
            SCHEMA,
            "--label",
            "Lekalo target protocol 0.3.2",
        ],
    )?;
    let context = workspace.grouping(&[("workspace_context", json!({}))])?;
    assert!(!context[0].error());
    assert!(context[0].text().contains("target-protocol.schema"));
    assert!(!context[0].text().contains("secrets.md"));
    let catalog = context[0].document();
    let projects = catalog["projects"]
        .as_array()
        .ok_or("Missing MCP projects")?;
    let schema = projects
        .iter()
        .flat_map(|project| project["shared_items"].as_array().into_iter().flatten())
        .find(|item| {
            item["path"]
                .as_str()
                .is_some_and(|path| path.ends_with(SCHEMA))
        })
        .ok_or("Missing shared protocol schema")?;
    let read = [("workspace_read", json!({"item_id":schema["id"]}))];
    let consumer = workspace.grouping(&read)?;
    assert!(!consumer[0].error());
    assert_eq!(
        consumer[0].text().as_bytes(),
        fs::read(workspace.producer.join(SCHEMA))?
    );
    let stranger = workspace.mcp(&workspace.stranger, "--group", GROUP, &read)?;
    assert!(!stranger[0].error());
    assert_eq!(stranger[0].text(), consumer[0].text());
    let single = workspace.mcp(&workspace.consumer, "--project", CONSUMER, &read)?;
    assert!(
        single[0].error() || READ_DENIAL.is_match(single[0].text()),
        "single-project read exposed a core share"
    );
    let outside = role(&workspace.area, OUTSIDE)?;
    workspace.init(&outside, OUTSIDE, "other-dev")?;
    let other = workspace.mcp(&outside, "--group", "other-dev", &read)?;
    assert!(
        other[0].error() || other[0].text().is_empty() || READ_DENIAL.is_match(other[0].text()),
        "wrong-group read exposed a core share"
    );
    let producer = projects
        .iter()
        .find(|project| project["slug"] == SOURCE)
        .ok_or("Core project missing from workspace")?;
    assert!(producer["id"].is_i64());
    Ok(producer["id"].clone())
}

fn project_scope(workspace: &Workspace<'_>, producer_id: &Value) -> Result<()> {
    let results = workspace.grouping(&[
        ("project_tree", json!({"project_id":producer_id})),
        (
            "project_file_write",
            json!({"project_id":producer_id,"path":"pwned.txt","content":"no"}),
        ),
        (
            "project_grep",
            json!({"project_id":producer_id,"pattern":"lekalo/target"}),
        ),
        (
            "project_grep",
            json!({"project_id":producer_id,"pattern":"AUTO-SENTINEL"}),
        ),
    ])?;
    assert!(!results[0].error());
    assert!(results[0].text().contains("target-protocol.schema"));
    no_sentinel_names(results[0].text());
    assert!(results[1].error() || WRITE_DENIAL.is_match(results[1].text()));
    assert!(!workspace.producer.join("pwned.txt").exists());
    assert!(!results[2].error() && !results[2].text().is_empty());
    assert!(!results[3].text().contains("AUTO-SENTINEL"));
    Ok(())
}

fn delivery(suite: &Suite, workspace: &Workspace<'_>) -> Result<()> {
    for (root, slug) in [
        (&workspace.consumer, CONSUMER),
        (&workspace.sibling, SIBLING),
    ] {
        workspace.cli(
            root,
            &[
                "link",
                "add",
                slug,
                SOURCE,
                "--kind",
                "depends_on",
                "--label",
                "target-protocol",
            ],
        )?;
    }
    let outbox = workspace.area.join("outbox");
    let args = suite.send(&outbox, &workspace.db, workspace.upstream, true);
    let (result, _) = suite.hook(&workspace.consumer, &args, &[], 0)?;
    assert_eq!(result["state"], "delivered");
    assert_eq!(result["eventKind"], "protocol-change");
    assert_eq!(result["affectedRoles"], json!([SIBLING, CONSUMER]));
    assert_eq!(result["policyAdmitted"], false);
    let events = workspace.grouping(&[("workspace_events", json!({}))])?;
    assert!(!events[0].error());
    let list = events[0].document();
    let list = list.as_array().ok_or("Events list missing")?;
    let event = list
        .iter()
        .find(|event| {
            event["kind"] == "service_changed"
                && event["title"]
                    .as_str()
                    .is_some_and(|title| title.contains("Lekalo"))
        })
        .ok_or("Service change event missing from upstream")?;
    let details =
        workspace.grouping(&[("workspace_event_details", json!({"event_id":event["id"]}))])?;
    assert!(!details[0].error());
    let details = details[0].document();
    let targets = details["affected_services"]
        .as_array()
        .ok_or("Event targets missing")?;
    let mut linked = targets
        .iter()
        .filter(|target| target["relation_kind"] == "linked_service")
        .filter_map(|target| target["project"].as_str())
        .collect::<Vec<_>>();
    linked.sort();
    assert_eq!(linked, [SIBLING, CONSUMER]);
    assert!(targets.iter().all(|target| target["project"] != STRANGER));
    let (repeat, _) = suite.hook(&workspace.consumer, &args, &[], 0)?;
    assert_eq!(repeat["state"], "delivered");
    let after = workspace.grouping(&[("workspace_events", json!({}))])?;
    assert_eq!(after[0].document().as_array().unwrap().len(), list.len());
    Ok(())
}

pub(super) fn verify(suite: &Suite, upstream: &Path) -> Result<()> {
    let workspace = Workspace::new(suite, upstream)?;
    let producer_id = sharing(&workspace)?;
    project_scope(&workspace, &producer_id)?;
    delivery(suite, &workspace)
}
