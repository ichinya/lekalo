use crate::structure_paths::{path_violation, selection_violation};
use crate::structure_reference::{FIXTURES, RUNTIME_AUTHORITY_HOMES};
use lekalo_contract_gates::{capture_for, physical_project_path, read_json_at, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

const VALID: &str = "tests/fixtures/structure/valid-minimal";
const NEAREST: &str = "tests/fixtures/structure/discovery-nearest";
const SIBLINGS: &str = "tests/fixtures/structure/discovery-sibling-roots";

struct Checker<'a> {
    root: &'a Path,
    calls: usize,
    fixtures: usize,
    paths: usize,
    imports: usize,
    filesystem: usize,
    authority: usize,
    actions: usize,
}

impl Checker<'_> {
    fn run(&mut self, cwd: &Path, args: &[&str], project: Option<&str>) -> Result<Output> {
        let output = call(cwd, args, project)?;
        self.calls += 1;
        Ok(output)
    }

    fn expect(
        &mut self,
        cwd: &Path,
        args: &[&str],
        env: Option<&str>,
        status: &str,
        reason: Option<&str>,
    ) -> Result<Value> {
        outcome(&self.run(cwd, args, env)?, status, reason)
    }

    fn repo(&mut self, args: &[&str], status: &str, reason: Option<&str>) -> Result<Value> {
        self.expect(self.root, args, None, status, reason)
    }
}

pub(super) fn call(cwd: &Path, args: &[&str], project: Option<&str>) -> Result<Output> {
    let mut command = Command::new(std::env::current_exe()?);
    command
        .current_dir(cwd)
        .arg("check")
        .args(args)
        .env_remove("LEKALO_PROJECT");
    if let Some(project) = project {
        command.env("LEKALO_PROJECT", project);
    }
    capture_for(&mut command, 4 * 1024 * 1024, Duration::from_secs(30))
}

pub(super) fn outcome(output: &Output, status: &str, reason: Option<&str>) -> Result<Value> {
    let (code, stream, other) = match status {
        "invalid" => (1, &output.stderr, &output.stdout),
        "denied" => (3, &output.stdout, &output.stderr),
        "valid" => (0, &output.stdout, &output.stderr),
        _ => return Err(format!("invalid structure expectation {status}").into()),
    };
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    assert!(
        other.is_empty(),
        "structure output appeared on both streams: {output:?}"
    );
    let document: Value = serde_json::from_slice(stream)?;
    assert_eq!(document["status"], status);
    if let Some(reason) = reason {
        assert_eq!(document["reasonCodes"][0], reason, "{document}");
    }
    Ok(document)
}

fn fixtures(checker: &mut Checker<'_>) -> Result<Value> {
    checker.fixtures += 1;
    let report = checker.repo(&[], "valid", None)?;
    let expected = json!({"valid":15,"malformed":1,"denied":6});
    assert_eq!(report["fixtures"], expected);
    let root = checker.root.join(FIXTURES);
    let mut folders = fs::read_dir(root)?.collect::<std::io::Result<Vec<_>>>()?;
    folders.sort_by_key(fs::DirEntry::file_name);
    for folder in folders {
        let name = folder.file_name().to_string_lossy().into_owned();
        if !folder.file_type()?.is_dir()
            || !(name.starts_with("valid-") || name.starts_with("invalid-"))
        {
            continue;
        }
        checker.fixtures += 1;
        let expected = if name.starts_with("valid-") {
            json!({"outcome":"valid"})
        } else {
            read_json_at(&folder.path(), "expect.json")?
        };
        let status = expected["outcome"]
            .as_str()
            .ok_or("missing fixture outcome")?;
        checker.repo(
            &["--project", &format!("{FIXTURES}/{name}")],
            status,
            expected["reasonCodes"][0].as_str(),
        )?;
    }
    Ok(expected)
}

