//! Document parsing for contract packages (issue #365).
//!
//! A package ingests *foreign* OpenAPI documents: hand-written YAML in
//! ordinary style — flow sequences such as `required: [id, name]`,
//! anchors, merge keys — or JSON. The closed loader frontend behind
//! `openapi check` refuses all of that by design, so the package keeps
//! its own bounded frontends: YAML 1.2 on the pinned `saphyr-parser`
//! and a duplicate-key-rejecting JSON reader. Nothing here resolves
//! references or validates OpenAPI structure; that is [`super::refs`]
//! and [`super::structure`].

use saphyr_parser::{Event, Parser, ScalarStyle, StrInput};
use serde::Deserialize as _;
use serde_json::{Map, Value as Json};
use std::collections::HashMap;

/// The node bound of one document (the loader's bound).
pub const MAX_NODES: usize = 100_000;
/// The nesting bound of one document (the loader's bound).
pub const MAX_DEPTH: usize = 64;

/// Why a document could not be turned into a JSON tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParseError {
    /// No document at all: empty input or a bare comment stream.
    Empty,
    /// Malformed syntax; the detail is the parser's line.
    Syntax(String),
    /// A mapping repeats a key.
    DuplicateKey(String),
    /// A construct outside the package surface: `tag`, `number`,
    /// `non-string-key`, `unknown-alias`, `multi-document`.
    Unsupported(String),
    /// A bounded limit was exceeded: `nodes`, `depth`.
    Limit(String),
}

/// Parse one JSON document, refusing duplicate object keys.
pub fn parse_json(bytes: &[u8]) -> Result<Json, ParseError> {
    let mut de = serde_json::Deserializer::from_slice(bytes);
    let value = Unique::deserialize(&mut de)
        .map_err(|error| json_error(&error))?
        .0;
    de.end()
        .map_err(|_| ParseError::Syntax("trailing".into()))?;
    Ok(value)
}

fn json_error(error: &serde_json::Error) -> ParseError {
    let text = error.to_string();
    match text.strip_prefix("duplicate-key:") {
        Some(rest) => {
            ParseError::DuplicateKey(rest.split(" at line").next().unwrap_or(rest).to_owned())
        }
        None => ParseError::Syntax("syntax".into()),
    }
}

struct Unique(Json);

