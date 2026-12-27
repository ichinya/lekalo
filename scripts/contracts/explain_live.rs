use lekalo_contract_gates::{capture_for, check_status, checkout_binary, Contracts, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const KNOWN: &str = "LEK-HIDDEN-009";
const RECIPE: &str = "LEK-FORMAT-001";
const UNKNOWN: &str = "LEK-TYPE-014";

pub(super) fn binary() -> Result<PathBuf> {
    let binary = match std::env::var_os("LEKALO_EXPLAIN_BIN") {
        Some(path) => std::path::absolute(path)?,
        None => checkout_binary()?,
    };
    if !binary.is_file() {
        return Err(format!("live CLI required: {}", binary.display()).into());
    }
    Ok(binary)
}

fn run(root: &Path, binary: &Path, args: &[&str], code: i32) -> Result<Output> {
    let output = capture_for(
        Command::new(binary)
            .current_dir(root)
            .arg("explain")
            .args(args),
        8 * 1024 * 1024,
        Duration::from_secs(30),
    )?;
    check_status(&output, args, code)?;
    Ok(output)
}

fn parse(bytes: &[u8]) -> Result<Value> {
    Ok(serde_json::from_slice(bytes)?)
}

fn utf8(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| format!("explain fixture path is not UTF-8: {}", path.display()).into())
}

fn lookup(root: &Path, schemas: &Contracts, binary: &Path) -> Result<()> {
    let known = run(root, binary, &[KNOWN, "--json"], 0)?;
    assert!(known.stderr.is_empty(), "success owns stdout");
    let known = parse(&known.stdout)?;
    schemas.validate("result", &known)?;
    assert_eq!(known["state"], "explained");
    let entries = known["explanations"].as_array().expect("explanations");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["code"], KNOWN);
    assert_eq!(entries[0]["source"]["provider"], "core");
    assert!(known
        .get("reasonCodes")
        .is_none_or(|value| value == &json!([])));
    assert!(!entries[0]["checks"]
        .as_str()
        .expect("explanation")
        .contains("undefined"));

    let by_rule = run(root, binary, &["hidden.observer-write", "--json"], 0)?;
    assert_eq!(parse(&by_rule.stdout)?["explanations"][0]["code"], KNOWN);
    let recipe = parse(&run(root, binary, &[RECIPE, "--json"], 0)?.stdout)?;
    let entry = &recipe["explanations"][0];
    assert_eq!(entry["executableRecipeId"], "core.canonical-format");
    let options = entry["fixOptions"].as_array().expect("fix options");
    let option = options
        .iter()
        .find(|option| option["recipeId"] == "core.canonical-format")
        .ok_or("recipe-linked fix option is absent")?;
    assert_eq!(option["class"], "safe");

    let unknown = parse(&run(root, binary, &[UNKNOWN, "--json"], 4)?.stdout)?;
    assert_eq!(unknown["status"], "unsupported");
    assert_eq!(unknown["payload"]["state"], "unexplained");
    assert_eq!(unknown["reasonCodes"], json!(["explain.code-unexplained"]));
    assert_eq!(unknown["payload"]["explanations"], json!([]));
    Ok(())
}

fn diagnostic_report(root: &Path, schemas: &Contracts, binary: &Path) -> Result<()> {
    let report = root.join("tests/fixtures/diagnostics/usage-envelope.json");
    let from_report = run(
        root,
        binary,
        &["--diagnostic-file", utf8(&report)?, "--json"],
        0,
    )?;
    let document = parse(&from_report.stdout)?;
    schemas.validate("result", &document)?;
    assert_eq!(document["state"], "explained");
    for explanation in document["explanations"].as_array().expect("explanations") {
        let report = &explanation["source"]["report"];
        assert!(report["message"]
            .as_str()
            .is_some_and(|text| !text.is_empty()));
    }
    let malformed = root.join("Cargo.toml");
    let malformed = run(
        root,
        binary,
        &["--diagnostic-file", utf8(&malformed)?, "--json"],
        1,
    )?;
    assert_eq!(
        parse(&malformed.stderr)?["reasonCodes"],
        json!(["explain.report-invalid"])
    );
    Ok(())
}

