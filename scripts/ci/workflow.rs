//! Parse the block-style jobs and complete setup-step aliases used by CI.
//! GitHub and actionlint handle the full YAML grammar.
use crate::Result;
use std::collections::BTreeMap;

pub const CONTRACTS_CLI: &str =
    "cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-contracts-cli --";
pub const RUNTIME_ARTIFACTS: &str =
    "cargo run --manifest-path scripts/ci/Cargo.toml --locked --bin ci-runtime-artifacts --";
pub const TOOLCHAIN: &str = "dtolnay/rust-toolchain@stable";
pub const DOWNLOAD: &str = "actions/download-artifact@v8";

pub const PLATFORM_JOB_CONDITIONS: &[(&str, &str)] = &[
    (
        "build-debug",
        "inputs.run_cli_core || inputs.run_docs || inputs.run_mcp",
    ),
    ("build-release", "inputs.run_native_execution"),
    ("cli-core", "inputs.run_cli_core"),
    ("docs", "inputs.run_docs"),
    ("mcp", "inputs.run_mcp"),
    ("rust", "inputs.run_rust"),
    ("rust-process", "inputs.run_rust"),
    ("native-execution", "inputs.run_native_execution"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub raw: String,
    pub name: Option<String>,
    pub uses: Option<String>,
    pub run: Option<String>,
    pub condition: Option<String>,
    pub env: BTreeMap<String, String>,
}

impl Step {
    pub fn command(&self, command: &str) -> bool {
        self.run.as_deref() == Some(command)
    }

    pub fn has_command(&self, command: &str) -> bool {
        self.run
            .as_deref()
            .is_some_and(|script| script.lines().any(|line| line == command))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub raw: String,
    pub steps: Vec<Step>,
    pub needs: Vec<String>,
    pub uses: Option<String>,
    pub runner: Option<String>,
    pub env: BTreeMap<String, String>,
}

pub type Jobs = BTreeMap<String, Job>;

fn require(condition: bool, message: impl Into<Box<dyn std::error::Error>>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn indent(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

fn step_key(line: &str) -> bool {
    ["name:", "uses:", "run:", "id:"]
        .iter()
        .any(|key| line.starts_with(key))
}

fn anchor_id(value: &str) -> bool {
    value.strip_prefix("ci-").is_some_and(|name| {
        !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    })
}

pub fn expand_setup_steps(text: &str) -> Result<String> {
    let source = text.replace("\r\n", "\n");
    let mut anchors: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut output = Vec::new();
    let mut lines = source.split('\n').peekable();
    while let Some(line) = lines.next() {
        let step = line.strip_prefix("      - ");
        if let Some(key) = step
            .and_then(|step| step.strip_prefix('&'))
            .filter(|key| anchor_id(key))
        {
            require(!anchors.contains_key(key), "Duplicate setup anchor")?;
            let mut body = Vec::new();
            while lines
                .peek()
                .is_some_and(|next| next.trim().is_empty() || indent(next) > 6)
            {
                body.push(lines.next().unwrap().to_owned());
            }
            let first = body
                .first()
                .and_then(|line| line.strip_prefix("        "))
                .ok_or("Unsupported setup anchor")?;
            require(
                ["name:", "uses:", "run:", "id:"]
                    .iter()
                    .any(|prefix| first.starts_with(prefix)),
                "Unsupported setup anchor",
            )?;
            body[0] = format!("      - {first}");
            output.extend(body.iter().cloned());
            anchors.insert(key, body);
        } else if let Some(key) = step
            .and_then(|step| step.strip_prefix('*'))
            .filter(|key| anchor_id(key))
        {
            let body = anchors.get(key).ok_or("Unknown setup alias")?;
            require(
                !lines
                    .peek()
                    .is_some_and(|next| !next.trim().is_empty() && indent(next) > 6),
                "Setup alias override",
            )?;
            output.extend(body.iter().cloned());
        } else {
            if let Some(step) = step {
                require(step_key(step), "Unsupported step layout")?;
            }
            output.push(line.to_owned());
        }
    }
    Ok(output.join("\n"))
}

fn unquote(value: &str) -> &str {
    for quote in ['\'', '"'] {
        if let Some(unquoted) = value
            .strip_prefix(quote)
            .and_then(|rest| rest.strip_suffix(quote))
        {
            return unquoted;
        }
    }
    value
}

pub fn field(block: &str, key: &str, indentation: usize) -> Result<Option<String>> {
    let prefix = format!("{:indentation$}{key}:", "");
    let lines: Vec<_> = block.lines().collect();
    let mut value = None;
    for (index, line) in lines.iter().enumerate() {
        let Some(found) = line.strip_prefix(&prefix) else {
            continue;
        };
        require(value.is_none(), format!("Duplicate {key}"))?;
        let found = found.trim_start();
        let parsed = match found {
            ">" | ">-" => return Err(format!("Unsupported folded {key}").into()),
            "|" | "|-" => {
                let body: Vec<_> = lines[index + 1..]
                    .iter()
                    .take_while(|line| line.trim().is_empty() || indent(line) > indentation)
                    .map(|line| line.get(indentation + 2..).unwrap_or_default())
                    .collect();
                body.join("\n").trim_end().to_owned()
            }
            _ => unquote(found).to_owned(),
        };
        value = Some(parsed);
    }
    Ok(value)
}

pub fn environment(block: &str, indentation: usize) -> Result<BTreeMap<String, String>> {
    let marker = format!("{:indentation$}env:", "");
    let prefix = " ".repeat(indentation + 2);
    let mut env = BTreeMap::new();
    let mut lines = block.lines().skip_while(|line| *line != marker);
    lines.next();
    for line in lines.take_while(|line| line.trim().is_empty() || indent(line) > indentation) {
        let Some((name, value)) = line
            .strip_prefix(&prefix)
            .and_then(|line| line.split_once(':'))
        else {
            continue;
        };
        if !env_key(name) {
            continue;
        }
        let previous = env.insert(name.to_owned(), unquote(value.trim_start()).to_owned());
        require(previous.is_none(), format!("Duplicate env {name}"))?;
    }
    Ok(env)
}

fn env_key(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn line_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.split_inclusive('\n').scan(0, |offset, line| {
        let start = *offset;
        *offset += line.len();
        Some((start, line.trim_end_matches('\n')))
    })
}

fn blocks(text: &str, starts: impl Iterator<Item = usize>) -> Vec<&str> {
    let starts: Vec<_> = starts.chain(std::iter::once(text.len())).collect();
    starts
        .windows(2)
        .map(|pair| &text[pair[0]..pair[1]])
        .collect()
}

fn steps(job: &str) -> Result<Vec<Step>> {
    let offsets = line_offsets(job).filter_map(|(offset, line)| {
        line.strip_prefix("      - ")
            .filter(|step| step_key(step))
            .map(|_| offset)
    });
    let mut result = Vec::new();
    for block in blocks(job, offsets) {
        let raw = block.trim_end();
        let normalized = format!(
            "        {}",
            raw.strip_prefix("      - ").expect("step prefix")
        );
        result.push(Step {
            raw: raw.into(),
            name: field(&normalized, "name", 8)?,
            uses: field(&normalized, "uses", 8)?,
            run: field(&normalized, "run", 8)?,
            condition: field(&normalized, "if", 8)?,
            env: environment(&normalized, 8)?,
        });
    }
    Ok(result)
}

fn job_key(line: &str) -> Option<&str> {
    let token = line.strip_prefix("  ")?.trim_end().strip_suffix(':')?;
    let mut bytes = token.bytes();
    if bytes.next()?.is_ascii_alphabetic()
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        Some(token)
    } else {
        None
    }
}

pub fn jobs(text: &str) -> Result<Jobs> {
    // Trigger path filters can use the same indentation as steps.
    let normalized = text.replace("\r\n", "\n");
    let (_, jobs) = normalized.split_once("\njobs:\n").ok_or("Missing jobs")?;
    let expanded = expand_setup_steps(jobs)?;
    let body = expanded.as_str();
    let offsets = line_offsets(body).filter_map(|(offset, line)| job_key(line).map(|_| offset));
    let mut result = BTreeMap::new();
    for raw in blocks(body, offsets) {
        let id = raw
            .lines()
            .next()
            .and_then(job_key)
            .ok_or("Unsupported job layout")?;
        let needs = field(raw, "needs", 4)?
            .unwrap_or_default()
            .replace(['[', ']', '\'', '"', ' '], "");
        let job = Job {
            raw: raw.to_owned(),
            steps: steps(raw)?,
            needs: needs
                .split(',')
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect(),
            uses: field(raw, "uses", 4)?,
            runner: field(raw, "runs-on", 4)?,
            env: environment(raw, 4)?,
        };
        require(
            result.insert(id.into(), job).is_none(),
            format!("Duplicate job {id}"),
        )?;
    }
    require(!result.is_empty(), "No block-style jobs")?;
    Ok(result)
}

pub fn expression(value: &str) -> String {
    format!("${{{{ {value} }}}}")
}

pub fn platform(caller: &Jobs, callee: &str) -> Result<Jobs> {
    let found = caller.get("platform").and_then(|job| job.uses.as_deref());
    require(
        found == Some("./.github/workflows/ci-platform.yml"),
        "Missing local platform call",
    )?;
    jobs(callee)
}

fn owner<'a>(
    graph: &'a Jobs,
    gate: &str,
    matches: impl Fn(&Step) -> bool,
) -> Result<(&'a str, &'a Job, usize)> {
    let mut owners = graph
        .iter()
        .flat_map(|(id, job)| {
            job.steps
                .iter()
                .enumerate()
                .map(move |(index, step)| (id.as_str(), job, index, step))
        })
        .filter(|(_, _, _, step)| matches(step));
    let found = owners
        .next()
        .ok_or_else(|| format!("Expected one owner of {gate}"))?;
    require(
        owners.next().is_none(),
        format!("Expected one owner of {gate}"),
    )?;
    Ok((found.0, found.1, found.2))
}

pub fn contracts_gate(caller: &Jobs, command: &str) -> Result<()> {
    let (id, job, index) = owner(caller, command, |step| step.has_command(command))?;
    require(
        id == "contracts" && job.needs == ["changes", "contracts-rust"],
        "Contracts gate requires the producer",
    )?;
    let verify = format!("{CONTRACTS_CLI} verify target/debug");
    require(
        job.steps[..index]
            .iter()
            .any(|step| step.command(&verify) && step.condition.is_none()),
        "Contracts handoff must precede gates",
    )?;
    require(
        field(&job.raw, "if", 4)?.as_deref() == Some("needs.changes.outputs.contracts == 'true'"),
        "Contracts uses the selected lane",
    )?;
    require(
        job.steps[index].condition.is_none() && field(&job.raw, "continue-on-error", 4)?.is_none(),
        "Mandatory Contracts gate became optional",
    )
}

pub struct RuntimeGate<'a> {
    pub profile: &'a str,
    pub condition: Option<&'a str>,
    pub ajv: bool,
}

impl Default for RuntimeGate<'_> {
    fn default() -> Self {
        Self {
            profile: "debug",
            condition: None,
            ajv: false,
        }
    }
}

