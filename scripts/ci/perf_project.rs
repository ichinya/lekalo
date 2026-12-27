use crate::perf_output::write;
use lekalo_ci::external_cache::physical;
use lekalo_ci::Result;
use serde::Serialize;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

pub const ORCHESTRATION_ENTRY: &str = "adapters/node-typescript/node-adapter.json";

#[derive(Serialize)]
pub struct Project {
    pub id: String,
    pub source: &'static str,
    pub symbol: &'static str,
    #[serde(skip)]
    pub template: PathBuf,
    #[serde(rename = "yamlFiles")]
    pub yaml_files: usize,
    #[serde(rename = "yamlBytes")]
    pub yaml_bytes: u64,
}

pub fn copy_tree(source: &Path, target: &Path) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = target.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            fs::create_dir(&path)?;
            copy_tree(&entry.path(), &path)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), path)?;
        } else {
            return Err(format!(
                "benchmark fixture requires regular files: {}",
                entry.path().display()
            )
            .into());
        }
    }
    Ok(())
}

pub fn count_yaml(directory: &Path) -> Result<(usize, u64)> {
    let mut count = 0;
    let mut size = 0;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            let (files, bytes) = count_yaml(&entry.path())?;
            count += files;
            size += bytes;
        } else if entry
            .path()
            .extension()
            .is_some_and(|ext| ext == "yaml" || ext == "yml")
        {
            count += 1;
            size += entry.metadata()?.len();
        }
    }
    Ok((count, size))
}

fn manifest(project: &Path, name: &str) -> Result<()> {
    let path = project.join("package.json");
    if !path.try_exists()? {
        let content = serde_json::to_string_pretty(
            &json!({"name": name, "version": "1.0.0", "private": true}),
        )?;
        write(&path, &format!("{content}\n"))?;
    }
    Ok(())
}

pub fn stage(repository: &Path, work: &Path, id: &str) -> Result<Project> {
    let target = work.join(format!("template-{id}"));
    let (source, symbol) = match id {
        "small" => ("examples/planner-shared", "planner.task"),
        "medium" => ("tests/fixtures/inspect/planner", "planner.task"),
        "large" => ("synthetic:20m-141f", "mod_10.item"),
        _ => return Err(format!("Unknown project id: {id}").into()),
    };
    fs::create_dir(&target)?;
    match id {
        "small" => {
            copy_tree(&repository.join(source), &target)?;
            manifest(&target, "planner")?;
            write(&target.join("src/planner.ts"), SMALL_SOURCE)?;
        }
        "medium" => {
            copy_tree(&repository.join(source), &target)?;
            manifest(&target, "planner")?;
            write(&target.join("src/planner.ts"), MEDIUM_SOURCE)?;
            write(
                &target.join("src/notify.ts"),
                "export class User { constructor(public id: string) {} }\n",
            )?;
        }
        _ => generate_large(&target, 20)?,
    }
    let entry = target.join(ORCHESTRATION_ENTRY);
    fs::create_dir_all(entry.parent().unwrap())?;
    fs::copy(
        repository
            .join("tests/fixtures/orchestration/project")
            .join(ORCHESTRATION_ENTRY),
        entry,
    )?;
    if target.join(".lekalo").try_exists()? {
        fs::remove_dir_all(target.join(".lekalo"))?;
    }
    if target.join("lekalo.lock.json").try_exists()? {
        fs::remove_file(target.join("lekalo.lock.json"))?;
    }
    let (yaml_files, yaml_bytes) = count_yaml(&target.join("lekalo"))?;
    Ok(Project {
        id: id.into(),
        source,
        symbol,
        template: physical(&target)?,
        yaml_files,
        yaml_bytes,
    })
}

