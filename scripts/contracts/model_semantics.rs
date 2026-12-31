use super::{invalid, Checked, Model};
use crate::model_shape::{is_symbol, number, rows, string};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

struct Symbol<'a> {
    definition: &'a Value,
    document: &'a str,
}

type Symbols<'a> = BTreeMap<&'a str, Symbol<'a>>;

fn cycle<'a>(graph: &BTreeMap<&'a str, Vec<&'a str>>) -> Option<Vec<&'a str>> {
    let mut finished = BTreeSet::new();
    for &start in graph.keys() {
        if finished.contains(start) {
            continue;
        }
        let mut stack = vec![(start, 0)];
        let mut active = BTreeMap::from([(start, 0)]);
        while let Some((id, next)) = stack.last_mut() {
            let current = *id;
            let dependency = graph
                .get(current)
                .and_then(|next_ids| next_ids.get(*next))
                .copied();
            if let Some(dependency) = dependency {
                *next += 1;
                if let Some(&offset) = active.get(dependency) {
                    let mut found: Vec<_> = stack[offset..].iter().map(|(id, _)| *id).collect();
                    found.push(dependency);
                    return Some(found);
                }
                if !finished.contains(dependency) {
                    active.insert(dependency, stack.len());
                    stack.push((dependency, 0));
                }
            } else {
                stack.pop();
                active.remove(current);
                finished.insert(current);
            }
        }
    }
    None
}

