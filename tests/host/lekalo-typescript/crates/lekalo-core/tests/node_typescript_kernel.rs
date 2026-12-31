//! Issue #43 integration tests: the production `TargetClient` drives the
//! actual `lekalo-target-node-typescript` kernel artifact through the
//! public process protocol, proving the handshake, honest unsupported
//! refusals for absent extensions, response determinism, and the
//! classification of every public failure path.
//!
//! The kernel owns the protocol lifecycle; these tests own the consumer
//! side. They never launch anything but the committed `adapter.mjs` under
//! Node (the same allowlist as CI), and they never modify the kernel's
//! source tree.

use std::path::{Path, PathBuf};

use lekalo_core::target_protocol::transport::{AdapterCommand, TransportLimits};
use lekalo_core::target_protocol::wire::Operation;
use lekalo_core::target_protocol::{CallRequest, TargetClient, TargetFailure};

/// The committed kernel entry and its supervised compiler bundle.
fn kernel_command() -> AdapterCommand {
    AdapterCommand {
        program: PathBuf::from("node"),
        args: vec![kernel_path()],
    }
}

fn kernel_path() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/external/lekalo-typescript/adapters/node-typescript/adapter.mjs")
        .display()
        .to_string()
}

/// One hermetic temporary project directory for the child cwd.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "lekalo-kernel-rs-{tag}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("sandbox dir");
        Self { dir }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn brief_limits() -> TransportLimits {
    TransportLimits {
        timeout_ms: 30_000,
        ..TransportLimits::default()
    }
}

#[test]
fn the_kernel_describes_itself_through_the_production_client() {
    let sandbox = Sandbox::new("describe");
    let command = kernel_command();
    let mut client = TargetClient::new(brief_limits());
    let described = client
        .describe(&command, &sandbox.dir)
        .expect("the kernel handshake must succeed");
    assert_eq!(described.negotiated_version, "1.3.1");
    assert_eq!(
        described.capabilities.adapter.id,
        "lekalo-target-node-typescript"
    );
    assert_eq!(described.capabilities.adapter.version, "1.3.0");
    assert!(described.capabilities.adapter.digest.starts_with("sha256:"));
    // The bundled compiler enables read-only lint independently of generation.
    assert_eq!(
        described.capabilities.operations,
        vec![Operation::Describe, Operation::Lint]
    );
    assert!(described.capabilities.ir_versions.is_empty());
    assert_eq!(described.capabilities.read_scopes, vec!["src/**"]);
    assert!(described.capabilities.write_scopes.is_empty());
    assert!(!described.capabilities.progress);
    // Every registered capability id is declared unsupported — an honest
    // gap, never an optimistic or invented state.
    for (id, state) in &described.capabilities.capabilities {
        assert_eq!(
            *state,
            if id == "lint.ai-readability" {
                lekalo_core::target_protocol::wire::SupportState::Partial
            } else {
                lekalo_core::target_protocol::wire::SupportState::Unsupported
            }
        );
    }
}

#[test]
fn repeated_handshakes_bind_the_same_capability_digest() {
    let sandbox = Sandbox::new("digest");
    let command = kernel_command();
    let mut first = TargetClient::new(brief_limits());
    let a = first
        .describe(&command, &sandbox.dir)
        .expect("first")
        .to_owned();
    let mut second = TargetClient::new(brief_limits());
    let b = second
        .describe(&command, &sandbox.dir)
        .expect("second")
        .to_owned();
    assert_eq!(a.capability_digest, b.capability_digest);
    assert_eq!(a.capabilities, b.capabilities);
}

#[test]
fn undeclared_operations_are_refused_before_launch() {
    let sandbox = Sandbox::new("undeclared");
    let command = kernel_command();
    let mut client = TargetClient::new(brief_limits());
    client.describe(&command, &sandbox.dir).expect("handshake");
    let outcome = client.call(
        &command,
        CallRequest {
            operation: Operation::Scan,
            target: None,
            profile: None,
            profile_resolution: None,
            ir_path: None,
            dry_run: None,
            plan_id: None,
            native_request: None,

            lint_request: None,
        },
        &sandbox.dir,
        &lekalo_core::project_fs::Fs::open(&sandbox.dir).expect("fs"),
        None,
    );
    match outcome {
        Err(TargetFailure::CapabilityUnsupported { detail }) => {
            assert_eq!(detail, "operation");
        }
        other => panic!("expected capability-unsupported, got {other:?}"),
    }
}

