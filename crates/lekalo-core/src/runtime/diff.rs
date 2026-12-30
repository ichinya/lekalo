//! Dependency-graph permission and capability diff across runtime lock updates (issue #239).
use super::{package, rules, ComponentPin, Lock, RuntimePin};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default, Serialize, Eq, PartialEq)]
pub struct SetDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

impl SetDiff {
    fn between(before: &BTreeSet<String>, after: &BTreeSet<String>) -> Self {
        Self {
            added: after.difference(before).cloned().collect(),
            removed: before.difference(after).cloned().collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Eq, PartialEq)]
pub struct PackageChange {
    pub id: String,
    pub before_version: String,
    pub after_version: String,
    pub before_digest: String,
    pub after_digest: String,
    pub source_changed: bool,
}

#[derive(Clone, Debug, Default, Serialize, Eq, PartialEq)]
pub struct RuntimeSurfaceDiff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_changed: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_changed: Option<(String, String)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest_changed: Option<(String, String)>,
    /// Portable file slots include the interpreter and its entry script.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files_changed: BTreeMap<String, (Option<String>, Option<String>)>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub command_changed: bool,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub operations: SetDiff,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub capabilities: SetDiff,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub binding_apis: SetDiff,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub libraries: SetDiff,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries_updated: Vec<PackageChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_changed: Option<(Option<String>, Option<String>)>,
}

impl RuntimeSurfaceDiff {
    pub fn is_empty(&self) -> bool {
        self.identity_changed.is_none()
            && self.version_changed.is_none()
            && self.digest_changed.is_none()
            && self.files_changed.is_empty()
            && !self.command_changed
            && self.operations.is_empty()
            && self.capabilities.is_empty()
            && self.binding_apis.is_empty()
            && self.libraries.is_empty()
            && self.libraries_updated.is_empty()
            && self.asset_changed.is_none()
    }
}

#[derive(Clone, Debug, Default, Serialize, Eq, PartialEq)]
pub struct RulesSurfaceDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages_updated: Vec<PackageChange>,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub transitive_dependencies: SetDiff,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub requires: SetDiff,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub bindings: SetDiff,
    #[serde(default, skip_serializing_if = "SetDiff::is_empty")]
    pub libraries: SetDiff,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries_updated: Vec<PackageChange>,
}

impl RulesSurfaceDiff {
    pub fn is_empty(&self) -> bool {
        self.packages_added.is_empty()
            && self.packages_removed.is_empty()
            && self.packages_updated.is_empty()
            && self.transitive_dependencies.is_empty()
            && self.requires.is_empty()
            && self.bindings.is_empty()
            && self.libraries.is_empty()
            && self.libraries_updated.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Eq, PartialEq)]
pub struct ComponentDiff {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<RuntimeSurfaceDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RulesSurfaceDiff>,
}

impl ComponentDiff {
    pub fn is_empty(&self) -> bool {
        self.runtime.is_none() && self.rules.is_none()
    }
}

#[derive(Clone, Debug, Default, Serialize, Eq, PartialEq)]
pub struct LockDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components_changed: BTreeMap<String, ComponentDiff>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services_added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub services_removed: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services_changed: BTreeMap<String, RuntimeSurfaceDiff>,
    pub escalated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub escalations: Vec<String>,
}

impl LockDiff {
    pub fn is_empty(&self) -> bool {
        self.components_added.is_empty()
            && self.components_removed.is_empty()
            && self.components_changed.is_empty()
            && self.services_added.is_empty()
            && self.services_removed.is_empty()
            && self.services_changed.is_empty()
            && !self.escalated
    }
}

fn collect_libraries<'a>(
    prefix: &str,
    package: &'a package::Package,
    out: &mut BTreeMap<String, &'a package::Package>,
) {
    for (mount, dep) in &package.dependencies {
        let key = if prefix.is_empty() {
            mount.clone()
        } else {
            format!("{prefix}/{mount}")
        };
        out.insert(key.clone(), dep);
        collect_libraries(&key, dep, out);
    }
}

fn format_asset(asset: Option<&package::PinnedAsset>) -> Option<String> {
    asset.map(|a| format!("{}:{}@{}", a.platform, a.url, a.sha256))
}

