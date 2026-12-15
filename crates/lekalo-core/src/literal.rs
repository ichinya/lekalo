//! Literal grammar shared by query models and invariant transitions.
//! Each document owner applies its own size limits and diagnostic rules.

/// Whether one text is a canonical decimal literal.
#[doc(hidden)]
pub fn is_canonical_decimal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if index < bytes.len() && bytes[index] == b'-' {
        index += 1;
    }
    let int_start = index;
    if index < bytes.len() && bytes[index] == b'0' {
        index += 1;
    } else {
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == int_start {
            return false;
        }
        if index - int_start > 20 {
            return false;
        }
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        let frac_start = index;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }
        if index == frac_start || index - frac_start > 12 {
            return false;
        }
    }
    index == bytes.len()
}

/// Whether one text is a calendar date (`YYYY-MM-DD`, months 01-12,
/// days 01-31; month-length nuance stays with the declaring owner).
#[doc(hidden)]
pub fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    if !text[..4].bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let month = &text[5..7];
    let month_ok = month == "01"
        || month == "02"
        || month == "03"
        || month == "04"
        || month == "05"
        || month == "06"
        || month == "07"
        || month == "08"
        || month == "09"
        || month == "10"
        || month == "11"
        || month == "12";
    let day_ok = matches!(
        (bytes[8], bytes[9]),
        (b'0', b'1'..=b'9') | (b'1' | b'2', b'0'..=b'9') | (b'3', b'0' | b'1')
    );
    month_ok && day_ok
}

/// Whether one text is an offset timestamp
/// (`YYYY-MM-DDTHH:MM:SS[.f..](Z|+HH:MM|-HH:MM)`).
#[doc(hidden)]
pub fn is_datetime(text: &str) -> bool {
    if text.len() < 20 || !text.is_ascii() {
        return false;
    }
    let (day, rest) = text.split_at(10);
    if !rest.starts_with('T') || !is_date(day) {
        return false;
    }
    let time = &rest[1..];
    let bytes = time.as_bytes();
    if bytes.len() < 8 || bytes[2] != b':' || bytes[5] != b':' {
        return false;
    }
    let digits = |slice: &str| slice.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(&time[..2]) || !digits(&time[3..5]) || !digits(&time[6..8]) {
        return false;
    }
    let (hour, minute, second) = (
        time[..2].parse::<u32>().unwrap_or(99),
        time[3..5].parse::<u32>().unwrap_or(99),
        time[6..8].parse::<u32>().unwrap_or(99),
    );
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let tail = &time[8..];
    match tail.strip_prefix('.') {
        Some(fraction_and_offset) => {
            let digits_end = fraction_and_offset
                .find(|character: char| !character.is_ascii_digit())
                .unwrap_or(fraction_and_offset.len());
            if digits_end == 0 || digits_end > 6 {
                return false;
            }
            is_offset(&fraction_and_offset[digits_end..])
        }
        None => is_offset(tail),
    }
}

/// Whether one text is a `Z` or `+HH:MM`/`-HH:MM` offset.
fn is_offset(text: &str) -> bool {
    if text == "Z" {
        return true;
    }
    let bytes = text.as_bytes();
    if bytes.len() != 6 || (bytes[0] != b'+' && bytes[0] != b'-') || bytes[3] != b':' {
        return false;
    }
    let hour: u32 = text[1..3].parse().unwrap_or(99);
    let minute: u32 = text[4..6].parse().unwrap_or(99);
    hour <= 23 && minute <= 59
}

/// Whether one text is a lowercase UUID.
#[doc(hidden)]
pub fn is_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() || byte.is_ascii_uppercase() {
                    return false;
                }
            }
        }
    }
    true
}

/// Whether one text is a bounded absolute URI.
#[doc(hidden)]
pub fn is_uri(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let colon = match text.find(':') {
        Some(colon) => colon,
        None => return false,
    };
    if colon == 0
        || !text[..colon].bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'+' | b'.' | b'-')
        })
    {
        return false;
    }
    !text.chars().any(|character| {
        character.is_whitespace() || character == '<' || character == '>' || character == '"'
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_reject_non_ascii_before_slicing_byte_offsets() {
        assert!(is_datetime("2026-01-02T03:04:05Z"));
        assert!(!is_datetime("2026-01-0éT03:04:05Z"));
    }
}