pub fn generate_large(target: &Path, modules: usize) -> Result<()> {
    write(
        &target.join("lekalo/project.yaml"),
        &LARGE_PROJECT.replace("@MODULE_COUNT@", &modules.to_string()),
    )?;
    manifest(target, "mod_00")?;
    for index in 0..modules {
        let module = format!("mod_{index:02}");
        let mut imports = String::new();
        let mut root = "";
        let mut parent = String::new();
        let mut reads = String::new();
        if index > 0 {
            let previous = format!("mod_{:02}", index - 1);
            imports.push_str("    imports:\n      - \"mod_00\"\n");
            if index > 1 {
                imports.push_str(&format!("      - \"{previous}\"\n"));
            }
            root = "      - name: tenant_id\n        type: \"mod_00.item_id\"\n        required: true\n";
            parent = format!("      - name: parent_ref\n        type: \"{previous}.item_id?\"\n");
            reads = format!("      - \"{previous}.item\"\n");
        }
        let directory = target.join("lekalo/modules").join(&module);
        for (name, template) in MODULE_DOCUMENTS {
            let text = template.replace("@MODULE@", &module);
            let text = match *name {
                "module.yaml" => text.replace("@IMPORTS@", &imports),
                "entities.yaml" => text.replace("@ROOT@", root).replace("@PARENT@", &parent),
                "queries.yaml" => text.replace("@READS@", &reads),
                _ => text,
            };
            write(&directory.join(name), &text)?;
        }
        write(
            &target.join("src").join(format!("{module}.ts")),
            &LARGE_SOURCE.replace("@INDEX@", &format!("{index:02}")),
        )?;
    }
    Ok(())
}

const SMALL_SOURCE: &str = r#"export type TaskId = string;
export class Task { constructor(public id: string, public title: string) {} }
export function createTask(id: string, title: string) { return new Task(id, title); }
"#;
const MEDIUM_SOURCE: &str = r#"export type TaskId = string;
export enum TaskState { Backlog = "backlog", Focused = "focused", Done = "done" }
export interface DueWindow { from: string; to: string; }
export class Task { constructor(public id: string, public title: string) {} }
export function focusTask(id: string) { return id; }
export function archiveTask(id: string) { return id; }
"#;

const LARGE_PROJECT: &str = r#"schema_version: "0.2.16"
definitions:
  - id: synth_large
    kind: project
    version: 1
    description: "Deterministic synthetic benchmark project (@MODULE_COUNT@ modules)"
    derived_from:
      - "BENCH-REQ-001"
      - "BENCH-REQ-002"
"#;

const LARGE_SOURCE: &str = r#"export type ItemId@INDEX@ = string;
export interface Metadata@INDEX@ { label: string; tag?: string; }
export enum State@INDEX@ { Draft = "draft", Active = "active", Archived = "archived" }
export class Item@INDEX@ { constructor(public itemId: string, public label: string) {} }
export function createItem@INDEX@(id: string, label: string) { return new Item@INDEX@(id, label); }
export function archiveItem@INDEX@(id: string) { return id; }
"#;

