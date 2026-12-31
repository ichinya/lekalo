use crate::docs_inventory::{safe_path, text, P0};
use lekalo_contract_gates::Result;
use regex::Regex;
use serde::Deserialize;
use std::collections::BTreeSet;

const REGISTRY: &str = "tests/fixtures/docs/examples.json";
const LARAVEL_PILOT: &str = "php scripts/test-pilot-laravel-vue.php";
const PROVENANCE: &str =
    "cargo run --quiet --manifest-path scripts/ci/Cargo.toml --locked --bin ci-fixture-provenance";
const PLANNER_CHAIN: &str =
    "cargo run --quiet --manifest-path scripts/contracts/Cargo.toml --locked --bin golden-fixture-gates -- planner-e2e";
const AUTHORITY: &str =
    "cargo run --quiet --manifest-path scripts/contracts/Cargo.toml --locked --bin authority-check";
const PRIVACY: &str = "cargo run --quiet --locked -p lekalo-cli --bin privacy-contract-check";
const CHECKS: [&str; 26] = [
    "ir",
    "validation",
    "init",
    "inspect",
    "impact",
    "context",
    "contract-update",
    "contract-coverage-missing",
    "contract-check",
    "contract-attach",
    "native-tests",
    "lock",
    "generate-check",
    "verify",
    "trace-validate",
    "trace-export",
    "provider",
    "authority",
    "privacy",
    "provenance",
    "planner-chain",
    "mysql-observed",
    "laravel-vue",
    "typescript",
    "http",
    "mysql",
];

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Registry {
    format_version: u32,
    source_product: String,
    setup: Vec<Setup>,
    pub examples: Vec<Example>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Setup {
    id: String,
    document: String,
    line: String,
    requires: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    pub id: String,
    document: String,
    pub fixture: String,
    pub lane: String,
    pub write: bool,
    pub commands: Vec<Step>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub line: String,
    pub exit: i32,
    pub stream: Stream,
    pub check: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Stdout,
    Stderr,
}

impl Registry {
    fn ids(&self) -> impl Iterator<Item = &str> {
        self.setup
            .iter()
            .map(|row| row.id.as_str())
            .chain(self.examples.iter().map(|row| row.id.as_str()))
    }

    fn validate(&self) -> Result<()> {
        if self.format_version != 1 || self.source_product != "0.6.4" {
            return Err("unrecognized replay registry generation".into());
        }
        let ids: BTreeSet<_> = self.ids().collect();
        if ids.len() != self.setup.len() + self.examples.len() {
            return Err("duplicate block ID".into());
        }
        for row in &self.setup {
            if !matches!(
                row.requires.as_str(),
                "built-cli" | "locked-mysql-dependencies"
            ) || !P0.contains(&row.document.as_str())
            {
                return Err("unknown setup prerequisite or page".into());
            }
        }
        let literal = Regex::new(r"^(lekalo|node) [a-zA-Z0-9_./ :=\-]+$")?;
        for row in &self.examples {
            if !P0.contains(&row.document.as_str()) {
                return Err("unknown example page".into());
            }
            if !matches!(
                row.lane.as_str(),
                "portable" | "planner" | "observed" | "mysql" | "typescript"
            ) {
                return Err("unknown lane".into());
            }
            if !matches!(row.fixture.as_str(), "empty" | "repository")
                && !safe_path(&row.fixture)?.is_dir()
            {
                return Err(format!("missing fixture: {}", row.fixture).into());
            }
            if row.commands.is_empty() {
                return Err("missing replay commands".into());
            }
            for step in &row.commands {
                if row.lane == "portable" && step.line.starts_with("node ") {
                    return Err("portable documentation cannot require Node.js".into());
                }
                if !matches!(
                    (step.exit, step.stream),
                    (0, Stream::Stdout) | (1, Stream::Stderr)
                ) {
                    return Err("inconsistent replay exit and stream".into());
                }
                if !CHECKS.contains(&step.check.as_str()) {
                    return Err("unknown semantic check".into());
                }
                // The Laravel package owns this one command. It never runs in the portable lane.
                if row.id == "laravel-vue-native" || step.check == "laravel-vue" {
                    if row.id != "laravel-vue-native"
                        || row.lane != "planner"
                        || row.fixture != "repository"
                        || row.write
                        || row.commands.len() != 1
                        || step.check != "laravel-vue"
                        || step.line != LARAVEL_PILOT
                        || step.exit != 0
                    {
                        return Err("invalid Laravel pilot replay".into());
                    }
                    continue;
                }
                let provenance = step.check == "provenance" && step.line == PROVENANCE;
                let planner_chain = step.check == "planner-chain" && step.line == PLANNER_CHAIN;
                let authority = step.check == "authority" && step.line == AUTHORITY;
                let privacy = step.check == "privacy" && step.line == PRIVACY;
                if !(provenance
                    || planner_chain
                    || authority
                    || privacy
                    || literal.is_match(&step.line))
                {
                    return Err("argv must be literal tokens".into());
                }
            }
        }
        Ok(())
    }

    fn blocks(&self, read: impl Fn(&str) -> Result<String>) -> Result<()> {
        let fences = Regex::new(r"(?ms)^`{3}([^\n]*)\n(.*?)^`{3}\s*$")?;
        let label = Regex::new(r"^sh docs-(example|setup)=([a-z0-9-]+)$")?;
        let runnable = Regex::new(r"(?m)^(?:lekalo|node|npm|cargo|php) ")?;
        let mut found = BTreeSet::new();
        for document in P0 {
            let page = read(document)?.replace("\r\n", "\n");
            for block in fences.captures_iter(&page) {
                let info = block[1].trim();
                let body = block[2].trim_end();
                if matches!(info, "text illustrative" | "mermaid diagram") {
                    if info == "text illustrative" && runnable.is_match(body) {
                        return Err("runnable command cannot be illustrative".into());
                    }
                    continue;
                }
                let match_ = label
                    .captures(info)
                    .ok_or_else(|| format!("unclassified P0 fence: {document}"))?;
                let kind = match_.get(1).unwrap().as_str();
                let id = match_.get(2).unwrap().as_str();
                if !found.insert(id.to_owned()) {
                    return Err("duplicate displayed block".into());
                }
                let expected = if kind == "example" {
                    self.examples
                        .iter()
                        .find(|row| row.id == id && row.document == document)
                        .map(|row| {
                            row.commands
                                .iter()
                                .map(|step| step.line.as_str())
                                .collect::<Vec<_>>()
                                .join("\n")
                        })
                } else {
                    self.setup
                        .iter()
                        .find(|row| row.id == id && row.document == document)
                        .map(|row| row.line.clone())
                };
                if expected.as_deref().ok_or("unregistered/misplaced block")? != body {
                    return Err(format!("displayed argv drift: {id}").into());
                }
            }
        }
        if !found
            .iter()
            .map(String::as_str)
            .eq(self.ids().collect::<BTreeSet<_>>())
        {
            return Err("orphan replay registry entry".into());
        }
        Ok(())
    }

    fn walkthrough(&self, read: impl Fn(&str) -> Result<String>) -> Result<()> {
        let tutorial = read("docs/tutorial-greenfield-planner.md")?.replace("\r\n", "\n");
        let roots = Regex::new(r"(?m)^Working root: \[([^\]]+)\]\(([^)]+)\)\.")?;
        let mut previous_heading = None;
        let mut previous_recipe = None;
        for (id, heading, anchor) in [
            (
                "contract-planner",
                "Contract the planner (C)",
                "contract-one-module",
            ),
            (
                "inspect-planner",
                "Inspect the planner (D)",
                "projection-example",
            ),
        ] {
            let (index, row) = self
                .examples
                .iter()
                .enumerate()
                .find(|(_, row)| row.id == id)
                .ok_or("linked planner replay order drift")?;
            if previous_recipe.is_some_and(|earlier| index <= earlier) {
                return Err("linked planner replay order drift".into());
            }
            previous_recipe = Some(index);
            let marker = format!("## {heading}\n");
            let mut headings = tutorial.match_indices(&marker);
            let (position, _) = headings.next().ok_or("missing/duplicate planner step")?;
            if previous_heading.is_some_and(|earlier| position <= earlier)
                || headings.next().is_some()
            {
                return Err("missing/duplicate planner step".into());
            }
            previous_heading = Some(position);
            let section = tutorial[position + marker.len()..]
                .split("\n## ")
                .next()
                .unwrap();
            let mut matches = roots.captures_iter(section);
            let root = matches
                .next()
                .ok_or("missing/duplicate planner working root")?;
            if matches.next().is_some() {
                return Err("missing/duplicate planner working root".into());
            }
            if root[1] != row.fixture {
                return Err("linked planner fixture drift".into());
            }
            if root[2] != format!("../{}", row.fixture) {
                return Err("linked planner root URL drift".into());
            }
            if !section.contains(&format!(
                "]({}#{anchor})",
                row.document.strip_prefix("docs/").unwrap()
            )) {
                return Err("linked planner command page drift".into());
            }
        }
        Ok(())
    }

    fn controls(&self) -> usize {
        let mut duplicate = self.clone();
        duplicate.examples.push(duplicate.examples[0].clone());
        assert!(duplicate.validate().is_err());
        let mut changed = self.clone();
        changed.examples[0].commands[0].line.push_str(" --invented");
        assert!(changed.blocks(read_tutorial).is_err());
        assert!(self
            .blocks(|path| {
                let mut content = read_tutorial(path)?;
                if path == "README.md" {
                    content.push_str("\n```sh\nnode unknown.mjs\n```\n");
                }
                Ok(content)
            })
            .is_err());
        assert!(safe_path("../fixture-escape").is_err());
        let mut expanded = self.clone();
        let planner = expanded
            .examples
            .iter_mut()
            .find(|row| row.id == "planner-chain")
            .unwrap();
        planner.commands[0].line.push_str(" --write");
        assert!(expanded.validate().is_err());
        let mut pilot = self.clone();
        let index = pilot
            .examples
            .iter()
            .position(|row| row.id == "laravel-vue-native")
            .unwrap();
        pilot.examples[index].commands[0].line.push_str(" --extra");
        assert!(pilot.validate().is_err());
        pilot.examples[index] = self.examples[index].clone();
        pilot.examples[index].lane = "portable".into();
        assert!(pilot.validate().is_err());
        let message = |error: Box<dyn std::error::Error>, cause: &str| {
            assert!(error.to_string().contains(cause))
        };
        let renamed = self.walkthrough(|path| {
            Ok(text(path)?.replace(
                "tests/fixtures/docs/contracted-module",
                "tests/fixtures/contracted/planner-slice",
            ))
        });
        message(renamed.unwrap_err(), "linked planner fixture drift");
        let prefix =
            self.walkthrough(|path| Ok(text(path)?.replace("Working root:", "Unregistered root:")));
        message(
            prefix.unwrap_err(),
            "missing/duplicate planner working root",
        );
        let mut reversed = self.clone();
        let contract = reversed
            .examples
            .iter()
            .position(|row| row.id == "contract-planner")
            .unwrap();
        let inspect = reversed
            .examples
            .iter()
            .position(|row| row.id == "inspect-planner")
            .unwrap();
        reversed.examples.swap(contract, inspect);
        message(
            reversed.walkthrough(text).unwrap_err(),
            "linked planner replay order drift",
        );
        10
    }

    pub fn load() -> Result<(Self, usize)> {
        let registry: Self = serde_json::from_str(&text(REGISTRY)?)?;
        registry.validate()?;
        registry.blocks(read_tutorial)?;
        registry.walkthrough(text)?;
        let controls = registry.controls();
        Ok((registry, controls))
    }

    pub fn setup_count(&self) -> usize {
        self.setup.len()
    }
}

fn read_tutorial(path: &str) -> Result<String> {
    if path == "docs/tutorial-brownfield-typescript.md" {
        text(&format!("tests/external/lekalo-typescript/{path}"))
    } else {
        text(path)
    }
}
