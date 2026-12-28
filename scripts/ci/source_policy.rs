//! Check tracked files before any language package can populate the checkout.
use super::require_no_node;
use lekalo_ci::{fixture_process::git, require, workflow, Result};
use std::fs;
use std::io::Read;
use std::path::Path;

fn allowed(path: &str) -> bool {
    // Existing infrastructure only. Never exclude a whole directory.
    if matches!(
        path,
        ".github/ci/bwrap-apparmor.sh"
            | ".github/runners/videos5/Dockerfile"
            | ".github/runners/videos5/cleanup.sh"
            | ".github/runners/videos5/entrypoint.sh"
            | ".github/runners/videos5/prepare.sh"
            | ".github/runners/videos5/trust.sh"
    ) {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap();
    if lower.split('/').any(|s| s == "node_modules")
        || matches!(
            name,
            "package.json"
                | "package-lock.json"
                | "npm-shrinkwrap.json"
                | "composer.json"
                | "deno.json"
                | "tsconfig.json"
                | "jsconfig.json"
                | "pyproject.toml"
                | "pipfile"
                | "cargo-make.toml"
                | "pom.xml"
                | "pnpm-lock.yaml"
                | "pnpm-workspace.yaml"
                | "bun.lock"
                | "requirements.txt"
        )
    {
        return false;
    }
    match name {
        ".keep" | ".gitignore" | ".gitattributes" | ".env" | "sentinel" | "cargo.lock"
        | "lekalo.lock" => true,
        _ => matches!(
            Path::new(name).extension().and_then(|s| s.to_str()),
            Some(
                "rs" | "toml"
                    | "json"
                    | "yaml"
                    | "yml"
                    | "md"
                    | "txt"
                    | "sqlite"
                    | "sha256"
                    | "sarif"
                    | "xml"
                    | "apparmor"
            )
        ),
    }
}

fn script_header(bytes: &[u8]) -> bool {
    let bytes = bytes
        .strip_prefix(b"\xef\xbb\xbf")
        .unwrap_or(bytes)
        .trim_ascii_start();
    (bytes.starts_with(b"#!") && !bytes.starts_with(b"#![")) || bytes.starts_with(b"<?php")
}

pub fn check(root: &Path) -> Result<()> {
    let index = String::from_utf8(git(root, &["ls-files", "--stage", "-z"], "source-policy")?)?;
    require(!index.is_empty(), "Cannot check an empty Git index")?;
    let mut violations = Vec::new();
    for record in index.split_terminator('\0') {
        let (meta, path) = record.split_once('\t').ok_or("Malformed Git entry")?;
        if !meta.starts_with("100644 ") || !allowed(path) {
            violations.push(path);
            continue;
        }
        let source = root.join(path);
        require(
            fs::symlink_metadata(&source)?.is_file(),
            format!("Expected regular file {path}"),
        )?;
        let mut header = Vec::new();
        fs::File::open(&source)?
            .take(256)
            .read_to_end(&mut header)?;
        if !path.ends_with(".sh") && script_header(&header) {
            violations.push(path);
        }
        if path.starts_with(".github/workflows/")
            && (path.ends_with(".yaml") || path.ends_with(".yml"))
        {
            let jobs =
                workflow::jobs(&fs::read_to_string(source)?).map_err(|e| format!("{path}: {e}"))?;
            require_no_node(&jobs).map_err(|e| format!("{path}: {e}"))?;
        }
    }
    require(violations.is_empty(),format!("Move non-Rust sources or manifests to their owners. Review new data formats explicitly.\n{}",violations.join("\n")))
}

#[test]
fn rejects_language_files_even_inside_fixtures() {
    for name in [
        "package.json",
        "PACKAGE-LOCK.JSON",
        "node_modules/app/data.json",
        "pnpm-lock.yaml",
        "composer.json",
        "go.mod",
        "pyproject.toml",
        "script",
        "script.sh",
        "run.ps1",
        "test.mjs",
        "test.TS",
        "app.php",
        "test.py",
        "test.go",
        "main.c",
        "lib.java",
        "schema.sql",
        "task.rb",
        "Dockerfile",
        "yarn.lock",
    ] {
        assert!(!allowed(&format!("tests/fixtures/docs/{name}")), "{name}");
    }
    assert!(allowed("lekalo/rules/runtime-protocol/lekalo.package.json"));
    assert!(allowed("crates/lekalo-cli/src/main.rs"));
    assert!(!allowed(".github/runners/videos5/new.sh"));
    assert!(script_header(b"#!/bin/bash\n"));
    assert!(script_header(b"\xef\xbb\xbf#!/usr/bin/env python3"));
    assert!(script_header(b"<?php echo 123;"));
    assert!(!script_header(b"#![allow(dead_code)]"));
}

#[test]
fn separates_trigger_paths_from_runtime_commands() {
    let workflow="name: Extra\non:\n  push:\n    paths:\n      - scripts/**\njobs:\n  test:\n    steps:\n      - run: ";
    for command in [
        "npm ci",
        "/usr/bin/node script",
        "pnpm test",
        "yarn run ci",
        "npx.cmd tool",
    ] {
        assert!(
            require_no_node(&workflow::jobs(&format!("{workflow}{command}\n")).unwrap()).is_err()
        );
    }
    assert!(require_no_node(&workflow::jobs(&format!("{workflow}cargo test\n")).unwrap()).is_ok());
}