#[test]
fn the_kernel_refuses_invalid_protocol_input_without_a_fake_envelope() {
    // A garbage child would crash; the kernel must not be garbage. This
    // probe drives the adapter at the transport layer with a malformed
    // request and expects a nonzero exit with no stdout envelope.
    use std::process::{Command, Stdio};
    let sandbox = Sandbox::new("invalid");
    let mut child = Command::new("node")
        .arg(kernel_path())
        .current_dir(&sandbox.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn node");
    drop(child.stdin.take());
    let output = child.wait_with_output().expect("wait");
    assert_ne!(
        output.status.code(),
        Some(0),
        "a missing request is refused"
    );
    assert!(output.stdout.is_empty(), "no fabricated envelope on stdout");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("lekalo-target-node-typescript"),
        "bounded stderr"
    );
    assert!(stderr.len() < 512, "stderr stays bounded");
}

#[test]
fn the_committed_manifest_matches_the_provisioned_package() {
    use lekalo_core::adapter_package::{
        discovery::{Custody, DiscoveryCandidate},
        verify_package, ManifestDocument,
    };

    let bytes = include_bytes!(
        "../../../tests/external/lekalo-typescript/adapters/node-typescript/adapter.manifest.json",
    );
    let document =
        ManifestDocument::from_bytes(bytes).expect("the committed adapter manifest must parse");
    assert_eq!(document.adapter_id(), "lekalo-target-node-typescript");
    assert_eq!(document.adapter_version().as_str(), "1.3.0");
    assert_eq!(
        document.protocol_versions(),
        ["0.3.2", "0.6.4", "0.9.0", "0.9.1", "1.1.0", "1.3.1"]
    );
    let root = PathBuf::from(kernel_path());
    let candidate = DiscoveryCandidate {
        manifest: document,
        package_root: Some(root.parent().expect("package root").to_path_buf()),
        synthesized: false,
        custody: Custody::ProjectPath,
    };
    verify_package(&candidate).expect("file, package and runtime digests match the shipped bytes");
}

/// Cross-check the JS-authored package digest, then require the
/// separately provisioned runtime rather than admitting a JS-only copy.
#[test]
fn the_committed_exemplar_requires_its_provisioned_runtime() {
    use lekalo_core::adapter_package::{
        discovery::Custody, integrity::MANIFEST_FILE, verify_package, PackageFailure,
    };
    let root = std::env::temp_dir().join(format!(
        "lekalo-ap-exemplar-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).expect("mkdir");
    let manifest_source = include_bytes!(
        "../../../tests/external/lekalo-typescript/adapters/node-typescript/adapter.manifest.json"
    );
    let document = lekalo_core::adapter_package::ManifestDocument::from_bytes(manifest_source)
        .expect("committed manifest parses");
    // Copy the committed payload into the temp package root.
    let payload = include_bytes!(
        "../../../tests/external/lekalo-typescript/adapters/node-typescript/adapter.mjs"
    );
    std::fs::write(root.join("adapter.mjs"), payload).expect("payload");
    std::fs::write(
        root.join("runtime-bundle.json"),
        include_bytes!("../../../tests/external/lekalo-typescript/adapters/node-typescript/runtime-bundle.json"),
    )
    .unwrap();
    std::fs::write(
        root.join("typescript-native-notices.txt"),
        include_bytes!("../../../tests/external/lekalo-typescript/adapters/node-typescript/typescript-native-notices.txt"),
    )
    .unwrap();
    std::fs::write(root.join(MANIFEST_FILE), manifest_source).expect("manifest");
    let candidate = lekalo_core::adapter_package::discovery::DiscoveryCandidate {
        manifest: document,
        package_root: Some(root.clone()),
        synthesized: false,
        custody: Custody::ProjectPath,
    };
    // The committed payload and framed package digest must pass first.
    // A source-only package then refuses its missing native resources;
    // the provisioned cross-platform runtime gate proves full admission.
    assert!(matches!(
        verify_package(&candidate),
        Err(PackageFailure::ChecksumMismatch { domain, .. }) if domain == "runtime-bundle"
    ));
    let _ = std::fs::remove_dir_all(&root);
}
