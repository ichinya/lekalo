use unicode_normalization::UnicodeNormalization;

const DEVICES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "CONIN$",
    "CONOUT$", "CLOCK$",
];

fn absolute(path: &str) -> bool {
    let scheme = path.split_once(':').is_some_and(|(prefix, _)| {
        let mut bytes = prefix.bytes();
        bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
    });
    path.starts_with(['/', '~']) || path.starts_with("\\\\") || scheme
}

fn escaped(path: &str) -> bool {
    path.contains(['\\', ':'])
        || path
            .as_bytes()
            .windows(3)
            .any(|bytes| bytes[0] == b'%' && bytes[1..].iter().all(u8::is_ascii_hexdigit))
}

fn device(segment: &str) -> bool {
    let base: String = segment
        .nfkc()
        .take_while(|character| *character != '.')
        .flat_map(char::to_uppercase)
        .collect();
    DEVICES.contains(&base.as_str())
}

fn short_name(segment: &str) -> bool {
    segment
        .as_bytes()
        .windows(2)
        .any(|bytes| bytes[0] == b'~' && bytes[1].is_ascii_digit())
}

fn traversal(segment: &str) -> bool {
    matches!(segment, "." | "..") || segment.ends_with(['.', ' '])
}

pub(super) fn path_violation(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("structure.path-empty");
    }
    if !path.nfc().eq(path.chars()) {
        return Some("structure.path-not-nfc");
    }
    if absolute(path) {
        return Some("structure.path-absolute");
    }
    if escaped(path) {
        return Some("structure.path-escape");
    }
    for segment in path.split('/') {
        if segment.is_empty() || segment.encode_utf16().count() > 64 {
            return Some("structure.path-segment");
        }
        if traversal(segment) {
            return Some("structure.path-traversal");
        }
        if device(segment) {
            return Some("structure.path-device");
        }
        if short_name(segment) {
            return Some("structure.path-short-name");
        }
        if segment.as_bytes().iter().any(u8::is_ascii_uppercase) {
            return Some("structure.path-case");
        }
        let mut bytes = segment.bytes();
        let first = bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
        if !first
            || !bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        {
            return Some("structure.path-segment");
        }
    }
    None
}

pub(super) fn selection_violation(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("structure.selection-empty");
    }
    if !path.nfc().eq(path.chars()) || path.as_bytes().iter().any(u8::is_ascii_control) {
        return Some("structure.selection-segment");
    }
    if absolute(path) {
        return Some("structure.selection-absolute");
    }
    if escaped(path) {
        return Some("structure.selection-escape");
    }
    if path == "." {
        return None;
    }
    for segment in path.strip_prefix("./").unwrap_or(path).split('/') {
        if segment.is_empty() || traversal(segment) {
            return Some("structure.selection-traversal");
        }
        if device(segment) {
            return Some("structure.selection-device");
        }
        if short_name(segment) {
            return Some("structure.selection-short-name");
        }
    }
    None
}