fn discovery(checker: &mut Checker<'_>) -> Result<()> {
    for (from, expected) in [
        (format!("{NEAREST}/apps/web/src"), NEAREST.to_owned()),
        (NEAREST.into(), NEAREST.into()),
        (
            format!("{SIBLINGS}/apps/web/src"),
            format!("{SIBLINGS}/apps/web"),
        ),
        (
            format!("{SIBLINGS}/apps/api"),
            format!("{SIBLINGS}/apps/api"),
        ),
    ] {
        let report = checker.repo(&["--find-root", "--from", &from], "valid", None)?;
        assert_eq!(report["root"], json!(checker.root.join(expected)));
    }
    checker.repo(
        &[
            "--find-root",
            "--from",
            "tests/fixtures/structure/discovery-none/a/b",
        ],
        "invalid",
        Some("structure.root-not-found"),
    )?;
    checker.repo(
        &["--find-root", "--from", "README.md"],
        "invalid",
        Some("structure.from-not-directory"),
    )?;
    checker.expect(checker.root, &[], Some(VALID), "valid", None)?;
    checker.repo(
        &["--project", "tests/fixtures/structure/does-not-exist"],
        "invalid",
        Some("structure.project-not-directory"),
    )?;
    let absolute = checker.root.join(VALID);
    let absolute = absolute
        .to_str()
        .ok_or("absolute fixture path is not UTF-8")?;
    for (args, project) in [
        (&["--project", absolute][..], None),
        (&[][..], Some(absolute)),
    ] {
        let result = checker.run(checker.root, args, project)?;
        outcome(&result, "invalid", Some("structure.selection-absolute"))?;
        assert!(
            !String::from_utf8_lossy(&result.stderr).contains(absolute),
            "refusal echoed an absolute path"
        );
    }
    checker.repo(
        &["--project", "../lekalo"],
        "invalid",
        Some("structure.selection-traversal"),
    )?;
    checker.repo(&["--wat"], "invalid", Some("structure.usage"))?;
    Ok(())
}

fn actions(checker: &mut Checker<'_>) -> Result<()> {
    for args in [
        &["--from", "README.md"][..],
        &["--validate-path", "lekalo", "--project", VALID],
        &["--find-root", "--validate-path", "lekalo"],
        &["--project", VALID, "--find-root"],
        &["--find-root", "--from", ".", "--from", VALID],
        &["--project", VALID, "--project", VALID],
        &["--find-root", "--find-root"],
        &[
            "--validate-path",
            "lekalo",
            "--validate-path",
            "lekalo/modules",
        ],
        &["--project"],
        &["--find-root", "--from"],
        &["--validate-path"],
    ] {
        checker.actions += 1;
        checker.repo(args, "invalid", Some("structure.usage"))?;
    }
    let unrelated = Some("C:/must-not-be-inherited");
    checker.expect(
        checker.root,
        &["--validate-path", "lekalo"],
        unrelated,
        "valid",
        None,
    )?;
    let root = checker.expect(
        checker.root,
        &["--find-root", "--from", NEAREST],
        unrelated,
        "valid",
        None,
    )?;
    assert_eq!(root["root"], json!(checker.root.join(NEAREST)));
    checker.expect(
        checker.root,
        &["--project", VALID],
        unrelated,
        "valid",
        None,
    )?;
    checker.expect(
        checker.root,
        &["--from", "."],
        Some(VALID),
        "invalid",
        Some("structure.usage"),
    )?;
    checker.actions += 4;
    Ok(())
}

fn path_case(checker: &mut Checker<'_>, value: &str, reason: Option<&str>) -> Result<()> {
    checker.repo(
        &["--validate-path", value],
        if reason.is_some() { "invalid" } else { "valid" },
        reason,
    )?;
    assert_eq!(path_violation(value), reason, "{value:?}");
    checker.paths += 1;
    checker.imports += 1;
    Ok(())
}

fn grammar(checker: &mut Checker<'_>) -> Result<()> {
    for path in [
        "lekalo",
        "lekalo/modules/a",
        "modules/123",
        "a.b/c-d_e/1.2.3",
        "node-typescript.yaml",
        "ir/manifests/report-1",
        "consoles",
        "com9x",
        "__init__.py",
        "src/shop/__main__.py",
        "pkg/_private.py",
        "pkg/__pycache__/cache.pyc",
    ] {
        path_case(checker, path, None)?;
    }
    for (rule, paths) in [
        ("structure.path-empty", &[""][..]),
        (
            "structure.path-absolute",
            &[
                "/abs",
                "//host/share",
                "\\\\server\\share",
                "c:/x",
                "c:x",
                "~/x",
                "file:///etc/x",
                "a:b",
            ],
        ),
        (
            "structure.path-escape",
            &["a\\b", "%2e%2e/x", "a/%41", "a/b:c"],
        ),
        ("structure.path-segment", &["a//b", "a/"]),
        ("structure.path-case", &["A/b"]),
        (
            "structure.path-traversal",
            &[".", "..", "a/../b", "a.", "a "],
        ),
        (
            "structure.path-device",
            &["CON", "con.txt", "conin$", "clock$"],
        ),
        ("structure.path-short-name", &["progra~1", "foo~9.txt"]),
        ("structure.path-not-nfc", &["e\u{301}"]),
    ] {
        for path in paths {
            path_case(checker, path, Some(rule))?;
        }
    }
    path_case(
        checker,
        &format!("a/{}", "x".repeat(65)),
        Some("structure.path-segment"),
    )?;
    for digit in "¹²³⁴⁵⁶⁷⁸⁹₁₂₃₄₅₆₇₈₉①②③④⑤⑥⑦⑧⑨".chars()
    {
        path_case(
            checker,
            &format!("com{digit}.txt"),
            Some("structure.path-device"),
        )?;
        path_case(
            checker,
            &format!("lpt{digit}"),
            Some("structure.path-device"),
        )?;
    }
    for path in ["ｃｏｍ１.txt", "ｌｐｔ９"] {
        path_case(checker, path, Some("structure.path-device"))?;
    }
    for (path, reason) in [
        (".", None),
        ("apps/API project", None),
        ("./apps/api", None),
        ("", Some("structure.selection-empty")),
        ("C:/repo", Some("structure.selection-absolute")),
        ("/repo", Some("structure.selection-absolute")),
        ("../repo", Some("structure.selection-traversal")),
        ("apps/../repo", Some("structure.selection-traversal")),
        ("apps\\repo", Some("structure.selection-escape")),
        ("progra~1/repo", Some("structure.selection-short-name")),
        ("con/repo", Some("structure.selection-device")),
    ] {
        checker.imports += 1;
        assert_eq!(selection_violation(path), reason, "{path:?}");
    }
    Ok(())
}

