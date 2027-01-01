//! A parent reads declared children. Consumer-owned pins are verified offline;
//! only the parent has access to both the accepted and the candidate contract.
use clap::Subcommand;
use lekalo_core::{
    contract_package, module_api, project_fs,
    result::{DomainResult, Status},
    runtime,
};
use runtime::{config, error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

const FILE: &str = "lekalo.workspace.yaml";
const PUBLIC: &str = "lekalo/public-contract/v1";

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Validate this project, its declared children and consumer-owned pins.
    Check {
        #[arg(long, default_value = ".")]
        project: String,
        #[arg(long)]
        strict: bool,
    },
    /// Print a declared contract for review and installation by a consumer.
    /// A `contract` export also writes its package to `--out` when given.
    Export {
        name: String,
        #[arg(long, default_value = ".")]
        project: String,
        /// Directory receiving a `contract` package; it must not exist or be empty.
        #[arg(long)]
        out: Option<String>,
    },
    /// Build or verify a portable contract package without a workspace.
    #[command(subcommand)]
    Package(PackageCommands),
}

#[derive(Debug, Subcommand)]
pub enum PackageCommands {
    /// Build a package from one OpenAPI YAML or JSON document; the document's directory is the package root.
    Build {
        /// The entry document.
        document: String,
        /// The contract identifier.
        #[arg(long)]
        id: String,
        /// The publication version (SemVer).
        #[arg(long)]
        version: String,
        /// The publisher identifier.
        #[arg(long)]
        publisher: String,
        /// The license identifier.
        #[arg(long)]
        license_spdx: Option<String>,
        /// The license text, relative to the package root; packaged when given.
        #[arg(long)]
        license_file: Option<String>,
        /// Directory receiving the package; it must not exist or be empty. Without it nothing is written.
        #[arg(long)]
        out: Option<String>,
    },
    /// Verify a package directory offline: manifest, every file, and that the entry document opens.
    Verify {
        /// The package directory.
        package: String,
        /// The expected package digest.
        #[arg(long)]
        digest: Option<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    #[serde(default)]
    children: BTreeMap<String, String>,
    #[serde(default)]
    exports: BTreeMap<String, Export>,
    #[serde(default)]
    imports: BTreeMap<String, Import>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
enum Export {
    #[serde(rename = "runtime-fact")]
    Fact {
        component: String,
        package: String,
        rule: String,
    },
    #[serde(rename = "module-api")]
    Module { api: String, module: String },
    /// A portable contract package; the contract id is the export name.
    #[serde(rename = "contract")]
    Contract {
        document: String,
        version: String,
        publisher: String,
        #[serde(default)]
        license: Option<ContractLicense>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContractLicense {
    spdx: String,
    #[serde(default)]
    file: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Import {
    from: String,
    export: String,
    bundle: String,
    digest: String,
}

fn id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn manifest(root: &Path) -> Result<Option<Manifest>> {
    match root.join(FILE).symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(error("workspace-manifest-unreadable")),
        Ok(_) => (),
    }
    let m: Manifest =
        serde_json::from_value(config::value(&runtime::read(root, FILE, 128 * 1024)?)?)
            .map_err(|_| error("workspace-manifest-invalid"))?;
    if m.schema != "lekalo/workspace/v1"
        || m.children.len() > 32
        || m.exports.len() > 32
        || m.imports.len() > 32
        || m.children.is_empty() && m.exports.is_empty() && m.imports.is_empty()
        || m.children
            .keys()
            .chain(m.exports.keys())
            .chain(m.imports.keys())
            .any(|s| !id(s))
    {
        return Err(error("workspace-manifest-invalid"));
    }
    for spec in m.exports.values() {
        let valid = match spec {
            Export::Fact {
                component,
                package,
                rule,
            } => [component, package, rule].iter().all(|s| config::token(s)),
            Export::Module { api, module } => {
                project_fs::path_violation(api).is_none() && config::token(module)
            }
            Export::Contract {
                document,
                version,
                publisher,
                license,
            } => {
                project_fs::path_violation(document).is_none()
                    && contract_package::is_version(version)
                    && contract_package::is_identifier(publisher)
                    && license.as_ref().is_none_or(|license| {
                        contract_package::is_spdx(&license.spdx)
                            && license
                                .file
                                .as_deref()
                                .is_none_or(|file| project_fs::path_violation(file).is_none())
                    })
            }
        };
        if !valid {
            return Err(error("workspace-export-invalid"));
        }
    }
    for spec in m.imports.values() {
        if !id(&spec.from)
            || !id(&spec.export)
            || project_fs::path_violation(&spec.bundle).is_some()
            || !lekalo_core::target_protocol::wire::is_sha256_digest(&spec.digest)
        {
            return Err(error("workspace-import-invalid"));
        }
    }
    Ok(Some(m))
}

fn child_root(root: &Path, relative: &str) -> Result<PathBuf> {
    if project_fs::path_violation(relative).is_some() {
        return Err(error("workspace-child-path"));
    }
    let fs = project_fs::Fs::open(root).map_err(|_| error("workspace-root"))?;
    let (dir, name) = relative.rsplit_once('/').unwrap_or(("", relative));
    if fs.entry_type(dir, name) != Ok(project_fs::EntryType::Directory) {
        return Err(error("workspace-child-path"));
    }
    let path = root.join(relative);
    // Canonical paths also catch Windows reparse points and aliases.
    if path.canonicalize().ok().as_ref() != Some(&path) {
        return Err(error("workspace-child-path"));
    }
    Ok(path)
}

struct Member<'a> {
    name: &'a str,
    relative: &'a str,
    path: PathBuf,
    selector: String,
    manifest: Option<Manifest>,
}

fn members<'a>(root: &Path, selector: &str, parent: &'a Manifest) -> Result<Vec<Member<'a>>> {
    let mut members: Vec<Member<'a>> = Vec::new();
    for (name, relative) in &parent.children {
        let path = child_root(root, relative)?;
        if members
            .iter()
            .any(|member| member.path.starts_with(&path) || path.starts_with(&member.path))
        {
            return Err(error("workspace-child-overlap"));
        }
        let child = manifest(&path)?;
        if child
            .as_ref()
            .is_some_and(|manifest| !manifest.children.is_empty())
        {
            return Err(error("workspace-nested-members"));
        }
        // Model commands retain the invocation-relative selector. File reads
        // use the separately confined absolute child root.
        let selector = format!("{}/{relative}", selector.trim_end_matches('/'));
        members.push(Member {
            name,
            relative,
            path,
            selector,
            manifest: child,
        });
    }
    Ok(members)
}

/// Detect self-imports or directed import cycles among workspace children.
fn detect_import_cycle(members: &[Member<'_>]) -> Result<()> {
    let mut graph: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for member in members {
        if let Some(child) = &member.manifest {
            let entry = graph.entry(member.name).or_default();
            for import in child.imports.values() {
                if import.from == member.name {
                    return Err(error("workspace-import-cycle"));
                }
                entry.push(import.from.as_str());
            }
        }
    }
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    fn has_cycle<'a>(
        node: &'a str,
        graph: &BTreeMap<&'a str, Vec<&'a str>>,
        state: &mut BTreeMap<&'a str, u8>,
    ) -> bool {
        state.insert(node, 1);
        if let Some(neighbors) = graph.get(node) {
            for &next in neighbors {
                match state.get(next).copied().unwrap_or(0) {
                    1 => return true,
                    0 if has_cycle(next, graph, state) => return true,
                    _ => {}
                }
            }
        }
        state.insert(node, 2);
        false
    }
    for &node in graph.keys() {
        if state.get(node).copied().unwrap_or(0) == 0 && has_cycle(node, &graph, &mut state) {
            return Err(error("workspace-import-cycle"));
        }
    }
    Ok(())
}

fn publish(root: &Path, selector: &str, spec: &Export, name: &str) -> Result<Bundle> {
    let (kind, body, digest) = match spec {
        Export::Fact {
            component,
            package,
            rule,
        } => {
            let doc = runtime::export(root, component, package, rule)?;
            if doc["status"] != "valid" {
                return Err(error("workspace-export-rule-failed"));
            }
            (
                "runtime-fact",
                doc["contract"].clone(),
                doc["digest"]
                    .as_str()
                    .ok_or_else(|| error("workspace-export-rule-failed"))?
                    .to_owned(),
            )
        }
        Export::Module { api, module } => {
            let bundle = crate::module_api::public_contract(selector, api, module)
                .map_err(|_| error("workspace-module-export-invalid"))?;
            let digest = bundle.digest.clone();
            ("module-api", json!(bundle), digest)
        }
        spec @ Export::Contract { .. } => {
            // The package is built in memory; nothing is written here.
            let package =
                publish_contract(root, spec, name).map_err(|problem| error(problem.detail()))?;
            (
                "contract",
                package.manifest_value(),
                package.digest().to_owned(),
            )
        }
    };
    Ok(Bundle {
        schema: PUBLIC.into(),
        status: "valid".into(),
        name: name.into(),
        kind: kind.into(),
        contract: body,
        digest,
    })
}

/// Build one declared `contract` export in memory. The package root is
/// the document's directory, so `license.file` is relative to it.
fn publish_contract(
    root: &Path,
    spec: &Export,
    name: &str,
) -> std::result::Result<contract_package::Package, contract_package::Problem> {
    let Export::Contract {
        document,
        version,
        publisher,
        license,
    } = spec
    else {
        unreachable!("contract export expected");
    };
    let (directory, entry) = split_document(document);
    contract_package::build(&contract_package::Input {
        root: &root.join(directory),
        entry,
        publisher,
        contract_id: name,
        version,
        license: license
            .as_ref()
            .map(|license| contract_package::LicenseRequest {
                spdx: &license.spdx,
                file: license.file.as_deref(),
            }),
    })
}

/// Split one document path into its directory and file name.
fn split_document(document: &str) -> (&str, &str) {
    document.rsplit_once('/').unwrap_or(("", document))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bundle {
    schema: String,
    status: String,
    name: String,
    kind: String,
    contract: Value,
    digest: String,
}

fn accepted(root: &Path, spec: &Import) -> Result<Bundle> {
    let bytes = runtime::read(root, &spec.bundle, 8 * 1024 * 1024)?;
    let b: Bundle = serde_json::from_value(config::value(&bytes)?)
        .map_err(|_| error("workspace-bundle-invalid"))?;
    if b.schema != PUBLIC || b.status != "valid" || b.name != spec.export || b.digest != spec.digest
    {
        return Err(error("workspace-pin-mismatch"));
    }
    let bytes = serde_json::to_vec(&b.contract).unwrap();
    let digest = match b.kind.as_str() {
        "module-api" => {
            module_api::parse_bundle(&bytes)
                .map_err(|_| error("workspace-bundle-invalid"))?
                .digest
        }
        "runtime-fact" => {
            let map = b
                .contract
                .as_object()
                .ok_or_else(|| error("workspace-bundle-invalid"))?;
            if map.len() != 5
                || !map.contains_key("fact")
                || !["component", "package", "rule"].iter().all(|k| {
                    map.get(*k)
                        .and_then(Value::as_str)
                        .is_some_and(config::token)
                })
                || !map
                    .get("rules_digest")
                    .and_then(Value::as_str)
                    .is_some_and(lekalo_core::target_protocol::wire::is_sha256_digest)
            {
                return Err(error("workspace-bundle-invalid"));
            }
            runtime::digest(&bytes)
        }
        // The bundle carries the manifest; its digest is the package digest.
        "contract" => {
            contract_package::verify_manifest(&b.contract)
                .map_err(|_| error("workspace-bundle-invalid"))?
                .package_digest
        }
        _ => return Err(error("workspace-bundle-invalid")),
    };
    if digest != b.digest {
        return Err(error("workspace-pin-mismatch"));
    }
    Ok(b)
}

fn compatibility(pinned: &Bundle, candidate: &Bundle) -> &'static str {
    if pinned.kind != candidate.kind {
        return "kind-changed";
    }
    if pinned.kind != "module-api" {
        return "unknown";
    }
    let before = serde_json::to_vec(&pinned.contract).expect("public bundle serializes");
    let after = serde_json::to_vec(&candidate.contract).expect("public bundle serializes");
    match module_api::compare_public(&before, &after, None, None) {
        Ok((report, _)) => match report.verdict.as_str() {
            "breaking" => "breaking",
            "compatible" => "compatible",
            "policy-denied" => "policy-denied",
            _ => "unknown",
        },
        // Two valid module bundles can identify different producers.
        Err(_) => "unknown",
    }
}

fn fail(detail: &str) -> DomainResult {
    runtime::outcome(Err(error(detail)))
}

pub fn run(command: Command, no_cache: bool) -> DomainResult {
    match command {
        Command::Check { project, strict } => {
            if !Path::new(&project).join(FILE).exists() {
                return fail("workspace-manifest-required");
            }
            validate(&Some(project), &None, strict, no_cache, None, None)
        }
        Command::Export { project, name, out } => {
            let root = Path::new(&project);
            let declared = match manifest(root) {
                Ok(Some(declared)) => declared,
                Ok(None) => return fail("workspace-manifest-required"),
                Err(e) => return fail(&e.detail),
            };
            let Some(spec) = declared.exports.get(&name) else {
                return fail("workspace-export-unknown");
            };
            if let spec @ Export::Contract { .. } = spec {
                // A document problem keeps its own diagnostic channel, so
                // the package refusal is projected directly.
                let built = publish_contract(root, spec, &name).and_then(|package| match &out {
                    Some(out) => package.write_to(Path::new(out)).map(|()| package),
                    None => Ok(package),
                });
                return match built {
                    Ok(package) => receipt(
                        json!({
                            "schema": PUBLIC,
                            "status": "valid",
                            "name": name,
                            "kind": "contract",
                            "contract": package.manifest_value(),
                            "digest": package.digest(),
                        }),
                        "runtime valid",
                    ),
                    Err(problem) => problem.to_result(),
                };
            }
            if out.is_some() {
                return fail("workspace-export-output-unsupported");
            }
            runtime::outcome(publish(root, &project, spec, &name).map(|bundle| json!(bundle)))
        }
        Command::Package(command) => run_package(command),
    }
}

/// One valid workspace receipt on stdout.
fn receipt(report: Value, human: &str) -> DomainResult {
    DomainResult::receipt(serde_json::to_string_pretty(&report).unwrap(), human.into())
}

/// `lekalo workspace package build|verify`: the standalone surface of
/// the portable contract package, with no workspace manifest involved.
fn run_package(command: PackageCommands) -> DomainResult {
    match command {
        PackageCommands::Build {
            document,
            id,
            version,
            publisher,
            license_spdx,
            license_file,
            out,
        } => {
            let (directory, entry) = split_document(&document);
            let license = match (&license_spdx, &license_file) {
                (Some(spdx), file) => Some(contract_package::LicenseRequest {
                    spdx,
                    file: file.as_deref(),
                }),
                (None, None) => None,
                (None, Some(_)) => return fail("workspace-package-license-spdx"),
            };
            let built = contract_package::build(&contract_package::Input {
                root: if directory.is_empty() {
                    Path::new(".")
                } else {
                    Path::new(directory)
                },
                entry,
                publisher: &publisher,
                contract_id: &id,
                version: &version,
                license,
            })
            .and_then(|package| match &out {
                Some(out) => package.write_to(Path::new(out)).map(|()| package),
                None => Ok(package),
            });
            match built {
                Ok(package) => receipt(
                    json!({
                        "schema": PUBLIC,
                        "status": "valid",
                        "name": id,
                        "kind": "contract",
                        "contract": package.manifest_value(),
                        "digest": package.digest(),
                    }),
                    "contract package built",
                ),
                Err(problem) => problem.to_result(),
            }
        }
        PackageCommands::Verify { package, digest } => {
            let report = match contract_package::verify(Path::new(&package)) {
                Ok(report) => report,
                Err(problem) => return problem.to_result(),
            };
            let actual = report["manifest"]["packageDigest"]
                .as_str()
                .unwrap_or_default();
            if digest.as_deref().is_some_and(|expected| expected != actual) {
                return fail("workspace-package-digest-mismatch");
            }
            receipt(
                json!({"status": "valid", "contractPackage": report}),
                "contract package valid",
            )
        }
    }
}

pub fn validate(
    project: &Option<String>,
    module: &Option<String>,
    strict: bool,
    no_cache: bool,
    api: Option<String>,
    lock: Option<String>,
) -> DomainResult {
    let selector = project.as_deref().unwrap_or(".");
    let path = Path::new(selector);
    let m = match manifest(path) {
        Ok(None) => return crate::validate_project(project, module, strict, no_cache, api, lock),
        Ok(Some(m)) => m,
        Err(e) => return runtime::outcome(Err(e)),
    };
    let root = match path.canonicalize() {
        Ok(r) => r,
        Err(_) => return fail("workspace-root"),
    };
    let scoped = module.is_some() || api.is_some();
    let mut local = None;
    if m.children.is_empty()
        || crate::runtime_config::configured(project.as_deref())
        || path.join("lekalo/project.yaml").symlink_metadata().is_ok()
        || scoped
    {
        let result = crate::validate_project(project, module, strict, no_cache, api, lock);
        if result.status() != Status::Valid {
            return result;
        }
        if scoped {
            local = Some(result);
        }
    }
    let result = check_members(&root, selector, &m, strict, no_cache);
    match result {
        Ok((_, errors)) if !errors.is_empty() => {
            let diagnostics = errors
                .into_iter()
                .flat_map(|detail| fail(&detail).diagnostics().to_vec())
                .collect();
            match lekalo_core::diagnostics::DiagnosticSet::try_from_unsorted(
                diagnostics,
                Status::Invalid,
            ) {
                Ok(set) => DomainResult::invalid(set),
                Err(_) => fail("workspace-check-failed"),
            }
        }
        Ok((report, _)) => local
            .unwrap_or_else(|| DomainResult::receipt(report.to_string(), "workspace valid".into())),
        Err(e) => runtime::outcome(Err(e)),
    }
}

fn check_members(
    root: &Path,
    selector: &str,
    m: &Manifest,
    strict: bool,
    no_cache: bool,
) -> Result<(Value, Vec<String>)> {
    let mut errors = Vec::new();
    for (name, spec) in &m.imports {
        if let Err(e) = accepted(root, spec) {
            errors.push(format!("{}/{}", e.detail, name));
        }
    }
    let mut checked_members = BTreeMap::new();
    let mut published = BTreeMap::new();
    let mut imports: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let resolved_members = members(root, selector, m)?;
    detect_import_cycle(&resolved_members)?;
    for Member {
        name,
        path,
        selector: child_selector,
        manifest: child,
        ..
    } in resolved_members
    {
        let project = Some(child_selector.clone());
        if !crate::runtime_config::configured(project.as_deref())
            && !path.join("lekalo/project.yaml").is_file()
        {
            return Err(error(&format!("workspace-child-project/{name}")));
        }
        let checked = crate::validate_project(&project, &None, strict, no_cache, None, None);
        let valid = checked.status() == Status::Valid;
        checked_members.insert(name, checked.status().as_str());
        if !valid {
            errors.push(format!(
                "workspace-child-invalid/{name}/{}",
                checked
                    .diagnostics()
                    .first()
                    .map(|d| d.id())
                    .unwrap_or("unknown")
            ));
        }
        if let Some(c) = child {
            for (alias, spec) in c.imports {
                imports
                    .entry((spec.from.clone(), spec.export.clone()))
                    .or_default()
                    .push((name, alias, spec, path.clone()));
            }
            published.insert(name, (path, child_selector, c.exports, valid));
        }
    }
    let mut dependencies = Vec::new();
    for ((producer, export), consumers) in imports {
        let candidate = std::cell::OnceCell::new();
        for (consumer, alias, import, root) in consumers {
            let pinned = match accepted(&root, &import) {
                Ok(bundle) => bundle,
                Err(e) => {
                    errors.push(format!("{}/{consumer}/{alias}", e.detail));
                    continue;
                }
            };
            let candidate = candidate.get_or_init(|| {
                let (path, selector, exports, valid) = published.get(producer.as_str())?;
                if !valid {
                    return None;
                }
                publish(path, selector, exports.get(&export)?, &export).ok()
            });
            match candidate {
                Some(bundle) if bundle.kind == pinned.kind && bundle.digest == pinned.digest => {
                    dependencies.push((consumer, alias, import));
                }
                Some(bundle) => errors.push(format!(
                    "workspace-contract-changed/{consumer}/{alias}/{producer}/{}",
                    compatibility(&pinned, bundle)
                )),
                None => errors.push(format!(
                    "workspace-export-unavailable/{consumer}/{alias}/{producer}"
                )),
            }
        }
    }
    dependencies.sort_by(|left, right| (left.0, &left.1).cmp(&(right.0, &right.1)));
    let dependencies: Vec<_> = dependencies.into_iter().map(|(consumer, alias, spec)| {
        json!({"consumer":consumer,"import":alias,"producer":spec.from,"export":spec.export,"digest":spec.digest})
    }).collect();
    Ok((
        json!({"schema":"lekalo/workspace-check/v1","status":"valid","children":checked_members,"local_imports":m.imports.len(),"dependencies":dependencies}),
        errors,
    ))
}

/// Report pins and accepted bundles without running a runtime or restoring packages.
pub fn doctor(selector: &str) -> DomainResult {
    match inspect_workspace(selector) {
        Ok(report) => {
            let count = report["children"]
                .as_object()
                .map_or(0, |children| children.len());
            let verdict = report["verdict"]
                .as_str()
                .expect("workspace doctor verdict");
            let human = format!("workspace doctor {verdict} ({count} children)");
            DomainResult::receipt(serde_json::to_string_pretty(&report).unwrap(), human)
        }
        Err(error) => runtime::outcome(Err(error)),
    }
}

fn inspect_workspace(selector: &str) -> Result<Value> {
    let root = crate::runtime_config::resolve_root(Path::new(selector))?;
    let workspace = manifest(&root)?.ok_or_else(|| error("workspace-manifest-required"))?;
    let members = members(&root, selector, &workspace)?;
    detect_import_cycle(&members)?;
    let mut blocked = false;
    let mut pending = false;
    let mut has_evidence = false;
    let mut children = BTreeMap::new();
    let mut child_evidence = BTreeMap::new();
    let mut edges = Vec::new();
    for (alias, import) in &workspace.imports {
        let edge = inspect_import(&root, None, alias, import, &members);
        blocked |= edge["state"] == "blocked";
        edges.push(edge);
    }
    for member in &members {
        let has_model = member
            .path
            .join("lekalo/project.yaml")
            .symlink_metadata()
            .is_ok();
        let model = if has_model {
            let result = crate::run_validate(Some(member.selector.clone()), None, false, true);
            json!({"state":result.status().as_str(), "diagnostics":result.diagnostics().iter().map(|d| d.id()).collect::<Vec<_>>()})
        } else {
            json!({"state":"not-configured", "diagnostics":[]})
        };
        let configured = crate::runtime_config::configured(Some(&member.selector));
        let runtime = if configured {
            match runtime::check_lock(&member.path) {
                Ok(lock) => runtime_inventory(&lock),
                Err(error) => json!({"state":"blocked", "reason":error.detail}),
            }
        } else {
            json!({"state":"not-configured"})
        };
        let evidence = lekalo_core::observed::inspect_evidence_config(&member.path);
        has_evidence |= !matches!(
            evidence,
            lekalo_core::observed::EvidenceConfigStatus::NotConfigured
        );
        let evidence_blocked = matches!(
            evidence,
            lekalo_core::observed::EvidenceConfigStatus::Blocked { .. }
        );
        let schema_pins = match lekalo_core::lockfile::plan::LockService::check_project_schemas_at(
            &member.path,
        ) {
            Ok(_) => json!({"state":"valid"}),
            Err(failure) => {
                let result = DomainResult::from(&failure);
                blocked = true;
                json!({"state":result.status().as_str(), "diagnostics":result.diagnostics().iter().map(|d| d.id()).collect::<Vec<_>>()})
            }
        };
        blocked |= (!has_model && !configured)
            || (has_model && model["state"] != "valid")
            || runtime["state"] == "blocked"
            || evidence_blocked;
        pending |= runtime["state"] == "pinned";
        child_evidence.insert(member.name, json!(evidence));
        children.insert(
            member.name,
            json!({"path":member.relative, "model":model, "runtime":runtime, "schemaPins":schema_pins}),
        );
        if let Some(child) = &member.manifest {
            for (alias, import) in &child.imports {
                let edge = inspect_import(&member.path, Some(member.name), alias, import, &members);
                blocked |= matches!(edge["state"].as_str(), Some("blocked" | "changed"));
                pending |= edge["state"] == "not-checked";
                edges.push(edge);
            }
        }
    }
    let (schema_version, identity) = if has_evidence {
        for (name, child) in &mut children {
            if let Some(obj) = child.as_object_mut() {
                obj.insert("evidence".to_owned(), child_evidence[name].clone());
            }
        }
        (
            "lekalo/workspace-doctor/v1.3.7",
            "dev.lekalo.workspace-doctor@1.3.7",
        )
    } else {
        (
            "lekalo/workspace-doctor/v1.3.1",
            "dev.lekalo.workspace-doctor@1.3.1",
        )
    };
    let verdict = if blocked {
        "blocked"
    } else if pending {
        "incomplete"
    } else {
        "ready"
    };
    Ok(json!({
        "status":"valid",
        "schemaVersion":schema_version,
        "identity":identity,
        "verdict":verdict,
        "children":children,
        "contracts":edges,
    }))
}

fn runtime_inventory(lock: &runtime::Lock) -> Value {
    let components: BTreeMap<_, _> = lock
        .components
        .iter()
        .map(|(id, pin)| {
            let rules: Vec<_> = pin
                .rules
                .iter()
                .chain(&pin.rule_dependencies)
                .map(|rule| {
                    json!({
                        "id": rule.manifest.id,
                        "version": rule.manifest.version,
                        "digest": rule.digest
                    })
                })
                .collect();
            (
                id,
                json!({"runtime":runtime_pin(&pin.runtime), "rules":rules}),
            )
        })
        .collect();
    let services: BTreeMap<_, _> = lock
        .services
        .iter()
        .map(|(id, pin)| (id, runtime_pin(pin)))
        .collect();
    json!({"state":"pinned", "sourceCheck":"not-run", "configDigest":lock.config_digest,
        "components":components, "services":services})
}

fn runtime_pin(pin: &runtime::RuntimePin) -> Value {
    json!({"id":pin.description.id, "version":pin.description.version,
        "executableDigest":pin.files[&pin.command[0]],
        "packageDigest":pin.package.as_ref().map(|package| &package.digest)})
}

fn inspect_import(
    root: &Path,
    consumer: Option<&str>,
    alias: &str,
    import: &Import,
    members: &[Member<'_>],
) -> Value {
    let (state, detail) = match accepted(root, import) {
        Err(error) => ("blocked", error.detail),
        Ok(_) if consumer.is_none() => ("pinned", "accepted-bundle".into()),
        Ok(pinned) => {
            let export = members
                .iter()
                .find(|member| member.name == import.from)
                .and_then(|member| {
                    Some((
                        member,
                        member.manifest.as_ref()?.exports.get(&import.export)?,
                    ))
                });
            match export {
                Some((_, Export::Fact { .. })) if pinned.kind != "runtime-fact" => {
                    ("changed", "kind-changed".into())
                }
                Some((_, Export::Fact { .. })) => ("not-checked", "runtime-export".into()),
                Some((member, spec @ (Export::Module { .. } | Export::Contract { .. }))) => {
                    match publish(&member.path, &member.selector, spec, &import.export) {
                        Ok(candidate)
                            if pinned.kind == candidate.kind
                                && pinned.digest == candidate.digest =>
                        {
                            ("current", "matching-export".into())
                        }
                        Ok(candidate) => ("changed", compatibility(&pinned, &candidate).into()),
                        Err(error) => ("blocked", error.detail),
                    }
                }
                None => ("blocked", "workspace-export-unavailable".into()),
            }
        }
    };
    json!({"consumer":consumer, "import":alias, "producer":import.from, "export":import.export,
        "digest":import.digest, "state":state, "detail":detail})
}
