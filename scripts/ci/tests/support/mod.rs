use std::path::{Path, PathBuf};
use std::process::Command;

pub fn binary(name: &str, from_cargo: Option<&str>) -> PathBuf {
    // Shell-based rustc wrappers can strip environment names with hyphens.
    from_cargo.map(PathBuf::from).unwrap_or_else(|| {
        std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
    })
}

#[allow(dead_code)]
pub fn git(root: &Path, args: &[&str]) -> String {
    let hooks = root.join("unused-hooks");
    let output = Command::new("git")
        .args([
            "-c",
            "user.name=CI Artifact Test",
            "-c",
            "user.email=ci@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
        ])
        .arg(format!("core.hooksPath={}", hooks.display()))
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
