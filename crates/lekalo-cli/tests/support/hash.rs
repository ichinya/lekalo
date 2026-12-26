//! Compute wire digests without calling the host implementation.
use sha2::{Digest, Sha256};
use std::fmt::Write;

pub fn digest(bytes: &[u8]) -> String {
    let mut value = String::from("sha256:");
    for byte in Sha256::digest(bytes) {
        write!(value, "{byte:02x}").unwrap();
    }
    value
}
