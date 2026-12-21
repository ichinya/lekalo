//! Admission of data-only binding rules from a pinned evidence package.
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::Value;

use crate::loader::NormalizedDefinition;
use crate::target_protocol::{scan_evidence::Fact, scopes};

use super::types::SymbolKind;

const VERSION: &str = "lekalo/evidence-binding-rules/v1.3.1";
const INVALID: &str = "evidence-binding-rule-invalid";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rule {
    schema: String,
    kind: SymbolKind,
    identity: Vec<String>,
    #[serde(rename = "match")]
    fields: BTreeMap<String, String>,
    source_roles: Vec<String>,
}

impl Rule {
    pub(super) fn parse(bytes: &[u8], payload_schema: &Value) -> Result<Self, &'static str> {
        if bytes
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace())
            != Some(b'{')
        {
            return Err(INVALID);
        }
        let value = crate::runtime::config::value(bytes).map_err(|_| INVALID)?;
        let rule: Self = serde_json::from_value(value).map_err(|_| INVALID)?;
        let allowed_attributes = match rule.kind {
            SymbolKind::Endpoint => &["id", "method", "path"][..],
            _ => &["id"][..],
        };
        if rule.schema != VERSION
            || !bounded_unique(&rule.identity)
            || rule.fields.is_empty()
            || rule
                .fields
                .keys()
                .any(|field| !allowed_attributes.contains(&field.as_str()))
            || !bounded_unique(&rule.source_roles)
            || !rule.source_roles.iter().any(|role| role == "subject")
            || rule.source_roles.iter().any(|role| !scopes::is_token(role))
        {
            return Err(INVALID);
        }

        if payload_schema["type"] != "object" {
            return Err("evidence-binding-payload-field");
        }
        let required = payload_schema["required"]
            .as_array()
            .ok_or("evidence-binding-payload-field")?;
        for field in rule.identity.iter().chain(rule.fields.values()) {
            if !scopes::is_token(field)
                || !required
                    .iter()
                    .any(|candidate| candidate.as_str() == Some(field))
                || !matches!(
                    payload_schema["properties"][field]["type"].as_str(),
                    Some("string" | "number" | "integer" | "boolean")
                )
            {
                return Err("evidence-binding-payload-field");
            }
        }
        Ok(rule)
    }

    pub(super) fn identity_key(&self, fact: &Fact) -> String {
        let identity: Vec<_> = self
            .identity
            .iter()
            .map(|field| (field, &fact.payload[field]))
            .collect();
        let bytes =
            serde_json::to_vec(&(self.kind, identity)).expect("binding identity serializes");
        format!(
            "{}{}",
            super::evidence::RULE_KEY_PREFIX,
            crate::digest::sha256_hex(&bytes)
        )
    }

    pub(super) fn kind(&self) -> SymbolKind {
        self.kind
    }

    pub(super) fn source_roles(&self) -> &[String] {
        &self.source_roles
    }

    /// Resolve the project-relative source paths owned by this rule's
    /// declared `source_roles` (`"subject"` plus named reference roles).
    /// Returns `None` if a declared role or native symbol cannot be resolved,
    /// so callers fail closed.
    pub(super) fn projected_source_paths<'a>(
        &self,
        fact: &'a Fact,
        native_paths: &BTreeMap<&'a str, &'a str>,
    ) -> Option<BTreeSet<&'a str>> {
        projected_source_paths_for_roles(&self.source_roles, fact, native_paths)
    }

    /// Index the existing Model symbols once per rule, using the same
    /// selector order for the Model attributes and for each fact's payload.
    pub(super) fn model_targets<'a>(
        &self,
        definitions: &'a [NormalizedDefinition],
    ) -> BTreeMap<Vec<&'a str>, Option<&'a str>> {
        let mut targets = BTreeMap::new();
        for definition in definitions {
            if definition.node.get("kind").and_then(|node| node.as_str()) != Some(self.kind.key()) {
                continue;
            }
            let key: Option<Vec<_>> = self
                .fields
                .keys()
                .map(|field| {
                    if field == "id" {
                        Some(definition.id.as_str())
                    } else {
                        definition.node.get(field)?.as_str()
                    }
                })
                .collect();
            if let Some(key) = key {
                targets
                    .entry(key)
                    .and_modify(|symbol| *symbol = None)
                    .or_insert(Some(definition.id.as_str()));
            }
        }
        targets
    }

    pub(super) fn matching_target<'a>(
        &self,
        targets: &BTreeMap<Vec<&'a str>, Option<&'a str>>,
        fact: &Fact,
    ) -> Result<Option<&'a str>, &'static str> {
        let key: Option<Vec<_>> = self
            .fields
            .values()
            .map(|field| fact.payload[field].as_str())
            .collect();
        match key.as_ref().and_then(|key| targets.get(key)) {
            Some(Some(symbol)) => Ok(Some(symbol)),
            Some(None) => Err("evidence-binding-ambiguous-model"),
            None => Ok(None),
        }
    }

    pub(super) fn verify_fact(&self, fact: &Fact) -> Result<(), &'static str> {
        for field in self.identity.iter().chain(self.fields.values()) {
            if !matches!(
                fact.payload.get(field),
                Some(Value::String(_) | Value::Number(_) | Value::Bool(_))
            ) {
                return Err("evidence-binding-payload-field");
            }
        }
        if self
            .source_roles
            .iter()
            .any(|role| role != "subject" && !fact.references.contains_key(role))
        {
            return Err("evidence-binding-source-role");
        }
        Ok(())
    }
}