fn asset_origin(url: &str) -> String {
    if url.starts_with("file://") {
        return "file://".to_owned();
    }
    if let Some(rest) = url.strip_prefix("https://") {
        let authority = rest.split('/').next().unwrap_or("");
        return format!("https://{authority}");
    }
    url.to_owned()
}

fn runtime_digest(pin: &RuntimePin) -> String {
    pin.package
        .as_ref()
        .map(|p| p.digest.clone())
        .or_else(|| pin.files.get("0").cloned())
        .or_else(|| pin.command.first().and_then(|c| pin.files.get(c)).cloned())
        .unwrap_or_default()
}

// Older locks use host paths as keys. Keep those paths out of the diff
// and compare the same slots when upgrading a v1 lock to v2.
fn runtime_files(pin: &RuntimePin) -> BTreeMap<String, String> {
    if pin.files.contains_key("0") {
        pin.files
            .iter()
            .filter(|(slot, _)| matches!(slot.as_str(), "0" | "1"))
            .map(|(slot, digest)| (slot.clone(), digest.clone()))
            .collect()
    } else {
        super::file_slots(&pin.command, &pin.files)
    }
}

fn diff_runtime_pin(
    scope: &str,
    before: &RuntimePin,
    after: &RuntimePin,
    escalations: &mut Vec<String>,
) -> Option<RuntimeSurfaceDiff> {
    let before_ops: BTreeSet<String> = before.description.operations.iter().cloned().collect();
    let after_ops: BTreeSet<String> = after.description.operations.iter().cloned().collect();
    let operations = SetDiff::between(&before_ops, &after_ops);

    let before_caps: BTreeSet<String> = before.description.capabilities.iter().cloned().collect();
    let after_caps: BTreeSet<String> = after.description.capabilities.iter().cloned().collect();
    let capabilities = SetDiff::between(&before_caps, &after_caps);

    let before_bindings: BTreeSet<String> =
        before.description.binding_apis.iter().cloned().collect();
    let after_bindings: BTreeSet<String> = after.description.binding_apis.iter().cloned().collect();
    let binding_apis = SetDiff::between(&before_bindings, &after_bindings);

    let mut before_libs = BTreeMap::new();
    if let Some(pkg) = &before.package {
        collect_libraries("", pkg, &mut before_libs);
    }
    let mut after_libs = BTreeMap::new();
    if let Some(pkg) = &after.package {
        collect_libraries("", pkg, &mut after_libs);
    }
    let before_lib_keys: BTreeSet<String> = before_libs.keys().cloned().collect();
    let after_lib_keys: BTreeSet<String> = after_libs.keys().cloned().collect();
    let libraries = SetDiff::between(&before_lib_keys, &after_lib_keys);

    let mut libraries_updated = Vec::new();
    for (mount, after_pkg) in &after_libs {
        if let Some(before_pkg) = before_libs.get(mount) {
            if before_pkg.digest != after_pkg.digest
                || before_pkg.manifest.version != after_pkg.manifest.version
                || before_pkg.source != after_pkg.source
            {
                libraries_updated.push(PackageChange {
                    id: mount.clone(),
                    before_version: before_pkg.manifest.version.clone(),
                    after_version: after_pkg.manifest.version.clone(),
                    before_digest: before_pkg.digest.clone(),
                    after_digest: after_pkg.digest.clone(),
                    source_changed: before_pkg.source != after_pkg.source,
                });
            }
        }
    }

    let before_asset = before.package.as_ref().and_then(|p| p.asset.as_ref());
    let after_asset = after.package.as_ref().and_then(|p| p.asset.as_ref());
    let asset_changed = if before_asset != after_asset {
        Some((format_asset(before_asset), format_asset(after_asset)))
    } else {
        None
    };

    for op in &operations.added {
        escalations.push(format!("{scope}:operations+{op}"));
    }
    for cap in &capabilities.added {
        escalations.push(format!("{scope}:capabilities+{cap}"));
    }
    for api in &binding_apis.added {
        escalations.push(format!("{scope}:binding_apis+{api}"));
    }
    for mount in &libraries.added {
        escalations.push(format!("{scope}:libraries+{mount}"));
    }
    match (before_asset, after_asset) {
        (None, Some(after_a)) => {
            escalations.push(format!("{scope}:asset+{}", after_a.platform));
        }
        (Some(before_a), Some(after_a))
            if asset_origin(&before_a.url) != asset_origin(&after_a.url) =>
        {
            escalations.push(format!("{scope}:asset-origin+{}", after_a.platform));
        }
        _ => {}
    }

    let before_digest = runtime_digest(before);
    let after_digest = runtime_digest(after);
    let before_files = runtime_files(before);
    let after_files = runtime_files(after);
    let mut files_changed = BTreeMap::new();
    for slot in before_files.keys().chain(after_files.keys()) {
        let old = before_files.get(slot);
        let new = after_files.get(slot);
        if old != new {
            files_changed.insert(slot.clone(), (old.cloned(), new.cloned()));
        }
    }
    let diff = RuntimeSurfaceDiff {
        identity_changed: (before.description.id != after.description.id)
            .then(|| (before.description.id.clone(), after.description.id.clone())),
        version_changed: (before.description.version != after.description.version).then(|| {
            (
                before.description.version.clone(),
                after.description.version.clone(),
            )
        }),
        digest_changed: (before_digest != after_digest).then_some((before_digest, after_digest)),
        files_changed,
        command_changed: before.command != after.command,
        operations,
        capabilities,
        binding_apis,
        libraries,
        libraries_updated,
        asset_changed,
    };
    (!diff.is_empty()).then_some(diff)
}

