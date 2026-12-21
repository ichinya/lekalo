//! External runtimes and portable contract rules. No language registry.
pub mod config;
pub(crate) mod package;
mod platform_lock;
pub mod services;
pub mod sql;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const PROTOCOL: &str = "lekalo/runtime/v1";
pub const RULES_API: &str = "lekalo/contract-rules/v1";
pub use platform_lock::LockDocument;
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, Default, Serialize)]
pub struct ErrorContext {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Error {
    pub code: String,
    pub status: String,
    pub detail: String,
    #[serde(flatten, default, skip_serializing_if = "Option::is_none")]
    pub context: Option<Box<ErrorContext>>,
}
impl Error {
    fn version(detail: &str) -> Self {
        Self {
            code: "runtime.incompatible".into(),
            status: "unsupported-version".into(),
            detail: detail.into(),
            context: None,
        }
    }
    fn context_mut(&mut self) -> &mut ErrorContext {
        self.context
            .get_or_insert_with(|| Box::new(ErrorContext::default()))
    }
    pub fn with_component(mut self, component: impl Into<String>) -> Self {
        let ctx = self.context_mut();
        if ctx.component.is_none() {
            ctx.component = Some(component.into());
        }
        self
    }
    pub fn with_service(mut self, service: impl Into<String>) -> Self {
        let ctx = self.context_mut();
        if ctx.service.is_none() {
            ctx.service = Some(service.into());
        }
        self
    }
    pub fn with_subject(mut self, subject: impl Into<String>) -> Self {
        let ctx = self.context_mut();
        if ctx.subject.is_none() {
            ctx.subject = Some(subject.into());
        }
        self
    }
    pub fn with_reason(mut self, reason: impl Into<String>) -> Self {
        let ctx = self.context_mut();
        if ctx.reason.is_none() {
            ctx.reason = Some(reason.into());
        }
        self
    }
    pub fn exit_code(&self) -> u8 {
        if self.status == "unsupported-version" {
            5
        } else {
            1
        }
    }
}
pub fn error(detail: &str) -> Error {
    Error {
        code: "runtime.refused".into(),
        status: "invalid".into(),
        detail: detail.into(),
        context: None,
    }
}
pub fn digest(bytes: &[u8]) -> String {
    format!("sha256:{}", crate::digest::sha256_hex(bytes))
}

/// Project runtime results through the shared CLI diagnostic and exit contract.
pub fn outcome(result: Result<Value>) -> crate::result::DomainResult {
    use crate::diagnostics::{normalize::build, types::token_value, DataObject};
    use crate::result::{DomainResult, Status};
    let (status, diagnostics) = match result {
        Ok(report) if report["status"] == "valid" => {
            return DomainResult::receipt(
                serde_json::to_string_pretty(&report).unwrap(),
                "runtime valid".into(),
            )
        }
        Ok(report) => {
            let mut diagnostics = Vec::new();
            for component in report["components"].as_array().into_iter().flatten() {
                for finding in component["findings"].as_array().into_iter().flatten() {
                    let mut data = DataObject::new();
                    for (key, value) in [
                        ("component", &component["component"]),
                        ("package", &finding["package"]),
                        ("rule", &finding["rule"]),
                    ] {
                        data.insert(key.into(), token_value(value.as_str().unwrap_or("unknown")));
                    }
                    diagnostics.push(
                        build("runtime.rule-failed", None, None, data)
                            .expect("registered runtime diagnostic"),
                    );
                }
            }
            (Status::Invalid, diagnostics)
        }
        Err(error) => {
            let status = if error.status == "unsupported-version" {
                Status::UnsupportedVersion
            } else {
                Status::Invalid
            };
            let mut data = DataObject::new();
            data.insert("detail".into(), token_value(&error.detail));
            if let Some(ctx) = &error.context {
                if let Some(component) = &ctx.component {
                    data.insert("component".into(), token_value(component));
                }
                if let Some(service) = &ctx.service {
                    data.insert("service".into(), token_value(service));
                }
                if let Some(subject) = &ctx.subject {
                    data.insert("subject".into(), token_value(subject));
                }
                if let Some(reason) = &ctx.reason {
                    data.insert("reason".into(), token_value(reason));
                }
            }
            (
                status,
                vec![build(&error.code, None, None, data).expect("registered runtime diagnostic")],
            )
        }
    };
    let diagnostics = DomainResult::from_wire_set(status, diagnostics);
    if status == Status::UnsupportedVersion {
        DomainResult::UnsupportedVersion { diagnostics }
    } else {
        DomainResult::invalid(diagnostics)
    }
}

/// Read only a regular file through a symlink-free project-relative path.
pub fn read(root: &Path, path: &str, limit: usize) -> Result<Vec<u8>> {
    if !config::relative(path) {
        return Err(error("path-invalid"));
    }
    let path = Path::new(path);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| error("path-invalid"))?;
    let directory = path
        .parent()
        .unwrap_or_else(|| Path::new(""))
        .to_string_lossy();
    crate::project_fs::Fs::open(root)
        .map_err(|_| error("directory-unreadable"))?
        .read_file_opt(&directory, name, limit)
        .map_err(|_| error("file-unreadable"))?
        .ok_or_else(|| error("file-missing"))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Description {
    pub id: String,
    pub version: String,
    pub rules_api: Vec<String>,
    pub capabilities: Vec<String>,
    pub operations: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub binding_apis: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuntimePin {
    pub command: Vec<String>,
    pub files: BTreeMap<String, String>,
    pub description: Description,
    pub package: Option<package::Package>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentPin {
    pub runtime: RuntimePin,
    pub rules: Vec<package::Package>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub schema: String,
    pub config_digest: String,
    pub components: BTreeMap<String, ComponentPin>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub services: BTreeMap<String, RuntimePin>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    pub schema: String,
    pub requires: Vec<String>,
    /// Optional, data-only hints for source readers. The host pins and forwards
    /// them, while every runtime is checked against the same fact schemas.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bindings: BTreeMap<String, Value>,
    pub checks: Vec<Check>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub id: String,
    pub schema: Value,
}

fn rules(package: &package::Package) -> Result<Rules> {
    package::verify(package)?;
    let bytes = read(
        &package::root(package)?,
        package
            .manifest
            .rules
            .as_deref()
            .ok_or_else(|| error("rules-entry-missing"))?,
        1024 * 1024,
    )?;
    let rules: Rules =
        serde_json::from_value(config::value(&bytes)?).map_err(|_| error("rules-invalid"))?;
    if rules.schema != RULES_API {
        return Err(Error::version("rules-api"));
    }
    if rules.bindings.len() > 32
        || rules
            .bindings
            .iter()
            .any(|(id, binding)| !config::token(id) || !binding.is_object())
        || rules.requires.len() > 64
        || rules.requires.iter().any(|s| !config::token(s))
        || rules.checks.is_empty()
        || rules.checks.len() > 256
        || rules.checks.iter().any(|c| !config::token(&c.id))
        || rules
            .checks
            .iter()
            .map(|c| &c.id)
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != rules.checks.len()
    {
        return Err(error("rules-invalid"));
    }
    for check in &rules.checks {
        schema(&check.schema)?;
    }
    Ok(rules)
}

pub(crate) fn schema(value: &Value) -> Result<Arc<jsonschema::Validator>> {
    compile_schema(value).map_err(|reason| match reason {
        SchemaError::Invalid => error("rules-schema-invalid"),
        _ => error("rules-schema-reference"),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SchemaError {
    Identifier,
    Reference,
    Dialect,
    KeywordShape,
    Invalid,
}

const SCHEMA_CACHE_LIMIT: usize = 256;

pub(crate) fn compile_schema(
    value: &Value,
) -> std::result::Result<Arc<jsonschema::Validator>, SchemaError> {
    let _span = crate::timings::span("schema.compile");
    use std::result::Result;
    fn admit(value: &Value) -> Result<(), SchemaError> {
        match value {
            Value::Object(map) => map.iter().try_for_each(|(key, value)| {
                if matches!(key.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef") {
                    match value.as_str() {
                        Some(reference) if reference == "#" || reference.starts_with("#/") => {
                            Ok(())
                        }
                        _ => Err(SchemaError::Reference),
                    }
                } else if key == "$schema" {
                    if value.as_str() == Some("https://json-schema.org/draft/2020-12/schema") {
                        Ok(())
                    } else {
                        Err(SchemaError::Dialect)
                    }
                } else if key == "$id" {
                    Err(SchemaError::Identifier)
                } else if matches!(
                    key.as_str(),
                    "properties"
                        | "patternProperties"
                        | "$defs"
                        | "definitions"
                        | "dependentSchemas"
                ) {
                    value
                        .as_object()
                        .ok_or(SchemaError::KeywordShape)?
                        .values()
                        .try_for_each(admit)
                } else if matches!(key.as_str(), "allOf" | "anyOf" | "oneOf" | "prefixItems") {
                    value
                        .as_array()
                        .ok_or(SchemaError::KeywordShape)?
                        .iter()
                        .try_for_each(admit)
                } else if matches!(
                    key.as_str(),
                    "not"
                        | "if"
                        | "then"
                        | "else"
                        | "items"
                        | "contains"
                        | "additionalProperties"
                        | "unevaluatedProperties"
                        | "unevaluatedItems"
                        | "propertyNames"
                        | "contentSchema"
                ) {
                    admit(value)
                } else {
                    Ok(())
                }
            }),
            Value::Array(items) => items.iter().try_for_each(admit),
            _ => Ok(()),
        }
    }
    struct ProjectOnly;
    impl jsonschema::Retrieve for ProjectOnly {
        fn retrieve(
            &self,
            _: &jsonschema::Uri<String>,
        ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
            Err("external schema retrieval is forbidden".into())
        }
    }

    admit(value)?;
    let key =
        crate::digest::sha256_hex(&serde_json::to_vec(value).map_err(|_| SchemaError::Invalid)?);
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(hit) = guard.get(&key) {
            return Ok(Arc::clone(hit));
        }
    }
    let compiled = Arc::new(
        jsonschema::draft202012::options()
            .with_retriever(ProjectOnly)
            .build(value)
            .map_err(|_| SchemaError::Invalid)?,
    );
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= SCHEMA_CACHE_LIMIT {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&compiled));
    }
    Ok(compiled)
}

fn executable(project: &Path, name: &str) -> Result<PathBuf> {
    let candidate = |path: PathBuf| {
        if path.is_file() {
            Some(path)
        } else if cfg!(windows)
            && path.extension().is_none()
            && path.with_extension("exe").is_file()
        {
            Some(path.with_extension("exe"))
        } else {
            None
        }
    };
    let subject = Path::new(name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let found = if Path::new(name).is_absolute() || name.contains(['/', '\\']) {
        candidate(project.join(name))
    } else {
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
            .find_map(|p| candidate(p.join(name)))
    }
    .ok_or_else(|| error("executable-missing").with_subject(subject))?;
    std::fs::canonicalize(found).map_err(|_| error("executable-missing").with_subject(subject))
}

fn executable_digest(path: &Path) -> Result<String> {
    let parent = path.parent().ok_or_else(|| error("executable-invalid"))?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| error("executable-invalid"))?;
    if !config::relative(name) {
        return Err(error("path-invalid"));
    }
    let hex = crate::project_fs::Fs::open(parent)
        .map_err(|_| error("directory-unreadable"))?
        .sha256_file_opt("", name, 256 * 1024 * 1024)
        .map_err(|_| error("file-unreadable"))?
        .ok_or_else(|| error("file-missing"))?;
    Ok(format!("sha256:{hex}"))
}

fn pin_command(
    project: &Path,
    argv: &[String],
    package: Option<&package::Package>,
) -> Result<(Vec<String>, BTreeMap<String, String>)> {
    if argv.is_empty()
        || argv.len() > 16
        || argv
            .iter()
            .any(|a| a.is_empty() || a.len() > 4096 || a.contains('\0'))
    {
        return Err(error("command-invalid"));
    }
    let base = if let Some(package) = package {
        package::root(package)?
    } else {
        project.to_path_buf()
    };
    let program = if package.is_some_and(|p| p.manifest.files.contains(&argv[0])) {
        base.join(&argv[0])
    } else {
        executable(project, &argv[0])?
    };
    let program = program.to_string_lossy().into_owned();
    let mut files = BTreeMap::from([(program.clone(), executable_digest(Path::new(&program))?)]);
    let mut command = vec![program];
    for (index, arg) in argv.iter().enumerate().skip(1) {
        if index == 1 && base.join(arg).is_file() {
            let path = std::fs::canonicalize(base.join(arg)).map_err(|_| error("entry-missing"))?;
            files.insert(
                path.to_string_lossy().into_owned(),
                executable_digest(&path)?,
            );
            command.push(path.to_string_lossy().into_owned());
        } else {
            command.push(arg.clone());
        }
    }
    Ok((command, files))
}

fn verify_pin_package(pin: &RuntimePin) -> Result<()> {
    if pin.command.is_empty() || !pin.files.contains_key(&pin.command[0]) || pin.files.len() > 2 {
        return Err(error("runtime-lock-invalid"));
    }
    if let Some(package) = &pin.package {
        package::verify(package)?;
    }
    Ok(())
}

fn verify_runtime(pin: &RuntimePin) -> Result<()> {
    verify_pin_package(pin)?;
    verify_executables(&pin.files)
}

fn verify_executables(files: &BTreeMap<String, String>) -> Result<()> {
    for (path, hash) in files {
        if executable_digest(Path::new(path))? != *hash {
            return Err(error("runtime-changed"));
        }
    }
    Ok(())
}

pub(crate) use crate::target_protocol::version::{INSPECTION_FILE, INSPECTION_SOURCE_LIMIT};

fn exchange(
    root: &Path,
    command: &[String],
    package: Option<&package::Package>,
    operation: &str,
    input: Value,
    source: Option<&[u8]>,
) -> Result<Value> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Response {
        protocol: String,
        request_id: String,
        result: Value,
    }
    let id = digest(&serde_json::to_vec(&json!({"operation":operation,"input":input})).unwrap());
    let request = serde_json::to_vec(
        &json!({"protocol":PROTOCOL,"request_id":id,"operation":operation,"input":input}),
    )
    .unwrap();
    let limits = crate::target_protocol::transport::TransportLimits {
        timeout_ms: 30_000,
        max_request_bytes: 8 * 1024 * 1024,
        max_output_bytes: 8 * 1024 * 1024,
        ..Default::default()
    };
    let package_root = package.map(package::root).transpose()?;
    let response = crate::target_protocol::runtime_exchange_with_source(
        &crate::target_protocol::transport::AdapterCommand {
            program: command[0].clone().into(),
            args: command[1..].to_vec(),
        },
        &request,
        root,
        &limits,
        package
            .zip(package_root.as_deref())
            .map(|(p, root)| (root, &p.files)),
        source,
    )
    .map_err(|failure| {
        #[cfg(test)]
        eprintln!("runtime exchange refused in {root:?}: {failure:?}");
        match failure {
            crate::target_protocol::TargetFailure::TransportFailed { detail } => {
                error(&format!("runtime-{detail}"))
            }
            _ => error("runtime-execution-failed"),
        }
    })?;
    if cfg!(windows) && response.exit_code as u32 == 0xC000_0135 {
        // STATUS_DLL_NOT_FOUND identifies a loader failure without naming the DLL.
        return Err(error("runtime-dll-not-found"));
    }
    if response.exit_code != 0 {
        return Err(error("runtime-exit-failed"));
    }
    // The config permits YAML; the process wire is exactly one JSON object.
    serde_json::from_slice::<Value>(&response.stdout)
        .map_err(|_| error("runtime-response-invalid"))?;
    let response: Response = serde_json::from_value(config::value(&response.stdout)?)
        .map_err(|_| error("runtime-response-invalid"))?;
    if response.protocol != PROTOCOL || response.request_id != id {
        return Err(error("runtime-response-mismatch"));
    }
    Ok(response.result)
}

fn describe_service(
    root: &Path,
    command: &[String],
    package: Option<&package::Package>,
) -> Result<Description> {
    let d: Description = serde_json::from_value(exchange(
        root,
        command,
        package,
        "describe",
        json!({}),
        None,
    )?)
    .map_err(|_| error("runtime-description-invalid"))?;
    if !config::token(&d.id)
        || semver::Version::parse(&d.version).is_err()
        || [
            &d.capabilities,
            &d.rules_api,
            &d.operations,
            &d.binding_apis,
        ]
        .iter()
        .any(|values| {
            values.len() > 128
                || values.iter().any(|s| !config::token(s))
                || values
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    != values.len()
        })
    {
        return Err(Error::version("runtime-api"));
    }
    Ok(d)
}

const PURE_RPC_CACHE_LIMIT: usize = 512;

fn is_cacheable_service_operation(operation: &str) -> bool {
    matches!(
        operation,
        "managed.layout"
            | "managed.nativeSymbol"
            | "managed.render"
            | "managed.inspectAdapter"
            | "managed.inspectBinding"
            | "discovery.describe"
    )
}

fn pure_rpc_cache_key(
    command: &[String],
    files: &BTreeMap<String, String>,
    package: Option<&package::Package>,
    operation: &str,
    input: &Value,
    source: Option<&[u8]>,
) -> String {
    let payload = json!({
        "command": command,
        "files": files,
        "package": package.map(|p| p.digest.as_str()),
        "operation": operation,
        "input": input,
        "source": source.map(digest),
    });
    digest(&serde_json::to_vec(&payload).unwrap())
}

fn pure_rpc_cache() -> &'static Mutex<HashMap<String, Value>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Value>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn describe_service_cached(
    root: &Path,
    command: &[String],
    files: &BTreeMap<String, String>,
    package: Option<&package::Package>,
) -> Result<Description> {
    let key = pure_rpc_cache_key(command, files, package, "describe", &json!({}), None);
    if let Ok(guard) = pure_rpc_cache().lock() {
        if let Some(hit) = guard.get(&key) {
            if let Ok(description) = serde_json::from_value::<Description>(hit.clone()) {
                return Ok(description);
            }
        }
    }
    let description = describe_service(root, command, package)?;
    verify_executables(files)?;
    if let Ok(serialized) = serde_json::to_value(&description) {
        if let Ok(mut guard) = pure_rpc_cache().lock() {
            if guard.len() >= PURE_RPC_CACHE_LIMIT {
                guard.clear();
            }
            guard.insert(key, serialized);
        }
    }
    Ok(description)
}

fn describe(
    root: &Path,
    command: &[String],
    package: Option<&package::Package>,
) -> Result<Description> {
    let d = describe_service(root, command, package)?;
    if !d.rules_api.iter().any(|s| s == RULES_API) || !d.operations.iter().any(|s| s == "check") {
        return Err(Error::version("runtime-api"));
    }
    Ok(d)
}
fn service_pin(root: &Path, id: &str, source: &config::Source) -> Result<RuntimePin> {
    let session = Session::new(root, source)?;
    let description = describe_service(root, &session.command, session.package.as_ref())?;
    services::check_role(id, &description)?;
    if session.package.as_ref().is_some_and(|p| {
        p.manifest.id != description.id || p.manifest.version != description.version
    }) {
        return Err(error("runtime-identity-mismatch"));
    }
    let pin = RuntimePin {
        command: session.command,
        files: session.files,
        description,
        package: session.package,
    };
    verify_runtime(&pin)?;
    Ok(pin)
}

pub fn load(root: &Path) -> Result<config::Config> {
    config::decode(&read(root, config::CONFIG, 128 * 1024)?)
}
fn config_digest(config: &config::Config) -> String {
    digest(&serde_json::to_vec(config).unwrap())
}

fn check_target_version(root: &Path, pin: &RuntimePin, version: Option<&str>) -> Result<()> {
    let Some(version) = version else {
        return Ok(());
    };
    if !pin
        .description
        .operations
        .iter()
        .any(|op| op == "target.version")
    {
        return Err(Error::version("target-version-unsupported")
            .with_subject(version)
            .with_reason("operation-missing"));
    }
    let reply = exchange(
        root,
        &pin.command,
        pin.package.as_ref(),
        "target.version",
        json!({"version":version}),
        None,
    )?;
    if reply != json!({"version":version,"supported":true}) {
        return Err(Error::version("target-version-unsupported")
            .with_subject(version)
            .with_reason("version-rejected"));
    }
    Ok(())
}

fn compatible(runtime: &Description, package: &package::Package) -> Result<Rules> {
    let r = rules(package)?;
    if let Some(missing) = r
        .requires
        .iter()
        .find(|c| !runtime.capabilities.contains(c))
    {
        return Err(Error::version("rules-capability-missing").with_subject(missing));
    }
    if let Some(compat) = &package.manifest.compatibility {
        if !compat.runtimes.is_empty() {
            let runtime_version = semver::Version::parse(&runtime.version)
                .map_err(|_| Error::version("runtime-api"))?;
            let matched = compat.runtimes.iter().any(|req| {
                req.id == runtime.id
                    && req.version.as_ref().is_none_or(|constraint| {
                        semver::VersionReq::parse(constraint)
                            .is_ok_and(|ver_req| ver_req.matches(&runtime_version))
                    })
            });
            if !matched {
                return Err(Error::version("rules-runtime-incompatible")
                    .with_subject(&package.manifest.id)
                    .with_reason(format!("{}@{}", runtime.id, runtime.version)));
            }
        }
        if let Some(missing) = compat
            .bindings
            .iter()
            .find(|b| !runtime.binding_apis.contains(b))
        {
            return Err(Error::version("rules-binding-unsupported")
                .with_subject(missing)
                .with_reason(&package.manifest.id));
        }
    }
    if !runtime.binding_apis.is_empty() {
        if let Some(missing) = r
            .bindings
            .keys()
            .find(|b| !runtime.binding_apis.contains(b))
        {
            return Err(Error::version("rules-binding-unsupported")
                .with_subject(missing)
                .with_reason(&package.manifest.id));
        }
    }
    Ok(r)
}

/// Reject ambiguous capability-provider overlap when multiple rules packs are
/// configured on the same component (issue #197). Pure portable policy packs
/// (no `bindings`) may share capabilities freely, and packs binding disjoint
/// capabilities (e.g. `http.routes/v1` + `mcp.tools/v1`) compose cleanly.
fn check_rules_composition(selected: &[(&str, &Rules)]) -> Result<()> {
    let mut owners: BTreeMap<&str, &str> = BTreeMap::new();
    for &(pack_id, pack_rules) in selected {
        let mut claims: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for (binding_api, config) in &pack_rules.bindings {
            if let Some(cap) = config.get("capability").and_then(Value::as_str) {
                claims.insert(cap);
            } else if !pack_rules.requires.is_empty() {
                for cap in &pack_rules.requires {
                    claims.insert(cap.as_str());
                }
            } else {
                claims.insert(binding_api.as_str());
            }
        }
        for claim in claims {
            if let Some(&prior) = owners.get(claim) {
                return Err(Error::version("rules-capability-conflict")
                    .with_subject(claim)
                    .with_reason(format!("{prior} vs {pack_id}")));
            }
            owners.insert(claim, pack_id);
        }
    }
    Ok(())
}

pub fn lock(root: &Path, offline: bool, per_platform: bool) -> Result<LockDocument> {
    if offline {
        return verify_selections(root, false).map(|(_, document)| document);
    }
    let config = load(root)?;
    if config.components.is_empty() && config.services.is_empty() {
        return Err(error("components-empty"));
    }
    let mut components = BTreeMap::new();
    for (id, component) in &config.components {
        let on_component = |err: Error| err.with_component(id);
        let package = match &component.runtime {
            config::Source::Package(source) => {
                Some(package::resolve(root, source, "runtime", false).map_err(on_component)?)
            }
            config::Source::Executable(_) => None,
        };
        let argv = match (&component.runtime, &package) {
            (_, Some(p)) => &p.manifest.command,
            (config::Source::Executable(e), _) => &e.command,
            _ => unreachable!(),
        };
        let (command, files) = pin_command(root, argv, package.as_ref()).map_err(on_component)?;
        let description = describe(root, &command, package.as_ref()).map_err(on_component)?;
        if package.as_ref().is_some_and(|p| {
            p.manifest.id != description.id || p.manifest.version != description.version
        }) {
            return Err(error("runtime-identity-mismatch").with_component(id));
        }
        let runtime = RuntimePin {
            command,
            files,
            description,
            package,
        };
        verify_runtime(&runtime).map_err(on_component)?;
        check_target_version(root, &runtime, component.target_version.as_deref())
            .map_err(on_component)?;
        let mut selected_rules = Vec::new();
        let mut decoded_rules = Vec::new();
        for source in &component.rules {
            let package = package::resolve(root, source, "rules", false).map_err(on_component)?;
            let decoded = compatible(&runtime.description, &package).map_err(on_component)?;
            if selected_rules
                .iter()
                .any(|p: &package::Package| p.manifest.id == package.manifest.id)
            {
                return Err(error("rules-duplicate").with_component(id));
            }
            decoded_rules.push((package.manifest.id.clone(), decoded));
            selected_rules.push(package);
        }
        let composition: Vec<(&str, &Rules)> = decoded_rules
            .iter()
            .map(|(pack_id, rules)| (pack_id.as_str(), rules))
            .collect();
        check_rules_composition(&composition).map_err(on_component)?;
        components.insert(
            id.clone(),
            ComponentPin {
                runtime,
                rules: selected_rules,
            },
        );
    }
    let services = config
        .services
        .iter()
        .map(|(id, source)| {
            Ok((
                id.clone(),
                service_pin(root, id, source).map_err(|err| err.with_service(id))?,
            ))
        })
        .collect::<Result<_>>()?;
    sql::validate_bindings(&config, &services)?;
    let mut lock = Lock {
        schema: "lekalo/runtime-lock/v2".into(),
        config_digest: config_digest(&config),
        components,
        services,
    };
    for (id, pin) in &mut lock.services {
        make_portable(pin, &config.services[id])?;
    }
    for (id, component) in &mut lock.components {
        make_portable(&mut component.runtime, &config.components[id].runtime)?;
    }
    // All writers take the same project lock before reading the previous
    // platform table or publishing a replacement. Readers see one whole file.
    let _guard =
        crate::project_writer::WriterLock::acquire(root).map_err(|_| error("writer-lock-held"))?;
    if config_digest(&load(root)?) != lock.config_digest {
        return Err(error("lock-config-changed"));
    }
    let document = platform_lock::replace(root, lock, per_platform)?;
    write_lock(root, &document)?;
    Ok(document)
}

fn write_lock(root: &Path, lock: &LockDocument) -> Result<()> {
    use std::io::Write;
    // Never publish a lock that check_lock cannot read. Preserve an existing
    // usable lock when a composition exceeds the shared document budget.
    let bytes = serde_json::to_vec_pretty(lock).map_err(|_| error("lock-write-failed"))?;
    if bytes.len() > LOCK_LIMIT {
        return Err(error("lock-limit"));
    }
    let path = root.join(config::LOCK);
    if std::fs::symlink_metadata(&path).is_ok_and(|m| !m.is_file() || m.file_type().is_symlink()) {
        return Err(error("lock-path-invalid"));
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(root).map_err(|_| error("lock-write-failed"))?;
    temporary
        .write_all(&bytes)
        .map_err(|_| error("lock-write-failed"))?;
    temporary
        .persist(path)
        .map_err(|_| error("lock-write-failed"))?;
    Ok(())
}

pub fn check_lock(root: &Path) -> Result<Lock> {
    verify_selections(root, false).map(|(lock, _)| lock)
}

/// Restore only the snapshots selected by the committed lock.
pub fn restore(root: &Path) -> Result<LockDocument> {
    verify_selections(root, true).map(|(_, document)| document)
}

const LOCK_LIMIT: usize = 8 * 1024 * 1024;

fn declared_command<'a>(pin: &'a RuntimePin, source: &'a config::Source) -> Result<&'a [String]> {
    match (source, &pin.package) {
        (config::Source::Executable(e), None) => Ok(&e.command),
        (config::Source::Package(source), Some(p))
            if *source == p.source && p.manifest.kind == "runtime" =>
        {
            Ok(&p.manifest.command)
        }
        _ => Err(error("lock-stale")),
    }
}

// Positions, rather than host paths, identify the executable and its optional entry.
fn file_slots(command: &[String], files: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    command
        .iter()
        .take(2)
        .enumerate()
        .filter_map(|(i, arg)| files.get(arg).map(|hash| (i.to_string(), hash.clone())))
        .collect()
}

fn make_portable(pin: &mut RuntimePin, source: &config::Source) -> Result<()> {
    let argv = declared_command(pin, source)?.to_vec();
    pin.files = file_slots(&pin.command, &pin.files);
    pin.command = argv;
    Ok(())
}

fn locate_runtime(
    root: &Path,
    source: &config::Source,
    pin: &mut RuntimePin,
    portable: bool,
) -> Result<()> {
    if let Some(package) = &pin.package {
        package::verify(package)?;
    }
    let argv = declared_command(pin, source)?;
    let (command, files) = pin_command(root, argv, pin.package.as_ref())?;
    let unchanged = if portable {
        pin.command == argv && pin.files == file_slots(&command, &files)
    } else {
        pin.command == command && pin.files == files
    };
    if !unchanged {
        return Err(error("runtime-changed"));
    }
    pin.command = command;
    pin.files = files;
    Ok(())
}

fn verify_selections(root: &Path, restore: bool) -> Result<(Lock, LockDocument)> {
    let config = load(root)?;
    if config.components.is_empty() && config.services.is_empty() {
        return Err(error("components-empty"));
    }
    let document = platform_lock::read_document(root)?;
    let mut lock = document.for_host()?.clone();
    let portable = lock.schema == "lekalo/runtime-lock/v2";
    if !(portable || lock.schema == "lekalo/runtime-lock/v1")
        || lock.config_digest != config_digest(&config)
        || !lock.components.keys().eq(config.components.keys())
        || !lock.services.keys().eq(config.services.keys())
    {
        return Err(error("lock-stale"));
    }
    for (id, pin) in &mut lock.services {
        let on_service = |err: Error| err.with_service(id);
        let source = &config.services[id];
        declared_command(pin, source).map_err(on_service)?;
        if restore {
            if let Some(p) = &pin.package {
                package::restore(root, p).map_err(on_service)?;
            }
        }
        services::check_role(id, &pin.description).map_err(on_service)?;
        locate_runtime(root, source, pin, portable).map_err(on_service)?;
    }
    sql::validate_bindings(&config, &lock.services)?;
    for (id, pin) in &mut lock.components {
        let on_component = |err: Error| err.with_component(id);
        let component = &config.components[id];
        declared_command(&pin.runtime, &component.runtime).map_err(on_component)?;
        if restore {
            if let Some(p) = &pin.runtime.package {
                package::restore(root, p).map_err(on_component)?;
            }
        }
        locate_runtime(root, &component.runtime, &mut pin.runtime, portable)
            .map_err(on_component)?;
        if component.rules.len() != pin.rules.len() {
            return Err(error("lock-stale").with_component(id));
        }
        let mut seen_ids = std::collections::BTreeSet::new();
        let mut decoded_rules = Vec::with_capacity(pin.rules.len());
        for (source, p) in component.rules.iter().zip(&pin.rules) {
            if source != &p.source || p.manifest.kind != "rules" {
                return Err(error("lock-stale").with_component(id));
            }
            if !seen_ids.insert(p.manifest.id.as_str()) {
                return Err(error("rules-duplicate").with_component(id));
            }
            if restore {
                package::restore(root, p).map_err(on_component)?;
            }
            let decoded = compatible(&pin.runtime.description, p).map_err(on_component)?;
            decoded_rules.push((p.manifest.id.as_str(), decoded));
        }
        let composition: Vec<(&str, &Rules)> = decoded_rules
            .iter()
            .map(|(pack_id, rules)| (*pack_id, rules))
            .collect();
        check_rules_composition(&composition).map_err(on_component)?;
    }
    Ok((lock, document))
}

fn sources(root: &Path, component: &config::Component) -> Result<Vec<Value>> {
    use crate::project_fs::{EntryType, Fs};
    let fs = Fs::open(root).map_err(|_| error("project-unreadable"))?;
    let base = Path::new(&component.path)
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    let mut files = Vec::new();
    let mut total = 0;
    let mut seen = 0;
    let mut pending = vec![(base.clone(), 0usize)];
    while let Some((dir, depth)) = pending.pop() {
        if depth > 32 {
            return Err(error("source-depth-limit"));
        }
        let entries = fs
            .entries_bounded(&dir, 4096)
            .map_err(|_| error("source-unreadable"))?;
        for (name, kind) in entries {
            seen += 1;
            if seen > 4096 {
                return Err(error("source-entry-limit"));
            }
            if name.starts_with('.') || matches!(name.as_str(), config::CONFIG | config::LOCK) {
                continue;
            }
            let path = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            if kind == EntryType::Directory {
                pending.push((path, depth + 1));
                continue;
            }
            if kind != EntryType::File {
                return Err(error("source-file-type"));
            }
            let relative = if base.is_empty() {
                path
            } else {
                path[base.len() + 1..].to_owned()
            };
            let bytes = fs
                .read_file_opt(&dir, &name, 1024 * 1024)
                .map_err(|_| error("source-unreadable"))?
                .ok_or_else(|| error("source-changed"))?;
            total += bytes.len();
            if files.len() >= 1024 || total > 4 * 1024 * 1024 {
                return Err(error("source-size-limit"));
            }
            let hash = digest(&bytes);
            let content = String::from_utf8(bytes).map_err(|_| error("source-encoding"))?;
            files.push(json!({"path":relative,"digest":hash,"content":content}));
        }
    }
    files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(files)
}

pub fn check(root: &Path, selected: Option<&str>) -> Result<Value> {
    evaluate(root, selected, None)
}

/// Export one validated fact. The digest includes its selector and rules package
/// but excludes private source inputs and machine-local executable paths.
pub fn export(root: &Path, component: &str, package: &str, rule: &str) -> Result<Value> {
    evaluate(root, Some(component), Some((package, rule)))
}

fn evaluate(root: &Path, selected: Option<&str>, export: Option<(&str, &str)>) -> Result<Value> {
    let mut exported = None;
    let config = load(root)?;
    let lock = check_lock(root)?;
    if selected.is_some_and(|id| !config.components.contains_key(id)) {
        return Err(error("component-unknown"));
    }
    let mut reports = Vec::new();
    let mut finding_count = 0;
    for (id, component) in &config.components {
        if selected.is_some_and(|selected| selected != id) {
            continue;
        }
        let on_component = |err: Error| err.with_component(id);
        let pin = &lock.components[id];
        let current = describe(root, &pin.runtime.command, pin.runtime.package.as_ref())
            .map_err(on_component)?;
        if serde_json::to_value(&current).unwrap()
            != serde_json::to_value(&pin.runtime.description).unwrap()
        {
            return Err(error("runtime-description-changed").with_component(id));
        }
        let packs: Vec<Value> = pin
            .rules
            .iter()
            .map(|p| {
                Ok(json!({"id":p.manifest.id,"version":p.manifest.version,"digest":p.digest,"rules":compatible(&current,p).map_err(on_component)?}))
            })
            .collect::<Result<_>>()?;
        let files = sources(root, component).map_err(on_component)?;
        check_target_version(root, &pin.runtime, component.target_version.as_deref())
            .map_err(on_component)?;
        let mut input = json!({"component":id,"files":files,"rules":packs});
        if let Some(version) = &component.target_version {
            input["target_version"] = json!(version);
        }
        let source_digest = digest(&serde_json::to_vec(&input["files"]).unwrap());
        let response = exchange(
            root,
            &pin.runtime.command,
            pin.runtime.package.as_ref(),
            "check",
            input,
            None,
        )
        .map_err(on_component)?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ResultRecord {
            state: String,
            facts: BTreeMap<String, BTreeMap<String, Value>>,
        }
        let result: ResultRecord = serde_json::from_value(response)
            .map_err(|_| error("runtime-result-invalid").with_component(id))?;
        if result.state != "complete" {
            return Err(error("runtime-incomplete")
                .with_component(id)
                .with_subject(&current.id));
        }
        if result.facts.len() != pin.rules.len() {
            return Err(error("rules-result-missing").with_component(id));
        }
        let mut findings = Vec::new();
        for package in &pin.rules {
            let pack = compatible(&current, package).map_err(on_component)?;
            let facts = result.facts.get(&package.manifest.id).ok_or_else(|| {
                error("rules-result-missing")
                    .with_component(id)
                    .with_subject(&package.manifest.id)
            })?;
            if facts.len() != pack.checks.len() {
                return Err(error("rules-result-missing")
                    .with_component(id)
                    .with_subject(&package.manifest.id));
            }
            for check in pack.checks {
                let fact = facts.get(&check.id).ok_or_else(|| {
                    error("rule-result-missing")
                        .with_component(id)
                        .with_subject(&check.id)
                })?;
                if export == Some((package.manifest.id.as_str(), check.id.as_str())) {
                    let contract = json!({"component":id,"package":package.manifest.id,"rule":check.id,
                        "rules_digest":package.digest,"fact":fact});
                    exported = Some(json!({"schema":"lekalo/runtime-export/v1","status":"valid",
                        "digest":digest(&serde_json::to_vec(&contract).unwrap()),"contract":contract}));
                }
                if !schema(&check.schema).map_err(on_component)?.is_valid(fact) {
                    finding_count += 1;
                    if finding_count > crate::diagnostics::types::limits::DIAGNOSTICS_PER_RESULT {
                        return Err(error("finding-limit").with_component(id));
                    }
                    findings.push(json!({"package":package.manifest.id,"rule":check.id,"code":"runtime.rule-failed"}));
                }
            }
        }
        verify_runtime(&pin.runtime).map_err(on_component)?;
        if digest(&serde_json::to_vec(&sources(root, component).map_err(on_component)?).unwrap())
            != source_digest
        {
            return Err(error("source-changed").with_component(id));
        }
        reports.push(json!({"component":id,"runtime":current.id,"status":if findings.is_empty(){"valid"}else{"invalid"},"findings":findings,"source_digest":source_digest}));
    }
    if export.is_some() && finding_count == 0 {
        return exported.ok_or_else(|| error("export-unknown"));
    }
    Ok(
        json!({"schema":"lekalo/runtime-check/v1","status":if reports.iter().all(|r|r["status"]=="valid"){"valid"}else{"invalid"},"components":reports}),
    )
}

fn parse_runtime_source(runtime: String) -> config::Source {
    if let Some(command) = runtime.strip_prefix("exec:") {
        config::Source::Executable(config::Executable {
            command: vec![command.to_owned()],
        })
    } else {
        config::Source::Package(runtime)
    }
}

pub fn init(
    root: &Path,
    component_name: String,
    runtime: Option<String>,
    target_version: Option<String>,
    rules: Vec<String>,
    path: String,
) -> Result<Value> {
    use std::io::Write;
    let mut components = BTreeMap::new();
    if let Some(runtime) = runtime {
        components.insert(
            component_name,
            config::Component {
                sql: None,
                target_version,
                path,
                runtime: parse_runtime_source(runtime),
                rules,
            },
        );
    } else if !rules.is_empty() || target_version.is_some() {
        return Err(error("runtime-required"));
    }
    let config = config::Config {
        schema: config::SCHEMA.into(),
        components,
        services: BTreeMap::new(),
    };
    let mut bytes = serde_json::to_vec_pretty(&config).unwrap();
    bytes.push(b'\n');
    config::decode(&bytes)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(config::CONFIG))
        .map_err(|_| error("config-exists"))?;
    file.write_all(&bytes)
        .map_err(|_| error("config-write-failed"))?;
    Ok(json!({"schema":config::SCHEMA,"status":"valid","path":config::CONFIG}))
}

/// Append one component to `lekalo.yaml`, creating the file if absent and never
/// overwriting an existing component declaration.
#[allow(clippy::too_many_arguments)]
pub fn add_component(
    root: &Path,
    name: String,
    path: String,
    runtime: String,
    target_version: Option<String>,
    rules: Vec<String>,
    sql_service: Option<String>,
    sql_dialect: Option<String>,
) -> Result<Value> {
    use std::io::Write;
    let sql = match (sql_service, sql_dialect) {
        (Some(service), Some(dialect)) => Some(config::SqlBinding { service, dialect }),
        (None, None) => None,
        _ => return Err(error("sql-binding-invalid")),
    };
    let config_path = root.join(config::CONFIG);
    let mut config = match std::fs::symlink_metadata(&config_path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => load(root)?,
        Ok(_) => return Err(error("config-path-invalid")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => config::Config {
            schema: config::SCHEMA.into(),
            components: BTreeMap::new(),
            services: BTreeMap::new(),
        },
        Err(_) => return Err(error("config-unreadable")),
    };
    if config.components.contains_key(&name) {
        return Err(error("component-exists").with_component(&name));
    }
    config.components.insert(
        name.clone(),
        config::Component {
            path,
            runtime: parse_runtime_source(runtime),
            target_version,
            sql,
            rules,
        },
    );
    let mut bytes = serde_json::to_vec_pretty(&config).unwrap();
    bytes.push(b'\n');
    config::decode(&bytes)?;
    let _guard =
        crate::project_writer::WriterLock::acquire(root).map_err(|_| error("writer-lock-held"))?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(root).map_err(|_| error("config-write-failed"))?;
    temporary
        .write_all(&bytes)
        .map_err(|_| error("config-write-failed"))?;
    temporary
        .persist(&config_path)
        .map_err(|_| error("config-write-failed"))?;
    Ok(json!({"schema":config::SCHEMA,"status":"valid","path":config::CONFIG,"component":name}))
}

/// Read-only summary of one pinned runtime executable or package.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RuntimePinSummary {
    pub id: String,
    pub version: String,
    #[serde(rename = "executableDigest")]
    pub executable_digest: String,
    #[serde(rename = "packageDigest")]
    pub package_digest: Option<String>,
}

/// Read-only summary of one pinned rules package.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RulesPinSummary {
    pub id: String,
    pub version: String,
    pub digest: String,
}

