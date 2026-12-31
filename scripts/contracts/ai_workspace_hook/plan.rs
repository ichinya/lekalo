use super::{Options, Reply, HOOK_VERSION, IDENTITY, SCHEMA_VERSION, SOURCE, STDIO_LIMIT};
use lekalo_contract_gates::{capture_for, read_json_at, sha256, Contracts, SchemaResource};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::LazyLock;
use std::time::Duration;

const MAX_ITEMS: usize = 64;
const MANIFEST_KIND: &str = "lekalo-ai-workspace-routing";
const ENVELOPE: &str = "ai-workspace-event";
const POLICY: &str = "contracts/privacy-policy.v0.3.2.json";
const POLICY_MANIFEST: &str = "contracts/privacy-policy.v0.3.2.manifest.json";
const AUTHORITY: &str = "contracts/authority-matrix.v0.3.2.json";
const WATCHES: &[&str] = &["protocol", "schema"];

static VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$").unwrap());
static FILE_VERSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.schema\.v([0-9]+\.[0-9]+\.[0-9]+)\.json$").unwrap());
static ROLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9-]{2,63}$").unwrap());
static PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._-]*(/[a-zA-Z0-9][a-zA-Z0-9._-]*)*$").unwrap()
});
static PRODUCER_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)""#).unwrap()
});

fn canonical(doc: &Value) -> String {
    let mut doc = doc.clone();
    doc.sort_all_objects();
    doc.to_string()
}

fn git(root: &Path, args: &[&str]) -> Option<Output> {
    capture_for(
        Command::new("git").current_dir(root).args(args),
        STDIO_LIMIT,
        Duration::from_secs(30),
    )
    .ok()
}

fn revision(root: &Path, name: &str) -> Option<String> {
    let output = git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{name}^{{commit}}"),
        ],
    )?;
    let id = String::from_utf8_lossy(&output.stdout);
    let id = id.trim();
    (output.status.success() && lower_hex(id, 40)).then(|| id.to_owned())
}

fn lower_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
}

struct Route {
    role: String,
    origin: Option<String>,
    dependency_kind: Option<String>,
    reaction: Option<String>,
    watches: Vec<String>,
    workspace_slug: Option<String>,
}

impl Route {
    fn load(doc: &Value) -> std::result::Result<Self, &'static str> {
        let object = doc.as_object().ok_or("manifest-route-shape")?;
        let name = doc["role"]
            .as_str()
            .filter(|role| ROLE.is_match(role))
            .ok_or("manifest-role-grammar")?;
        let optional = |key, choices: &[&str], reason| {
            object
                .get(key)
                .map(|value| {
                    value
                        .as_str()
                        .filter(|value| choices.contains(value))
                        .map(str::to_owned)
                        .ok_or(reason)
                })
                .transpose()
        };
        let origin = optional(
            "origin",
            &["declared-service-link", "declared-artifact-dependency"],
            "manifest-origin-unknown",
        )?;
        let dependency_kind = optional(
            "dependencyKind",
            &[
                "depends_on",
                "related_to",
                "references",
                "consumes_api",
                "documents",
                "configures",
            ],
            "manifest-dependency-kind-unknown",
        )?;
        let reaction = optional(
            "reaction",
            &["inspect", "update", "delete", "remove_reference"],
            "manifest-reaction-unknown",
        )?;
        let mut watches = match object.get("watches") {
            None => WATCHES.iter().map(|value| (*value).to_owned()).collect(),
            Some(watches) => watches
                .as_array()
                .filter(|list| !list.is_empty())
                .ok_or("manifest-watches-shape")?
                .iter()
                .map(|value| {
                    value
                        .as_str()
                        .filter(|value| WATCHES.contains(value))
                        .map(str::to_owned)
                        .ok_or("manifest-watches-unknown")
                })
                .collect::<std::result::Result<Vec<_>, _>>()?,
        };
        watches.sort();
        let workspace_slug = object
            .get("workspaceSlug")
            .map(|slug| {
                slug.as_str()
                    .filter(|slug| ROLE.is_match(slug))
                    .map(str::to_owned)
                    .ok_or("manifest-workspace-slug-grammar")
            })
            .transpose()?;
        Ok(Self {
            role: name.into(),
            origin,
            dependency_kind,
            reaction,
            watches,
            workspace_slug,
        })
    }

    fn consumer(&self) -> &str {
        self.workspace_slug.as_deref().unwrap_or(&self.role)
    }

    fn watches(&self, path: &str) -> bool {
        self.watches.iter().any(|family| {
            if family == "protocol" {
                is_protocol(path)
            } else {
                FILE_VERSION.is_match(path)
            }
        })
    }

    fn digest_input(&self) -> String {
        // The original routing digest encoded absent members as literal
        // `undefined`. Keep that spelling so existing outbox keys still match.
        let token = |value: &Option<String>| match value {
            Some(value) => json!(value).to_string(),
            None => "undefined".to_owned(),
        };
        format!(
            r#"{{"dependencyKind":{},"origin":{},"reaction":{},"role":{},"watches":{}}}"#,
            token(&self.dependency_kind),
            token(&self.origin),
            token(&self.reaction),
            json!(self.role),
            json!(self.watches),
        )
    }
}

