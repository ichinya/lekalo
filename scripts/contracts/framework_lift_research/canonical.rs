use lekalo_contract_gates::sha256;
use serde_json::{json, Value};
use std::cmp::Ordering;

fn array_index(name: &str) -> Option<u32> {
    let index = name.parse::<u32>().ok()?;
    (index < u32::MAX && name == index.to_string()).then_some(index)
}

fn compare_keys(left: &str, right: &str) -> Ordering {
    match (array_index(left), array_index(right)) {
        (Some(left), Some(right)) => left.cmp(&right),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => left.encode_utf16().cmp(right.encode_utf16()),
    }
}

// Historical receipts used JSON.stringify on the recursively sorted object.
fn encode(value: &Value) -> String {
    match value {
        Value::Array(values) => format!(
            "[{}]",
            values.iter().map(encode).collect::<Vec<_>>().join(",")
        ),
        Value::Object(object) => {
            let mut keys = object.keys().collect::<Vec<_>>();
            keys.sort_unstable_by(|left, right| compare_keys(left, right));
            let fields = keys
                .into_iter()
                .map(|key| format!("{}:{}", json!(key), encode(&object[key])))
                .collect::<Vec<_>>();
            format!("{{{}}}", fields.join(","))
        }
        Value::Number(number) => match number.as_f64() {
            Some(number) if number.is_finite() => {
                ryu_js::Buffer::new().format_finite(number).to_owned()
            }
            _ => "null".to_owned(),
        },
        scalar => scalar.to_string(),
    }
}

pub(super) fn document(value: &Value) -> String {
    encode(value) + "\n"
}

pub(super) fn digest(value: &Value) -> String {
    sha256(document(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_key_order_and_numbers() {
        let value: Value =
            serde_json::from_str(r#"{"10":-0.0,"2":100.0,"𐀀":3,"":4,"01":5,"a":1e-8}"#).unwrap();
        assert_eq!(
            document(&value),
            "{\"2\":100,\"10\":0,\"01\":5,\"a\":1e-8,\"𐀀\":3,\"\":4}\n"
        );
    }
}
