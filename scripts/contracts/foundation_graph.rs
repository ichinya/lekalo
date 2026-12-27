use crate::{canonical, fixtures, schema_names};
use lekalo_contract_gates::{capture_for, read_json, repository, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

const BASE: &str = "lekalo/graph/v0.2.16";
const SUCCESSOR: &str = "lekalo/graph/v0.8.0";
const GOLDENS: &str = "tests/fixtures/graph/golden";
const EXPORTS: &[(&str, &str)] = &[
    ("planner.graph.json", "tests/fixtures/graph/planner"),
    (
        "tasklinks.graph.json",
        "tests/fixtures/task-external-links/project",
    ),
];
pub(super) const NODE_KINDS: &[&str] = &[
    "project",
    "module",
    "type",
    "entity",
    "operation",
    "policy",
    "event",
    "effect",
    "endpoint",
    "scenario",
    "target-binding",
    "requirement",
];
pub(super) const RELATIONS: &[&str] = &[
    "requires",
    "references",
    "accepts",
    "returns",
    "reads",
    "writes",
    "emits",
    "authorizes",
    "exposes",
    "implements",
    "verifies",
    "derived_from",
];

fn collect_roles<'a>(schema: &'a Value, roles: &mut BTreeSet<&'a str>) {
    if let Some(array) = schema.as_array() {
        for child in array {
            collect_roles(child, roles);
        }
    } else if let Some(fields) = schema.as_object() {
        if let Some(items) = schema["enum"].as_array() {
            if items.iter().any(|role| role == "derived-from") {
                roles.extend(items.iter().filter_map(Value::as_str));
            }
        }
        for child in fields.values() {
            collect_roles(child, roles);
        }
    }
}

fn provenance_roles() -> Result<()> {
    let base = read_json("contracts/graph.schema.v0.2.16.json")?;
    let successor = read_json("contracts/graph.schema.v0.8.0.json")?;
    let mut before = BTreeSet::new();
    let mut after = BTreeSet::new();
    collect_roles(&base, &mut before);
    collect_roles(&successor, &mut after);
    assert!(!before.is_empty(), "missing predecessor provenance roles");
    assert!(
        !before.contains("entity-relation-target"),
        "predecessor gained a successor role"
    );
    assert!(
        before.is_subset(&after),
        "successor dropped a provenance role"
    );
    assert!(
        after.contains("entity-relation-target"),
        "successor lacks the entity relation target role"
    );
    Ok(())
}

fn text(field: &Value) -> &str {
    field.as_str().unwrap()
}

fn rank(value: &Value, options: &[&str]) -> usize {
    options.iter().position(|choice| value == *choice).unwrap()
}

fn check_graph(name: &str, graph: &Value) -> (usize, usize) {
    let nodes = graph["nodes"].as_array().unwrap();
    let edges = graph["edges"].as_array().unwrap();
    assert_eq!(graph["metadata"]["nodeCount"], nodes.len(), "{name}");
    assert_eq!(graph["metadata"]["edgeCount"], edges.len(), "{name}");
    let ids: BTreeSet<_> = nodes.iter().map(|node| text(&node["id"])).collect();
    assert_eq!(ids.len(), nodes.len(), "{name}: repeated node ID");
    let ordered = nodes.iter().map(|node| {
        let id = text(&node["id"]);
        (
            rank(&node["kind"], NODE_KINDS),
            node["module"].as_str().unwrap_or_default(),
            id.split_once(':').map_or(id, |(_, local)| local),
        )
    });
    assert!(ordered.is_sorted(), "{name}: node order");
    assert!(
        edges
            .iter()
            .map(|edge| (
                text(&edge["from"]),
                text(&edge["to"]),
                rank(&edge["relation"], RELATIONS),
                edge["occurrence"].as_u64().unwrap(),
            ))
            .is_sorted(),
        "{name}: edge order"
    );
    for node in nodes {
        let typed = matches!(node["kind"].as_str(), Some("type" | "operation"));
        assert_eq!(
            node.get("subkind").is_some(),
            typed,
            "{name}: subkind for {}",
            node["id"]
        );
    }
    for edge in edges {
        assert!(
            ids.contains(text(&edge["from"])) && ids.contains(text(&edge["to"])),
            "{name}: unknown edge endpoint"
        );
        if edge["provenance"].get("referenceRole").is_some() {
            assert_eq!(
                edge["confidence"], "canonical",
                "{name}: reference role requires canonical confidence"
            );
        }
    }
    for relation in ["requires", "derived_from"] {
        assert_acyclic(name, relation, &ids, edges);
    }
    (nodes.len(), edges.len())
}