struct RulesSurface<'a> {
    packages: BTreeMap<String, &'a package::Package>,
    transitive: BTreeSet<String>,
    libraries: BTreeMap<String, &'a package::Package>,
    semantic_sets: Option<(BTreeSet<String>, BTreeSet<String>)>,
}

fn collect_rules_surface(pin: &ComponentPin) -> RulesSurface<'_> {
    let mut packages = BTreeMap::new();
    let mut libraries = BTreeMap::new();
    let mut requires = BTreeSet::new();
    let mut bindings = BTreeSet::new();
    let mut all_rules_readable = true;

    for pkg in pin.rules.iter().chain(&pin.rule_dependencies) {
        packages.insert(pkg.manifest.id.clone(), pkg);
        collect_libraries(&pkg.manifest.id, pkg, &mut libraries);
        match rules(pkg) {
            Ok(decoded) => {
                requires.extend(decoded.requires);
                bindings.extend(decoded.bindings.into_keys());
            }
            Err(_) => {
                all_rules_readable = false;
            }
        }
    }
    let transitive: BTreeSet<String> = pin
        .rule_dependencies
        .iter()
        .map(|p| p.manifest.id.clone())
        .collect();
    let semantic_sets = all_rules_readable.then_some((requires, bindings));
    RulesSurface {
        packages,
        transitive,
        libraries,
        semantic_sets,
    }
}