fn locale(root: &Path, binary: &Path) -> Result<()> {
    let human = run(root, binary, &[KNOWN], 0)?;
    let human = std::str::from_utf8(&human.stdout)?;
    assert!(human.contains(KNOWN) && human.contains("Checks:"));
    let english = run(root, binary, &[KNOWN, "--locale", "en", "--json"], 0)?;
    let russian = run(root, binary, &[KNOWN, "--locale", "ru", "--json"], 0)?;
    assert_eq!(
        english.stdout, russian.stdout,
        "locale changed machine bytes"
    );
    let russian = run(root, binary, &[KNOWN, "--locale", "ru"], 0)?;
    assert!(std::str::from_utf8(&russian.stdout)?.contains("Проверка:"));
    Ok(())
}

fn provider_references(
    root: &Path,
    schemas: &Contracts,
    provider: &Value,
    binary: &Path,
) -> Result<()> {
    let target = root.join("target");
    fs::create_dir_all(&target)?;
    let scratch = tempfile::Builder::new()
        .prefix("explain-providers-")
        .tempdir_in(target)?;
    let report = scratch.path().join("report.json");
    let provider_path = scratch.path().join("providers.json");
    let providers = provider["entries"]
        .as_array()
        .expect("provider catalog entries");
    let diagnostics: Vec<_> = providers
        .iter()
        .map(|entry| {
            let namespace = entry["namespace"].as_str().expect("provider namespace");
            let metadata: Map<_, _> = [(
                namespace.to_owned(),
                json!({"original_code":entry["originalCode"]}),
            )]
            .into_iter()
            .collect();
            json!({"code": KNOWN, "message":"synthetic provider finding", "metadata":metadata})
        })
        .collect();
    fs::write(&provider_path, serde_json::to_vec(provider)?)?;
    fs::write(
        &report,
        serde_json::to_vec(&json!({"diagnostics":diagnostics}))?,
    )?;
    let without = ["--diagnostic-file", utf8(&report)?, "--json"];
    let with = [
        "--diagnostic-file",
        utf8(&report)?,
        "--provider-catalog",
        utf8(&provider_path)?,
        "--json",
    ];
    let document = parse(&run(root, binary, &with, 0)?.stdout)?;
    schemas.validate("result", &document)?;
    assert_eq!(
        document["explanations"][0]["source"]["providerExplanations"],
        provider["entries"]
    );
    let missing = parse(&run(root, binary, &without, 0)?.stdout)?;
    assert_eq!(
        missing["explanations"][0]["source"]["providerExplanations"][0]["explanationRef"],
        Value::Null
    );

    let mut invalid = provider.clone();
    invalid["entries"]
        .as_array_mut()
        .expect("provider entries")
        .push(providers[0].clone());
    fs::write(&provider_path, serde_json::to_vec(&invalid)?)?;
    run(root, binary, &with, 1)?;
    let mut selectors = vec![KNOWN; 65];
    selectors.push("--json");
    run(root, binary, &selectors, 1)?;
    fs::write(&report, b"{\"diagnostics\":[],\"diagnostics\":[]}")?;
    run(root, binary, &without, 1)?;
    Ok(())
}

pub(super) fn verify(
    root: &Path,
    schemas: &Contracts,
    provider: &Value,
    binary: &Path,
) -> Result<()> {
    lookup(root, schemas, binary)?;
    diagnostic_report(root, schemas, binary)?;
    locale(root, binary)?;
    provider_references(root, schemas, provider, binary)
}

pub(super) fn goldens(root: &Path, binary: Option<&Path>) -> Result<()> {
    let report = root.join("tests/fixtures/explain/report.json");
    for (name, args, code) in [
        ("known-code", &[KNOWN, "--json"][..], 0),
        ("safe-recipe", &[RECIPE, "--json"], 0),
        ("unknown-code", &[UNKNOWN, "--json"], 4),
        (
            "diagnostic-file",
            &["--diagnostic-file", utf8(&report)?, "--json"],
            0,
        ),
    ] {
        let path = root.join(format!("tests/fixtures/explain/golden/{name}.json"));
        let expected = fs::read_to_string(&path)?;
        if let Some(binary) = binary {
            let output = run(root, binary, args, code)?;
            assert_eq!(
                std::str::from_utf8(&output.stdout)?.replace("\r\n", "\n"),
                expected.replace("\r\n", "\n"),
                "{} differs from live output",
                path.display(),
            );
        }
    }
    Ok(())
}
