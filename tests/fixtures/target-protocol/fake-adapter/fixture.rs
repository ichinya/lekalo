#[path = "binaries.rs"]
mod binaries;
pub use binaries::binary;

pub fn executable() -> &'static std::path::Path {
    binary("lekalo-fake-adapter")
}