/// Read-only summary of one component's pinned runtime and rules packs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct ComponentPacksSummary {
    pub runtime: RuntimePinSummary,
    pub rules: Vec<RulesPinSummary>,
}

/// Read-only status of `lekalo.yaml` and `lekalo.runtime.lock` for doctor reports.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum RuntimePacksStatus {
    NotConfigured,
    Pinned {
        #[serde(rename = "configDigest")]
        config_digest: String,
        components: BTreeMap<String, ComponentPacksSummary>,
        services: BTreeMap<String, RuntimePinSummary>,
    },
    Blocked {
        #[serde(skip_serializing)]
        code: String,
        reason: String,
    },
}

fn summarize_runtime_pin(pin: &RuntimePin) -> RuntimePinSummary {
    RuntimePinSummary {
        id: pin.description.id.clone(),
        version: pin.description.version.clone(),
        executable_digest: pin.files.get(&pin.command[0]).cloned().unwrap_or_default(),
        package_digest: pin.package.as_ref().map(|package| package.digest.clone()),
    }
}

/// Inspect `lekalo.yaml` and `lekalo.runtime.lock` offline without spawning
/// runtimes or creating any cache directory.
pub fn inspect_packs_status(root: &Path) -> RuntimePacksStatus {
    match std::fs::symlink_metadata(root.join(config::CONFIG)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return RuntimePacksStatus::NotConfigured;
        }
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
        Ok(_) | Err(_) => {
            return RuntimePacksStatus::Blocked {
                code: "runtime.refused".to_owned(),
                reason: "config-path-invalid".to_owned(),
            };
        }
    }
    match check_lock(root) {
        Ok(lock) => {
            let components = lock
                .components
                .iter()
                .map(|(id, pin)| {
                    let rules = pin
                        .rules
                        .iter()
                        .map(|rule| RulesPinSummary {
                            id: rule.manifest.id.clone(),
                            version: rule.manifest.version.clone(),
                            digest: rule.digest.clone(),
                        })
                        .collect();
                    (
                        id.clone(),
                        ComponentPacksSummary {
                            runtime: summarize_runtime_pin(&pin.runtime),
                            rules,
                        },
                    )
                })
                .collect();
            let services = lock
                .services
                .iter()
                .map(|(id, pin)| (id.clone(), summarize_runtime_pin(pin)))
                .collect();
            RuntimePacksStatus::Pinned {
                config_digest: lock.config_digest,
                components,
                services,
            }
        }
        Err(err) => RuntimePacksStatus::Blocked {
            code: err.code,
            reason: err.detail,
        },
    }
}

