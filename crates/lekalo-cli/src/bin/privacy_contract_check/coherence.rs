use lekalo_core::privacy::{canonical, evaluate_decision, ExportDecision, TrustedContext};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

const REPO_ONE: &str =
    "repo-sha256:1111111111111111111111111111111111111111111111111111111111111111";
const REPO_TWO: &str =
    "repo-sha256:2222222222222222222222222222222222222222222222222222222222222222";
const ORIGINS: &[&str] = &[
    "synthetic",
    "consumer-repository",
    "lekalo-repository",
    "tool-runtime",
    "derived",
    "external",
];

fn vocabulary(context: &TrustedContext, name: &str) -> Vec<String> {
    context
        .vocabulary(name)
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap().to_owned())
        .collect()
}

fn repository_backed(role: &str) -> bool {
    !matches!(role, "local-workspace" | "public-channel")
}

fn destination_coherent(
    boundary: &str,
    role: &str,
    repo: Option<&str>,
    relation: &str,
    tenant: &str,
    audience: &str,
) -> bool {
    // The destination matrix always starts from the same backed consumer.
    if repository_backed(role) != repo.is_some() {
        return false;
    }
    match boundary {
        "same-local-workspace" => {
            (role, repo, relation, tenant, audience)
                == (
                    "local-workspace",
                    None,
                    "not-applicable",
                    "same-tenant",
                    "operator-only",
                )
        }
        "same-repository" => {
            (role, repo, relation, tenant)
                == (
                    "consumer-repository",
                    Some(REPO_ONE),
                    "same-origin",
                    "same-tenant",
                )
        }
        "same-tenant" | "cross-repository" => {
            (role, repo, relation, tenant)
                == (
                    "external-repository",
                    Some(REPO_TWO),
                    "different-repository",
                    "same-tenant",
                )
        }
        "cross-tenant" => {
            (role, repo, relation, tenant)
                == (
                    "external-repository",
                    Some(REPO_TWO),
                    "different-repository",
                    "cross-tenant",
                )
        }
        "public" => {
            (role, repo, relation, tenant, audience)
                == (
                    "public-channel",
                    None,
                    "not-applicable",
                    "not-applicable",
                    "public",
                )
        }
        _ => false,
    }
}

fn provenance_coherent(
    source: &Value,
    provenance: &Value,
    origin: &str,
    synthetic: bool,
    derived: bool,
) -> bool {
    if source["repositoryRole"] != provenance["repositoryRole"]
        || source["repositoryRef"] != provenance["repositoryRef"]
    {
        return false;
    }
    if origin == "synthetic" {
        return synthetic
            && !derived
            && source["repositoryRole"] == "local-workspace"
            && source["repositoryRef"].is_null();
    }
    if origin == "derived" {
        return derived && !synthetic;
    }
    !synthetic
        && !derived
        && match origin {
            "consumer-repository" | "lekalo-repository" => source["repositoryRole"] == origin,
            "external" => source["repositoryRole"] == "external-repository",
            "tool-runtime" => true,
            _ => false,
        }
}

#[derive(Default)]
struct Audit {
    hash: Sha256,
    cases: usize,
    contradictions: usize,
}

impl Audit {
    fn observe(&mut self, input: &Value, context: &TrustedContext, coherent: bool) {
        let actual = evaluate_decision(input, context);
        if !coherent {
            self.contradictions += 1;
            assert_eq!(actual.output.decision(), ExportDecision::Deny, "{input}");
            assert!(!actual.output.source_transfer_allowed(), "{input}");
        }
        self.cases += 1;
        // Include inputs, all result fields and the malformed bit in the ordered
        // receipt from the original independent JavaScript evaluator.
        let record =
            json!({"input": input, "output": actual.output, "malformed": actual.malformed});
        self.hash.update(canonical(&record).as_bytes());
        self.hash.update(b"\n");
    }
}

fn destinations(audit: &mut Audit, base: &Value, context: &TrustedContext, roles: &[String]) {
    let operations = vocabulary(context, "operation");
    let boundaries = vocabulary(context, "trustBoundary");
    let relations = vocabulary(context, "repositoryRelation");
    let tenants = vocabulary(context, "tenantRelation");
    let audiences = vocabulary(context, "audience");
    let mut input = base.clone();
    input["artifactKind"] = json!("fixture");
    input["exportDisposition"] = json!("public-fixture");
    input["source"] = json!({"repositoryRole":"consumer-repository","repositoryRef":REPO_ONE});
    input["provenance"]["origin"] = json!("consumer-repository");
    input["provenance"]["repositoryRole"] = json!("consumer-repository");
    input["provenance"]["repositoryRef"] = json!(REPO_ONE);
    input["provenance"]["synthetic"] = json!(false);
    for operation in operations {
        input["operation"]["id"] = json!(operation);
        for boundary in &boundaries {
            for role in roles {
                for repo in [None, Some(REPO_ONE), Some(REPO_TWO)] {
                    for relation in &relations {
                        for tenant in &tenants {
                            input["destination"] = json!({
                                "repositoryRole":role, "repositoryRef":repo, "trustBoundary":boundary,
                                "repositoryRelation":relation, "tenantRelation":tenant,
                            });
                            for audience in &audiences {
                                input["audience"] = json!(audience);
                                audit.observe(
                                    &input,
                                    context,
                                    destination_coherent(
                                        boundary, role, repo, relation, tenant, audience,
                                    ),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

fn origins(audit: &mut Audit, base: &Value, context: &TrustedContext, roles: &[String]) {
    let mut input = base.clone();
    for source_role in roles {
        for source_ref in [None, Some(REPO_ONE)] {
            input["source"] = json!({"repositoryRole":source_role,"repositoryRef":source_ref});
            for provenance_role in roles {
                for provenance_ref in [None, Some(REPO_ONE)] {
                    input["provenance"]["repositoryRole"] = json!(provenance_role);
                    input["provenance"]["repositoryRef"] = json!(provenance_ref);
                    for origin in ORIGINS {
                        input["provenance"]["origin"] = json!(origin);
                        for synthetic in [false, true] {
                            for derived in [false, true] {
                                input["provenance"]["synthetic"] = json!(synthetic);
                                input["provenance"]["derived"] = json!(derived);
                                let coherent = provenance_coherent(
                                    &input["source"],
                                    &input["provenance"],
                                    origin,
                                    synthetic,
                                    derived,
                                );
                                audit.observe(&input, context, coherent);
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn privacy_coherence_matrix_matches_the_independent_reference() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let bytes = fs::read(root.join("../../tests/fixtures/privacy/allowed.json")).unwrap();
    let seeds: Value = serde_json::from_slice(&bytes).unwrap();
    let context = TrustedContext::embedded().unwrap();
    let roles = vocabulary(context, "repositoryRole");
    let mut audit = Audit::default();
    destinations(&mut audit, &seeds[0]["decision"], context, &roles);
    assert_eq!(audit.cases, 36_450);
    origins(&mut audit, &seeds[0]["decision"], context, &roles);
    assert_eq!(audit.cases - 36_450, 7_776);
    assert_eq!(audit.contradictions, 44_073);
    let digest: String = audit
        .hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        digest,
        "e431ac41eefb6036e08bc01f286d173b48cf01f481199881f5f26d4f5ad7a54f"
    );
}