struct Manifest {
    version: String,
    routes: Vec<Route>,
    paths: Vec<String>,
}

impl Manifest {
    fn load(root: &Path, path: &Path) -> std::result::Result<Self, &'static str> {
        if path.as_os_str().is_empty() {
            return Err("manifest-required");
        }
        let bytes = match fs::read(root.join(path)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err("manifest-missing")
            }
            Err(_) => return Err("manifest-malformed"),
        };
        let manifest: Value = serde_json::from_slice(&bytes).map_err(|_| "manifest-malformed")?;
        if !manifest.is_object() {
            return Err("manifest-malformed");
        }
        if manifest["manifestKind"] != MANIFEST_KIND {
            return Err("manifest-not-routing");
        }
        let version = manifest["manifestVersion"]
            .as_str()
            .filter(|value| VERSION.is_match(value))
            .ok_or("manifest-version-grammar")?
            .to_owned();
        let paths = manifest["approvedPaths"]
            .as_array()
            .filter(|paths| !paths.is_empty())
            .ok_or("manifest-no-paths")?;
        if paths.len() > MAX_ITEMS {
            return Err("manifest-too-many-paths");
        }
        let mut paths = paths
            .iter()
            .map(|path| {
                path.as_str()
                    .filter(|path| PATH.is_match(path))
                    .map(str::to_owned)
                    .ok_or("manifest-path-grammar")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        paths.sort();
        if paths.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("manifest-duplicate-paths");
        }
        let routes = manifest["routes"]
            .as_array()
            .filter(|routes| !routes.is_empty())
            .ok_or("manifest-no-routes")?;
        if routes.len() > MAX_ITEMS {
            return Err("manifest-too-many-routes");
        }
        let mut routes = routes
            .iter()
            .map(Route::load)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        routes.sort_by(|left, right| left.role.cmp(&right.role));
        if routes.windows(2).any(|pair| pair[0].role == pair[1].role) {
            return Err("manifest-duplicate-roles");
        }
        Ok(Self {
            version,
            routes,
            paths,
        })
    }

    fn digest(&self) -> String {
        let routes = self
            .routes
            .iter()
            .map(Route::digest_input)
            .collect::<Vec<_>>();
        sha256(format!(
            r#"{{"approvedPaths":{},"manifestKind":{},"manifestVersion":{},"routes":[{}]}}"#,
            json!(self.paths),
            json!(MANIFEST_KIND),
            json!(self.version),
            routes.join(","),
        ))
    }

    fn consumers(&self) -> Vec<String> {
        self.routes
            .iter()
            .map(|route| route.consumer().to_owned())
            .collect()
    }

    fn impact(&self, artifacts: &[Artifact]) -> Value {
        let mut affected = Vec::new();
        for route in &self.routes {
            let mut steps = artifacts.iter().filter(|artifact| route.watches(&artifact.path))
                .map(|artifact| json!({"origin":"public-artifact-changed","detail":format!("{} {}",artifact.path,artifact.change),"sourcePath":artifact.path}))
                .collect::<Vec<_>>();
            if !steps.is_empty() {
                steps.push(json!({"origin":route.origin.as_deref().unwrap_or("declared-service-link"),
                    "detail":format!("{} subscribes to lekalo-core protocol/schema changes",route.role),"sourceRole":SOURCE,
                    "dependencyKind":route.dependency_kind.as_deref().unwrap_or("depends_on"),"reaction":route.reaction.as_deref().unwrap_or("inspect")}));
                affected.push(json!({"role":route.role,"explanation":steps}));
            }
        }
        let mut limitations = vec![
            "direct-links-only",
            "no-transitive-traversal",
            "no-schema-version-filter",
            "compatibility-unknown",
        ];
        if affected.is_empty() {
            limitations.push("no-declared-subscribers");
        }
        limitations.push("upstream-receipt-unavailable");
        json!({"affectedRoles":affected,"complete":"declared-only","limitations":limitations})
    }
}

