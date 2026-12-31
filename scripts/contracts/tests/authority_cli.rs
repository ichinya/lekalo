use lekalo_contract_gates::{capture, read_json, repository, sha256, Result};
use serde::Deserialize;
use serde::Serialize as _;
use serde_json::{ser::PrettyFormatter, Serializer, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn binary() -> Result<PathBuf> {
    if let Some(path) = option_env!("CARGO_BIN_EXE_authority-check") {
        return Ok(path.into());
    }
    let exe = env::current_exe()?;
    let target = exe
        .ancestors()
        .nth(2)
        .ok_or("missing Cargo target directory")?;
    Ok(target.join(format!("authority-check{}", env::consts::EXE_SUFFIX)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    args: Vec<String>,
    operation: Option<Value>,
    contract: Option<Contract>,
    exit: i32,
    stdout: String,
    stderr: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Contract {
    base: String,
    #[serde(default)]
    reverse_root: bool,
    #[serde(default)]
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Segment {
    Field(String),
    Index(usize),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    path: Vec<Segment>,
    #[serde(default)]
    value: Value,
    #[serde(default)]
    remove: bool,
    #[serde(default)]
    add: bool,
}

impl Edit {
    fn apply(&self, root: &mut Value) {
        let (last, parents) = self.path.split_last().expect("nonempty edit path");
        let mut current = root;
        for segment in parents {
            current = match segment {
                Segment::Field(field) => current.get_mut(field),
                Segment::Index(index) => current.get_mut(*index),
            }
            .expect("edit parent exists");
        }
        match last {
            Segment::Field(field) => {
                let object = current.as_object_mut().expect("target object");
                assert_eq!(object.contains_key(field), !self.add);
                if self.remove {
                    // JSON.stringify retains relative order of remaining fields.
                    object.shift_remove(field);
                } else {
                    object.insert(field.clone(), self.value.clone());
                }
            }
            Segment::Index(index) => {
                let array = current.as_array_mut().expect("target array");
                if self.remove {
                    array.remove(*index);
                } else if self.add {
                    array.insert(*index, self.value.clone());
                } else {
                    array[*index] = self.value.clone();
                }
            }
        }
    }
}

impl Contract {
    fn bytes(&self) -> Result<Vec<u8>> {
        let source =
            fs::read(repository().join(format!("contracts/authority-matrix.v{}.json", self.base)))?;
        if self.edits.is_empty() && !self.reverse_root {
            return Ok(source);
        }
        let mut value: Value = serde_json::from_slice(&source)?;
        let indent: &[u8] = if self.reverse_root {
            let object = value.as_object_mut().expect("matrix object");
            let reversed = std::mem::take(object).into_iter().rev().collect();
            *object = reversed;
            b"    "
        } else {
            b"  "
        };
        for edit in &self.edits {
            edit.apply(&mut value);
        }
        let mut bytes = vec![];
        value.serialize(&mut Serializer::with_formatter(
            &mut bytes,
            PrettyFormatter::with_indent(indent),
        ))?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

impl Case {
    fn run(&self, binary: &Path, id: &str, work: &Path) -> Result<()> {
        let contract = work.join("contract.json");
        let operation = work.join("operation.json");
        let digest = if let Some(spec) = &self.contract {
            let bytes = spec.bytes()?;
            fs::write(&contract, &bytes)?;
            sha256(bytes)
        } else {
            String::new()
        };
        // A JSON null remains a valid malformed input in the recorded corpus.
        if self.args.iter().any(|arg| arg == "--operation") {
            fs::write(&operation, serde_json::to_vec(&self.operation)?)?;
        }
        let mut command = Command::new(binary);
        command.current_dir(repository());
        for arg in &self.args {
            match arg.as_str() {
                "CONTRACT" => command.arg(&contract),
                "OPERATION" => command.arg(&operation),
                value if value.ends_with("@MUTATED") => {
                    let version = value.trim_end_matches("@MUTATED");
                    command.arg(format!("dev.lekalo.authority-matrix@{version}@{digest}"))
                }
                value => command.arg(value),
            };
        }
        let output = capture(&mut command, 256 * 1024)?;
        assert_eq!(
            output.status.code(),
            Some(self.exit),
            "{id}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout)?,
            self.stdout,
            "{id} stdout"
        );
        assert_eq!(
            String::from_utf8(output.stderr)?,
            self.stderr,
            "{id} stderr"
        );
        Ok(())
    }
}

fn replay(select: impl Fn(&Case) -> bool, expected: usize) -> Result<()> {
    let cases: BTreeMap<String, Case> =
        serde_json::from_value(read_json("tests/fixtures/authority/cli-parity.json")?)?;
    let scratch = tempfile::tempdir()?;
    let binary = binary()?;
    let mut cases_run = 0;
    for (id, case) in cases {
        if select(&case) {
            case.run(&binary, &id, scratch.path())?;
            cases_run += 1;
        }
    }
    assert_eq!(cases_run, expected, "complete authority CLI corpus");
    Ok(())
}

#[test]
fn selected_profiles_and_custom_contract_mutations_match_legacy_cli() -> Result<()> {
    replay(
        |case| case.contract.is_some() || !case.args.iter().any(|arg| arg == "--operation"),
        66,
    )
}

#[test]
fn allowed_and_denied_operations_match_legacy_cli() -> Result<()> {
    replay(
        |case| {
            case.contract.is_none()
                && case.exit != 1
                && case.args.iter().any(|arg| arg == "--operation")
        },
        41,
    )
}

#[test]
fn malformed_operations_match_legacy_cli() -> Result<()> {
    replay(
        |case| {
            case.contract.is_none()
                && case.exit == 1
                && case.args.iter().any(|arg| arg == "--operation")
        },
        16,
    )
}