pub fn runtime_gate<'a>(
    graph: &'a Jobs,
    command: &str,
    options: RuntimeGate<'_>,
) -> Result<&'a str> {
    runtime_owner(graph, command, |step| step.has_command(command), options)
}

pub fn runtime_owner<'a>(
    graph: &'a Jobs,
    gate: &str,
    matches: impl Fn(&Step) -> bool,
    options: RuntimeGate<'_>,
) -> Result<&'a str> {
    let (id, job, index) = owner(graph, gate, matches)?;
    let profile = options.profile;
    let producer = format!("build-{profile}");
    require(
        job.needs == [producer.as_str()],
        format!("Unexpected barrier for {gate}"),
    )?;
    let verify = format!("{RUNTIME_ARTIFACTS} verify \"$RUNNER_TEMP/runtime-{profile}\"");
    let receiver = job.steps[..index]
        .iter()
        .position(|step| step.command(&verify))
        .ok_or_else(|| format!("No verified runtime before {gate}"))?;
    require(
        job.env
            .get("RUNTIME_PROFILE")
            .is_some_and(|value| value == profile)
            && job
                .env
                .get("LEKALO_CI_RUNTIME")
                .is_some_and(|value| value == "required"),
        "Runtime profile is mandatory",
    )?;
    let expected_condition = PLATFORM_JOB_CONDITIONS
        .iter()
        .find(|(name, _)| *name == id)
        .map(|(_, condition)| *condition);
    require(
        field(&job.raw, "if", 4)?.as_deref() == expected_condition
            && field(&job.raw, "continue-on-error", 4)?.is_none(),
        "Conditional/optional runtime owner",
    )?;
    for (name, value) in [
        ("RUNTIME_IMAGE", expression("inputs.os")),
        (
            "RUNTIME_PRODUCER_ATTEMPT",
            expression(&format!("needs.{producer}.outputs.producer-attempt")),
        ),
    ] {
        require(
            job.env.get(name) == Some(&value),
            format!("Wrong {name} for {gate}"),
        )?;
    }
    let download = job.steps[..receiver]
        .iter()
        .find(|step| step.uses.as_deref() == Some(DOWNLOAD))
        .ok_or("Missing download before verification")?;
    require(
        job.steps[..receiver]
            .iter()
            .any(|step| step.uses.as_deref() == Some(TOOLCHAIN) && step.condition.is_none()),
        "Missing Rust toolchain before verification",
    )?;
    let expected = expression(&format!("needs.{producer}.outputs.artifact-id"));
    require(
        field(&download.raw, "artifact-ids", 10)?.as_deref() == Some(expected.as_str()),
        "Wrong artifact ID",
    )?;
    require(
        job.steps[receiver].condition.is_none() && download.condition.is_none(),
        "Conditional handoff",
    )?;
    require(
        !job.steps[receiver].raw.contains("continue-on-error"),
        "Optional verification",
    )?;
    let step = &job.steps[index];
    require(
        step.condition.as_deref() == options.condition,
        format!("Unexpected gate condition for {gate}"),
    )?;
    require(
        !options.ajv || step.env.contains_key("LEKALO_AJV_NODE_PATH"),
        format!("Missing Ajv for {gate}"),
    )?;
    Ok(id)
}
