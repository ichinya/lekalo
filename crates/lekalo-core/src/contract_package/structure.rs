//! Closed structural checks for the entry document of a contract
//! package (issue #365).
//!
//! The package does not re-declare the OpenAPI grammar: the meta-schema
//! pass belongs to the contract gate (`docs/openapi.md`). What the
//! builder must still refuse before a document becomes a published
//! contract is the closed set below — each finding carries the JSON
//! Pointer of the offending member, so the author sees where.

use serde_json::Value as Json;

use crate::openapi::DocumentVersion;

use super::refs::escape;

/// What the entry document declares about itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Facts {
    /// The declared dialect, `3.1.0` or `3.0.0`.
    pub dialect: DocumentVersion,
}

/// One structural finding: the stable rule and the JSON Pointer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Finding {
    pub rule: &'static str,
    pub pointer: String,
}

/// Path-item keys that exist only on operations.
const OPERATION_ONLY: [&str; 6] = [
    "responses",
    "requestBody",
    "operationId",
    "callbacks",
    "tags",
    "deprecated",
];
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// The accepted JSON type of one member.
#[derive(Clone, Copy)]
enum Kind {
    Object,
    Array,
    String,
    Boolean,
}

impl Kind {
    fn matches(self, value: &Json) -> bool {
        match self {
            Kind::Object => value.is_object(),
            Kind::Array => value.is_array(),
            Kind::String => value.is_string(),
            Kind::Boolean => value.is_boolean(),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Kind::Object => "object",
            Kind::Array => "array",
            Kind::String => "string",
            Kind::Boolean => "boolean",
        }
    }
}

/// Check the entry document. `Err(Finding)` is the first violation.
pub fn check_entry(document: &Json) -> Result<Facts, Finding> {
    let root = document.as_object().ok_or_else(|| Finding {
        rule: "structure-root",
        pointer: String::new(),
    })?;
    let dialect = match root.get("openapi").and_then(Json::as_str) {
        Some("3.1.0") => DocumentVersion::V3_1,
        Some("3.0.0") => DocumentVersion::V3_0,
        Some(_) | None => {
            return Err(Finding {
                rule: "format-unsupported",
                pointer: "/openapi".into(),
            });
        }
    };
    let info = root
        .get("info")
        .and_then(Json::as_object)
        .ok_or_else(|| Finding {
            rule: "structure-info",
            pointer: "/info".into(),
        })?;
    for (member, kind) in [("title", Kind::String), ("version", Kind::String)] {
        if !info.get(member).is_some_and(|value| kind.matches(value)) {
            return Err(Finding {
                rule: "structure-info",
                pointer: format!("/info/{member}"),
            });
        }
    }
    for (member, kind) in [
        ("servers", Kind::Array),
        ("security", Kind::Array),
        ("tags", Kind::Array),
        ("externalDocs", Kind::Object),
        ("webhooks", Kind::Object),
    ] {
        typed(root, member, kind, "structure-root-member", "")?;
    }
    if let Some(components) = root.get("components") {
        let Some(map) = components.as_object() else {
            return Err(Finding {
                rule: "structure-components",
                pointer: "/components".into(),
            });
        };
        for (name, value) in map {
            if !value.is_object() {
                return Err(Finding {
                    rule: "structure-components",
                    pointer: format!("/components/{}", escape(name)),
                });
            }
        }
    }
    if let Some(paths) = root.get("paths") {
        let Some(paths) = paths.as_object() else {
            return Err(Finding {
                rule: "structure-paths",
                pointer: "/paths".into(),
            });
        };
        for (template, item) in paths {
            check_path_item(template, item)?;
        }
    }
    Ok(Facts { dialect })
}

fn check_path_item(template: &str, item: &Json) -> Result<(), Finding> {
    let base = format!("/paths/{}", escape(template));
    let Some(item) = item.as_object() else {
        return Err(Finding {
            rule: "structure-path-item",
            pointer: base,
        });
    };
    for (key, value) in item {
        let at = format!("{base}/{}", escape(key));
        if key.starts_with("x-") || key.starts_with('$') {
            continue;
        }
        if let Some(_operation) = METHODS.iter().find(|method| **method == key.as_str()) {
            let Some(operation) = value.as_object() else {
                return Err(Finding {
                    rule: "structure-operation",
                    pointer: at,
                });
            };
            if !operation.get("responses").is_some_and(Json::is_object) {
                return Err(Finding {
                    rule: "structure-operation-responses",
                    pointer: format!("{at}/responses"),
                });
            }
            for (member, kind) in [
                ("operationId", Kind::String),
                ("parameters", Kind::Array),
                ("requestBody", Kind::Object),
                ("callbacks", Kind::Object),
                ("security", Kind::Array),
                ("servers", Kind::Array),
                ("tags", Kind::Array),
                ("deprecated", Kind::Boolean),
            ] {
                typed(operation, member, kind, "structure-operation-member", &at)?;
            }
        } else if OPERATION_ONLY.contains(&key.as_str()) {
            return Err(Finding {
                rule: "structure-path-item-key",
                pointer: at,
            });
        } else {
            for (member, kind) in [
                ("summary", Kind::String),
                ("description", Kind::String),
                ("servers", Kind::Array),
                ("parameters", Kind::Array),
            ] {
                if key == member && !kind.matches(value) {
                    return Err(Finding {
                        rule: "structure-path-item-member",
                        pointer: at,
                    });
                }
            }
        }
    }
    Ok(())
}

