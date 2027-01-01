//! `$ref` discovery, classification and fragment resolution for contract
//! packages (issue #365).
//!
//! Only string-valued `$ref` members are references. A member literally
//! named `$ref` with an object value is a property called `$ref`, not a
//! reference, and is left alone.

use serde_json::Value as Json;

/// One string-valued `$ref` member: where it sits and what it says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RefSite {
    /// JSON Pointer (RFC 6901) to the object carrying the `$ref`.
    pub pointer: String,
    /// The reference text exactly as written.
    pub target: String,
}

/// How one reference reaches its target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reference {
    /// `#fragment`: the referencing document itself.
    Local { fragment: String },
    /// `path#fragment`: another file, relative to the referencing one.
    File { path: String, fragment: String },
}

/// Every string-valued `$ref` in document order.
pub fn collect(document: &Json) -> Vec<RefSite> {
    let mut sites = Vec::new();
    walk(document, String::new(), &mut sites);
    sites
}

fn walk(value: &Json, pointer: String, sites: &mut Vec<RefSite>) {
    match value {
        Json::Object(map) => {
            for (key, member) in map {
                let at = format!("{pointer}/{}", escape(key));
                if key == "$ref" {
                    if let Json::String(target) = member {
                        sites.push(RefSite {
                            pointer: pointer.clone(),
                            target: target.clone(),
                        });
                    }
                    continue;
                }
                walk(member, at, sites);
            }
        }
        Json::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                walk(item, format!("{pointer}/{index}"), sites);
            }
        }
        _ => {}
    }
}

/// Classify one reference. `Err(rule)` is `ref-not-local`: a URI
/// scheme, a URN, a network-path or a root-absolute reference, or a
/// malformed percent-escape. None of these is ever fetched.
pub fn classify(target: &str) -> Result<Reference, &'static str> {
    let (path, fragment) = match target.split_once('#') {
        Some((path, fragment)) => (path, fragment),
        None => (target, ""),
    };
    let path = percent_decode(path).map_err(|_| "ref-not-local")?;
    if path.starts_with("//")
        || path.contains("://")
        || path.starts_with("urn:")
        || path.starts_with('/')
        || path
            .split('/')
            .next()
            .is_some_and(|first| first.contains(':'))
    {
        return Err("ref-not-local");
    }
    if path.is_empty() {
        return Ok(Reference::Local {
            fragment: fragment.to_owned(),
        });
    }
    Ok(Reference::File {
        path,
        fragment: fragment.to_owned(),
    })
}

/// Resolve a file reference against the directory of the referencing
/// document, lexically, inside the package root. `Err(rule)` is
/// `ref-outside-root`: the normalized path climbs above the root.
pub fn resolve(from_dir: &str, path: &str) -> Result<String, &'static str> {
    let mut stack: Vec<&str> = Vec::new();
    for segment in from_dir
        .split('/')
        .filter(|s| !s.is_empty())
        .chain(path.split('/'))
    {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop().ok_or("ref-outside-root")?;
            }
            name => stack.push(name),
        }
    }
    Ok(stack.join("/"))
}

/// Whether `fragment` names an existing member of `document`: a JSON
/// Pointer, a `$anchor`, or (OpenAPI 3.0 style) a top-level
/// `definitions` key.
pub fn fragment_exists(document: &Json, fragment: &str) -> bool {
    if fragment.is_empty() {
        return true;
    }
    let Ok(decoded) = percent_decode(fragment) else {
        return false;
    };
    if let Some(pointer) = decoded.strip_prefix('/') {
        return pointer_exists(document, pointer);
    }
    document["definitions"].get(&decoded).is_some() || has_anchor(document, &decoded)
}

fn pointer_exists(document: &Json, pointer: &str) -> bool {
    let mut current = document;
    // RFC 6901: every token between the slashes names a member, an empty
    // one included.
    for token in pointer.split('/') {
        let token = token.replace("~1", "/").replace("~0", "~");
        current = match current {
            Json::Object(map) => match map.get(&token) {
                Some(next) => next,
                None => return false,
            },
            Json::Array(items) => match token.parse::<usize>() {
                Ok(index) => match items.get(index) {
                    Some(next) => next,
                    None => return false,
                },
                Err(_) => return false,
            },
            _ => return false,
        };
    }
    true
}