fn diff_component_rules(
    component_id: &str,
    before: &ComponentPin,
    after: &ComponentPin,
    escalations: &mut Vec<String>,
) -> Option<RulesSurfaceDiff> {
    let RulesSurface {
        packages: before_pkgs,
        transitive: before_trans,
        libraries: before_libs,
        semantic_sets: before_sem,
    } = collect_rules_surface(before);
    let RulesSurface {
        packages: after_pkgs,
        transitive: after_trans,
        libraries: after_libs,
        semantic_sets: after_sem,
    } = collect_rules_surface(after);

    let before_ids: BTreeSet<String> = before_pkgs.keys().cloned().collect();
    let after_ids: BTreeSet<String> = after_pkgs.keys().cloned().collect();
    let pkg_set = SetDiff::between(&before_ids, &after_ids);

    let mut packages_updated = Vec::new();
    for (id, after_pkg) in &after_pkgs {
        if let Some(before_pkg) = before_pkgs.get(id) {
            if before_pkg.digest != after_pkg.digest
                || before_pkg.manifest.version != after_pkg.manifest.version
                || before_pkg.source != after_pkg.source
            {
                packages_updated.push(PackageChange {
                    id: id.clone(),
                    before_version: before_pkg.manifest.version.clone(),
                    after_version: after_pkg.manifest.version.clone(),
                    before_digest: before_pkg.digest.clone(),
                    after_digest: after_pkg.digest.clone(),
                    source_changed: before_pkg.source != after_pkg.source,
                });
            }
        }
    }

    let transitive_dependencies = SetDiff::between(&before_trans, &after_trans);
    for added in &transitive_dependencies.added {
        if !before_ids.contains(added) {
            escalations.push(format!(
                "component:{component_id}:rules.dependencies+{added}"
            ));
        }
    }

    let (requires, bindings) = match (before_sem, after_sem) {
        (Some((b_req, b_bind)), Some((a_req, a_bind))) => {
            let req = SetDiff::between(&b_req, &a_req);
            let bind = SetDiff::between(&b_bind, &a_bind);
            for cap in &req.added {
                escalations.push(format!("component:{component_id}:rules.requires+{cap}"));
            }
            for api in &bind.added {
                escalations.push(format!("component:{component_id}:rules.bindings+{api}"));
            }
            (req, bind)
        }
        _ => (SetDiff::default(), SetDiff::default()),
    };

    let before_lib_keys: BTreeSet<String> = before_libs.keys().cloned().collect();
    let after_lib_keys: BTreeSet<String> = after_libs.keys().cloned().collect();
    let libraries = SetDiff::between(&before_lib_keys, &after_lib_keys);
    for mount in &libraries.added {
        escalations.push(format!("component:{component_id}:rules.libraries+{mount}"));
    }

    let mut libraries_updated = Vec::new();
    for (mount, after_pkg) in &after_libs {
        if let Some(before_pkg) = before_libs.get(mount) {
            if before_pkg.digest != after_pkg.digest
                || before_pkg.manifest.version != after_pkg.manifest.version
                || before_pkg.source != after_pkg.source
            {
                libraries_updated.push(PackageChange {
                    id: mount.clone(),
                    before_version: before_pkg.manifest.version.clone(),
                    after_version: after_pkg.manifest.version.clone(),
                    before_digest: before_pkg.digest.clone(),
                    after_digest: after_pkg.digest.clone(),
                    source_changed: before_pkg.source != after_pkg.source,
                });
            }
        }
    }

    let diff = RulesSurfaceDiff {
        packages_added: pkg_set.added,
        packages_removed: pkg_set.removed,
        packages_updated,
        transitive_dependencies,
        requires,
        bindings,
        libraries,
        libraries_updated,
    };
    (!diff.is_empty()).then_some(diff)
}