#[derive(Serialize)]
struct Identity {
    name: String,
    version: String,
    state: &'static str,
    digest: String,
}

#[derive(Serialize)]
struct Artifact {
    path: String,
    change: &'static str,
    old: Identity,
    new: Identity,
}

fn identity(root: &Path, rev: &str, path: &str) -> Identity {
    let name = path.rsplit('/').next().unwrap_or(path);
    let version = FILE_VERSION
        .captures(name)
        .and_then(|caps| caps.get(1))
        .map(|version| version.as_str());
    let name = match name.split_once(".schema.v").filter(|_| version.is_some()) {
        Some((family, _)) => format!("dev.lekalo.{family}"),
        None => format!("lekalo.{}", name.replace('.', "-").to_lowercase()),
    };
    let bytes = git(root, &["show", &format!("{rev}:{path}")]).filter(|out| out.status.success());
    match bytes {
        Some(bytes) => Identity {
            name,
            version: version.unwrap_or("unknown").into(),
            state: "present",
            digest: sha256(String::from_utf8_lossy(&bytes.stdout).as_bytes()),
        },
        None => Identity {
            name,
            version: "unknown".into(),
            state: "absent",
            digest: "unknown".into(),
        },
    }
}

fn is_protocol(path: &str) -> bool {
    path == "docs/target-protocol.md"
        || path.contains("target-protocol") && FILE_VERSION.is_match(path)
}

fn artifacts(root: &Path, manifest: &Manifest, base: &str, head: &str) -> Vec<Artifact> {
    manifest
        .paths
        .iter()
        .filter_map(|path| {
            let old = identity(root, base, path);
            let new = identity(root, head, path);
            let change = match (old.state, new.state) {
                ("present", "absent") => "deleted",
                ("absent", "present") => "added",
                ("present", "present") if old.digest != new.digest => "modified",
                _ => return None,
            };
            Some(Artifact {
                path: path.clone(),
                change,
                old,
                new,
            })
        })
        .collect()
}