fn project(parent: &Path, name: &str) -> Result<PathBuf> {
    let project = parent.join(name);
    write(&project.join("lekalo/project.yaml"), "opaque marker\n")?;
    fs::create_dir(project.join("lekalo/modules"))?;
    Ok(project)
}

fn write(path: &Path, content: impl AsRef<[u8]>) -> Result<()> {
    fs::create_dir_all(path.parent().expect("fixture parent"))?;
    fs::write(path, content)?;
    Ok(())
}

pub(super) fn link_dir(target: &Path, link: &Path) -> Result<()> {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link)?;
    #[cfg(windows)]
    {
        let output = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(link.components().collect::<std::path::PathBuf>())
            .arg(target.components().collect::<std::path::PathBuf>())
            .output()?;
        lekalo_contract_gates::check_status(&output, &["mklink", "/J"], 0)?;
    }
    Ok(())
}

fn authority(checker: &mut Checker<'_>, scratch: &Path) -> Result<()> {
    let matrix = read_json_at(checker.root, "contracts/authority-matrix.v0.2.16.json")?;
    let kinds = matrix["artifactKinds"]
        .as_array()
        .ok_or("authority artifact kinds")?;
    let mut patterns = BTreeSet::new();
    for kind in kinds
        .iter()
        .filter(|kind| kind["canonicalOwner"] == "lekalo")
    {
        let id = kind["id"].as_str().ok_or("authority artifact id")?;
        let paths = kind["allowedPaths"]
            .as_array()
            .ok_or("authority allowed paths")?;
        for path in paths
            .iter()
            .filter_map(Value::as_str)
            .filter(|path| path.starts_with(".lekalo/"))
        {
            patterns.insert((id, path));
        }
    }
    assert_eq!(patterns, RUNTIME_AUTHORITY_HOMES.iter().copied().collect());
    checker.authority += 1;
    let root = project(scratch, "authority")?;
    for (_, pattern) in patterns {
        checker.authority += 1;
        write(&root.join(pattern.replace("/**", "/sample.json")), "{}\n")?;
    }
    checker.expect(&root, &["--project", "."], None, "valid", None)?;
    for (index, logical) in [
        "cache.sqlite",
        "ir/sample.json",
        "consumer/exports/sample.json",
        "privacy/decisions/exports/sample.json",
    ]
    .into_iter()
    .enumerate()
    {
        let root = project(scratch, &format!("wrong-home-{index}"))?;
        write(&root.join(".lekalo").join(logical), "{}\n")?;
        checker.authority += 1;
        checker.expect(
            &root,
            &["--project", "."],
            None,
            "denied",
            Some("structure.runtime-unexpected-entry"),
        )?;
    }
    Ok(())
}