fn bounded_unique(values: &[String]) -> bool {
    (1..=8).contains(&values.len()) && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

/// Resolve the project-relative source paths owned by a slice of declared
/// `source_roles` (`"subject"` plus named reference roles). Returns `None`
/// if any declared role or native symbol cannot be resolved so callers fail
/// closed.
pub(super) fn projected_source_paths_for_roles<'a>(
    source_roles: &[String],
    fact: &'a Fact,
    native_paths: &BTreeMap<&'a str, &'a str>,
) -> Option<BTreeSet<&'a str>> {
    let mut paths = BTreeSet::new();
    for role in source_roles {
        let native = if role == "subject" {
            fact.subject.as_str()
        } else {
            fact.references.get(role)?.as_str()
        };
        let path = *native_paths.get(native)?;
        paths.insert(path);
    }
    Some(paths)
}

/// Resolve the declared non-`subject` role references for stable rescan
/// comparison. Returns `None` if a declared role is missing.
pub(super) fn projected_references_for_roles<'a>(
    source_roles: &'a [String],
    fact: &'a Fact,
) -> Option<BTreeMap<&'a str, &'a str>> {
    let mut refs = BTreeMap::new();
    for role in source_roles {
        if role != "subject" {
            let native = fact.references.get(role)?.as_str();
            refs.insert(role.as_str(), native);
        }
    }
    Some(refs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target_protocol::scan_evidence::Source;
    use serde_json::json;

    fn sample_rule(roles: &[&str]) -> Rule {
        let schema = json!({
            "type": "object",
            "required": ["id"],
            "properties": { "id": { "type": "string" } }
        });
        let raw = json!({
            "schema": VERSION,
            "kind": "command",
            "identity": ["id"],
            "match": { "id": "id" },
            "source_roles": roles,
        });
        Rule::parse(&serde_json::to_vec(&raw).unwrap(), &schema).expect("rule parses")
    }

    fn sample_fact() -> Fact {
        Fact {
            subject: "root".into(),
            key: "binding:sha256:0000".into(),
            references: BTreeMap::from([
                ("dependency".into(), "dep".into()),
                ("extra".into(), "extra_node".into()),
            ]),
            sources: vec![
                Source {
                    path: "src/extra.ts".into(),
                    source_digest: format!("sha256:{}", "3".repeat(64)),
                },
                Source {
                    path: "src/ids.ts".into(),
                    source_digest: format!("sha256:{}", "2".repeat(64)),
                },
                Source {
                    path: "src/tasks.ts".into(),
                    source_digest: format!("sha256:{}", "1".repeat(64)),
                },
            ],
            payload: json!({"id": "taskboard.task"}),
        }
    }

    #[test]
    fn projects_only_declared_source_roles_and_fails_closed_when_unresolved() {
        let fact = sample_fact();
        let native_paths = BTreeMap::from([
            ("root", "src/tasks.ts"),
            ("dep", "src/ids.ts"),
            ("extra_node", "src/extra.ts"),
        ]);

        let subject_only = sample_rule(&["subject"]);
        assert_eq!(
            subject_only.projected_source_paths(&fact, &native_paths),
            Some(BTreeSet::from(["src/tasks.ts"]))
        );
        assert_eq!(
            projected_references_for_roles(subject_only.source_roles(), &fact),
            Some(BTreeMap::new())
        );

        let with_dep = sample_rule(&["subject", "dependency"]);
        assert_eq!(
            with_dep.projected_source_paths(&fact, &native_paths),
            Some(BTreeSet::from(["src/tasks.ts", "src/ids.ts"]))
        );
        assert_eq!(
            projected_references_for_roles(with_dep.source_roles(), &fact),
            Some(BTreeMap::from([("dependency", "dep")]))
        );

        let missing_role = sample_rule(&["subject", "missing"]);
        assert_eq!(
            missing_role.projected_source_paths(&fact, &native_paths),
            None
        );
        assert_eq!(
            projected_references_for_roles(missing_role.source_roles(), &fact),
            None
        );

        let incomplete_nodes = BTreeMap::from([("root", "src/tasks.ts")]);
        assert_eq!(
            with_dep.projected_source_paths(&fact, &incomplete_nodes),
            None
        );
    }
}