fn policy(root: &Path) -> Option<Value> {
    let authority_bytes = fs::read(root.join(AUTHORITY)).ok()?;
    let authority: Value = serde_json::from_slice(&authority_bytes).ok()?;
    let manifest = read_json_at(root, POLICY_MANIFEST).ok()?;
    let accepted = &manifest["acceptedContracts"][0];
    let current = manifest
        .get("currentAcceptedRef")
        .filter(|reference| !reference.is_null())
        .or_else(|| accepted.get("policyRef"))?;
    let valid_digest = current["digest"]
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .is_some_and(|value| lower_hex(value, 64));
    if !valid_digest
        || manifest["status"] != "accepted"
        || manifest["accepted"] != true
        || current["policyId"].as_str().is_none_or(str::is_empty)
        || current["version"].as_str().is_none_or(str::is_empty)
    {
        return None;
    }
    let digest = sha256(fs::read(root.join(POLICY)).ok()?);
    if accepted
        .get("policyFileDigest")
        .is_some_and(|declared| declared != &digest)
    {
        return None;
    }
    Some(
        json!({"sendAdmitted":false,"refusalReason":"policy-not-admitted",
        "authorityRef":{"contractId":authority["contractId"],"version":authority["version"],"digest":sha256(authority_bytes)},
        "privacyPolicyRef":{"contractId":current["policyId"],"version":current["version"],"digest":current["digest"]}}),
    )
}

pub(super) struct Plan {
    pub envelope: Value,
    pub consumers: Vec<String>,
}

impl Plan {
    pub(super) fn key(&self) -> &str {
        self.envelope["eventKey"].as_str().unwrap()
    }
}

pub(super) fn prepare(root: &Path, args: &Options) -> std::result::Result<Plan, Reply> {
    let error = Reply::refuse;
    let manifest = Manifest::load(root, &args.manifest).map_err(error)?;
    let base = revision(root, &args.base).ok_or_else(|| error("base-unresolvable"))?;
    let head = revision(
        root,
        if args.head.is_empty() {
            "HEAD"
        } else {
            &args.head
        },
    )
    .ok_or_else(|| error("head-unresolvable"))?;
    if [
        ["diff", "--quiet"].as_slice(),
        ["diff", "--cached", "--quiet"].as_slice(),
    ]
    .iter()
    .any(|args| git(root, args).is_none_or(|output| !output.status.success()))
    {
        return Err(error("worktree-dirty"));
    }
    let source =
        fs::read_to_string(root.join("Cargo.toml")).map_err(|_| error("internal-error"))?;
    let version = PRODUCER_VERSION
        .captures(&source)
        .and_then(|caps| caps.get(1))
        .ok_or_else(|| error("producer-version-missing"))?
        .as_str();
    let artifacts = artifacts(root, &manifest, &base, &head);
    if artifacts.is_empty() {
        return Err(Reply::new(
            0,
            "no-change",
            json!({"reason":"no-approved-artifact-changed","base":base,"head":head}),
        ));
    }
    let event_kind = if artifacts.iter().any(|artifact| is_protocol(&artifact.path)) {
        "protocol-change"
    } else {
        "schema-change"
    };
    let impact = manifest.impact(&artifacts);
    let mut envelope = json!({
        "schemaVersion":SCHEMA_VERSION,"identity":IDENTITY,"eventKind":event_kind,
        "source":{"producer":SOURCE,"base":base,"head":head,"clean":true,"producerVersion":version,"hookVersion":HOOK_VERSION},
        "manifest":{"manifestVersion":manifest.version,"digest":manifest.digest(),"routes":manifest.routes.len()},
        "artifacts":artifacts,"impact":impact,"policy":policy(root).ok_or_else(|| error("policy-refs-unreadable"))?,
    });
    envelope["eventKey"] = json!(sha256(format!("{}|{SCHEMA_VERSION}", canonical(&envelope))));
    let schema = SchemaResource::read(
        root,
        ENVELOPE,
        "ai-workspace-event.schema.v0.6.3.json",
        None,
    )
    .map_err(|_| error("envelope-invalid"))?;
    Contracts::compile(vec![schema])
        .and_then(|schemas| schemas.validate(ENVELOPE, &envelope))
        .map_err(|_| error("envelope-invalid"))?;
    Ok(Plan {
        envelope,
        consumers: manifest.consumers(),
    })
}