/// Read-only inspection of `lekalo.yaml` and `lekalo.runtime.lock` without
/// executing external runtime processes.
pub fn status(root: &Path) -> Value {
    let config = match load(root) {
        Ok(config) => config,
        Err(err) => {
            return json!({
                "schema": "lekalo/runtime-status/v1",
                "verdict": "blocked",
                "lockState": "invalid",
                "components": [],
                "services": [],
                "error": err,
            });
        }
    };
    let (lock_state, lock, err) = match std::fs::symlink_metadata(root.join(config::LOCK)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            ("missing", None, Some(error("lock-missing")))
        }
        _ => match check_lock(root) {
            Ok(lock) => ("pinned", Some(lock), None),
            Err(err) => {
                let state = match err.detail.as_str() {
                    "file-missing" | "lock-missing" => "missing",
                    "lock-stale" | "lock-platform-unavailable" => "stale",
                    "runtime-changed" | "package-changed" => "changed",
                    _ => "invalid",
                };
                (state, None, Some(err))
            }
        },
    };
    let components: Vec<Value> = config
        .components
        .iter()
        .map(|(id, component)| {
            let pinned = lock.as_ref().and_then(|l| l.components.get(id));
            json!({
                "id": id,
                "path": component.path,
                "targetVersion": component.target_version,
                "sql": component.sql,
                "rulesCount": component.rules.len(),
                "runtime": pinned.map(|p| json!({
                    "id": p.runtime.description.id,
                    "version": p.runtime.description.version,
                    "capabilities": p.runtime.description.capabilities,
                    "bindingApis": p.runtime.description.binding_apis,
                })),
                "rules": pinned.map(|p| p.rules.iter().map(|r| json!({
                    "id": r.manifest.id,
                    "version": r.manifest.version,
                    "digest": r.digest,
                })).collect::<Vec<_>>()),
            })
        })
        .collect();
    let services: Vec<Value> = config
        .services
        .keys()
        .map(|id| {
            let pinned = lock.as_ref().and_then(|l| l.services.get(id));
            json!({
                "role": id,
                "runtime": pinned.map(|p| json!({
                    "id": p.description.id,
                    "version": p.description.version,
                    "operations": p.description.operations,
                })),
            })
        })
        .collect();
    json!({
        "schema": "lekalo/runtime-status/v1",
        "verdict": if lock.is_some() { "ready" } else { "blocked" },
        "lockState": lock_state,
        "components": components,
        "services": services,
        "error": err,
    })
}

