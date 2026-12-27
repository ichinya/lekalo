use lekalo_ci::{fixture_process::git, lower_hex, require, Result};
use serde_json::{json, Value};
use std::io;
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

const FIXTURES: &str = "tests/fixtures";
const MANIFEST: &str = "tests/fixtures/fixture-provenance.json";

fn verify_manifest(root: &Path) -> Result<(usize, usize)> {
    let document: Value = serde_json::from_slice(&fs::read(root.join(MANIFEST))?)?;
    require(
        document["manifestId"] == "dev.lekalo.fixture-provenance",
        "manifest identity",
    )?;
    require(
        document["version"]
            .as_str()
            .is_some_and(|version| !version.is_empty()),
        "manifest version",
    )?;
    let families = document["families"]
        .as_array()
        .filter(|families| !families.is_empty())
        .ok_or("families list")?;
    let mut on_disk = Vec::new();
    for entry in fs::read_dir(root.join(FIXTURES))? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "fixture family is not UTF-8")?;
        if !name.starts_with('.') && fs::metadata(entry.path())?.is_dir() {
            on_disk.push(name);
        }
    }
    on_disk.sort_unstable();
    let mut declared: Vec<_> = families
        .iter()
        .map(|value| {
            value["family"]
                .as_str()
                .ok_or("fixture family must be a string")
        })
        .collect::<std::result::Result<_, _>>()?;
    declared.sort_unstable();
    require(
        declared == on_disk,
        "the manifest must cover exactly the fixture families on disk",
    )?;

    let mut synthetic = 0;
    for family in families {
        let name = family["family"].as_str().unwrap();
        let evidence_refs = ["permissionRef", "licenseRef", "consentRef"];
        let mut allowed = vec!["family", "origin", "note"];
        match family["origin"].as_str() {
            Some("synthetic") => synthetic += 1,
            Some("evidence-backed") => {
                for key in evidence_refs {
                    let evidence = family
                        .get(key)
                        .filter(|evidence| !evidence.is_null())
                        .ok_or_else(|| format!("family {name}: missing {key}"))?;
                    let digest = evidence["evidenceId"]
                        .as_str()
                        .and_then(|value| value.strip_prefix("evidence-sha256:"));
                    require(
                        digest.is_some_and(|value| lower_hex(value, 64)),
                        format!("family {name}/{key}: opaque evidence identity"),
                    )?;
                    require(
                        evidence["note"]
                            .as_str()
                            .is_some_and(|note| !note.is_empty()),
                        format!("family {name}/{key}: human trace note"),
                    )?;
                    allowed.push(key);
                }
            }
            _ => {
                return Err(
                    format!("family {name}: origin must be synthetic or evidence-backed").into(),
                )
            }
        }
        for key in family.as_object().unwrap().keys() {
            require(
                allowed.contains(&key.as_str()),
                format!("family {name}: unknown member {key}"),
            )?;
        }
    }
    Ok((families.len(), synthetic))
}

fn binary_fixtures(root: &Path) -> Result<usize> {
    let paths = git(root, &["ls-files", "-z", "--", FIXTURES], "inventory")?;
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-fixture-provenance-")
        .tempdir()?;
    let canary = scratch.path().join("canary");
    let canary = canary.to_str().ok_or("canary path is not UTF-8")?;
    let mut count = 0;
    for path in std::str::from_utf8(&paths)?
        .split('\0')
        .filter(|path| !path.is_empty())
    {
        let mut bytes = fs::read(root.join(path))?;
        if !bytes.contains(&0) && !path.ends_with(".sqlite") {
            continue;
        }
        count += 1;
        let attributes = git(
            root,
            &["check-attr", "-z", "text", "eol", "--", path],
            "attributes",
        )?;
        let attributes: Vec<_> = std::str::from_utf8(&attributes)?.split('\0').collect();
        require(
            attributes.get(2) == Some(&"unset"),
            format!("{path}: binary fixture must be -text"),
        )?;
        require(
            attributes.get(5) == Some(&"unspecified"),
            format!("{path}: binary fixture must not set eol"),
        )?;
        // A file keeps the synchronous Git clean filter off the caller's stdin pipe.
        bytes.extend_from_slice(b"\r\nclean-filter-canary\r\n");
        fs::write(canary, bytes)?;
        let attribute_path = format!("--path={path}");
        let clean = git(
            root,
            &["hash-object", &attribute_path, "--", canary],
            "clean-hash",
        )?;
        let raw = git(
            root,
            &["hash-object", "--no-filters", "--", canary],
            "raw-hash",
        )?;
        require(
            clean == raw,
            format!("{path}: clean filtering rewrites binary fixture bytes"),
        )?;
    }
    require(
        count > 0,
        "binary fixture filter regression must exercise real fixtures",
    )?;
    Ok(count)
}

fn run() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["--test-corrupt-filter"] {
        use io::Write as _;

        // Test-only clean filter for the disposable Git index regression.
        let mut output = io::stdout().lock();
        io::copy(&mut io::stdin().lock(), &mut output)?;
        output.write_all(b"corrupt")?;
        return Ok(());
    }
    require(args.is_empty(), "Usage: ci-fixture-provenance")?;
    let root = env::current_dir()?;
    let (families, synthetic) = verify_manifest(&root)?;
    let binary = binary_fixtures(&root)?;
    println!(
        "{}",
        json!({
            "ok": true, "binaryFixtures": binary, "families": families,
            "synthetic": synthetic, "evidenceBacked": families - synthetic,
        })
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