fn histories(project: &Value, document: &str, symbols: &Symbols<'_>) -> Checked<()> {
    let Some(registry) = project.get("id_registry") else {
        for (&id, symbol) in symbols {
            if !rows(symbol.definition, "renamed_from").is_empty() {
                return Err(invalid([
                    "semantic-id.rename-metadata-mismatch",
                    &format!("{}:{id}", symbol.document),
                    "registry-missing",
                ]));
            }
        }
        return Ok(());
    };
    let at = &format!("{document}:{}/id_registry", string(project, "id"));
    let project_version = number(project, "version");
    if project_version < 2.0 {
        return Err(invalid([
            "semantic-id.registry-project-version",
            at,
            &format!("version:{project_version}"),
        ]));
    }

    let mut renames: Vec<_> = rows(registry, "rename_history").iter().collect();
    renames.sort_by(|left, right| {
        string(left, "from")
            .cmp(string(right, "from"))
            .then_with(|| string(left, "to").cmp(string(right, "to")))
            .then_with(|| {
                number(left, "definition_version").total_cmp(&number(right, "definition_version"))
            })
    });
    let mut tombstones: Vec<_> = rows(registry, "tombstones").iter().collect();
    tombstones.sort_by(|left, right| {
        string(left, "id")
            .cmp(string(right, "id"))
            .then_with(|| number(left, "since").total_cmp(&number(right, "since")))
    });

    let mut edges = BTreeMap::new();
    let mut incoming = BTreeMap::<_, Vec<_>>::new();
    let mut graph_ids = BTreeSet::new();
    for &entry in &renames {
        let from = string(entry, "from");
        let to = string(entry, "to");
        if edges.insert(from, entry).is_some() {
            return Err(invalid([
                "semantic-id.alias-ambiguous",
                at,
                &format!("from:{from}"),
            ]));
        }
        incoming.entry(to).or_default().push(entry);
        graph_ids.extend([from, to]);
    }
    let mut tombstone_ids = BTreeSet::new();
    for &tombstone in &tombstones {
        let id = string(tombstone, "id");
        if !tombstone_ids.insert(id) {
            return Err(invalid([
                "semantic-id.tombstone-duplicate",
                at,
                &format!("id:{id}"),
            ]));
        }
    }
    for id in tombstone_ids {
        if graph_ids.contains(id) {
            return Err(invalid([
                "semantic-id.registry-overlap",
                at,
                &format!("id:{id}"),
            ]));
        }
        if symbols.contains_key(id) {
            return Err(invalid([
                "semantic-id.tombstone-reuse",
                at,
                &format!("id:{id}"),
            ]));
        }
    }

    let mut graph = BTreeMap::new();
    for entry in &renames {
        let from = string(entry, "from");
        let to = string(entry, "to");
        if symbols.contains_key(from) {
            return Err(invalid([
                "semantic-id.rename-source-live",
                at,
                &format!("from:{from}"),
            ]));
        }
        let next = if edges.contains_key(to) {
            vec![to]
        } else if symbols.contains_key(to) {
            Vec::new()
        } else {
            return Err(invalid([
                "semantic-id.rename-target-missing",
                at,
                &format!("to:{to}"),
            ]));
        };
        graph.insert(from, next);
    }
    if let Some(cycle) = cycle(&graph) {
        return Err(invalid([
            "semantic-id.rename-cycle",
            &format!("cycle:{}", cycle.join("->")),
        ]));
    }
    for (&target, entries) in &incoming {
        if entries.len() > 1 && entries.iter().any(|entry| entry["same_identity"] != true) {
            return Err(invalid([
                "semantic-id.alias-convergence-unasserted",
                at,
                &format!("to:{target}"),
            ]));
        }
    }
    for (&id, record) in symbols {
        let direct = incoming
            .get(id)
            .map(|edges| {
                edges
                    .iter()
                    .map(|edge| string(edge, "from"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut declared: Vec<_> = rows(record.definition, "renamed_from")
            .iter()
            .map(|id| id.as_str().expect("checked historical ID"))
            .collect();
        declared.sort_unstable();
        if direct != declared {
            let expected = if direct.is_empty() {
                "none".into()
            } else {
                direct.join(",")
            };
            return Err(invalid([
                "semantic-id.rename-metadata-mismatch",
                &format!("{}:{id}", record.document),
                &format!("expected:{expected}"),
            ]));
        }
    }

    for entry in renames {
        let from = string(entry, "from");
        let mut terminal = string(entry, "to");
        let version = number(entry, "definition_version");
        if edges
            .get(terminal)
            .is_some_and(|next| version >= number(next, "definition_version"))
        {
            return Err(invalid([
                "semantic-id.rename-version",
                at,
                &format!("from:{from}"),
            ]));
        }
        while let Some(edge) = edges.get(terminal) {
            terminal = string(edge, "to");
        }
        if version > number(symbols[terminal].definition, "version") {
            return Err(invalid([
                "semantic-id.rename-version",
                at,
                &format!("from:{from}"),
            ]));
        }
    }
    for entry in tombstones {
        let id = string(entry, "id");
        if number(entry, "since") > project_version {
            return Err(invalid([
                "semantic-id.tombstone-version",
                at,
                &format!("id:{id}"),
            ]));
        }
        if entry["reason"] == "replaced" && !symbols.contains_key(string(entry, "replaced_by")) {
            return Err(invalid([
                "semantic-id.tombstone-target-missing",
                at,
                &format!("id:{id}"),
            ]));
        }
    }
    Ok(())
}

fn resolve<'a>(
    id: &str,
    symbols: &'a Symbols<'_>,
    expected: &[&str],
    at: &str,
) -> Checked<&'a str> {
    let target = symbols
        .get(id)
        .ok_or_else(|| invalid(["model.ref-unresolved", at, &format!("ref:{id}")]))?;
    let kind = string(target.definition, "kind");
    if !expected.is_empty() && !expected.contains(&kind) {
        return Err(invalid([
            "model.ref-kind-mismatch",
            at,
            &format!("ref:{id}"),
            &format!("kind:{kind}"),
        ]));
    }
    Ok(kind)
}

fn refs(values: &[Value], symbols: &Symbols<'_>, expected: &[&str], at: &str) -> Checked<()> {
    for value in values {
        resolve(
            value.as_str().expect("checked reference"),
            symbols,
            expected,
            at,
        )?;
    }
    Ok(())
}

fn type_reference(expression: &Value) -> &str {
    let (wrapper, value) = expression
        .as_object()
        .expect("checked type wrapper")
        .iter()
        .next()
        .expect("single type wrapper");
    if wrapper == "ref" {
        value.as_str().expect("checked type reference")
    } else {
        type_reference(value)
    }
}

fn references(model: &Model, symbols: &Symbols<'_>) -> Checked<()> {
    let targets: BTreeSet<_> = model.targets.iter().map(String::as_str).collect();
    let mut graph = BTreeMap::new();
    for document in &model.documents {
        for definition in rows(&document.value, "definitions") {
            let kind = string(definition, "kind");
            if !is_symbol(kind) {
                continue;
            }
            let id = string(definition, "id");
            let at = &format!("{}:{id}", document.logical);
            let field = match kind {
                "value-object" | "entity" => Some("fields"),
                "command" => {
                    refs(rows(definition, "effects"), symbols, &["effect"], at)?;
                    Some("input")
                }
                "query" => {
                    refs(rows(definition, "reads"), symbols, &["entity"], at)?;
                    if let Some(returns) = definition.get("returns") {
                        resolve(
                            type_reference(returns),
                            symbols,
                            &["scalar", "enum", "value-object", "entity"],
                            at,
                        )?;
                    }
                    None
                }
                "policy" => {
                    refs(rows(definition, "applies_to"), symbols, &["command"], at)?;
                    None
                }
                "event" => Some("payload"),
                "effect" => {
                    resolve(string(definition, "entity"), symbols, &["entity"], at)?;
                    refs(rows(definition, "emits"), symbols, &["event"], at)?;
                    None
                }
                "endpoint" => {
                    resolve(
                        string(definition, "invokes"),
                        symbols,
                        &["command", "query"],
                        at,
                    )?;
                    None
                }
                "scenario" => {
                    refs(rows(definition, "covers"), symbols, &[], at)?;
                    None
                }
                "target-binding" => {
                    let target = string(definition, "target");
                    if !targets.contains(target) {
                        return Err(invalid([
                            "model.target-unresolved",
                            at,
                            &format!("target:{target}"),
                        ]));
                    }
                    None
                }
                _ => None,
            };
            if let Some(field) = field {
                let mut dependencies = BTreeSet::new();
                for field in rows(definition, field) {
                    let id = type_reference(&field["type"]);
                    let kind = resolve(
                        id,
                        symbols,
                        &["scalar", "enum", "value-object", "entity"],
                        at,
                    )?;
                    if matches!(kind, "value-object" | "entity") {
                        dependencies.insert(id);
                    }
                }
                if matches!(kind, "value-object" | "entity") {
                    graph.insert(id, dependencies.into_iter().collect());
                }
            }
        }
    }
    if let Some(cycle) = cycle(&graph) {
        return Err(invalid([
            "model.type-recursion",
            &format!("cycle:{}", cycle.join("->")),
        ]));
    }
    Ok(())
}

pub(super) fn verify(model: &Model) -> Checked<()> {
    let mut modules = BTreeMap::new();
    let mut declared_ids = BTreeSet::new();
    let project = &model.documents[0];
    for document in &model.documents {
        for definition in rows(&document.value, "definitions") {
            if definition["kind"] == "module" {
                let id = string(definition, "id");
                if !declared_ids.insert(id) {
                    return Err(invalid([
                        "semantic-id.module-duplicate",
                        &document.logical,
                        &format!("id:{id}"),
                    ]));
                }
                modules.insert(document.module.as_deref().expect("module source"), id);
            }
        }
    }
    let mut symbols = Symbols::new();
    for document in &model.documents {
        for definition in rows(&document.value, "definitions") {
            let kind = string(definition, "kind");
            if !is_symbol(kind) {
                continue;
            }
            let id = string(definition, "id");
            let at = &format!("{}:{id}", document.logical);
            if symbols.contains_key(id) {
                return Err(invalid([
                    "model.duplicate-id",
                    &document.logical,
                    &format!("id:{id}"),
                ]));
            }
            let directory = document.module.as_deref().expect("symbol source");
            let segments: Vec<_> = id.split('.').collect();
            let declared = modules.get(directory).copied();
            if declared != Some(segments[0]) {
                return Err(invalid([
                    "model.module-mismatch",
                    at,
                    &format!("module:{}", declared.unwrap_or(directory)),
                ]));
            }
            if segments.len() == 3 {
                let namespace = kind.replace('-', "_");
                if segments[1] != namespace {
                    return Err(invalid([
                        "semantic-id.kind-namespace",
                        at,
                        &format!("expected:{namespace}"),
                    ]));
                }
            }
            symbols.insert(
                id,
                Symbol {
                    definition,
                    document: &document.logical,
                },
            );
        }
    }
    histories(
        &rows(&project.value, "definitions")[0],
        &project.logical,
        &symbols,
    )?;
    references(model, &symbols)
}