fn filesystem(checker: &mut Checker<'_>, scratch: &Path) -> Result<()> {
    let opaque = project(scratch, "opaque")?;
    write(&opaque.join("lekalo/project.yaml"), "not: [valid: yaml\n")?;
    write(
        &opaque.join("lekalo/modules/catalog/module.yaml"),
        "schema_version: future/model\nimports: ???\n",
    )?;
    write(
        &opaque.join("lekalo.lock"),
        "schema_version: lekalo/lock/v1\ncore: next\nadapters: rich downstream envelope\n",
    )?;
    checker.expect(&opaque, &["--project", "."], None, "valid", None)?;

    let outer = project(scratch, "outer")?;
    let inner = project(&outer.join("packages"), "inner")?;
    checker.expect(&outer, &["--project", "."], None, "valid", None)?;
    let nearest = checker.expect(&inner, &["--find-root", "--from", "."], None, "valid", None)?;
    assert_eq!(nearest["root"], json!(inner));

    let canonical = scratch.join("canonical-link");
    fs::create_dir(&canonical)?;
    let external = project(scratch, "external-canonical")?;
    link_dir(&external.join("lekalo"), &canonical.join("lekalo"))?;
    checker.expect(
        &canonical,
        &["--project", "."],
        None,
        "denied",
        Some("structure.path-link"),
    )?;

    let runtime = project(scratch, "runtime-link")?;
    let external = scratch.join("external-cache");
    fs::create_dir(&external)?;
    fs::create_dir(runtime.join(".lekalo"))?;
    link_dir(&external, &runtime.join(".lekalo/cache"))?;
    checker.expect(
        &runtime,
        &["--project", "."],
        None,
        "denied",
        Some("structure.path-link"),
    )?;
    link_dir(&outer, &scratch.join("alias"))?;
    checker.expect(
        scratch,
        &["--project", "alias"],
        None,
        "denied",
        Some("structure.selection-alias"),
    )?;
    checker.filesystem += 6;

    let packs = project(scratch, "valid-packs")?;
    write(
        &packs.join("lekalo/contracts/action/1.0.0.schema.json"),
        "{}\n",
    )?;
    write(&packs.join("lekalo/transport-mcp.yaml"), "{}\n")?;
    const MANIFESTS: &[&str] = &[
        "lekalo.yaml",
        "lekalo.runtime.lock",
        "lekalo.evidence.json",
        "lekalo.workspace.yaml",
    ];
    for file in MANIFESTS {
        write(&packs.join(file), "{}\n")?;
    }
    checker.expect(&packs, &["--project", "."], None, "valid", None)?;
    for (name, logical, reason) in [
        (
            "dir-transport-mcp",
            "lekalo/transport-mcp.yaml",
            "structure.directory-required",
        ),
        (
            "dir-evidence",
            "lekalo.evidence.json",
            "structure.document-missing",
        ),
        (
            "dir-runtime-lock",
            "lekalo.runtime.lock",
            "structure.lock-not-file",
        ),
    ] {
        let project = project(scratch, name)?;
        fs::create_dir_all(project.join(logical))?;
        checker.expect(&project, &["--project", "."], None, "invalid", Some(reason))?;
    }
    checker.filesystem += 4;

    #[cfg(unix)]
    {
        let target = scratch.join("external.json");
        fs::write(&target, "{}\n")?;
        for (index, file) in MANIFESTS.iter().enumerate() {
            let project = project(scratch, &format!("linked-manifest-{index}"))?;
            std::os::unix::fs::symlink(&target, project.join(file))?;
            checker.expect(
                &project,
                &["--project", "."],
                None,
                "denied",
                Some("structure.path-link"),
            )?;
            checker.filesystem += 1;
        }
    }
    Ok(())
}

pub(super) fn verify(root: &Path) -> Result<Value> {
    let root = physical_project_path(root)?;
    let mut checker = Checker {
        root: &root,
        calls: 0,
        fixtures: 0,
        paths: 0,
        imports: 0,
        filesystem: 0,
        authority: 0,
        actions: 0,
    };
    let report = fixtures(&mut checker)?;
    discovery(&mut checker)?;
    actions(&mut checker)?;
    grammar(&mut checker)?;
    let scratch = tempfile::Builder::new()
        .prefix("lekalo-structure-contracts-")
        .tempdir()?;
    let work = physical_project_path(scratch.path())?;
    authority(&mut checker, &work)?;
    filesystem(&mut checker, &work)?;
    for args in [
        &["--project", "tests/fixtures/structure/valid-standalone"][..],
        &[],
    ] {
        let first = checker.run(&root, args, None)?;
        let second = checker.run(&root, args, None)?;
        assert_eq!(
            (first.status, first.stdout, first.stderr),
            (second.status, second.stdout, second.stderr)
        );
    }
    Ok(json!({
        "ok":true,"fixtureCases":checker.fixtures,"subprocessCases":checker.calls,"pathCases":checker.paths,
        "importCases":checker.imports,"filesystemCases":checker.filesystem,"authorityCases":checker.authority,
        "cliActionCases":checker.actions,"fixtures":report,
    }))
}
