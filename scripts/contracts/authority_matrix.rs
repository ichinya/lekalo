use crate::read_exact_json;
use lekalo_contract_gates::{sha256, Result};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{json, Value};
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

pub const CONTRACT_ID: &str = "dev.lekalo.authority-matrix";
const MANIFEST: &str = "contracts/authority-contracts.manifest.json";
const MANIFEST_DIGEST: &str =
    "sha256:d3a686c5b31181a301251bcb606d23f6d3a639a97bb273fe799be4a12e5f2cd8";

pub struct Profile {
    pub version: &'static str,
    pub digest: &'static str,
    semantic_digest: &'static str,
    pub path: &'static str,
    sidecar: &'static str,
    kinds: usize,
}

pub static PROFILES: [Profile; 2] = [
    Profile {
        version: "0.3.2",
        digest: "sha256:7ae6454ea20f7b61202d368411ef9bff4e70af96f1f2a408c209d84fe9722f80",
        semantic_digest: "sha256:750ef9784895fcc4d414bb24287361b37c6a9a89f670be3f47acaf66a78a5152",
        path: "contracts/authority-matrix.v0.3.2.json",
        sidecar: "contracts/authority-matrix.v0.3.2.sha256",
        kinds: 57,
    },
    Profile {
        version: "0.2.16",
        digest: "sha256:141641cfbc1fbf6a07add99feafb877f9f544687ad558ab91d619ec7dd78d1b4",
        semantic_digest: "sha256:0e483a6c7015fd03c17f610525260bf8a1047e07679837f4e080ba98f8d1b864",
        path: "contracts/authority-matrix.v0.2.16.json",
        sidecar: "contracts/authority-matrix.v0.2.16.sha256",
        kinds: 49,
    },
];

impl Profile {
    pub fn reference(&self) -> Value {
        json!({"contractId": CONTRACT_ID, "version": self.version, "digest": self.digest})
    }

    pub fn exact_ref(&self) -> String {
        format!("{CONTRACT_ID}@{}@{}", self.version, self.digest)
    }
}

pub fn valid_digest(digest: &str, ignore_case: bool) -> bool {
    let prefix = digest.get(..7);
    (prefix == Some("sha256:")
        || ignore_case && prefix.is_some_and(|s| s.eq_ignore_ascii_case("sha256:")))
        && digest.len() == 71
        && digest.as_bytes()[7..].iter().all(|byte| {
            byte.is_ascii_digit()
                || (b'a'..=b'f').contains(byte)
                || ignore_case && (b'A'..=b'F').contains(byte)
        })
}

fn require(condition: bool, message: impl Into<String>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}

pub struct TrustedManifest(());

pub fn verify_manifest(root: &Path) -> Result<TrustedManifest> {
    let (bytes, manifest) = read_exact_json(&root.join(MANIFEST))?;
    let digest = sha256(bytes);
    require(
        digest == MANIFEST_DIGEST,
        format!(
            "Authority manifest exact bytes are not trusted: {}",
            &digest[7..]
        ),
    )?;
    let entries = PROFILES
        .iter()
        .map(|profile| {
            json!({
                "contractId": CONTRACT_ID, "version": profile.version, "digest": profile.digest,
                "path": profile.path, "sidecar": profile.sidecar, "status": "accepted"
            })
        })
        .collect::<Vec<_>>();
    require(
        manifest
            == json!({
                "manifestId": "dev.lekalo.authority-contract-manifest", "formatVersion": "0.3.2",
                "digestAlgorithm": "sha256", "digestInput": "exact-file-bytes", "selfReferential": false,
                "acceptedContracts": entries, "currentAuthorityRef": PROFILES[0].reference()
            }),
        "Authority manifest does not declare the trusted exact profiles",
    )?;
    for profile in &PROFILES {
        let filename = profile.path.rsplit('/').next().unwrap();
        let expected = format!("{}  {filename}\n", &profile.digest[7..]);
        require(
            fs::read(root.join(profile.sidecar))? == expected.as_bytes(),
            format!(
                "Authority sidecar {} does not exactly match {}",
                profile.sidecar,
                profile.exact_ref()
            ),
        )?;
    }
    Ok(TrustedManifest(()))
}