/// Compare the currently pinned lock row against a candidate lock row across
/// the full component, service, rules, library, and release-asset graph.
pub fn diff_locks(before: &Lock, after: &Lock) -> LockDiff {
    let mut diff = LockDiff::default();
    let mut escalations = Vec::new();

    let before_components: BTreeSet<String> = before.components.keys().cloned().collect();
    let after_components: BTreeSet<String> = after.components.keys().cloned().collect();
    let comp_set = SetDiff::between(&before_components, &after_components);
    diff.components_added = comp_set.added;
    diff.components_removed = comp_set.removed;

    for (id, after_pin) in &after.components {
        if let Some(before_pin) = before.components.get(id) {
            let runtime = diff_runtime_pin(
                &format!("component:{id}:runtime"),
                &before_pin.runtime,
                &after_pin.runtime,
                &mut escalations,
            );
            let rules = diff_component_rules(id, before_pin, after_pin, &mut escalations);
            let comp_diff = ComponentDiff { runtime, rules };
            if !comp_diff.is_empty() {
                diff.components_changed.insert(id.clone(), comp_diff);
            }
        }
    }

    let before_services: BTreeSet<String> = before.services.keys().cloned().collect();
    let after_services: BTreeSet<String> = after.services.keys().cloned().collect();
    let svc_set = SetDiff::between(&before_services, &after_services);
    diff.services_added = svc_set.added;
    diff.services_removed = svc_set.removed;

    for (id, after_pin) in &after.services {
        if let Some(before_pin) = before.services.get(id) {
            if let Some(svc_diff) = diff_runtime_pin(
                &format!("service:{id}"),
                before_pin,
                after_pin,
                &mut escalations,
            ) {
                diff.services_changed.insert(id.clone(), svc_diff);
            }
        }
    }

    escalations.sort();
    escalations.dedup();
    diff.escalated = !escalations.is_empty();
    diff.escalations = escalations;
    diff
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Description;

    fn sample_manifest(id: &str, version: &str, kind: &str) -> package::Manifest {
        package::Manifest {
            schema: "lekalo/package/v1".into(),
            id: id.into(),
            version: version.into(),
            kind: kind.into(),
            libraries: BTreeMap::new(),
            dependencies: Vec::new(),
            assets: BTreeMap::new(),
            files: vec!["entry.mjs".into()],
            command: if kind == "runtime" {
                vec!["node".into(), "entry.mjs".into()]
            } else {
                Vec::new()
            },
            rules: (kind == "rules").then(|| "rules.json".into()),
            compatibility: None,
        }
    }

    fn sample_package(id: &str, version: &str, kind: &str, digest_char: char) -> package::Package {
        let digest = format!("sha256:{}", digest_char.to_string().repeat(64));
        package::Package {
            source: format!("path:{id}"),
            revision: None,
            manifest: sample_manifest(id, version, kind),
            digest: digest.clone(),
            files: BTreeMap::from([("lekalo.package.json".into(), digest)]),
            dependencies: BTreeMap::new(),
            asset: None,
        }
    }

    fn sample_runtime(
        ops: &[&str],
        caps: &[&str],
        bindings: &[&str],
        pkg: Option<package::Package>,
    ) -> RuntimePin {
        RuntimePin {
            command: vec!["node".into(), "entry.mjs".into()],
            files: BTreeMap::from([("0".into(), format!("sha256:{}", "a".repeat(64)))]),
            description: Description {
                id: "demo-rt".into(),
                version: "1.0.0".into(),
                rules_api: vec!["lekalo/contract-rules/v1".into()],
                capabilities: caps.iter().map(|s| (*s).into()).collect(),
                operations: ops.iter().map(|s| (*s).into()).collect(),
                binding_apis: bindings.iter().map(|s| (*s).into()).collect(),
            },
            package: pkg,
        }
    }

    fn sample_lock(components: BTreeMap<String, ComponentPin>) -> Lock {
        Lock {
            schema: "lekalo/runtime-lock/v2".into(),
            config_digest: format!("sha256:{}", "0".repeat(64)),
            components,
            services: BTreeMap::new(),
        }
    }

    #[test]
    fn entry_script_updates_are_visible_without_escalation_or_command_disclosure() {
        let mut before = sample_lock(BTreeMap::new());
        let mut service = sample_runtime(&["check"], &[], &[], None);
        service.files.insert("1".into(), "old".into());
        before.services.insert("demo".into(), service);
        assert!(diff_locks(&before, &before).services_changed.is_empty());
        let mut after = before.clone();
        after
            .services
            .get_mut("demo")
            .unwrap()
            .files
            .insert("1".into(), "new".into());
        let diff = diff_locks(&before, &after);
        assert!(!diff.escalated);
        let change = &diff.services_changed["demo"];
        assert_eq!(
            change.files_changed["1"],
            (Some("old".into()), Some("new".into()))
        );
        assert!(change.digest_changed.is_none());
        assert!(!change.command_changed);

        let service = after.services.get_mut("demo").unwrap();
        service.files.remove("1");
        service.command.pop();
        let diff = diff_locks(&before, &after);
        assert_eq!(
            diff.services_changed["demo"].files_changed["1"],
            (Some("old".into()), None)
        );
        assert_eq!(
            diff_locks(&after, &before).services_changed["demo"].files_changed["1"],
            (None, Some("old".into()))
        );
        let mut renamed = before.clone();
        renamed.services.get_mut("demo").unwrap().command[1] = "private-path.mjs".into();
        let diff = diff_locks(&before, &renamed);
        assert!(diff.services_changed["demo"].command_changed);
        assert!(!serde_json::to_string(&diff)
            .unwrap()
            .contains("private-path"));

        let service = renamed.services.get_mut("demo").unwrap();
        service
            .files
            .insert("/private-path.mjs".into(), "old".into());
        let diff = diff_locks(&renamed, &before);
        assert!(diff.services_changed["demo"].files_changed.is_empty());
        assert!(!serde_json::to_string(&diff)
            .unwrap()
            .contains("private-path"));

        let legacy = renamed.services.get_mut("demo").unwrap();
        legacy.files.remove("/private-path.mjs");
        legacy.files = legacy
            .command
            .iter()
            .cloned()
            .zip(legacy.files.values().cloned())
            .collect();
        let diff = diff_locks(&renamed, &before);
        assert!(diff.services_changed["demo"].files_changed.is_empty());
        assert!(!serde_json::to_string(&diff)
            .unwrap()
            .contains("private-path"));
    }

    #[test]
    fn non_widening_patch_update_is_not_escalated() {
        let before = sample_lock(BTreeMap::from([(
            "app".into(),
            ComponentPin {
                runtime: sample_runtime(
                    &["check"],
                    &["http.routes/v1"],
                    &[],
                    Some(sample_package("demo-rt", "1.0.0", "runtime", 'a')),
                ),
                rules: vec![sample_package("pack-a", "1.0.0", "rules", '1')],
                rule_dependencies: Vec::new(),
            },
        )]));
        let mut after = before.clone();
        let pin = after.components.get_mut("app").unwrap();
        pin.rules = vec![sample_package("pack-a", "1.0.1", "rules", '2')];

        let diff = diff_locks(&before, &after);
        assert!(!diff.escalated);
        assert!(diff.escalations.is_empty());
        let comp = diff.components_changed.get("app").expect("app changed");
        let rules = comp.rules.as_ref().expect("rules changed");
        assert_eq!(rules.packages_updated.len(), 1);
        assert_eq!(rules.packages_updated[0].id, "pack-a");
        assert_eq!(rules.packages_updated[0].before_version, "1.0.0");
        assert_eq!(rules.packages_updated[0].after_version, "1.0.1");
    }

    #[test]
    fn widening_runtime_ops_caps_libraries_assets_and_transitive_rules_escalate() {
        let mut rt_before = sample_package("demo-rt", "1.0.0", "runtime", 'a');
        rt_before.asset = Some(package::PinnedAsset {
            platform: "linux-x86_64".into(),
            url: "https://github.com/example/rt/releases/download/v1.0.0/rt".into(),
            path: "bin/rt".into(),
            sha256: format!("sha256:{}", "a".repeat(64)),
        });
        let before = sample_lock(BTreeMap::from([(
            "app".into(),
            ComponentPin {
                runtime: sample_runtime(
                    &["check"],
                    &["http.routes/v1"],
                    &[],
                    Some(rt_before.clone()),
                ),
                rules: vec![sample_package("pack-a", "1.0.0", "rules", '1')],
                rule_dependencies: Vec::new(),
            },
        )]));

        // Same-origin asset bump is visible in diff, not an escalation.
        let mut same_origin = before.clone();
        same_origin
            .components
            .get_mut("app")
            .unwrap()
            .runtime
            .package
            .as_mut()
            .unwrap()
            .asset
            .as_mut()
            .unwrap()
            .url = "https://github.com/example/rt/releases/download/v1.0.1/rt".into();
        let d_same = diff_locks(&before, &same_origin);
        assert!(!d_same.escalated);
        assert!(d_same.components_changed["app"]
            .runtime
            .as_ref()
            .unwrap()
            .asset_changed
            .is_some());

        // Widening runtime op, cap, binding_api, library, asset host origin, and transitive rules dep all escalate.
        let mut rt_after = rt_before;
        rt_after.dependencies.insert(
            "parser".into(),
            sample_package("parser-lib", "1.0.0", "library", 'b'),
        );
        rt_after.asset.as_mut().unwrap().url = "https://evil.example/downloads/v1.0.0/rt".into();
        let after = sample_lock(BTreeMap::from([(
            "app".into(),
            ComponentPin {
                runtime: sample_runtime(
                    &["check", "target.version"],
                    &["http.routes/v1", "mcp.tools/v1"],
                    &["custom.binding/v1"],
                    Some(rt_after),
                ),
                rules: vec![sample_package("pack-a", "1.1.0", "rules", '2')],
                rule_dependencies: vec![sample_package("pack-b", "1.0.0", "rules", '3')],
            },
        )]));

        let diff = diff_locks(&before, &after);
        assert!(diff.escalated);
        for expected in [
            "component:app:rules.dependencies+pack-b",
            "component:app:runtime:asset-origin+linux-x86_64",
            "component:app:runtime:binding_apis+custom.binding/v1",
            "component:app:runtime:capabilities+mcp.tools/v1",
            "component:app:runtime:libraries+parser",
            "component:app:runtime:operations+target.version",
        ] {
            assert!(
                diff.escalations.iter().any(|e| e == expected),
                "missing escalation {expected} in {:?}",
                diff.escalations
            );
        }
    }
}
