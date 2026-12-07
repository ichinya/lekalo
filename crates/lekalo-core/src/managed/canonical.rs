//! Managed generation through the project's selected runtime service.
use super::wire::{ArtifactRole, Coverage, Requirement, Scalar, Support, MAX_BYTES};
use super::{detail, diagnostic, DomainResult, CAPABILITY_GAP, INPUT_INVALID};
use crate::runtime::services::{self, Service};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The byte budget of one rendered artifact.
pub const RENDER_LIMIT: usize = MAX_BYTES;

/// One rendered output awaiting inventory classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rendered {
    pub path: String,
    pub role: ArtifactRole,
    pub requirement: String,
    pub native_symbol: Option<String>,
    pub bytes: Vec<u8>,
}

fn invalid(reason: &str) -> DomainResult {
    diagnostic::failure(INPUT_INVALID, &detail(reason))
}

/// The requirement-local name: `<module>.<name>` yields `name`.
pub fn requirement_name<'a>(module: &str, requirement_id: &'a str) -> Option<&'a str> {
    let rest = requirement_id.strip_prefix(module)?;
    let name = rest.strip_prefix('.')?;
    if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
        return None;
    }
    Some(name)
}

/// `focus_task` renders as `focusTask`; snake case is the ledger spelling.
pub fn camel(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for character in name.chars() {
        if character == '_' {
            upper = true;
        } else if upper {
            out.extend(character.to_uppercase());
            upper = false;
        } else {
            out.push(character);
        }
    }
    out
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactPattern {
    directory: String,
    suffix: String,
}

impl ArtifactPattern {
    fn valid(&self) -> bool {
        super::rel_path(&self.directory)
            && crate::artifacts::types::ArtifactPath::parse(&self.path("gen", "item")).is_some()
            && !self.suffix.is_empty()
            && self.suffix.len() <= 32
            && self.suffix.starts_with(['.', '_', '-'])
            && !self.suffix.contains("..")
            && self
                .suffix
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
    }

    pub(crate) fn path(&self, root: &str, name: &str) -> String {
        format!(
            "{root}/{}/{}{}",
            self.directory,
            name.replace('_', "-"),
            self.suffix
        )
    }

    pub fn coordinate<'a>(&self, path: &'a str) -> Option<(&'a str, &'a str)> {
        let (directory, file) = path.rsplit_once('/')?;
        let root = directory.strip_suffix(&self.directory)?.strip_suffix('/')?;
        let name = file.strip_suffix(&self.suffix)?;
        if name.is_empty() || !super::rel_path(root) {
            return None;
        }
        Some((root, name))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    implementation: ArtifactPattern,
    pub test: ArtifactPattern,
}

fn select(project: &Path, target: &str) -> Result<Service, DomainResult> {
    if !super::token(target) {
        return Err(invalid("renderer-target"));
    }
    let role = format!("managed/{target}");
    let renderer = services::one(project, &role)
        .map_err(|error| diagnostic::failure(CAPABILITY_GAP, &detail(&error.detail)))?;
    if renderer.id != role {
        return Err(diagnostic::failure(
            CAPABILITY_GAP,
            &detail("renderer-target"),
        ));
    }
    Ok(renderer)
}

impl Layout {
    pub fn output_paths(
        &self,
        root: &str,
        module: &str,
        requirement: &Requirement,
    ) -> Option<(String, String)> {
        let name = requirement_name(module, &requirement.id)?;
        Some((
            self.implementation.path(root, name),
            self.test.path(root, name),
        ))
    }
}

fn layout_of(service: &Service) -> Result<Layout, DomainResult> {
    let value = service
        .invoke("managed.layout", json!({}))
        .map_err(|_| invalid("renderer-layout"))?;
    let layout: Layout = serde_json::from_value(value).map_err(|_| invalid("renderer-layout"))?;
    if !layout.implementation.valid()
        || !layout.test.valid()
        || (layout
            .implementation
            .directory
            .eq_ignore_ascii_case(&layout.test.directory)
            && layout
                .implementation
                .suffix
                .eq_ignore_ascii_case(&layout.test.suffix))
    {
        return Err(invalid("renderer-layout"));
    }
    Ok(layout)
}

pub fn layout(project: &Path, target: &str) -> Result<Layout, DomainResult> {
    layout_of(&select(project, target)?)
}

fn literals(fields: &BTreeMap<String, Scalar>) -> Vec<(&str, String)> {
    fields
        .iter()
        .map(|(key, value)| {
            (
                key.as_str(),
                serde_json::to_value(value).expect("scalar").to_string(),
            )
        })
        .collect()
}

fn render_input(
    module: &str,
    requirement: &Requirement,
    semantics: &[super::authority::Obligation],
) -> Result<Value, DomainResult> {
    let gap = |reason| {
        diagnostic::failure(
            CAPABILITY_GAP,
            &[("requirement", requirement.id.as_str()), ("reason", reason)],
        )
    };
    let name =
        requirement_name(module, &requirement.id).ok_or_else(|| invalid("requirement-name"))?;
    let obligation = semantics
        .iter()
        .find(|row| row.id == requirement.id)
        .ok_or_else(|| gap("semantics"))?;
    let (declared, missing) = match obligation.kind {
        crate::ir::DefinitionKind::Command => (&obligation.input, "projection-not-model"),
        crate::ir::DefinitionKind::Query => (&obligation.return_fields, "query-input-not-model"),
        _ => return Err(gap("semantics")),
    };
    let declared: BTreeMap<_, _> = declared.iter().map(|(name, ty)| (name, ty)).collect();
    let mut fields = Vec::new();
    for projection in &requirement.projection {
        let ty = declared.get(&projection.from).ok_or_else(|| gap(missing))?;
        fields.push(json!({"from":projection.from,"to":projection.to,"type":ty}));
    }
    let sample = requirement.sample.value().ok_or_else(|| gap("sample"))?;
    Ok(
        json!({"id":requirement.id,"name":name,"fields":fields,"sample":{"input":literals(&sample.input),"output":literals(&sample.output)}}),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    artifacts: Vec<ArtifactPair>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ArtifactPair {
    id: String,
    #[serde(rename = "nativeSymbol")]
    native_symbol: Option<String>,
    implementation: String,
    test: String,
}

/// Keep the current-directory entry point for callers that already selected a project.
pub fn render_inventory(
    coverage: &Coverage,
    root: &str,
    semantics: &[super::authority::Obligation],
) -> Result<Vec<Rendered>, DomainResult> {
    render_for(Path::new("."), coverage, root, semantics)
}

pub fn render_for(
    project: &Path,
    coverage: &Coverage,
    root: &str,
    semantics: &[super::authority::Obligation],
) -> Result<Vec<Rendered>, DomainResult> {
    if !super::rel_path(root) {
        return Err(invalid("generated-root"));
    }
    super::fs::check_output_directory(project, root)?;
    let selected: Vec<_> = coverage
        .requirements
        .iter()
        .filter(|r| r.support == Support::Full && r.kind.renders())
        .collect();
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let requirements = selected
        .iter()
        .map(|r| render_input(&coverage.module, r, semantics))
        .collect::<Result<Vec<_>, _>>()?;
    let service = select(project, &coverage.target)?;
    let layout = layout_of(&service)?;
    let input = json!({"module":coverage.module,"target":coverage.target,"recipe":coverage.recipe,"generatedRoot":root,"extensions":coverage.extensions,"requirements":requirements});
    let value = service
        .invoke("managed.render", input)
        .map_err(|_| diagnostic::failure(CAPABILITY_GAP, &detail("renderer-refused")))?;
    let reply: Reply = serde_json::from_value(value).map_err(|_| invalid("renderer-response"))?;
    if reply.artifacts.len() != selected.len() {
        return Err(invalid("renderer-inventory"));
    }
    let mut outputs = Vec::new();
    let mut paths = BTreeSet::new();
    for (r, pair) in selected.into_iter().zip(reply.artifacts) {
        if r.id != pair.id
            || pair
                .native_symbol
                .as_deref()
                .is_some_and(|symbol| !super::token(symbol))
        {
            return Err(invalid("renderer-inventory"));
        }
        let name =
            requirement_name(&coverage.module, &r.id).ok_or_else(|| invalid("requirement-name"))?;
        for (role, pattern, content) in [
            (
                ArtifactRole::Implementation,
                &layout.implementation,
                pair.implementation,
            ),
            (ArtifactRole::Test, &layout.test, pair.test),
        ] {
            let path = pattern.path(root, name);
            if !super::rel_path(&path)
                || crate::artifacts::types::ArtifactPath::parse(&path).is_none()
                || !paths.insert(path.clone())
            {
                return Err(invalid("renderer-path"));
            }
            if content.is_empty() || content.len() > RENDER_LIMIT {
                return Err(invalid("render-bound"));
            }
            outputs.push(Rendered {
                path,
                requirement: r.id.clone(),
                native_symbol: pair.native_symbol.clone(),
                role,
                bytes: content.into_bytes(),
            });
        }
    }
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_layout_resolves_relative_and_retained_coordinates() {
        let test = ArtifactPattern {
            directory: "checks/unit".into(),
            suffix: "_spec.src".into(),
        };
        assert!(test.valid());
        assert!(!ArtifactPattern {
            directory: "Tests".into(),
            suffix: ".src".into()
        }
        .valid());
        assert!(!ArtifactPattern {
            directory: "checks".into(),
            suffix: ".SRC".into()
        }
        .valid());
        let path = test.path("gen/module", "complete_task");
        assert_eq!(path, "gen/module/checks/unit/complete-task_spec.src");
        assert_eq!(
            test.coordinate(&path),
            Some(("gen/module", "complete-task"))
        );
        assert!(test
            .coordinate("gen/module/other/unit/complete-task_spec.src")
            .is_none());
        assert!(!ArtifactPattern {
            directory: "../outside".into(),
            suffix: ".src".into()
        }
        .valid());
    }
}