pub fn load(
    root: &Path,
    _manifest: &TrustedManifest,
    profile: &Profile,
    custom: Option<&Path>,
) -> Result<(Matrix, Value)> {
    let path = root.join(profile.path);
    let (bytes, document) = read_exact_json(custom.unwrap_or(&path))?;
    let actual_digest = sha256(bytes);
    require(
        actual_digest == profile.digest,
        format!(
            "Contract exact bytes do not match {}; got {actual_digest}",
            profile.exact_ref()
        ),
    )?;
    let matrix: Matrix = serde_json::from_value(document.clone())?;
    matrix.validate(&document, profile)?;
    let mut canonical = document.clone();
    canonical.sort_all_objects();
    let semantic = sha256(serde_json::to_vec(&canonical)?);
    require(
        semantic == profile.semantic_digest,
        format!(
            "Contract semantics do not match the closed {} accepted profile: {}",
            profile.version,
            &semantic[7..]
        ),
    )?;
    Ok((matrix, document))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Matrix {
    pub actors: Vec<String>,
    artifact_kinds: Vec<Kind>,
    path_boundaries: Vec<Boundary>,
    conditional_path_boundaries: Vec<Boundary>,
    pub sync_policy: SyncPolicy,
    pub generated_promotion_policy: EvidencePolicy,
    pub brownfield_adoption_policy: AdoptionPolicy,
    claim_policy: ClaimPolicy,
    operation_protocol: OperationProtocol,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kind {
    pub id: String,
    pub canonical_owner: String,
    pub classification: String,
    allowed_paths: Vec<Glob>,
    allowed_readers: Vec<String>,
    allowed_writers: Vec<String>,
}

impl Kind {
    pub fn path_allowed(&self, path: &str) -> bool {
        self.allowed_paths.iter().any(|glob| glob.matches(path))
    }

    pub fn actors(&self, read: bool) -> &[String] {
        if read {
            &self.allowed_readers
        } else {
            &self.allowed_writers
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Boundary {
    pattern: Glob,
    pub owner: String,
    pub artifact_kinds: Vec<String>,
    readers: Vec<String>,
    writers: Vec<String>,
    required_context: Option<String>,
    required_value: Option<bool>,
}

impl Boundary {
    pub fn actors(&self, read: bool) -> &[String] {
        if read {
            &self.readers
        } else {
            &self.writers
        }
    }

    fn same_policy(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.artifact_kinds == other.artifact_kinds
            && self.readers == other.readers
            && self.writers == other.writers
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncPolicy {
    pub allowed_source_classifications: Vec<String>,
    pub allowed_target_classifications: Vec<String>,
    pub required_reconciliation_reports: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidencePolicy {
    pub required_evidence: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptionPolicy {
    pub source_kind: String,
    pub target_kind: String,
    pub actor: String,
    pub required_evidence: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaimPolicy {
    required_substitute: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OperationProtocol {
    policy_denied_exit_code: u8,
}

type Specificity = (usize, usize, usize, usize, Reverse<usize>);

#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Glob {
    source: String,
    regex: Regex,
    score: Specificity,
    automaton: Automaton,
}

#[derive(Clone, Copy)]
enum Transition {
    Empty,
    Literal(char),
    NonSlash,
    Any,
}

type Automaton = Vec<Vec<(Transition, usize)>>;

impl TryFrom<String> for Glob {
    type Error = regex::Error;

    fn try_from(source: String) -> std::result::Result<Self, Self::Error> {
        let mut pattern = String::from(r"\A");
        let mut automaton = Vec::new();
        let mut chars = source.chars().peekable();
        let mut wildcards = 0;
        // JavaScript's dot excludes these four line terminators.
        const ANY: &str = r"[^\n\r\u{2028}\u{2029}]";
        while let Some(ch) = chars.next() {
            use Transition::*;
            let state = automaton.len();
            match ch {
                '*' => {
                    wildcards += 1;
                    if chars.next_if_eq(&'*').is_some() {
                        if chars.next_if_eq(&'/').is_some() {
                            pattern.push_str(&format!("(?:{ANY}*/)?"));
                            automaton.push(vec![(Empty, state + 2), (Empty, state + 1)]);
                            automaton.push(vec![(Any, state + 1), (Literal('/'), state + 2)]);
                        } else {
                            pattern.push_str(ANY);
                            pattern.push('*');
                            automaton.push(vec![(Any, state), (Empty, state + 1)]);
                        }
                    } else {
                        pattern.push_str("[^/]*");
                        automaton.push(vec![(NonSlash, state), (Empty, state + 1)]);
                    }
                }
                '?' => {
                    wildcards += 1;
                    pattern.push_str("[^/]");
                    automaton.push(vec![(NonSlash, state + 1)]);
                }
                _ => {
                    pattern.push_str(&regex::escape(&ch.to_string()));
                    automaton.push(vec![(Literal(ch.to_ascii_lowercase()), state + 1)]);
                }
            }
        }
        pattern.push_str(r"\z");
        automaton.push(vec![]);
        let literal = |segment: &&str| !segment.contains(['*', '?']);
        let score = (
            source.split('/').take_while(literal).count(),
            source.split('/').filter(literal).count(),
            source
                .chars()
                .filter(|ch| !matches!(ch, '/' | '*' | '?'))
                .count(),
            source.split('/').count(),
            Reverse(wildcards),
        );
        Ok(Self {
            source,
            regex: RegexBuilder::new(&pattern).case_insensitive(true).build()?,
            score,
            automaton,
        })
    }
}

impl Transition {
    fn overlaps(self, other: Self) -> bool {
        use Transition::*;
        match (self, other) {
            (Empty, _) | (_, Empty) => false,
            (Literal(a), Literal(b)) => a == b,
            (Literal(ch), NonSlash) | (NonSlash, Literal(ch)) => ch != '/',
            (Literal(ch), Any) | (Any, Literal(ch)) => {
                !matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
            }
            _ => true,
        }
    }
}

impl Glob {
    fn matches(&self, path: &str) -> bool {
        self.regex.is_match(path)
    }

    fn overlaps(&self, other: &Self) -> bool {
        let mut pending = vec![(0, 0)];
        let mut visited = HashSet::new();
        while let Some((left, right)) = pending.pop() {
            if !visited.insert((left, right)) {
                continue;
            }
            if left + 1 == self.automaton.len() && right + 1 == other.automaton.len() {
                return true;
            }
            for &(transition, next_left) in &self.automaton[left] {
                if matches!(transition, Transition::Empty) {
                    pending.push((next_left, right));
                }
                for &(second, next_right) in &other.automaton[right] {
                    if transition.overlaps(second) {
                        pending.push((next_left, next_right));
                    }
                }
            }
            for &(transition, next_right) in &other.automaton[right] {
                if matches!(transition, Transition::Empty) {
                    pending.push((left, next_right));
                }
            }
        }
        false
    }
}

fn all_unique<T: std::cmp::Eq + std::hash::Hash>(iter: impl IntoIterator<Item = T>) -> bool {
    let mut seen = HashSet::new();
    iter.into_iter().all(|value| seen.insert(value))
}

impl Matrix {
    #[cfg(test)]
    pub fn kinds(&self) -> &[Kind] {
        &self.artifact_kinds
    }

    #[cfg(test)]
    pub fn boundary_patterns(&self) -> impl Iterator<Item = (&str, bool)> {
        self.path_boundaries
            .iter()
            .map(|entry| (entry.pattern.source.as_str(), false))
            .chain(
                self.conditional_path_boundaries
                    .iter()
                    .map(|entry| (entry.pattern.source.as_str(), true)),
            )
    }

    pub fn kind(&self, id: &str) -> Option<&Kind> {
        self.artifact_kinds.iter().find(|kind| kind.id == id)
    }

    pub fn denied_exit(&self) -> u8 {
        self.operation_protocol.policy_denied_exit_code
    }

    pub fn required_substitute(&self) -> bool {
        self.claim_policy.required_substitute
    }

    pub fn boundary(
        &self,
        kind: &Kind,
        path: &str,
        operation_context: &Value,
    ) -> std::result::Result<Option<&Boundary>, &'static str> {
        let mut matching = self
            .path_boundaries
            .iter()
            .filter(|entry| entry.pattern.matches(path))
            .collect::<Vec<_>>();
        for entry in self
            .conditional_path_boundaries
            .iter()
            .filter(|entry| entry.pattern.matches(path))
        {
            let key = entry
                .required_context
                .as_deref()
                .expect("checked conditional context");
            if operation_context[key].as_bool() == entry.required_value {
                matching.push(entry);
            } else if entry.artifact_kinds.contains(&kind.id) {
                return Err("conditional-boundary-unconfirmed");
            }
        }
        let Some(score) = matching.iter().map(|entry| entry.pattern.score).max() else {
            return Ok(None);
        };
        let mut best = matching
            .into_iter()
            .filter(|entry| entry.pattern.score == score);
        let first = best.next().unwrap();
        if best.any(|other| !first.same_policy(other)) {
            return Err("boundary.ambiguous-policy");
        }
        Ok(Some(first))
    }

    fn validate(&self, document: &Value, profile: &Profile) -> Result<()> {
        require(
            document["contractId"] == CONTRACT_ID
                && document["version"] == profile.version
                && document["status"] == "accepted",
            "Unexpected authority contract identity or status",
        )?;
        // Exact admission pins all reviewed policy fields. Check the invariants
        // consumed by this evaluator as well, including inter-field references.
        let owners = document["owners"]
            .as_array()
            .ok_or("owners must be an array")?
            .iter()
            .filter_map(|owner| owner["id"].as_str())
            .collect::<HashSet<_>>();
        let classifications = document["classifications"]
            .as_array()
            .ok_or("classifications must be an array")?;
        require(
            owners.len() == 5
                && owners
                    .iter()
                    .all(|owner| self.actors.iter().any(|actor| actor == owner))
                && all_unique(&self.actors),
            "The five authority owners must also be unique actors",
        )?;
        require(
            self.artifact_kinds.len() == profile.kinds
                && all_unique(self.artifact_kinds.iter().map(|kind| &kind.id)),
            format!(
                "Artifact registry for {} must be closed-exact with stable ordered IDs",
                profile.version
            ),
        )?;
        for (kind, raw) in self
            .artifact_kinds
            .iter()
            .zip(document["artifactKinds"].as_array().unwrap())
        {
            require(
                owners.contains(kind.canonical_owner.as_str())
                    && classifications.contains(&json!(kind.classification))
                    && raw.get("dataSensitivity").is_none()
                    && raw.get("exportDisposition").is_none(),
                format!("Artifact kind {} has invalid authority metadata", kind.id),
            )?;
            require(
                !kind.allowed_paths.is_empty()
                    && all_unique(kind.allowed_paths.iter().map(|glob| &glob.source)),
                format!("Artifact kind {} must declare unique allowedPaths", kind.id),
            )?;
            for actors in [&kind.allowed_readers, &kind.allowed_writers] {
                require(
                    !actors.is_empty()
                        && all_unique(actors)
                        && actors.iter().all(|actor| self.actors.contains(actor)),
                    format!(
                        "Artifact kind {} declares invalid readers or writers",
                        kind.id
                    ),
                )?;
            }
        }
        require(
            self.conditional_path_boundaries.len() == 1,
            "Exactly one conditional HLV boundary is required",
        )?;
        let mut by_score = BTreeMap::<_, Vec<&Boundary>>::new();
        let mut patterns = HashSet::new();
        for (boundary, conditional) in self
            .path_boundaries
            .iter()
            .map(|entry| (entry, false))
            .chain(
                self.conditional_path_boundaries
                    .iter()
                    .map(|entry| (entry, true)),
            )
        {
            let pattern = &boundary.pattern;
            require(
                patterns.insert(pattern.source.to_ascii_lowercase()),
                "case-insensitive boundary patterns must contain unique values",
            )?;
            let expected_context = conditional.then_some("hlvLayoutConfirmed");
            require(
                boundary.required_context.as_deref() == expected_context
                    && boundary.required_value == conditional.then_some(true),
                format!(
                    "Invalid conditional boundary context for {}",
                    pattern.source
                ),
            )?;
            require(
                owners.contains(boundary.owner.as_str())
                    && !boundary.artifact_kinds.is_empty()
                    && all_unique(&boundary.artifact_kinds),
                format!("Invalid boundary owners or kinds for {}", pattern.source),
            )?;
            for id in &boundary.artifact_kinds {
                let kind = self
                    .kind(id)
                    .ok_or_else(|| format!("Unknown boundary kind {id}"))?;
                require(
                    boundary.owner == kind.canonical_owner
                        && kind.allowed_paths.iter().any(|path| pattern.overlaps(path)),
                    format!("Boundary {} disagrees with kind {id}", pattern.source),
                )?;
                for read in [true, false] {
                    let actors = boundary.actors(read);
                    require(
                        !actors.is_empty()
                            && all_unique(actors)
                            && actors.iter().all(|actor| kind.actors(read).contains(actor)),
                        format!("Boundary {} declares actors outside {id}", pattern.source),
                    )?;
                }
            }
            let ties = by_score.entry(pattern.score).or_default();
            for other in ties.iter() {
                require(
                    other.same_policy(boundary) || !other.pattern.overlaps(pattern),
                    format!(
                        "Equal-specificity overlapping boundaries are ambiguous: {} and {}",
                        other.pattern.source, pattern.source
                    ),
                )?;
            }
            ties.push(boundary);
        }
        require(
            self.denied_exit() == 3 && !self.required_substitute(),
            "Invalid operation protocol or claim policy",
        )?;
        Ok(())
    }
}