// Kahn's topological pass catches both self-loops and multi-node cycles.
fn assert_acyclic(name: &str, relation: &str, ids: &BTreeSet<&str>, edges: &[Value]) {
    let mut outgoing: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut indegree: BTreeMap<&str, usize> = ids.iter().map(|&id| (id, 0)).collect();
    for edge in edges.iter().filter(|edge| edge["relation"] == relation) {
        let from = text(&edge["from"]);
        let to = text(&edge["to"]);
        outgoing.entry(from).or_default().push(to);
        *indegree.get_mut(to).unwrap() += 1;
    }
    let mut ready: VecDeque<_> = indegree
        .iter()
        .filter(|(_, &incoming)| incoming == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut visited = 0;
    while let Some(node) = ready.pop_front() {
        visited += 1;
        if let Some(successors) = outgoing.get(node) {
            for successor in successors {
                let incoming = indegree.get_mut(successor).unwrap();
                *incoming -= 1;
                if *incoming == 0 {
                    ready.push_back(successor);
                }
            }
        }
    }
    assert_eq!(visited, ids.len(), "{name}: {relation} cycle");
}

fn binary() -> Result<Option<PathBuf>> {
    let target = repository().join("target/debug");
    let configured = env::var_os("LEKALO_BIN")
        .filter(|bin| !bin.is_empty())
        .map(std::path::absolute)
        .transpose()?;
    Ok(configured
        .into_iter()
        .chain([target.join("lekalo"), target.join("lekalo.exe")])
        .find(|path| path.is_file()))
}

fn check_exports(require_binary: bool) -> Result<usize> {
    let Some(binary) = binary()? else {
        return if require_binary {
            Err("build the CLI or set LEKALO_BIN before graph live export verification".into())
        } else {
            Ok(0)
        };
    };
    for (name, project) in EXPORTS {
        let dir = repository().join(project);
        let export = || -> Result<Vec<u8>> {
            let output = capture_for(
                Command::new(&binary).current_dir(&dir).args([
                    "--no-cache",
                    "--json",
                    "graph",
                    "export",
                    "--project",
                    ".",
                ]),
                32 * 1024 * 1024,
                Duration::from_secs(120),
            )?;
            if !output.status.success() {
                let stderr = &output.stderr[..output.stderr.len().min(400)];
                return Err(
                    format!("{name}: export failed: {}", String::from_utf8_lossy(stderr)).into(),
                );
            }
            Ok(output.stdout)
        };
        let first = export()?;
        assert_eq!(first, export()?, "{name}: export differs between runs");
        let envelope: Value = serde_json::from_slice(&first)?;
        assert_eq!(envelope["status"], "valid", "{name}: export status");
        let pinned = fs::read_to_string(repository().join(GOLDENS).join(name))?;
        assert!(
            canonical(&envelope["graph"]) == pinned,
            "{name}: pinned golden differs from the canonical export of {project}"
        );
    }
    Ok(EXPORTS.len())
}

pub fn verify(require_binary: bool) -> Result<Value> {
    let contracts = schema_names(&[
        (BASE, "graph.schema.v0.2.16.json"),
        (SUCCESSOR, "graph.schema.v0.8.0.json"),
    ])?;
    provenance_roles()?;
    let goldens = fixtures(GOLDENS)?
        .into_iter()
        .filter(|name| name.ends_with(".json"))
        .collect::<BTreeSet<_>>();
    let expected: BTreeSet<_> = EXPORTS.iter().map(|&(name, _)| name.to_owned()).collect();
    assert_eq!(
        goldens, expected,
        "every graph golden must have a live fixture"
    );
    let (mut nodes, mut edges) = (0, 0);
    for name in &goldens {
        let graph = read_json(&format!("{GOLDENS}/{name}"))?;
        contracts.validate(text(&graph["schemaVersion"]), &graph)?;
        let (node_count, edge_count) = check_graph(name, &graph);
        nodes += node_count;
        edges += edge_count;
    }
    let exports = check_exports(require_binary)?;
    Ok(json!({
        "ok": true, "validator": "boon", "goldens": goldens.len(), "nodes": nodes, "edges": edges,
        "liveExports": exports, "liveExportsSkipped": EXPORTS.len() - exports,
    }))
}