/// A data-only provider pinned once for one host operation. Package resolution
/// and executable admission happen before the first exchange; subsequent calls
/// verify the same admitted executable and package bytes. A caller starts a new
/// session for a new analysis operation.
pub struct Session {
    root: PathBuf,
    command: Vec<String>,
    files: BTreeMap<String, String>,
    package: Option<package::Package>,
}
impl Session {
    /// Resolve a package or installed executable without a language registry.
    pub fn new(root: &Path, source: &config::Source) -> Result<Self> {
        let package = match source {
            config::Source::Package(source) => {
                Some(package::resolve(root, source, "runtime", false)?)
            }
            config::Source::Executable(_) => None,
        };
        let argv = match source {
            config::Source::Package(_) => &package.as_ref().unwrap().manifest.command,
            config::Source::Executable(command) => &command.command,
        };
        let (command, files) = pin_command(root, argv, package.as_ref())?;
        Ok(Self {
            root: root.to_path_buf(),
            command,
            files,
            package,
        })
    }
    /// Perform a bounded exchange in an empty strict sandbox.
    pub fn invoke(&self, operation: &str, input: Value) -> Result<Value> {
        self.invoke_checked(None, operation, input, None)
    }

    fn invoke_checked(
        &self,
        pin: Option<&RuntimePin>,
        operation: &str,
        input: Value,
        source: Option<&[u8]>,
    ) -> Result<Value> {
        if !config::token(operation) {
            return Err(error("operation-invalid"));
        }
        if let Some(pin) = pin {
            verify_pin_package(pin)?;
        }
        verify_executables(&self.files)?;
        let cache_key = is_cacheable_service_operation(operation).then(|| {
            pure_rpc_cache_key(
                &self.command,
                &self.files,
                self.package.as_ref(),
                operation,
                &input,
                source,
            )
        });
        if let Some(key) = &cache_key {
            if let Ok(guard) = pure_rpc_cache().lock() {
                if let Some(hit) = guard.get(key) {
                    return Ok(hit.clone());
                }
            }
        }
        let result = exchange(
            &self.root,
            &self.command,
            self.package.as_ref(),
            operation,
            input,
            source,
        )?;
        // Do not accept a response across a concurrent provider replacement.
        if let Some(pin) = pin {
            verify_pin_package(pin)?;
        }
        verify_executables(&self.files)?;
        if let Some(key) = cache_key {
            if let Ok(mut guard) = pure_rpc_cache().lock() {
                if guard.len() >= PURE_RPC_CACHE_LIMIT {
                    guard.clear();
                }
                guard.insert(key, result.clone());
            }
        }
        Ok(result)
    }
}
/// Invoke a single operation with a fresh provider session.
pub fn invoke(
    root: &Path,
    source: &config::Source,
    operation: &str,
    input: Value,
) -> Result<Value> {
    Session::new(root, source)?.invoke(operation, input)
}

