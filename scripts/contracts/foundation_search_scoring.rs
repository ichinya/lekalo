use lekalo_contract_gates::Result;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Task {
    pub id: String,
    pub fixture: Option<String>,
    family: Option<String>,
    question: String,
    pub command: String,
    query: Option<String>,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    negative: bool,
    #[serde(default)]
    ambiguous: bool,
    expect_coverage_warning: Option<bool>,
    expected_precision: f64,
    expected_returned: Option<usize>,
    expected_selection: String,
    expected_top: Option<String>,
    relevant: Vec<String>,
    pub rg_pattern: String,
    rg_expected_file_precision: Option<f64>,
    #[serde(default)]
    rg_no_hit_negative: bool,
    #[serde(default)]
    rg_relevant_files: Vec<String>,
    tolerated_irrelevant: String,
}

impl Task {
    pub(super) fn query_args(&self) -> Result<Vec<&str>> {
        let mut args = vec!["--json", self.command.as_str()];
        if self.command == "search" {
            args.push(
                self.query
                    .as_deref()
                    .ok_or("search task missing its query")?,
            );
        }
        args.extend(self.flags.iter().flat_map(|flag| flag.split(' ')));
        args.extend(["--project", "."]);
        Ok(args)
    }
}

pub(super) struct SearchSamples {
    pub document: Value,
    pub explicit_millis: f64,
    pub millis: Vec<f64>,
    pub bytes: usize,
}

pub(super) struct RgSample {
    pub stdout: Vec<u8>,
    pub exit_code: Option<i32>,
    pub millis: f64,
}

fn fraction(matches: usize, total: usize) -> f64 {
    if total == 0 {
        1.0
    } else {
        matches as f64 / total as f64
    }
}

pub(super) fn rounded_millis(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

pub(super) fn answer_keys(document: &Value) -> Result<Vec<&str>> {
    document["items"]
        .as_array()
        .ok_or("search result has no items")?
        .iter()
        .map(|row| {
            row["card"]["key"]
                .as_str()
                .ok_or_else(|| "search result card has no key".into())
        })
        .collect()
}

fn score_rg(task: &Task, sample: &RgSample) -> Result<(Value, bool)> {
    let stdout = std::str::from_utf8(&sample.stdout)?;
    let mut files = BTreeSet::new();
    let mut lines = 0;
    for line in stdout.split('\n').filter(|line| !line.is_empty()) {
        let (file, _) = line
            .split_once(':')
            .ok_or("rg hit lacks a line coordinate")?;
        let path = file.replace('\\', "/");
        files.insert(path.strip_prefix("./").unwrap_or(&path).to_owned());
        lines += 1;
    }
    let answer_files: Vec<_> = task
        .rg_relevant_files
        .iter()
        .filter(|file| files.contains(*file))
        .collect();
    let recall = if task.rg_relevant_files.is_empty() && task.rg_no_hit_negative {
        if lines == 0 {
            1.0
        } else {
            0.0
        }
    } else {
        fraction(answer_files.len(), task.rg_relevant_files.len())
    };
    let precision = fraction(answer_files.len(), files.len());
    let precision_correct = task.rg_no_hit_negative
        || task
            .rg_expected_file_precision
            .is_none_or(|minimum| precision >= minimum);
    let correct = matches!(sample.exit_code, Some(0 | 1))
        && precision_correct
        && if task.rg_no_hit_negative {
            lines == 0
        } else {
            recall == 1.0
        };
    Ok((
        json!({
            "pattern": task.rg_pattern,
            "exitCode": sample.exit_code,
            "recallOverDeclaredAnswerFiles": recall,
            "answerFilePrecision": precision,
            "expectedFilePrecision": task.rg_expected_file_precision,
            "answerFilesHit": answer_files,
            "lineHits": lines,
            "filesOpened": files.len(),
            "filesOpenedModel": "modeled: rg opens exactly the files it reports line hits for",
            "stdoutBytes": sample.stdout.len(),
            "approxTokens": sample.stdout.len().div_ceil(4),
            "latencyMillis": rounded_millis(sample.millis),
        }),
        correct,
    ))
}

pub(super) fn score(task: &Task, mut search: SearchSamples, rg: &RgSample) -> Result<Value> {
    let keys = answer_keys(&search.document)?;
    let expected: BTreeSet<_> = task.relevant.iter().map(String::as_str).collect();
    let hits = keys.iter().filter(|key| expected.contains(**key)).count();
    let returned = keys.len();
    let recall = if expected.is_empty() {
        if returned == 0 {
            1.0
        } else {
            0.0
        }
    } else {
        fraction(hits, expected.len())
    };
    let precision = fraction(hits, returned);
    let selection = search.document["selection"].as_str().unwrap_or_default();
    let selection_correct = selection == task.expected_selection;
    let top_correct = task
        .expected_top
        .as_deref()
        .is_none_or(|key| keys.first() == Some(&key));
    let precision_correct = precision >= task.expected_precision;
    let returned_correct = task.expected_returned.is_none_or(|limit| returned <= limit);
    let coverage_correct = task.expect_coverage_warning.is_none()
        || search.document["reasonCodes"]
            .as_array()
            .is_some_and(|codes| {
                codes
                    .iter()
                    .any(|code| *code == "search.coverage-incomplete")
            });
    let honest = if task.ambiguous {
        selection == "ambiguous"
    } else {
        selection != "ambiguous" || task.expected_selection == "ambiguous"
    };
    let search_checks = [
        (recall == 1.0, "recall"),
        (selection_correct, "selection"),
        (top_correct, "top"),
        (precision_correct, "precision"),
        (returned_correct, "returned"),
        (coverage_correct, "coverage-warning"),
    ];
    let search_correct = search_checks.iter().all(|(passed, _)| *passed);
    let (rg_report, rg_correct) = score_rg(task, rg)?;
    let failures: Vec<_> = search_checks
        .into_iter()
        .chain([(rg_correct, "rg")])
        .filter_map(|(passed, name)| (!passed).then_some(name))
        .collect();
    search.millis.sort_by(f64::total_cmp);
    let samples = search.millis;
    Ok(json!({
        "id": task.id,
        "family": task.family.as_deref().unwrap_or("general"),
        "fixture": task.fixture.as_deref().unwrap_or("planner"),
        "negative": task.negative,
        "question": task.question,
        "toleratedIrrelevant": task.tolerated_irrelevant,
        "lekalo": {
            "servingPath": "registered: no --inputs",
            "explicitAdmissionMillis": search.explicit_millis,
            "command": task.command,
            "selection": selection,
            "expectedSelection": task.expected_selection,
            "selectionCorrect": selection_correct,
            "topCorrect": top_correct,
            "precisionCorrect": precision_correct,
            "coverageWarningCorrect": coverage_correct,
            "recall": recall,
            "precision": precision,
            "latencyMillis": {"min": samples.first(), "median": samples.get(samples.len()/2), "max": samples.last()},
            "resultBytes": search.bytes,
            "approxTokens": search.bytes.div_ceil(4),
            "targetSourceFilesOpened": 0,
            "targetSourceFilesOpenedModel": "design-asserted: lekalo-core search opens no target source (audited, no target-read APIs)",
        },
        "rg": rg_report,
        "lekaloCorrect": search_correct,
        "rgCorrect": rg_correct,
        "ambiguityHonest": honest,
        "failures": failures,
    }))
}
