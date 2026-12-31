use crate::canonical;
use crate::foundation_privacy_checker::{replay_matrices, Checker};
use crate::privacy_evaluator_corpus::Change;
use lekalo_contract_gates::{read_json_at, sha256, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

const ASSETS: &[(&str, &str)] = &[
    (
        "--manifest",
        "contracts/privacy-policy.v0.3.2.manifest.json",
    ),
    ("--policy", "contracts/privacy-policy.v0.3.2.json"),
    ("--authority", "contracts/authority-matrix.v0.3.2.json"),
    (
        "--input-schema",
        "contracts/privacy-export.schema.v0.3.2.json",
    ),
    (
        "--classification-contract",
        "contracts/privacy-policy.v0.2.16.classification.json",
    ),
    (
        "--authorizing-evidence-contract",
        "contracts/privacy-authorizing-evidence.v0.2.16.json",
    ),
    (
        "--authorization-subject-profile",
        "contracts/privacy-authorization-subject-profile.v0.2.16.json",
    ),
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CustodyOracle {
    format_version: u32,
    cases: Vec<CustodyCase>,
}

#[derive(Deserialize)]
struct CustodyCase {
    id: String,
    reason: String,
    operands: Vec<CustodyOperand>,
}

#[derive(Deserialize)]
struct CustodyOperand {
    flag: String,
    #[serde(flatten)]
    source: Source,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Source {
    Missing,
    Text { content: String },
    Document { changes: Vec<Change> },
}

fn asset(root: &Path, flag: &str) -> Result<Value> {
    let path = ASSETS
        .iter()
        .find(|(option, _)| *option == flag)
        .ok_or_else(|| format!("Unknown privacy fixture asset {flag}"))?
        .1;
    read_json_at(root, path)
}

fn policy_digest(policy: &Value) -> String {
    let mut projected = policy.clone();
    assert!(projected["policyRef"]
        .as_object_mut()
        .unwrap()
        .shift_remove("digest")
        .is_some());
    sha256(canonical(&projected))
}

fn frozen_documents(root: &Path, checker: &Checker<'_>) -> Result<usize> {
    let defaults = checker.run(&[], 0, false)?;
    let authority = asset(root, "--authority")?;
    let policy = asset(root, "--policy")?;
    let input = asset(root, "--input-schema")?;
    let evidence = asset(root, "--authorizing-evidence-contract")?;
    let manifest = asset(root, "--manifest")?;
    let output = read_json_at(root, "contracts/privacy-export.schema.v0.3.2.output.json")?;
    let kinds = authority["artifactKinds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["id"])
        .collect::<Vec<_>>();
    let policy_kinds = policy["artifactDefaults"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["artifactKind"])
        .collect::<Vec<_>>();
    assert_eq!(kinds.len(), 57);
    assert_eq!(kinds, policy_kinds);
    for key in [
        "authorityRef",
        "policyRef",
        "authorizationSubjectProfileRef",
        "classificationContractRef",
        "authorizingEvidenceContractRef",
    ] {
        assert_eq!(policy[key], defaults[key], "{key}");
    }
    let lifecycle = &policy["lifecycle"];
    assert_eq!(lifecycle["status"], "accepted");
    assert_eq!(lifecycle["accepted"], true);
    assert_eq!(lifecycle["currentProductRelease"], "0.0.1");
    assert_eq!(lifecycle["targetProductReleaseAfterAcceptance"], "0.0.2");
    assert_eq!(policy["policyRef"]["digest"], policy_digest(&policy));
    let issues: Vec<_> = policy["consumptionSeam"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["issue"].as_u64().unwrap())
        .collect();
    assert_eq!(issues, [87, 119, 121, 102]);
    let identity = &policy["repositoryIdentityPolicy"];
    assert_eq!(identity["declaredTokenCoherenceOnly"], true);
    assert_eq!(
        identity["callerFabricatedEqualityProvesPhysicalIdentity"],
        false
    );
    assert_eq!(identity["bindingAttestationInDecisionInput"], false);
    assert_eq!(
        identity["trustedBinding"]["ownedByIssues"],
        json!([119, 89])
    );
    assert_eq!(
        identity["trustedBinding"]["missingStaleOrUnverified"],
        "fail-closed-before-evaluator-invocation-or-decision-acceptance"
    );
    let constraint = &policy["constraintPolicy"];
    assert_eq!(constraint["localVocabularyOverridesAllowed"], false);
    assert_eq!(constraint["reviewedBroadeningGrants"], json!([]));
    assert_eq!(
        constraint["effectiveBaseline"],
        json!({
            "allowedOperations":["disposition-rule","all-sensitivity-rules"],
            "allowedTrustBoundaries":["operation-profile","all-sensitivity-rules"],
            "allowedAudiences":["destination-profile","all-sensitivity-rules"],
        })
    );
    assert_eq!(input["additionalProperties"], false);
    assert_eq!(output["additionalProperties"], false);
    for key in ["authorityRef", "policyRef"] {
        assert_eq!(
            input["$defs"][key]["properties"]["digest"]["const"],
            defaults[key]["digest"]
        );
    }
    let registry = evidence["registry"].as_array().unwrap();
    assert_eq!(registry.len(), 9);
    assert_eq!(
        evidence["trustedVerificationBoundary"]["callerDeclarationProvesAuthenticity"],
        false
    );
    for (field, definition) in [
        (
            "provenance.publicFixturePermissionRef",
            "publicFixturePermissionEvidence",
        ),
        (
            "provenance.publicFixtureLicenseRef",
            "publicFixtureLicenseEvidence",
        ),
        (
            "provenance.publicFixtureConsentRef",
            "publicFixtureConsentEvidence",
        ),
        (
            "provenance.consumerAclPermissionRef",
            "consumerAclPermissionEvidence",
        ),
        (
            "provenance.consumerRepositoryConsentRef",
            "consumerRepositoryConsentEvidence",
        ),
        (
            "provenance.exportTransferConsentRef",
            "exportTransferConsentEvidence",
        ),
        (
            "conflictResolution.decisionRef",
            "conflictResolutionEvidence",
        ),
        (
            "derivedArtifact.declassificationDecision.decisionRef",
            "declassificationEvidence",
        ),
        (
            "derivedArtifact.aggregationDecision.decisionRef",
            "aggregationEvidence",
        ),
    ] {
        let entry = registry
            .iter()
            .find(|entry| entry["authorizingField"] == field)
            .ok_or_else(|| format!("missing evidence field {field}"))?;
        let schema = &input["$defs"][definition]["properties"];
        assert_eq!(schema["evidenceKind"]["const"], entry["evidenceKind"]);
        assert_eq!(schema["purpose"]["const"], entry["purpose"]);
        assert_eq!(schema["outcome"]["enum"], entry["allowedOutcomes"]);
    }
    assert_eq!(manifest["acceptedContracts"].as_array().unwrap().len(), 1);
    assert!(manifest.get("yankedCandidates").is_none());
    assert_eq!(manifest["currentAcceptedRef"], defaults["policyRef"]);
    for (pointer, name) in [
        ("/properties/operation/properties/id/enum", "operation"),
        ("/properties/dataSensitivity/items/enum", "dataSensitivity"),
        ("/properties/exportDisposition/enum", "exportDisposition"),
        ("/$defs/repositoryRole/enum", "repositoryRole"),
        (
            "/$defs/sourceArtifact/properties/dataSensitivity/items/enum",
            "dataSensitivity",
        ),
        (
            "/$defs/sourceArtifact/properties/exportDisposition/enum",
            "exportDisposition",
        ),
    ] {
        assert_eq!(
            input.pointer(pointer).unwrap(),
            &policy["vocabularies"][name],
            "{pointer}"
        );
    }
    for name in ["sourceArtifact", "classificationRef"] {
        assert_eq!(input["$defs"][name]["additionalProperties"], false);
    }
    assert_eq!(
        input["$defs"]["valueState"]["oneOf"][1]["properties"]["state"]["enum"],
        json!(["unknown", "withheld", "unsupported"])
    );
    assert_eq!(
        output["properties"]["decision"]["enum"],
        policy["outputContract"]["decisions"]
    );
    assert_eq!(
        output["required"],
        json!([
            "decision",
            "reasonCodes",
            "requiredTransforms",
            "effectiveRefs",
            "derivedArtifactRequirements",
            "sourceTransferAllowed"
        ])
    );
    for key in [
        "classificationContractRef",
        "authorizingEvidenceContractRef",
        "authorizationSubjectProfileRef",
    ] {
        assert!(output["properties"]["effectiveRefs"]["required"]
            .as_array()
            .unwrap()
            .contains(&json!(key)));
    }
    for path in ["docs/privacy.md", "docs/adr/0002-privacy-export-policy.md"] {
        let text = fs::read_to_string(root.join(path))?.to_lowercase();
        for token in [
            "caller-fabricated equality",
            "#119",
            "#89",
            "physically resolved repository context",
        ] {
            assert!(text.contains(token), "{path}: missing {token}");
        }
    }
    Ok(kinds.len())
}

fn custody_controls(root: &Path, checker: &Checker<'_>) -> Result<usize> {
    let oracle: CustodyOracle =
        serde_json::from_value(checker.fixture("contract-custody-parity.json")?)?;
    assert_eq!(oracle.format_version, 1);
    let count = oracle.cases.len();
    assert_eq!(count, 27);
    let mut policy_mutations = 0;
    for (case_index, case) in oracle.cases.into_iter().enumerate() {
        policy_mutations += usize::from(case.id.starts_with("mutated-policy-"));
        let mut paths = Vec::new();
        for (index, operand) in case.operands.into_iter().enumerate() {
            let name = format!("contract-custody-{case_index}-{index}");
            let path = match operand.source {
                Source::Missing => checker.path(&name),
                Source::Text { content } => checker.write(&name, content)?,
                Source::Document { changes } => {
                    let mut raw = asset(root, &operand.flag)?;
                    for change in changes {
                        change.apply(&mut raw)?;
                    }
                    if operand.flag == "--policy" {
                        assert_eq!(
                            raw["policyRef"]["digest"],
                            policy_digest(&raw),
                            "{}",
                            case.id
                        );
                    }
                    checker.write(&name, serde_json::to_string_pretty(&raw)? + "\n")?
                }
            };
            paths.push((operand.flag, path));
        }
        let argv = paths
            .iter()
            .flat_map(|(flag, path)| [OsStr::new(flag.as_str()), path.as_os_str()])
            .collect::<Vec<_>>();
        let error = checker.run(&argv, 1, true)?;
        assert!(
            error["reasonCodes"][0].as_str().is_some_and(|code| {
                code == case.reason
                    || case.reason == "custody.required-file-missing"
                        && code.starts_with("custody.required-file-missing:")
            }),
            "{}: {error}",
            case.id
        );
    }
    assert_eq!(policy_mutations, 11);
    Ok(count)
}

pub fn verify(root: &Path) -> Result<Value> {
    let checker = Checker::new(root)?;
    let kinds = frozen_documents(root, &checker)?;
    let custody = custody_controls(root, &checker)?;
    let report = replay_matrices(
        &checker,
        "contract-decisions-parity.json",
        &[("contract-decisions", 14)],
        None,
    )?;
    let mut fixtures = 0;
    for group in [
        "allowed",
        "forbidden",
        "ambiguous",
        "malformed",
        "transform-required",
    ] {
        let rows = checker.fixture(&format!("{group}.json"))?;
        for row in rows.as_array().unwrap() {
            let expected = &row["expected"];
            let exit = expected["exitCode"].as_i64().unwrap() as i32;
            let output = checker.decision(
                &format!("contract-fixture-{fixtures}.json"),
                &row["decision"],
                exit,
            )?;
            assert_eq!(output["decision"], expected["decision"]);
            assert_eq!(output["reasonCodes"][0], expected["reasonCode"]);
            fixtures += 1;
        }
    }
    assert_eq!(fixtures, 7);
    Ok(json!({
        "ok":true, "authorityKindCount":kinds, "custodyMutations":custody, "fixtureCount":fixtures,
        "headlineAdversarialProbes":report["suites"]["contract-decisions"]
    }))
}
