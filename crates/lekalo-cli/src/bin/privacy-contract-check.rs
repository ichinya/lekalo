//! Maintainer command for on-disk privacy contract custody and decision replay.
#[cfg(test)]
#[path = "privacy_contract_check/coherence.rs"]
mod coherence;
#[cfg(test)]
#[path = "privacy_contract_check/subject.rs"]
mod subject;

use lekalo_core::privacy::{evaluate_decision, refs, FrozenRefs, TrustedContext};
use lekalo_core::runtime::digest;
use percent_encoding::percent_decode_str;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{env, fs};

type Result<T> = std::result::Result<T, String>;

const DECISION: &str = "--decision";

enum Check {
    Digest(&'static str),
    Sidecar {
        digest: &'static str,
        filename: &'static str,
    },
}

struct Contract {
    option: &'static str,
    filename: &'static str,
    check: Check,
    refusal: &'static str,
}

const CONTRACTS: &[Contract] = &[
    Contract {
        option: "--manifest",
        filename: "privacy-policy.v0.3.2.manifest.json",
        check: Check::Digest(refs::TRUSTED_MANIFEST_SHA256),
        refusal: "custody.manifest-untrusted",
    },
    Contract {
        option: "--manifest-sidecar",
        filename: "privacy-policy.v0.3.2.manifest.sha256",
        check: Check::Sidecar {
            digest: refs::TRUSTED_MANIFEST_SHA256,
            filename: "privacy-policy.v0.3.2.manifest.json",
        },
        refusal: "custody.manifest-sidecar-mismatch",
    },
    Contract {
        option: "--policy",
        filename: "privacy-policy.v0.3.2.json",
        check: Check::Digest(refs::POLICY_RAW_SHA256),
        refusal: "custody.policy-bytes-mismatch",
    },
    Contract {
        option: "--policy-sidecar",
        filename: "privacy-policy.v0.3.2.sha256",
        check: Check::Sidecar {
            digest: refs::POLICY_RAW_SHA256,
            filename: "privacy-policy.v0.3.2.json",
        },
        refusal: "custody.policy-sidecar-mismatch",
    },
    Contract {
        option: "--classification-contract",
        filename: "privacy-policy.v0.2.16.classification.json",
        check: Check::Digest(refs::CLASSIFICATION_CONTRACT_RAW_SHA256),
        refusal: "custody.classification-contract-bytes-mismatch",
    },
    Contract {
        option: "--classification-sidecar",
        filename: "privacy-policy.v0.2.16.classification.sha256",
        check: Check::Sidecar {
            digest: refs::CLASSIFICATION_CONTRACT_RAW_SHA256,
            filename: "privacy-policy.v0.2.16.classification.json",
        },
        refusal: "custody.classification-sidecar-mismatch",
    },
    Contract {
        option: "--authorizing-evidence-contract",
        filename: "privacy-authorizing-evidence.v0.2.16.json",
        check: Check::Digest(refs::AUTHORIZING_EVIDENCE_RAW_SHA256),
        refusal: "custody.authorizing-evidence-bytes-mismatch",
    },
    Contract {
        option: "--authorizing-evidence-sidecar",
        filename: "privacy-authorizing-evidence.v0.2.16.sha256",
        check: Check::Sidecar {
            digest: refs::AUTHORIZING_EVIDENCE_RAW_SHA256,
            filename: "privacy-authorizing-evidence.v0.2.16.json",
        },
        refusal: "custody.authorizing-evidence-sidecar-mismatch",
    },
    Contract {
        option: "--authorization-subject-profile",
        filename: "privacy-authorization-subject-profile.v0.2.16.json",
        check: Check::Digest(refs::AUTHORIZATION_SUBJECT_PROFILE_RAW_SHA256),
        refusal: "custody.subject-profile-bytes-mismatch",
    },
    Contract {
        option: "--authorization-subject-profile-sidecar",
        filename: "privacy-authorization-subject-profile.v0.2.16.sha256",
        check: Check::Sidecar {
            digest: refs::AUTHORIZATION_SUBJECT_PROFILE_RAW_SHA256,
            filename: "privacy-authorization-subject-profile.v0.2.16.json",
        },
        refusal: "custody.subject-profile-sidecar-mismatch",
    },
    Contract {
        option: "--input-schema",
        filename: "privacy-export.schema.v0.3.2.json",
        check: Check::Digest(refs::INPUT_SCHEMA_RAW_SHA256),
        refusal: "custody.input-schema-bytes-mismatch",
    },
    Contract {
        option: "--output-schema",
        filename: "privacy-export.schema.v0.3.2.output.json",
        check: Check::Digest(refs::OUTPUT_SCHEMA_RAW_SHA256),
        refusal: "custody.output-schema-bytes-mismatch",
    },
    Contract {
        option: "--cli-error-schema",
        filename: "privacy-cli-error.schema.v0.2.16.json",
        check: Check::Digest(refs::CLI_ERROR_SCHEMA_RAW_SHA256),
        refusal: "custody.cli-error-schema-bytes-mismatch",
    },
    Contract {
        option: "--classification-schema",
        filename: "privacy-export.schema.v0.2.16.classification.json",
        check: Check::Digest(refs::CLASSIFICATION_SCHEMA_RAW_SHA256),
        refusal: "custody.classification-schema-bytes-mismatch",
    },
    Contract {
        option: "--authority",
        filename: "authority-matrix.v0.3.2.json",
        check: Check::Digest(refs::AUTHORITY_RAW_SHA256),
        refusal: "custody.authority-bytes-mismatch",
    },
];

type Options = BTreeMap<String, String>;

fn options(args: impl IntoIterator<Item = String>) -> Result<Options> {
    let mut args = args.into_iter();
    let mut result = BTreeMap::new();
    while let Some(option) = args.next() {
        let value = (option == DECISION || CONTRACTS.iter().any(|entry| entry.option == option))
            .then(|| args.next())
            .flatten()
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("usage.unknown-or-missing-option:{option}"))?;
        result.insert(option, value);
    }
    Ok(result)
}