#[cfg(test)]
mod review_regressions {
    use super::*;

    #[test]
    fn provider_session_refuses_replaced_program_or_entry_before_execution() {
        for changed in ["provider", "entry"] {
            let root = tempfile::tempdir().unwrap();
            for name in ["provider", "entry"] {
                std::fs::write(root.path().join(name), b"admitted bytes").unwrap();
            }
            let source = config::Source::Executable(config::Executable {
                command: vec![
                    root.path().join("provider").to_string_lossy().into_owned(),
                    "entry".into(),
                ],
            });
            let session = Session::new(root.path(), &source).unwrap();
            verify_executables(&session.files).unwrap();
            std::fs::write(root.path().join(changed), b"replacement bytes").unwrap();
            assert_eq!(
                session.invoke("describe", json!({})).unwrap_err().detail,
                "runtime-changed"
            );
        }
    }

    #[test]
    fn schema_keywords_in_property_names_and_literals_are_data() {
        let validator = schema(&json!({"type":"object", "properties": {
            "$ref": {"type":"string"}, "$id": {"const":{"$ref":"https://example.invalid"}},
            "$schema": {"enum":[{"$id":"literal"}]}
        }}))
        .unwrap();
        assert!(validator.is_valid(&json!({"$ref":"value", "$id":{"$ref":"https://example.invalid"}, "$schema":{"$id":"literal"}})));
        assert!(!validator.is_valid(&json!({"$ref": 3})));
        assert!(
            schema(&json!({"$defs":{"str":{"type":"string"}},"$ref":"#/$defs/str"}))
                .unwrap()
                .is_valid(&json!("value"))
        );
        for value in [
            json!({"properties":{"x":{"$ref":"file:///etc/passwd"}}}),
            json!({"allOf":[{"$id":"https://example.invalid"}]}),
            json!({"const":{"$ref":"https://example.invalid"},"$ref":"#/const"}),
        ] {
            assert!(schema(&value).is_err());
        }
        let sample =
            json!({"type":"object","required":["ok"],"properties":{"ok":{"type":"boolean"}}});
        let first = schema(&sample).unwrap();
        let second = schema(&sample).unwrap();
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn unsigned_json_numbers_survive_strict_frontend() {
        for value in [
            i64::MIN.to_string(),
            i64::MAX.to_string(),
            "9223372036854775808".into(),
            u64::MAX.to_string(),
        ] {
            let document = format!("{{\"value\":{value}}}");
            assert_eq!(
                config::value(document.as_bytes()).unwrap(),
                serde_json::from_str::<Value>(&document).unwrap()
            );
        }
        assert!(config::value(b"{\"value\":18446744073709551616}").is_err());
    }

    #[test]
    fn lock_budget_roundtrips_large_locks_and_preserves_previous_on_overflow() {
        let root = tempfile::tempdir().unwrap();
        let mut lock = Lock {
            schema: "lekalo/runtime-lock/v1".into(),
            config_digest: "x".repeat(2 * 1024 * 1024),
            components: BTreeMap::new(),
            services: BTreeMap::new(),
        };
        write_lock(root.path(), &LockDocument::Single(lock.clone())).unwrap();
        let bytes = read(root.path(), config::LOCK, LOCK_LIMIT).unwrap();
        let decoded: Lock = serde_json::from_value(config::value(&bytes).unwrap()).unwrap();
        assert_eq!(decoded.config_digest, lock.config_digest);
        lock.config_digest = "x".repeat(LOCK_LIMIT);
        assert_eq!(
            write_lock(root.path(), &LockDocument::Single(lock))
                .unwrap_err()
                .detail,
            "lock-limit"
        );
        assert_eq!(
            std::fs::read(root.path().join(config::LOCK)).unwrap(),
            bytes
        );
    }

    #[test]
    fn pure_rpc_cache_key_binds_verified_files_input_and_source() {
        let cmd = vec!["node".to_owned(), "render.cjs".to_owned()];
        let files_a = BTreeMap::from([
            ("node".to_owned(), digest(b"node-v1")),
            ("render.cjs".to_owned(), digest(b"script-v1")),
        ]);
        let files_b = BTreeMap::from([
            ("node".to_owned(), digest(b"node-v1")),
            ("render.cjs".to_owned(), digest(b"script-v2")),
        ]);
        let k1 = pure_rpc_cache_key(&cmd, &files_a, None, "managed.layout", &json!({}), None);
        let k2 = pure_rpc_cache_key(&cmd, &files_a, None, "managed.layout", &json!({}), None);
        assert_eq!(k1, k2);
        assert_ne!(
            k1,
            pure_rpc_cache_key(&cmd, &files_b, None, "managed.layout", &json!({}), None)
        );
        assert_ne!(
            pure_rpc_cache_key(
                &cmd,
                &files_a,
                None,
                "managed.inspectBinding",
                &json!({"path":"a.ts"}),
                Some(b"export function a() {}"),
            ),
            pure_rpc_cache_key(
                &cmd,
                &files_a,
                None,
                "managed.inspectBinding",
                &json!({"path":"a.ts"}),
                Some(b"export function b() {}"),
            )
        );
        assert!(is_cacheable_service_operation("managed.render"));
        assert!(is_cacheable_service_operation("managed.inspectAdapter"));
        assert!(is_cacheable_service_operation("discovery.describe"));
        assert!(!is_cacheable_service_operation("discovery.inspect"));
        assert!(!is_cacheable_service_operation("check"));
    }

    #[test]
    fn executable_digest_matches_streamed_bytes_and_refuses_tampered_cached_call() {
        let root = tempfile::tempdir().unwrap();
        let entry = root.path().join("entry.bin");
        let payload: Vec<u8> = (0..(96 * 1024)).map(|i| (i % 251) as u8).collect();
        std::fs::write(&entry, &payload).unwrap();
        assert_eq!(executable_digest(&entry).unwrap(), digest(&payload));

        // Even if an entry exists in the pure RPC cache for a session's original
        // digests, replacing the executable on disk must still refuse before cache hit.
        let program = root.path().join("provider");
        std::fs::write(&program, b"original-bin").unwrap();
        let source = config::Source::Executable(config::Executable {
            command: vec![program.to_string_lossy().into_owned(), "entry.bin".into()],
        });
        let session = Session::new(root.path(), &source).unwrap();
        let key = pure_rpc_cache_key(
            &session.command,
            &session.files,
            None,
            "managed.layout",
            &json!({}),
            None,
        );
        pure_rpc_cache()
            .lock()
            .unwrap()
            .insert(key, json!({"cached": true}));
        assert_eq!(
            session.invoke("managed.layout", json!({})).unwrap(),
            json!({"cached": true})
        );
        std::fs::write(&program, b"tampered-bin").unwrap();
        assert_eq!(
            session
                .invoke("managed.layout", json!({}))
                .unwrap_err()
                .detail,
            "runtime-changed"
        );
    }

    #[test]
    fn rules_composition_allows_disjoint_and_portable_packs_and_refuses_overlapping_bindings() {
        let pack = |requires: &[&str], bindings: Value| Rules {
            schema: RULES_API.into(),
            requires: requires.iter().map(|s| (*s).to_owned()).collect(),
            bindings: bindings
                .as_object()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect(),
            checks: vec![Check {
                id: "c1".into(),
                schema: json!({"type": "object"}),
            }],
        };

        // 1. Disjoint capability bindings on a shared binding API (FastAPI + FastMCP, Drizzle + Zod) compose cleanly.
        let fastapi = pack(
            &["http.routes/v1"],
            json!({"python.decorated-object/v1": {"capability": "http.routes/v1"}}),
        );
        let fastmcp = pack(
            &["mcp.tools/v1"],
            json!({"python.decorated-object/v1": {"capability": "mcp.tools/v1"}}),
        );
        check_rules_composition(&[("fastapi", &fastapi), ("fastmcp", &fastmcp)]).unwrap();

        // 2. One framework binding pack + one pure portable policy pack sharing `http.routes/v1` compose cleanly.
        let laravel = pack(
            &["http.routes/v1"],
            json!({"php.static-router/v1": {"files": ["routes/api.php"]}}),
        );
        let portable_policy = pack(&["http.routes/v1"], json!({}));
        check_rules_composition(&[("laravel", &laravel), ("http-policy", &portable_policy)])
            .unwrap();

        // 3. Two pure portable policy packs sharing `http.routes/v1` compose cleanly.
        let portable_policy_2 = pack(&["http.routes/v1"], json!({}));
        check_rules_composition(&[
            ("http-policy-a", &portable_policy),
            ("http-policy-b", &portable_policy_2),
        ])
        .unwrap();

        // 4. Two framework binding packs claiming the same capability (`http.routes/v1`) refuse explicitly.
        let symfony = pack(
            &["http.routes/v1"],
            json!({"php.attribute-router/v1": {"files": ["src/Controller/"]}}),
        );
        let err =
            check_rules_composition(&[("laravel", &laravel), ("symfony", &symfony)]).unwrap_err();
        assert_eq!(err.code, "runtime.incompatible");
        assert_eq!(err.detail, "rules-capability-conflict");
        let ctx = err.context.expect("conflict context");
        assert_eq!(ctx.subject.as_deref(), Some("http.routes/v1"));
        assert_eq!(ctx.reason.as_deref(), Some("laravel vs symfony"));

        // 5. Two binding packs with no `requires` claiming the same binding API refuse explicitly.
        let custom_a = pack(&[], json!({"custom.extractor/v1": {"mode": "a"}}));
        let custom_b = pack(&[], json!({"custom.extractor/v1": {"mode": "b"}}));
        let err =
            check_rules_composition(&[("pack-a", &custom_a), ("pack-b", &custom_b)]).unwrap_err();
        assert_eq!(err.detail, "rules-capability-conflict");
        let ctx = err.context.expect("conflict context");
        assert_eq!(ctx.subject.as_deref(), Some("custom.extractor/v1"));
        assert_eq!(ctx.reason.as_deref(), Some("pack-a vs pack-b"));
    }
}
