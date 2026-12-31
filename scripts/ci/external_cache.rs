//! Resolve pinned tool sources for development and CI.
use crate::{lower_hex, parse_services, require, Result, Service};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pin {
    pub repository: String,
    pub commit: String,
    #[serde(default)]
    pub test_fixtures: Vec<String>,
    #[serde(default)]
    pub package_fixtures: Vec<String>,
}

#[derive(Deserialize)]
struct Lock {
    packages: Map<String, Value>,
    services: Map<String, Value>,
}

pub struct Cache {
    root: PathBuf,
    overrides: BTreeMap<String, PathBuf>,
    pins: Vec<(String, Pin)>,
    services: Vec<(String, Service)>,
}

impl Cache {
    pub fn from_env(host: &Path) -> Result<Self> {
        let cache = match env::var_os("LEKALO_EXTERNAL_TOOL_CACHE") {
            Some(cache) => std::path::absolute(cache)?,
            None => env::home_dir()
                .ok_or("Cannot find the tool cache home")?
                .join(".cache/lekalo/development"),
        };
        let overrides = env::var("LEKALO_EXTERNAL_TOOLS").unwrap_or_else(|_| "{}".into());
        Self::new(host, cache, serde_json::from_str(&overrides)?)
    }

    pub fn new(host: &Path, root: PathBuf, overrides: BTreeMap<String, PathBuf>) -> Result<Self> {
        let lock: Lock = serde_json::from_slice(&fs::read(host.join("external-tools.lock.json"))?)?;
        let pins = lock
            .packages
            .into_iter()
            .map(|(name, raw)| {
                require(
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-')),
                    format!("Invalid tool name: {name}"),
                )?;
                Ok((name, serde_json::from_value(raw)?))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            root,
            overrides,
            pins,
            services: parse_services(&lock.services)?,
        })
    }

    pub fn packages(&self) -> impl Iterator<Item = (&str, &Pin)> {
        self.pins.iter().map(|(name, pin)| (name.as_str(), pin))
    }

    pub fn services(&self) -> &[(String, Service)] {
        &self.services
    }

    fn override_path(&self, name: &str) -> Option<&Path> {
        self.overrides
            .get(name)
            .filter(|path| !path.as_os_str().is_empty())
            .map(PathBuf::as_path)
    }

    fn pinned(&self, name: &str, pin: &Pin) -> Result<PathBuf> {
        require(
            lower_hex(&pin.commit, 40),
            format!("No immutable tool pin for {name}"),
        )?;
        Ok(self.root.join(name).join(&pin.commit))
    }

    pub fn source(&self, name: &str) -> Result<PathBuf> {
        let pin = self
            .packages()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, pin)| pin)
            .ok_or_else(|| format!("No immutable tool pin for {name}"))?;
        let root = self.pinned(name, pin)?;
        if let Some(path) = self.override_path(name) {
            return Ok(physical(path)?);
        }
        self.ensure_checkout(&root, pin)?;
        let head = self.git(Some(&root), ["rev-parse", "HEAD"])?;
        let status = self.git(
            Some(&root),
            ["status", "--porcelain", "--untracked-files=no"],
        )?;
        require(
            head == pin.commit && status.is_empty(),
            format!("Tool cache is not the pinned clean checkout: {name}"),
        )?;
        Ok(root)
    }

    pub fn prefetch(&self) -> Result<()> {
        let mut missing = Vec::new();
        for (name, pin) in self.packages() {
            let checkout = self.pinned(name, pin)?;
            if self.override_path(name).is_none() && !checkout.join(".git").exists() {
                missing.push((checkout, pin));
            }
        }
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            let workers: Vec<_> = (0..missing.len().min(6))
                .map(|_| {
                    scope.spawn(|| {
                        while let Some((path, pin)) =
                            missing.get(next.fetch_add(1, Ordering::Relaxed))
                        {
                            self.ensure_checkout(path, pin)
                                .map_err(|error| error.to_string())?;
                        }
                        Ok::<_, String>(())
                    })
                })
                .collect();
            for worker in workers {
                worker.join().expect("tool prefetch worker")?;
            }
            Ok(())
        })
    }

    fn ensure_checkout(&self, checkout: &Path, pin: &Pin) -> Result<()> {
        if checkout.join(".git").exists() {
            return Ok(());
        }
        let parent = checkout.parent().expect("tool cache parent");
        fs::create_dir_all(parent)?;
        let remote =
            pin.repository.starts_with("https://") || pin.repository.starts_with("http://");
        let attempts = if remote { 3 } else { 1 };
        for attempt in 1..=attempts {
            // Clone alongside the final path. A failed transfer cannot leave a
            // partially published checkout or remove a peer's pinned cache.
            let staging = tempfile::Builder::new()
                .prefix(".lekalo-prefetch-")
                .tempdir_in(parent)?;
            let source = staging.path().join("checkout");
            let result = self.clone_and_pin(&source, pin, remote);
            match result {
                Ok(()) => match fs::rename(&source, checkout) {
                    Ok(()) => return Ok(()),
                    Err(_) if checkout.join(".git").exists() => return Ok(()),
                    Err(error) => {
                        return Err(format!(
                            "Cannot install pinned checkout {}: {error}",
                            checkout.display()
                        )
                        .into())
                    }
                },
                Err(error) if attempt == attempts => return Err(error),
                Err(_) => thread::sleep(Duration::from_secs(attempt * 2)),
            }
        }
        unreachable!("at least one clone attempt");
    }

    fn clone_and_pin(&self, source: &Path, pin: &Pin, remote: bool) -> Result<()> {
        let mut clone: Vec<OsString> = [
            "clone",
            "--no-checkout",
            "--config",
            "core.autocrlf=false",
            "--config",
            "core.eol=lf",
        ]
        .into_iter()
        .map(OsString::from)
        .collect();
        if remote {
            clone.push("--filter=blob:none".into());
        }
        clone.extend([
            "--".into(),
            pin.repository.clone().into(),
            source.as_os_str().into(),
        ]);
        self.git(None, clone)?;
        let commit = format!("{}^{{commit}}", pin.commit);
        if self.git(Some(source), ["cat-file", "-e", &commit]).is_err() {
            self.git(Some(source), ["fetch", "--no-tags", "origin", &pin.commit])?;
        }
        self.git(Some(source), ["checkout", "--detach", &pin.commit])?;
        Ok(())
    }

    fn git(
        &self,
        directory: Option<&Path>,
        args: impl IntoIterator<Item = impl AsRef<std::ffi::OsStr>>,
    ) -> Result<String> {
        let mut hooks = OsString::from("core.hooksPath=");
        hooks.push(self.root.join(".disabled-hooks"));
        let mut git = Command::new("git");
        git.arg("-c").arg(hooks).args(args).stdin(Stdio::null());
        if let Some(directory) = directory {
            git.current_dir(directory);
        }
        let output = git.output()?;
        require(
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        )?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

pub fn physical(path: &Path) -> io::Result<PathBuf> {
    let path = fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        // Keep Node consumers and the Windows CLI on ordinary drive/UNC paths.
        let text = path.to_string_lossy();
        if let Some(path) = text.strip_prefix(r"\\?\UNC\") {
            return Ok(PathBuf::from(format!(r"\\{path}")));
        }
        if let Some(path) = text
            .strip_prefix(r"\\?\")
            .filter(|path| path.as_bytes().get(1) == Some(&b':'))
        {
            return Ok(PathBuf::from(path));
        }
    }
    Ok(path)
}