fn local_path(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    let value = value.split(['?', '#']).next().unwrap();
    let path = if let Some(url) = value.strip_prefix("file://") {
        let url = url
            .strip_prefix("localhost")
            .filter(|rest| rest.starts_with('/'))
            .unwrap_or(url);
        if !url.starts_with('/') {
            return Err("File URL must name a local path".into());
        }
        url
    } else if value.contains("://") {
        return Err("Only local file paths and file URLs are supported".into());
    } else {
        value
    };
    let lowercase = path.to_ascii_lowercase();
    if lowercase.contains("%2f") || cfg!(windows) && lowercase.contains("%5c") {
        return Err("File URL must not include encoded path separators".into());
    }
    let decoded = percent_decode_str(path)
        .decode_utf8()
        .map_err(|error| error.to_string())?;
    let path: &str = &decoded;
    #[cfg(windows)]
    let path = path
        .strip_prefix('/')
        .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        .unwrap_or(path);
    std::path::absolute(Path::new(path)).map_err(|error| error.to_string())
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).map_err(|error| {
        let reason = match error.kind() {
            io::ErrorKind::NotFound => "ENOENT: no such file or directory".into(),
            io::ErrorKind::PermissionDenied => "EACCES: permission denied".into(),
            _ => error.to_string(),
        };
        format!("{reason}, open '{}'", path.display())
    })
}

