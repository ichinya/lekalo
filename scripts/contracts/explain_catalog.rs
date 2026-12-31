use lekalo_contract_gates::{diagnostic_registry, sha256, unique_json, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

pub(super) const CATALOG: &str = "contracts/explain-catalog.v1.3.6.json";
const REGISTRY: &str = "contracts/diagnostic-registry.v0.8.0.json";
const PROFILES: &str = "scripts/contracts/explain_catalog_profiles.json";
const WIRE_VERSION: &str = "0.8.0";
const CATALOG_VERSION: &str = "1.3.6";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profiles {
    families: BTreeMap<String, Family>,
    overrides: BTreeMap<String, Override>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Family {
    title: String,
    kind: String,
    matters: String,
    causes: Vec<String>,
    fixes: Vec<Fix>,
    before: String,
    after: String,
    targets: String,
    docs: String,
    waiver: String,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Override {
    causes: Option<Vec<String>>,
    fixes: Option<Vec<Fix>>,
    examples: Option<Vec<Example>>,
    targets: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Fix {
    class: FixClass,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipe_id: Option<String>,
    description: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
enum FixClass {
    Safe,
    Unsafe,
    Breaking,
    ManualOnly,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Example {
    before: String,
    after: String,
}

fn family_of(id: &str) -> &str {
    id.split('.').next().unwrap_or(id)
}

fn generate(root: &Path) -> Result<Value> {
    let registry_bytes = fs::read(root.join(REGISTRY))?;
    let registry = unique_json::parse(std::str::from_utf8(&registry_bytes)?)
        .map_err(|error| format!("{REGISTRY}: {error}"))?;
    if registry["schema_version"] != "lekalo/diagnostic-registry/v0.8.0"
        || registry["closed"] != true
    {
        return Err("unsupported diagnostic registry pin".into());
    }

    let profiles = fs::read_to_string(root.join(PROFILES))?;
    let profiles = unique_json::parse(&profiles).map_err(|error| format!("{PROFILES}: {error}"))?;
    let profiles: Profiles = serde_json::from_value(profiles)?;
    for (name, family) in &profiles.families {
        if family.title.is_empty()
            || family.kind.is_empty()
            || family.causes.is_empty()
            || !family.docs.starts_with("docs/")
        {
            return Err(format!("incomplete explanation template: {name}").into());
        }
    }

    let registry_rows = diagnostic_registry::entries(&registry);
    let mut families = BTreeMap::<_, BTreeSet<_>>::new();
    for row in registry_rows {
        let id = diagnostic_registry::id(row);
        let code = row["code"].as_str().ok_or("missing diagnostic code")?;
        families.entry(family_of(id)).or_default().insert(code);
    }
    let mut entries = BTreeMap::new();
    let defaults = Override::default();
    for row in registry_rows {
        let id = diagnostic_registry::id(row);
        let code = row["code"].as_str().expect("checked code");
        let family = family_of(id);
        let profile = profiles
            .families
            .get(family)
            .ok_or_else(|| format!("no family template for {id}"))?;
        let override_ = profiles.overrides.get(code).unwrap_or(&defaults);
        let causes = override_.causes.as_ref().unwrap_or(&profile.causes);
        let fixes = override_.fixes.as_ref().unwrap_or(&profile.fixes);
        let default_examples = [json!({"before": profile.before, "after": profile.after})];
        let examples = match &override_.examples {
            Some(examples) => json!(examples),
            None => json!(default_examples),
        };
        let target = override_.targets.as_ref().unwrap_or(&profile.targets);
        let mut statuses: Vec<String> = serde_json::from_value(row["allowed_statuses"].clone())?;
        statuses.sort_unstable();
        let blocking = statuses.iter().any(|status| status == "invalid");
        let related: Vec<_> = families[family]
            .iter()
            .copied()
            .filter(|other| *other != code)
            .collect();
        let recipe = fixes.iter().find_map(|fix| fix.recipe_id.as_deref());
        let doc = json!({
            "code":code,
            "ruleId":id,
            "title":profile.title,
            "category":row["category"],
            "checks":format!("The rule {}.", profile.kind),
            "rationale":format!("It matters because {}.", profile.matters),
            "rootCauses":causes,
            "fixOptions":fixes,
            "executableRecipeId":recipe,
            "examples":examples,
            "relatedCodes":related,
            "severityProfile":{
                "defaultSeverity":row["default_severity"],
                "severities":[row["default_severity"]],
                "allowedStatuses":statuses,
                "blocking":blocking,
                "waiverPolicy":profile.waiver
            },
            "targetNotes":[{"scope":"general","note":target}],
            "docsLinks":[{
                "version":WIRE_VERSION,
                "url":format!("https://dev.lekalo/docs/{WIRE_VERSION}/{}", &profile.docs["docs/".len()..])
            }]
        });
        if entries.insert(code, doc).is_some() {
            return Err(format!("code collision: {code}").into());
        }
    }
    Ok(json!({
        "schemaVersion":format!("lekalo/explain-catalog/v{WIRE_VERSION}"),
        "identity":format!("dev.lekalo.explain-catalog@{WIRE_VERSION}"),
        "catalogVersion":CATALOG_VERSION,
        "registryIdentity":registry["identity"],
        "registryDigest":sha256(registry_bytes),
        "closed":true,
        "entries":entries.into_values().collect::<Vec<_>>(),
    }))
}

pub(super) fn write_or_check(root: &Path, write: bool) -> Result<Value> {
    let path = root.join(CATALOG);
    let mut catalog = generate(root)?;
    catalog.sort_all_objects();
    let entries = catalog["entries"]
        .as_array()
        .expect("generated entries")
        .len();
    let expected = serde_json::to_string_pretty(&catalog)? + "\n";
    if write {
        let mut artifact = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        if path.is_file() {
            artifact
                .as_file()
                .set_permissions(fs::metadata(&path)?.permissions())?;
        }
        artifact.write_all(expected.as_bytes())?;
        artifact.persist(&path)?;
        return Ok(
            json!({"ok":true, "wrote":CATALOG, "entries":entries, "digest":sha256(expected)}),
        );
    }
    let current = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Err(format!("catalog-missing: {CATALOG}").into());
        }
        Err(error) => return Err(error.into()),
    };
    if current != expected.as_bytes() {
        return Err(format!(
            "catalog-drift: {CATALOG} (expected {}, found {})",
            sha256(expected),
            sha256(current)
        )
        .into());
    }
    Ok(json!({"ok":true, "gate":"explain-catalog-check", "entries":entries}))
}

pub(super) fn check_drift_refusal(root: &Path, current: &[u8], catalog: &Value) -> Result<()> {
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-explain-catalog-")
        .tempdir()?;
    for input in [REGISTRY, PROFILES] {
        let output = scratch.path().join(input);
        fs::create_dir_all(output.parent().unwrap())?;
        fs::copy(root.join(input), output)?;
    }
    let path = scratch.path().join(CATALOG);
    fs::write(&path, current)?;
    write_or_check(scratch.path(), false)?;
    let mut changed = catalog.clone();
    changed["entries"][0]["title"] = json!("drifted");
    let changed = serde_json::to_string_pretty(&changed)? + "\n";
    fs::write(&path, &changed)?;
    let refusal = write_or_check(scratch.path(), false).expect_err("drifted catalog admitted");
    assert!(
        refusal.to_string().starts_with("catalog-drift:"),
        "{refusal}"
    );
    assert_eq!(fs::read(path)?, changed.as_bytes());
    Ok(())
}