impl<'de> serde::Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Unique;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("any JSON value")
            }
            fn visit_unit<E>(self) -> Result<Unique, E> {
                Ok(Unique(Json::Null))
            }
            fn visit_bool<E>(self, value: bool) -> Result<Unique, E> {
                Ok(Unique(Json::Bool(value)))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Unique, E> {
                Ok(Unique(Json::Number(value.into())))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Unique, E> {
                Ok(Unique(Json::Number(value.into())))
            }
            fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Unique, E> {
                match serde_json::Number::from_f64(value) {
                    Some(number) => Ok(Unique(Json::Number(number))),
                    None => Err(E::custom("number")),
                }
            }
            fn visit_str<E>(self, value: &str) -> Result<Unique, E> {
                Ok(Unique(Json::String(value.to_owned())))
            }
            fn visit_string<E>(self, value: String) -> Result<Unique, E> {
                Ok(Unique(Json::String(value)))
            }
            fn visit_none<E>(self) -> Result<Unique, E> {
                Ok(Unique(Json::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Unique, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element::<Unique>()? {
                    items.push(item.0);
                }
                Ok(Unique(Json::Array(items)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Unique, A::Error> {
                let mut object = Map::new();
                while let Some((key, value)) = map.next_entry::<String, Unique>()? {
                    if object.contains_key(&key) {
                        return Err(serde::de::Error::custom(format!("duplicate-key:{key}")));
                    }
                    object.insert(key, value.0);
                }
                Ok(Unique(Json::Object(object)))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// Parse one YAML document: block and flow style, anchors, aliases and
/// merge keys; one document per stream, string scalar keys, no tags.
pub fn parse_yaml(text: &str) -> Result<Json, ParseError> {
    Builder {
        parser: Parser::new_from_str(text),
        anchors: HashMap::new(),
        nodes: 0,
        depth: 0,
    }
    .document()
}

struct Builder<'text> {
    parser: Parser<'text, StrInput<'text>>,
    anchors: HashMap<usize, Json>,
    nodes: usize,
    depth: usize,
}

impl<'text> Builder<'text> {
    fn next(&mut self) -> Result<Option<Event<'text>>, ParseError> {
        match self.parser.next_event() {
            None => Ok(None),
            Some(Err(error)) => Err(ParseError::Syntax(format!(
                "line:{}",
                error.marker().line()
            ))),
            Some(Ok((event, _span))) => Ok(Some(event)),
        }
    }

    fn document(&mut self) -> Result<Json, ParseError> {
        match self.next()? {
            Some(Event::StreamStart) => {}
            Some(_) => return Err(ParseError::Unsupported("stream".into())),
            None => return Err(ParseError::Empty),
        }
        let mut root: Option<Json> = None;
        loop {
            match self.next()? {
                None | Some(Event::StreamEnd) => break,
                Some(Event::DocumentStart(_)) => {
                    if root.is_some() {
                        return Err(ParseError::Unsupported("multi-document".into()));
                    }
                    // An empty document (`---` alone) ends before any node.
                    let event = self
                        .next()?
                        .ok_or_else(|| ParseError::Syntax("truncated".into()))?;
                    if matches!(event, Event::DocumentEnd) {
                        continue;
                    }
                    let value = self.node(event)?;
                    root = Some(value);
                    match self.next()? {
                        Some(Event::DocumentEnd) => {}
                        Some(_) => return Err(ParseError::Unsupported("multi-root".into())),
                        None => {}
                    }
                }
                Some(Event::DocumentEnd) | Some(Event::Nothing) => {}
                Some(event) => {
                    if root.is_some() {
                        return Err(ParseError::Unsupported("multi-root".into()));
                    }
                    let value = self.node(event)?;
                    root = Some(value);
                }
            }
        }
        // An empty document (`---` alone) surfaces as an empty scalar.
        root.filter(|value| !value.is_null())
            .ok_or(ParseError::Empty)
    }

    fn count(&mut self) -> Result<(), ParseError> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(ParseError::Limit("nodes".into()));
        }
        Ok(())
    }

    fn anchor(&mut self, id: usize, value: &Json) {
        if id != 0 {
            self.anchors.insert(id, value.clone());
        }
    }

    /// Build the node whose opening event has already been consumed.
    fn node(&mut self, event: Event<'text>) -> Result<Json, ParseError> {
        self.count()?;
        match event {
            Event::Scalar(raw, style, anchor_id, tag) => {
                if tag.is_some() {
                    return Err(ParseError::Unsupported("tag".into()));
                }
                let value = match style {
                    ScalarStyle::Plain => plain(&raw)?,
                    _ => Json::String(raw.to_string()),
                };
                self.anchor(anchor_id, &value);
                Ok(value)
            }
            Event::SequenceStart(anchor_id, tag) => {
                if tag.is_some() {
                    return Err(ParseError::Unsupported("tag".into()));
                }
                let value = self.sequence()?;
                self.anchor(anchor_id, &value);
                Ok(value)
            }
            Event::MappingStart(anchor_id, tag) => {
                if tag.is_some() {
                    return Err(ParseError::Unsupported("tag".into()));
                }
                let value = self.mapping()?;
                self.anchor(anchor_id, &value);
                Ok(value)
            }
            Event::Alias(id) => self
                .anchors
                .get(&id)
                .cloned()
                .ok_or_else(|| ParseError::Unsupported("unknown-alias".into())),
            _ => Err(ParseError::Unsupported("unexpected-event".into())),
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(ParseError::Limit("depth".into()));
        }
        Ok(())
    }

    fn sequence(&mut self) -> Result<Json, ParseError> {
        self.enter()?;
        let mut items = Vec::new();
        loop {
            let event = self
                .next()?
                .ok_or_else(|| ParseError::Syntax("truncated".into()))?;
            if matches!(event, Event::SequenceEnd) {
                break;
            }
            items.push(self.node(event)?);
        }
        self.depth -= 1;
        Ok(Json::Array(items))
    }

    fn mapping(&mut self) -> Result<Json, ParseError> {
        self.enter()?;
        let mut object = Map::new();
        // Merged mappings sit underneath the explicit entries, earlier first.
        let mut merges: Vec<Json> = Vec::new();
        loop {
            let event = self
                .next()?
                .ok_or_else(|| ParseError::Syntax("truncated".into()))?;
            if matches!(event, Event::MappingEnd) {
                break;
            }
            let key = self.node(event)?;
            let value_event = self
                .next()?
                .ok_or_else(|| ParseError::Syntax("truncated".into()))?;
            let value = self.node(value_event)?;
            let key = match key {
                Json::String(key) => key,
                // Status codes are the common non-string key: `200:` is an integer.
                Json::Number(number) => number.to_string(),
                Json::Bool(flag) => flag.to_string(),
                Json::Null => "null".to_owned(),
                _ => return Err(ParseError::Unsupported("non-string-key".into())),
            };
            if key == "<<" {
                match &value {
                    Json::Object(_) => merges.push(value),
                    Json::Array(items) if items.iter().all(Json::is_object) => {
                        merges.extend(items.iter().cloned())
                    }
                    _ => return Err(ParseError::Unsupported("merge-key".into())),
                }
                continue;
            }
            if object.contains_key(&key) {
                return Err(ParseError::DuplicateKey(key));
            }
            object.insert(key, value);
        }
        self.depth -= 1;
        if merges.is_empty() {
            return Ok(Json::Object(object));
        }
        let mut merged = Map::new();
        for source in merges {
            for (key, value) in source.as_object().into_iter().flat_map(|map| map.iter()) {
                merged.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        for (key, value) in object {
            merged.insert(key, value);
        }
        Ok(Json::Object(merged))
    }
}

/// Resolve one plain scalar against the YAML 1.2 core schema.
fn plain(raw: &str) -> Result<Json, ParseError> {
    match raw {
        "" | "~" | "null" | "Null" | "NULL" => return Ok(Json::Null),
        "true" | "True" | "TRUE" => return Ok(Json::Bool(true)),
        "false" | "False" | "FALSE" => return Ok(Json::Bool(false)),
        _ => {}
    }
    if let Some(number) = integer(raw) {
        return Ok(Json::Number(number));
    }
    if let Some(number) = float(raw)? {
        return Ok(Json::Number(number));
    }
    Ok(Json::String(raw.to_owned()))
}

fn integer(raw: &str) -> Option<serde_json::Number> {
    let (negative, digits) = match raw.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, raw.strip_prefix('+').unwrap_or(raw)),
    };
    let (radix, digits) = match digits {
        rest if rest.starts_with("0x") && rest.len() > 2 => (16, &rest[2..]),
        rest if rest.starts_with("0o") && rest.len() > 2 => (8, &rest[2..]),
        _ => (10, digits),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    if radix == 10 && !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let magnitude = u128::from_str_radix(digits, radix).ok()?;
    if negative {
        i64::try_from(magnitude)
            .ok()
            .and_then(|value| value.checked_neg())
            .map(serde_json::Number::from)
    } else {
        u64::try_from(magnitude).ok().map(serde_json::Number::from)
    }
}

/// A finite JSON float, or `None` when the scalar is not a number. A
/// dotted numeral with a second dot (`3.1.0`, the unquoted OpenAPI
/// version) is a string under the core schema, never a lossy number.
fn float(raw: &str) -> Result<Option<serde_json::Number>, ParseError> {
    let body = raw.strip_prefix(['-', '+']).unwrap_or(raw);
    if matches!(body, ".inf" | ".nan") {
        return Err(ParseError::Unsupported("number".into()));
    }
    let numeric = body
        .bytes()
        .all(|b| b.is_ascii_digit() || b"eE+-.".contains(&b))
        && body.bytes().any(|b| b.is_ascii_digit())
        && (body.contains('.') || body.contains(['e', 'E']) || body.contains(['+', '-']))
        && !body.starts_with("0x")
        && !body.starts_with("0o");
    if !numeric {
        return Ok(None);
    }
    match raw.parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(serde_json::Number::from_f64(value)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flow_style_block_style_and_comments_parse() {
        let text = "# weather api\nopenapi: 3.1.0\ninfo:\n  title: Weather\n  version: \"2.3.1\"\npaths:\n  /weather:\n    get:\n      required: [id, name]\n      responses:\n        '200':\n          description: ok\n          content:\n            application/json:\n              schema: {type: [string, \"null\"]}\n";
        let document = parse_yaml(text).expect("parses");
        assert_eq!(document["openapi"], "3.1.0");
        assert_eq!(
            document["paths"]["/weather"]["get"]["required"],
            json!(["id", "name"])
        );
        assert_eq!(
            document["paths"]["/weather"]["get"]["responses"]["200"]["description"],
            "ok"
        );
        assert_eq!(
            document["paths"]["/weather"]["get"]["responses"]["200"]["content"]["application/json"]
                ["schema"]["type"],
            json!(["string", "null"])
        );
    }

    #[test]
    fn anchors_aliases_and_merge_keys_resolve() {
        let text = "x-common: &common\n  type: string\n  format: date\nschemas:\n  created: *common\n  updated:\n    <<: *common\n    description: later\nlist:\n  - &item {id: 1}\n  - *item\n";
        let document = parse_yaml(text).expect("parses");
        assert_eq!(
            document["schemas"]["created"],
            json!({"type": "string", "format": "date"})
        );
        assert_eq!(
            document["schemas"]["updated"],
            json!({"type": "string", "format": "date", "description": "later"})
        );
        assert_eq!(document["list"][1], json!({"id": 1}));
    }

    #[test]
    fn scalar_keys_of_every_type_stringify() {
        let text = "200: ok\ntrue: yes-key\nnull: nothing\n1.5: odd\n";
        let document = parse_yaml(text).expect("parses");
        assert_eq!(document["200"], "ok");
        assert_eq!(document["true"], "yes-key");
        assert_eq!(document["null"], "nothing");
        assert_eq!(document["1.5"], "odd");
    }

    #[test]
    fn duplicate_keys_are_named() {
        let error = parse_yaml("openapi: 3.1.0\nopenapi: 3.0.0\n").expect_err("refuses");
        assert_eq!(error, ParseError::DuplicateKey("openapi".into()));
        let error = parse_json(br#"{"a":1,"a":2}"#).expect_err("refuses");
        assert_eq!(error, ParseError::DuplicateKey("a".into()));
    }

    #[test]
    fn multi_document_tags_and_unknown_aliases_refuse() {
        assert_eq!(
            parse_yaml("a: 1\n---\nb: 2\n").expect_err("refuses"),
            ParseError::Unsupported("multi-document".into())
        );
        assert_eq!(
            parse_yaml("a: !!str 1\n").expect_err("refuses"),
            ParseError::Unsupported("tag".into())
        );
        // The scanner itself refuses an alias without an anchor.
        assert!(matches!(
            parse_yaml("a: *missing\n").expect_err("refuses"),
            ParseError::Syntax(_)
        ));
    }

    #[test]
    fn non_finite_numbers_and_collection_keys_refuse() {
        assert_eq!(
            parse_yaml("a: .inf\n").expect_err("refuses"),
            ParseError::Unsupported("number".into())
        );
        assert_eq!(
            parse_yaml("? [a, b]\n: c\n").expect_err("refuses"),
            ParseError::Unsupported("non-string-key".into())
        );
    }

    #[test]
    fn integers_floats_and_exponents_are_numbers() {
        let document = parse_yaml("a: 200\nb: -3\nc: 0x1f\nd: 0o17\ne: 1.5\nf: 1e3\ng: 1_000\n")
            .expect("parses");
        assert_eq!(document["a"], json!(200));
        assert_eq!(document["b"], json!(-3));
        assert_eq!(document["c"], json!(31));
        assert_eq!(document["d"], json!(15));
        assert_eq!(document["e"], json!(1.5));
        assert_eq!(document["f"], json!(1000.0));
        assert_eq!(document["g"], "1_000");
    }

    #[test]
    fn explicit_document_start_and_empty_streams() {
        assert_eq!(
            parse_yaml("---\nopenapi: 3.1.0\n").expect("parses")["openapi"],
            "3.1.0"
        );
        assert_eq!(parse_yaml("").expect_err("refuses"), ParseError::Empty);
        assert_eq!(
            parse_yaml("# only a comment\n").expect_err("refuses"),
            ParseError::Empty
        );
        assert_eq!(parse_yaml("---\n").expect_err("refuses"), ParseError::Empty);
    }

    #[test]
    fn syntax_errors_name_the_line() {
        let error = parse_yaml("a: [unclosed\n").expect_err("refuses");
        assert!(
            matches!(&error, ParseError::Syntax(line) if line.starts_with("line:")),
            "{error:?}"
        );
        assert_eq!(
            parse_json(b"{").expect_err("refuses"),
            ParseError::Syntax("syntax".into())
        );
        assert_eq!(
            parse_json(b"{} {}").expect_err("refuses"),
            ParseError::Syntax("trailing".into())
        );
    }

    #[test]
    fn nesting_and_node_bounds_hold() {
        let deep = "[".repeat(MAX_DEPTH + 1) + &"]".repeat(MAX_DEPTH + 1);
        assert_eq!(
            parse_yaml(&deep).expect_err("refuses"),
            ParseError::Limit("depth".into())
        );
        let mut text = String::new();
        for index in 0..(MAX_NODES / 2 + 1) {
            text.push_str(&format!("k{index}: 1\n"));
        }
        assert_eq!(
            parse_yaml(&text).expect_err("refuses"),
            ParseError::Limit("nodes".into())
        );
    }
}