fn verify_files(root: &Path, args: &Options) -> Result<()> {
    // Load the complete set before checking any pin, as the original custody
    // command did. All admitted JSON bytes match those the core verifies.
    let read_contract = |contract: &Contract| {
        let path = match args.get(contract.option) {
            Some(path) => local_path(path)?,
            None => root.join(contract.filename),
        };
        read(&path)
    };
    let files = CONTRACTS
        .iter()
        .map(read_contract)
        .collect::<Result<Vec<_>>>()
        .map_err(|error| format!("custody.required-file-missing: {error}"))?;
    for (spec, bytes) in CONTRACTS.iter().zip(files) {
        let valid = match spec.check {
            Check::Digest(expected) => digest(&bytes).strip_prefix("sha256:") == Some(expected),
            Check::Sidecar { digest, filename } => {
                let text = String::from_utf8_lossy(&bytes);
                let trimmed = text.trim_matches(|ch: char| {
                    ch == '\u{feff}' || ch != '\u{0085}' && ch.is_whitespace()
                });
                trimmed == format!("{digest}  {filename}")
            }
        };
        if !valid {
            return Err(spec.refusal.into());
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    status: &'static str,
    policy_ref: lekalo_core::privacy::PolicyRef,
    authority_ref: lekalo_core::privacy::AuthorityRef,
    classification_contract_ref: lekalo_core::privacy::ClassificationContractRef,
    authorizing_evidence_contract_ref: lekalo_core::privacy::EvidenceContractRef,
    authorization_subject_profile_ref: lekalo_core::privacy::SubjectProfileRef,
    decision_contract_ref: lekalo_core::privacy::DecisionContractRef,
    input_schema_ref: lekalo_core::privacy::SchemaRef,
    output_schema_ref: lekalo_core::privacy::SchemaRef,
    cli_error_schema_ref: lekalo_core::privacy::SchemaRef,
    artifact_kind_count: usize,
    policy_lifecycle: &'static str,
    accepted: bool,
}

impl Summary {
    fn new(context: &TrustedContext) -> Self {
        let refs = FrozenRefs::frozen();
        Self {
            status: "valid",
            policy_ref: refs.policy,
            authority_ref: refs.authority,
            classification_contract_ref: refs.classification_contract,
            authorizing_evidence_contract_ref: refs.authorizing_evidence_contract,
            authorization_subject_profile_ref: refs.authorization_subject_profile,
            decision_contract_ref: refs.decision,
            input_schema_ref: refs.input_schema,
            output_schema_ref: refs.output_schema,
            cli_error_schema_ref: refs.cli_error_schema,
            artifact_kind_count: context.kind_ids().len(),
            policy_lifecycle: "accepted",
            accepted: true,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CliError {
    status: &'static str,
    reason_codes: [String; 1],
}

fn emit(mut stream: impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer_pretty(&mut stream, value).map_err(|error| error.to_string())?;
    writeln!(stream).map_err(|error| error.to_string())
}

fn contract_home() -> Result<PathBuf> {
    let cwd = env::current_dir().map_err(|error| error.to_string())?;
    // The verified executable can come from a different checkout path in CI.
    // Use the invoking checkout when present, including when a pin is missing.
    Ok(cwd
        .ancestors()
        .find(|path| path.join("crates/lekalo-cli/Cargo.toml").is_file())
        .map_or_else(
            || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts"),
            |checkout| checkout.join("contracts"),
        ))
}

fn run() -> Result<u8> {
    let args = options(env::args().skip(1))?;
    let root = contract_home()?;
    verify_files(&root, &args)?;
    let context = TrustedContext::embedded().map_err(|error| error.to_string())?;
    let out = io::stdout().lock();
    let Some(decision) = args.get(DECISION) else {
        emit(out, &Summary::new(context))?;
        return Ok(0);
    };
    let bytes = read(&local_path(decision)?)?;
    let input: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("custody.decision.json: {error}"))?;
    let result = evaluate_decision(&input, context);
    emit(out, &result.output)?;
    Ok(if result.malformed {
        1
    } else {
        result.output.exit_code()
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(reason) => {
            let _ = emit(
                io::stderr().lock(),
                &CliError {
                    status: "invalid",
                    reason_codes: [reason],
                },
            );
            ExitCode::FAILURE
        }
    }
}