/// Check one optional member's type; a violation is `rule` at `at/member`.
fn typed(
    object: &serde_json::Map<String, Json>,
    member: &str,
    kind: Kind,
    rule: &'static str,
    at: &str,
) -> Result<(), Finding> {
    match object.get(member) {
        Some(value) if !kind.matches(value) => Err(Finding {
            rule,
            pointer: format!("{at}/{member}:expected:{}", kind.name()),
        }),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry() -> Json {
        json!({
            "openapi": "3.1.0",
            "info": {"title": "Weather", "version": "2.3.1"},
            "paths": {
                "/weather": {
                    "get": {
                        "operationId": "weather",
                        "responses": {"200": {"description": "ok"}},
                        "parameters": [{"name": "id", "in": "query"}]
                    }
                }
            },
            "components": {"schemas": {"user": {"type": "object"}}}
        })
    }

    #[test]
    fn a_minimal_document_declares_its_dialect() {
        let facts = check_entry(&entry()).expect("valid");
        assert_eq!(facts.dialect, DocumentVersion::V3_1);
        let mut document = entry();
        document["openapi"] = json!("3.0.0");
        assert_eq!(
            check_entry(&document).expect("3.0 accepted").dialect,
            DocumentVersion::V3_0
        );
    }

    #[test]
    fn a_path_level_responses_block_is_refused_with_its_pointer() {
        let mut document = entry();
        document["paths"]["/weather"]["responses"] = json!({"200": {"description": "ok"}});
        assert_eq!(
            check_entry(&document).expect_err("refused"),
            Finding {
                rule: "structure-path-item-key",
                pointer: "/paths/~1weather/responses".into()
            }
        );
    }

    #[test]
    fn unsupported_dialects_and_shapes_are_distinct_findings() {
        let cases: Vec<(Json, &'static str, &str)> = vec![
            (json!(["not", "an", "object"]), "structure-root", ""),
            (json!({"swagger": "2.0"}), "format-unsupported", "/openapi"),
            (
                json!({"openapi": "3.1.1", "info": {"title": "t", "version": "1"}}),
                "format-unsupported",
                "/openapi",
            ),
            (json!({"openapi": 3.1}), "format-unsupported", "/openapi"),
            (json!({"openapi": "3.1.0"}), "structure-info", "/info"),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t"}}),
                "structure-info",
                "/info/version",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "servers": {}}),
                "structure-root-member",
                "/servers:expected:array",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "components": {"schemas": []}}),
                "structure-components",
                "/components/schemas",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": []}),
                "structure-paths",
                "/paths",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": {"/a": "text"}}),
                "structure-path-item",
                "/paths/~1a",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": {"/a": {"get": {"operationId": "a"}}}}),
                "structure-operation-responses",
                "/paths/~1a/get/responses",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": {"/a": {"get": "text"}}}),
                "structure-operation",
                "/paths/~1a/get",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": {"/a": {"get": {"responses": {}, "deprecated": "yes"}}}}),
                "structure-operation-member",
                "/paths/~1a/get/deprecated:expected:boolean",
            ),
            (
                json!({"openapi": "3.1.0", "info": {"title": "t", "version": "1"}, "paths": {"/a": {"requestBody": {}}}}),
                "structure-path-item-key",
                "/paths/~1a/requestBody",
            ),
        ];
        for (document, rule, pointer) in cases {
            assert_eq!(
                check_entry(&document).expect_err(&format!("{document}")),
                Finding {
                    rule,
                    pointer: pointer.into()
                },
                "{document}"
            );
        }
    }

    #[test]
    fn extensions_and_ref_only_path_items_are_untouched() {
        let mut document = entry();
        document["paths"]["/alias"] = json!({"$ref": "paths.yaml#/Aliased"});
        document["x-extra"] = json!({"anything": true});
        document["paths"]["/weather"]["x-note"] = json!("kept");
        document["paths"]["/weather"]["parameters"] = json!([{"name": "q", "in": "query"}]);
        assert!(check_entry(&document).is_ok());
    }
}