fn has_anchor(value: &Json, anchor: &str) -> bool {
    match value {
        Json::Object(map) => {
            if map.get("$anchor").and_then(Json::as_str) == Some(anchor) {
                return true;
            }
            map.values().any(|member| has_anchor(member, anchor))
        }
        Json::Array(items) => items.iter().any(|item| has_anchor(item, anchor)),
        _ => false,
    }
}

/// Decode URI percent-escapes into UTF-8 text.
fn percent_decode(text: &str) -> Result<String, ()> {
    if !text.contains('%') {
        return Ok(text.to_owned());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3).ok_or(())?;
            if !hex.iter().all(|b| b.is_ascii_hexdigit()) {
                return Err(());
            }
            let value = u8::from_str_radix(std::str::from_utf8(hex).map_err(|_| ())?, 16)
                .map_err(|_| ())?;
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

/// Escape one JSON Pointer token (RFC 6901).
pub fn escape(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn collect_reports_every_string_ref_with_its_pointer() {
        let document = json!({
            "components": {"schemas": {
                "user": {"$ref": "./schemas/user.yaml"},
                "ref": {"properties": {"$ref": {"type": "string"}}},
                "bad": {"$ref": {"not": "a string"}}
            }},
            "paths": {"/a": {"get": {"responses": {"200": {"description": "ok",
                "content": {"application/json": {"schema": {"$ref": "#/components/schemas/user"}}}}}}}}
        });
        let sites = collect(&document);
        assert_eq!(
            sites,
            vec![
                RefSite {
                    pointer: "/components/schemas/user".into(),
                    target: "./schemas/user.yaml".into()
                },
                RefSite {
                    pointer: "/paths/~1a/get/responses/200/content/application~1json/schema".into(),
                    target: "#/components/schemas/user".into()
                },
            ]
        );
    }

    #[test]
    fn classify_separates_local_file_and_not_local() {
        assert_eq!(
            classify("#/components/schemas/user").expect("local"),
            Reference::Local {
                fragment: "/components/schemas/user".into()
            }
        );
        assert_eq!(
            classify("schemas/user.yaml#/User").expect("file"),
            Reference::File {
                path: "schemas/user.yaml".into(),
                fragment: "/User".into()
            }
        );
        assert_eq!(
            classify("schemas/user.yaml").expect("file"),
            Reference::File {
                path: "schemas/user.yaml".into(),
                fragment: String::new()
            }
        );
        for remote in [
            "https://example.com/schema.json",
            "http://example.com/a.json#",
            "urn:example:schema",
            "//cdn.example.com/a.json",
            "/abs/root/a.json",
            "file:///etc/passwd",
            "schemas/%zz.yaml",
        ] {
            assert_eq!(
                classify(remote).expect_err(remote),
                "ref-not-local",
                "{remote}"
            );
        }
    }

    #[test]
    fn resolve_normalizes_lexically_and_refuses_escape() {
        assert_eq!(
            resolve("", "schemas/user.yaml").expect("ok"),
            "schemas/user.yaml"
        );
        assert_eq!(
            resolve("schemas", "./user.yaml").expect("ok"),
            "schemas/user.yaml"
        );
        assert_eq!(
            resolve("schemas/sub", "../user.yaml").expect("ok"),
            "schemas/user.yaml"
        );
        assert_eq!(resolve("a/b", "../../c.json").expect("ok"), "c.json");
        assert_eq!(
            resolve("", "../secret.json").expect_err("escapes"),
            "ref-outside-root"
        );
        assert_eq!(
            resolve("a", "../../x").expect_err("escapes"),
            "ref-outside-root"
        );
    }

    #[test]
    fn fragments_resolve_by_pointer_anchor_and_definitions() {
        let document = json!({
            "components": {"schemas": {
                "user": {"$anchor": "User", "type": "object"},
                "a/b": {"type": "string"},
                "t~ilde": {"type": "string"}
            }},
            "definitions": {"Legacy": {"type": "integer"}},
            "list": [{"id": 1}, {"id": 2}]
        });
        assert!(fragment_exists(&document, ""));
        assert!(fragment_exists(&document, "/components/schemas/user"));
        assert!(fragment_exists(&document, "/components/schemas/a~1b"));
        assert!(fragment_exists(&document, "/components/schemas/t~0ilde"));
        assert!(fragment_exists(&document, "/list/1"));
        assert!(fragment_exists(&document, "User"));
        assert!(fragment_exists(&document, "Legacy"));
        assert!(!fragment_exists(&document, "/components/schemas/missing"));
        assert!(!fragment_exists(&document, "/list/9"));
        assert!(!fragment_exists(&document, "Nobody"));
    }
}