const MODULE_DOCUMENTS: &[(&str, &str)] = &[
    (
        "module.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@
    kind: module
    version: 1
    description: "Synthetic module @MODULE@"
@IMPORTS@"#,
    ),
    (
        "entities.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@.item_id
    kind: scalar
    version: 1
    description: "Identifier for @MODULE@ items"
    base: uuid
    visibility: project
  - id: @MODULE@.label
    kind: scalar
    version: 1
    description: "Short display label in @MODULE@"
    base: string
    visibility: project
  - id: @MODULE@.state
    kind: enum
    version: 1
    description: "Lifecycle state in @MODULE@"
    visibility: project
    values:
      - value: draft
        description: "Initial state"
      - value: active
        description: "Active state"
      - value: archived
        description: "Archived state"
  - id: @MODULE@.metadata
    kind: value-object
    version: 1
    description: "Structured metadata in @MODULE@"
    fields:
      - name: label
        type: "@MODULE@.label"
        required: true
      - name: tag
        type: "@MODULE@.label?"
  - id: @MODULE@.item
    kind: entity
    version: 1
    description: "Primary domain entity of @MODULE@"
    visibility: project
    fields:
      - name: item_id
        type: "@MODULE@.item_id"
        required: true
      - name: label
        type: "@MODULE@.label"
        required: true
      - name: state
        type: "@MODULE@.state"
        required: true
      - name: meta
        type: "@MODULE@.metadata?"
@ROOT@@PARENT@    identity:
      - item_id
  - id: @MODULE@.record
    kind: entity
    version: 1
    description: "Audit record entity of @MODULE@"
    fields:
      - name: record_id
        type: "@MODULE@.item_id"
        required: true
      - name: subject_id
        type: "@MODULE@.item_id"
        required: true
      - name: summary
        type: "@MODULE@.label"
        required: true
    identity:
      - record_id
"#,
    ),
    (
        "commands.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@.create_item_effect
    kind: effect
    version: 1
    description: "Create item in @MODULE@"
    operation: create
    entity: "@MODULE@.item"
    emits:
      - "@MODULE@.item_created"
  - id: @MODULE@.update_item_effect
    kind: effect
    version: 1
    description: "Update item in @MODULE@"
    operation: update
    entity: "@MODULE@.item"
  - id: @MODULE@.archive_item_effect
    kind: effect
    version: 1
    description: "Archive item in @MODULE@"
    operation: delete
    entity: "@MODULE@.item"
    emits:
      - "@MODULE@.item_archived"
  - id: @MODULE@.create_item
    kind: command
    version: 1
    description: "Create one item in @MODULE@"
    derived_from:
      - "BENCH-REQ-001"
    input:
      - name: item_id
        type: "@MODULE@.item_id"
        required: true
      - name: label
        type: "@MODULE@.label"
        required: true
    effects:
      - "@MODULE@.create_item_effect"
  - id: @MODULE@.update_item
    kind: command
    version: 1
    description: "Update item label in @MODULE@"
    input:
      - name: item_id
        type: "@MODULE@.item_id"
        required: true
      - name: label
        type: "@MODULE@.label"
        required: true
    effects:
      - "@MODULE@.update_item_effect"
  - id: @MODULE@.archive_item
    kind: command
    version: 1
    description: "Archive item in @MODULE@"
    input:
      - name: item_id
        type: "@MODULE@.item_id"
        required: true
    effects:
      - "@MODULE@.archive_item_effect"
"#,
    ),
    (
        "queries.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@.get_state
    kind: query
    version: 1
    description: "Read current state in @MODULE@"
    reads:
      - "@MODULE@.item"
    returns:
      ref: "@MODULE@.state"
  - id: @MODULE@.list_items
    kind: query
    version: 1
    description: "List items in @MODULE@"
    reads:
      - "@MODULE@.item"
@READS@    returns:
      list:
        ref: "@MODULE@.item"
"#,
    ),
    (
        "events.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@.item_created
    kind: event
    version: 1
    description: "Emitted when @MODULE@.item is created"
    payload:
      - name: item_id
        type: "@MODULE@.item_id"
        required: true
      - name: label
        type: "@MODULE@.label"
  - id: @MODULE@.item_archived
    kind: event
    version: 1
    description: "Emitted when @MODULE@.item is archived"
    payload:
      - name: item_id
        type: "@MODULE@.item_id"
        required: true
"#,
    ),
    (
        "policies.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@.deny_bulk_archive
    kind: policy
    version: 1
    description: "Prevent unapproved archive in @MODULE@"
    applies_to:
      - "@MODULE@.archive_item"
    decision: deny
"#,
    ),
    (
        "scenarios.yaml",
        r#"schema_version: "0.2.16"
definitions:
  - id: @MODULE@.create_flow
    kind: scenario
    version: 1
    description: "Creation scenario for @MODULE@"
    summary: "Creating a @MODULE@ item emits item_created."
    covers:
      - "@MODULE@.create_item"
      - "@MODULE@.item_created"
"#,
    ),
];
