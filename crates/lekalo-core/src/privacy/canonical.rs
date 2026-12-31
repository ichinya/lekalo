//! Canonical JSON encoding of the #120 family (the custody identity
//! projection).
//!
//! Canonical bytes are compact UTF-8 JSON with object keys sorted by
//! Unicode code points, array order preserved, and JSON primitive
//! encoding. This is the exact encoding the reference checker and the
//! subject-profile projection use; it is deterministic and stable.

use serde_json::Value as Json;

/// Compare two strings by Unicode code points (the declared
/// `unicode-code-point-lexicographic` strategy).
pub fn compare_unicode_code_points(left: &str, right: &str) -> std::cmp::Ordering {
    left.chars().cmp(right.chars())
}

/// Encode one JSON value into its canonical bytes: compact, object
/// keys sorted by code points, arrays in order.
pub fn canonical(value: &Json) -> String {
    match value {
        Json::Array(items) => {
            let joined: Vec<String> = items.iter().map(canonical).collect();
            format!("[{}]", joined.join(","))
        }
        Json::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|left, right| compare_unicode_code_points(left, right));
            let joined: Vec<String> = keys
                .into_iter()
                .map(|key| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        canonical(&map[key])
                    )
                })
                .collect();
            format!("{{{}}}", joined.join(","))
        }
        // The accepted subject profile specifies ECMAScript JSON numbers.
        // Values such as 1, 1.0 and 1e0 must bind the same subject.
        Json::Number(number) => match number.as_f64() {
            Some(value) => ryu_js::Buffer::new().format_finite(value).to_owned(),
            None => number.to_string(),
        },
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_code_point_sorted_and_arrays_preserved() {
        let value = json!({"b": 1, "a": [{"z": true, "a": null}], "c": "x"});
        assert_eq!(
            canonical(&value),
            r#"{"a":[{"a":null,"z":true}],"b":1,"c":"x"}"#
        );
    }

    #[test]
    fn code_point_order_matches_the_declared_strategy() {
        assert_eq!(
            compare_unicode_code_points("a", "b"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_unicode_code_points("ab", "b"),
            std::cmp::Ordering::Less
        );
        assert_eq!(
            compare_unicode_code_points("abc", "ab"),
            std::cmp::Ordering::Greater
        );
        assert_eq!(
            compare_unicode_code_points("same", "same"),
            std::cmp::Ordering::Equal
        );
        // A non-BMP character sorts above every BMP character.
        assert_eq!(
            compare_unicode_code_points("\u{1F600}", "\u{FFFD}"),
            std::cmp::Ordering::Greater
        );
    }

    #[test]
    fn primitives_encode_as_json() {
        assert_eq!(canonical(&json!(null)), "null");
        assert_eq!(canonical(&json!(true)), "true");
        assert_eq!(canonical(&json!(0)), "0");
        assert_eq!(canonical(&json!(-3)), "-3");
        assert_eq!(canonical(&json!("a\"b")), "\"a\\\"b\"");
        assert_eq!(canonical(&Json::Array(vec![])), "[]");
        assert_eq!(canonical(&Json::Object(serde_json::Map::new())), "{}");
    }

    #[test]
    fn numbers_match_the_declared_ecmascript_encoding() {
        for (input, expected) in [
            ("1.0", "1"),
            ("1e0", "1"),
            ("-0.0", "0"),
            ("1e-6", "0.000001"),
            ("1e-7", "1e-7"),
            ("100000000000000000000", "100000000000000000000"),
            ("1e21", "1e+21"),
            ("9007199254740993", "9007199254740992"),
            ("0.30000000000000004", "0.30000000000000004"),
        ] {
            assert_eq!(
                canonical(&serde_json::from_str(input).unwrap()),
                expected,
                "{input}"
            );
        }
    }
}
