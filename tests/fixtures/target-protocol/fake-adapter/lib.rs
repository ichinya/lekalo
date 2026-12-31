//! Utilities shared only by the standalone test processes.
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::io::{self, Read};
use std::{env, fs};

pub fn digest(bytes: impl AsRef<[u8]>) -> String {
    let mut result = String::new();
    for byte in Sha256::digest(bytes) {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}

pub fn arg(name: &str) -> Option<String> {
    env::args().skip_while(|arg| arg != name).nth(1)
}

pub fn request_bytes() -> io::Result<Vec<u8>> {
    if let Some(path) = arg("--lekalo-request-file").filter(|s| !s.is_empty()) {
        return fs::read(path);
    }
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    Ok(bytes)
}
