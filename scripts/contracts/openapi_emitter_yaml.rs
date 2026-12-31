use lekalo_contract_gates::Result;
use serde_json::{Map, Value};
use std::iter::Peekable;
use std::vec::IntoIter;

struct Line<'a> {
    indent: usize,
    text: &'a str,
}

type Lines<'a> = Peekable<IntoIter<Line<'a>>>;

pub(super) fn parse(text: &str) -> Result<Value> {
    let lines = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| Line {
            indent: line.bytes().take_while(|byte| *byte == b' ').count(),
            text: line.trim(),
        })
        .collect::<Vec<_>>();
    let mut lines = lines.into_iter().peekable();
    let document = block(&mut lines, 0)?;
    if lines.peek().is_some() {
        return Err("unconsumed OpenAPI YAML content".into());
    }
    Ok(document)
}

fn block(lines: &mut Lines<'_>, indent: usize) -> Result<Value> {
    let first = lines.peek().ok_or("missing OpenAPI YAML block")?;
    if first.indent != indent || indent > 128 {
        return Err(format!("invalid OpenAPI YAML indentation: {}", first.indent).into());
    }
    if first.text.starts_with("- ") {
        sequence(lines, indent)
    } else {
        let mut object = Map::new();
        mapping(&mut object, lines, indent)?;
        Ok(Value::Object(object))
    }
}

fn scalar(token: &str) -> Result<Value> {
    let parsed: Value = serde_json::from_str(token)?;
    match parsed {
        Value::Array(ref values) if !values.is_empty() => Err("nonempty YAML flow sequence".into()),
        Value::Object(ref fields) if !fields.is_empty() => Err("nonempty YAML flow mapping".into()),
        _ => Ok(parsed),
    }
}

fn split_member(text: &str) -> Option<(String, &str)> {
    let mut reader = serde_json::Deserializer::from_str(text).into_iter::<String>();
    let key = reader.next()?.ok()?;
    let rest = text.get(reader.byte_offset()..)?.strip_prefix(':')?;
    Some((key, rest.trim_start()))
}

fn member(
    object: &mut Map<String, Value>,
    lines: &mut Lines<'_>,
    indent: usize,
    key: String,
    value: &str,
) -> Result<()> {
    let parsed = if value.is_empty() {
        block(lines, indent)?
    } else {
        scalar(value)?
    };
    if object.insert(key.clone(), parsed).is_some() {
        return Err(format!("duplicate OpenAPI YAML key: {key}").into());
    }
    Ok(())
}

fn mapping(object: &mut Map<String, Value>, lines: &mut Lines<'_>, indent: usize) -> Result<()> {
    while let Some(line) =
        lines.next_if(|line| line.indent == indent && !line.text.starts_with("- "))
    {
        let (key, value) = split_member(line.text)
            .ok_or_else(|| format!("invalid OpenAPI YAML mapping member: {}", line.text))?;
        member(object, lines, indent + 2, key, value)?;
    }
    Ok(())
}

fn sequence(lines: &mut Lines<'_>, indent: usize) -> Result<Value> {
    let mut values = Vec::new();
    while let Some(line) =
        lines.next_if(|line| line.indent == indent && line.text.starts_with("- "))
    {
        let text = &line.text[2..];
        if let Some((key, value)) = split_member(text) {
            let mut object = Map::new();
            member(&mut object, lines, indent + 2, key, value)?;
            mapping(&mut object, lines, indent + 2)?;
            values.push(Value::Object(object));
        } else {
            values.push(scalar(text)?);
        }
    }
    Ok(Value::Array(values))
}
