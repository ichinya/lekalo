use crate::{assert_inventory, copy_tree, inventory, platform, process, Suite, FIXTURES};
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};
use std::{fs, io};

fn large_report(suite: &Suite, project: &Path) -> io::Result<()> {
    let name = format!("planner_{}", "x".repeat(55));
    let modules = project.join("lekalo/modules");
    let module = modules.join(&name);
    fs::rename(modules.join("planner"), &module)?;
    let module_file = module.join("module.yaml");
    fs::write(
        &module_file,
        fs::read_to_string(&module_file)?.replace("planner", &name),
    )?;
    let entities_file = module.join("entities.yaml");
    let mut entities = fs::read_to_string(&entities_file)?.replace("planner", &name);
    writeln!(
        entities,
        "  - id: {name}.record_{}\n    kind: entity\n    version: 1\n    fields:\n      - name: title\n        type: {name}.title\n        required: true\n    identity:",
        "y".repeat(56),
    )
    .unwrap();
    let field = "z".repeat(52);
    for index in 0..255 {
        writeln!(entities, "      - absent_{field}{index:03}").unwrap();
    }
    fs::write(&entities_file, entities)?;

    let output = process::capture(
        suite
            .command(project)
            .args(["--json", "--no-cache", "validate"]),
        Instant::now() + Duration::from_secs(20),
    )?;
    assert_eq!(output.status.code(), Some(1));
    let owned = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    let report: Value = serde_json::from_slice(owned)?;
    let diagnostics = report["diagnostics"]
        .as_array()
        .expect("validation diagnostics");
    assert_eq!(diagnostics.len(), 255);
    assert!(
        report["diagnostics"].to_string().len() > 192 * 1024,
        "payload must exceed pipe and reader buffers"
    );
    Ok(())
}

pub fn verify(suite: &Suite) -> io::Result<Value> {
    let mut results = Vec::new();
    for (mode, broken_reader) in [("broken", true), ("slow", false)] {
        let home = tempfile::tempdir()?;
        let project = home.path().join("project");
        copy_tree(&suite.root.join(FIXTURES).join("project"), &project)?;
        if !broken_reader {
            large_report(suite, &project)?;
        }

        let before = inventory(&project)?;
        let start = Instant::now();
        let elapsed = process::consumer_failure(
            suite.command(&project).args([
                "watch",
                "--backend",
                "poll",
                "--json-lines",
                "--stop-after-runs",
                "1",
            ]),
            start + Duration::from_secs(15),
            broken_reader,
        )?;
        if !broken_reader {
            assert!(
                elapsed >= Duration::from_millis(4500),
                "real output acknowledgement deadline must fire"
            );
        }
        assert_inventory(&project, &before)?;
        results.push(json!({"mode": mode, "elapsedMs": elapsed.as_millis()}));
    }
    Ok(json!({"ok": true, "platform": platform(), "results": results}))
}
