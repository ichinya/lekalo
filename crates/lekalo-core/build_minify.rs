use std::env;
use std::fs;
use std::path::PathBuf;

/// Strip insignificant ASCII JSON whitespace outside string literals while
/// keeping every string escape, key order, and numeric spelling verbatim.
fn minify_json(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    for &byte in input {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else {
            match byte {
                b' ' | b'\n' | b'\r' | b'\t' => {}
                b'"' => {
                    in_string = true;
                    out.push(byte);
                }
                _ => out.push(byte),
            }
        }
    }
    out
}

fn emit_minified_contracts(files: &[&str]) {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let contracts_dir = manifest_dir.join("../../contracts");
    println!("cargo:rerun-if-changed=../lekalo-core/build_minify.rs");
    for name in files {
        let source = contracts_dir.join(name);
        println!("cargo:rerun-if-changed=../../contracts/{name}");
        let raw = fs::read(&source)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", source.display()));
        let minified = minify_json(&raw);
        let destination = out_dir.join(name);
        fs::write(&destination, minified)
            .unwrap_or_else(|err| panic!("failed to write {}: {err}", destination.display()));
    }
}
