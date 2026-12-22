//! Core typed contracts, RFC 3339 UTC instant normalization, exact scaled
//! decimal arithmetic, and canonical digest helpers for temporal business
//! decisions (issues #213–#216, ADR-0052).

use crate::digest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DECISION_SET_SCHEMA_VERSION: &str = "lekalo/temporal-decision-set/v1.3.8";
pub const DECISION_SET_IDENTITY: &str = "dev.lekalo.temporal-decision-set@1.3.8";
pub const EVALUATION_SCHEMA_VERSION: &str = "lekalo/temporal-decision-evaluation/v1.3.8";
pub const EVALUATION_IDENTITY: &str = "dev.lekalo.temporal-decision-evaluation@1.3.8";
pub const SNAPSHOT_SCHEMA_VERSION: &str = "lekalo/temporal-decision-snapshot/v1.3.8";
pub const SNAPSHOT_IDENTITY: &str = "dev.lekalo.temporal-decision-snapshot@1.3.8";
pub const DIFF_SCHEMA_VERSION: &str = "lekalo/temporal-decision-diff/v1.3.8";
pub const DIFF_IDENTITY: &str = "dev.lekalo.temporal-decision-diff@1.3.8";
pub const SEMANTICS_VERSION: &str = "dev.lekalo.temporal-decisions-semantics@1.3.8";

pub const DEFAULT_MAX_EXPRESSION_DEPTH: usize = 16;
pub const DEFAULT_MAX_EXPRESSION_NODES: usize = 256;
pub const DEFAULT_MAX_DIAGNOSTIC_KEYS: usize = 16;
pub const DEFAULT_MAX_SNAPSHOT_BYTES: usize = 262_144;
pub const MAX_STRING_LEN: usize = 1024;
pub const MAX_OBJECT_PROPS: usize = 32;
pub const MAX_OBJECT_DEPTH: usize = 6;
pub const DECIMAL_SCALE: i128 = 1_000_000_000;

/// Compute canonical SHA-256 digest (`sha256:<64hex>`) over compact JSON with
/// recursively sorted object keys.
pub fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>, String> {
    let json = serde_json::to_value(value).map_err(|e| format!("serialize error: {e}"))?;
    let sorted = sort_json_value(json);
    serde_json::to_vec(&sorted).map_err(|e| format!("canonical serialize error: {e}"))
}

pub fn canonical_sha256<T: Serialize>(value: &T) -> Result<String, String> {
    let bytes = canonical_json_bytes(value)?;
    Ok(sha256_prefixed(&bytes))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    digest::sha256_hex(bytes)
}

pub fn sha256_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{}", sha256_hex(bytes))
}

fn sort_json_value(value: serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.into_iter().map(sort_json_value).collect())
        }
        serde_json::Value::Object(map) => {
            let mut ordered = BTreeMap::new();
            for (k, v) in map {
                ordered.insert(k, sort_json_value(v));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in ordered {
                out.insert(k, v);
            }
            serde_json::Value::Object(out)
        }
        other => other,
    }
}

/// Exact UTC instant normalized from RFC 3339 (years 0001..=9999, nanosecond precision).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ParsedInstant {
    /// Nanoseconds since Unix epoch (1970-01-01T00:00:00Z).
    pub epoch_nanos: i128,
}

impl ParsedInstant {
    /// Parse a strict RFC 3339 timestamp with explicit offset (`Z` or `±HH:MM`)
    /// into an exact absolute UTC instant.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let bytes = raw.as_bytes();
        if bytes.len() < 20 {
            return Err(format!("invalid RFC 3339 timestamp '{raw}': too short"));
        }
        if bytes[4] != b'-'
            || bytes[7] != b'-'
            || bytes[10] != b'T'
            || bytes[13] != b':'
            || bytes[16] != b':'
        {
            return Err(format!(
                "invalid RFC 3339 timestamp '{raw}': expected YYYY-MM-DDTHH:MM:SS"
            ));
        }
        let year: i32 = parse_digits(&raw[0..4], "year", raw)?;
        let month: u32 = parse_digits(&raw[5..7], "month", raw)?;
        let day: u32 = parse_digits(&raw[8..10], "day", raw)?;
        let hour: u32 = parse_digits(&raw[11..13], "hour", raw)?;
        let minute: u32 = parse_digits(&raw[14..16], "minute", raw)?;
        let second: u32 = parse_digits(&raw[17..19], "second", raw)?;

        if !(1..=9999).contains(&year) {
            return Err(format!("timestamp year out of range 0001..=9999: '{raw}'"));
        }
        if !(1..=12).contains(&month) {
            return Err(format!("timestamp month out of range: '{raw}'"));
        }
        let max_day = days_in_month(year, month);
        if day < 1 || day > max_day {
            return Err(format!(
                "timestamp day {day} out of range for {year:04}-{month:02}: '{raw}'"
            ));
        }
        if hour > 23 || minute > 59 || second > 59 {
            return Err(format!("timestamp time component out of range: '{raw}'"));
        }

        let mut idx = 19;
        let mut nanos: i64 = 0;
        if idx < bytes.len() && bytes[idx] == b'.' {
            idx += 1;
            let frac_start = idx;
            while idx < bytes.len() && bytes[idx].is_ascii_digit() {
                idx += 1;
            }
            let frac_len = idx - frac_start;
            if frac_len == 0 || frac_len > 9 {
                return Err(format!("invalid fractional seconds in '{raw}'"));
            }
            let mut val: i64 = 0;
            for b in &bytes[frac_start..idx] {
                val = val * 10 + i64::from(b - b'0');
            }
            for _ in frac_len..9 {
                val *= 10;
            }
            nanos = val;
        }

        let tz = &raw[idx..];
        let offset_secs: i64 = if tz == "Z" {
            0
        } else if tz.len() == 6
            && (tz.as_bytes()[0] == b'+' || tz.as_bytes()[0] == b'-')
            && tz.as_bytes()[3] == b':'
        {
            let sign: i64 = if tz.as_bytes()[0] == b'+' { 1 } else { -1 };
            let off_h: i64 = parse_digits(&tz[1..3], "offset hour", raw)?;
            let off_m: i64 = parse_digits(&tz[4..6], "offset minute", raw)?;
            if off_h > 23 || off_m > 59 {
                return Err(format!("invalid timezone offset in '{raw}'"));
            }
            sign * (off_h * 3600 + off_m * 60)
        } else {
            return Err(format!(
                "missing or invalid RFC 3339 timezone offset in '{raw}'"
            ));
        };

        let days = days_from_civil(year, month, day);
        let local_secs =
            days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
        let utc_secs = local_secs - offset_secs;

        // Ensure UTC normalized date stays within canonical 0001..=9999 bounds.
        let min_secs = days_from_civil(1, 1, 1) * 86_400;
        let max_secs = (days_from_civil(9999, 12, 31) + 1) * 86_400 - 1;
        if utc_secs < min_secs || utc_secs > max_secs {
            return Err(format!(
                "UTC normalized instant out of canonical range 0001..=9999: '{raw}'"
            ));
        }

        let epoch_nanos = i128::from(utc_secs) * 1_000_000_000 + i128::from(nanos);
        Ok(Self { epoch_nanos })
    }

    /// Format as canonical UTC RFC 3339 string (minimal fractional digits, `Z` suffix).
    pub fn to_canonical_utc(self) -> String {
        let mut secs = self.epoch_nanos.div_euclid(1_000_000_000) as i64;
        let nanos = self.epoch_nanos.rem_euclid(1_000_000_000) as u32;
        let days = secs.div_euclid(86_400);
        let sod = secs.rem_euclid(86_400);
        let _ = &mut secs;
        let (year, month, day) = civil_from_days(days);
        let hour = sod / 3600;
        let minute = (sod % 3600) / 60;
        let second = sod % 60;
        if nanos == 0 {
            format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
        } else {
            let mut frac = format!("{nanos:09}");
            while frac.ends_with('0') {
                frac.pop();
            }
            format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{frac}Z")
        }
    }
}

fn parse_digits<T: std::str::FromStr>(slice: &str, label: &str, raw: &str) -> Result<T, String> {
    if !slice.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid {label} in RFC 3339 timestamp '{raw}'"));
    }
    slice
        .parse::<T>()
        .map_err(|_| format!("invalid {label} in RFC 3339 timestamp '{raw}'"))
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant's civil-to-days algorithm (days relative to 1970-01-01).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year as i32, m as u32, d as u32)
}

/// Parse exact decimal string (`-?\d+(\.\d{1,9})?`) to fixed-scale `i128` (`10^9`).
pub fn parse_decimal_scaled(raw: &str) -> Result<i128, String> {
    if raw.is_empty() || raw.len() > 30 {
        return Err(format!("invalid decimal literal '{raw}'"));
    }
    let (neg, rest) = if let Some(stripped) = raw.strip_prefix('-') {
        (true, stripped)
    } else {
        (false, raw)
    };
    let mut parts = rest.split('.');
    let int_part = parts.next().unwrap_or("");
    let frac_part = parts.next();
    if parts.next().is_some()
        || int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("invalid decimal literal '{raw}'"));
    }
    let int_val: i128 = int_part
        .parse()
        .map_err(|_| format!("decimal integer part out of range '{raw}'"))?;
    let frac_val: i128 = if let Some(fp) = frac_part {
        if fp.is_empty() || fp.len() > 9 || !fp.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid decimal fractional part '{raw}'"));
        }
        let mut v: i128 = fp.parse().map_err(|_| format!("invalid decimal '{raw}'"))?;
        for _ in fp.len()..9 {
            v *= 10;
        }
        v
    } else {
        0
    };
    let scaled = int_val
        .checked_mul(DECIMAL_SCALE)
        .and_then(|v| v.checked_add(frac_val))
        .ok_or_else(|| format!("decimal overflow '{raw}'"))?;
    Ok(if neg { -scaled } else { scaled })
}

/// Format scaled decimal back to canonical string, preserving `min_fraction`
/// digits (e.g. `2` for money, `0` for plain decimals).
pub fn format_decimal_scaled(value: i128, min_fraction: usize) -> String {
    let neg = value < 0;
    let abs = value.unsigned_abs();
    let scale = DECIMAL_SCALE as u128;
    let int_part = abs / scale;
    let frac_part = abs % scale;
    let prefix = if neg && (int_part > 0 || frac_part > 0) {
        "-"
    } else {
        ""
    };
    if frac_part == 0 && min_fraction == 0 {
        return format!("{prefix}{int_part}");
    }
    let mut frac = format!("{frac_part:09}");
    while frac.len() > min_fraction && frac.ends_with('0') {
        frac.pop();
    }
    if frac.is_empty() {
        format!("{prefix}{int_part}")
    } else {
        format!("{prefix}{int_part}.{frac}")
    }
}

pub fn is_valid_semantic_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() < 2 || bytes.len() > 128 {
        return false;
    }
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn is_valid_currency(code: &str) -> bool {
    code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPin {
    pub project_id: String,
    pub schema_version: String,
    pub digest: String,
    #[serde(default)]
    pub operation_id: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IrPin {
    pub identity: String,
    pub digest: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValueKind {
    Money,
    Decimal,
    Integer,
    String,
    Boolean,
    Object,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrivacyClass {
    Public,
    #[default]
    Internal,
    Restricted,
    Pii,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FieldSpec {
    #[serde(rename = "type")]
    pub field_type: ValueKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub nullable: bool,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub privacy: PrivacyClass,
    #[serde(default)]
    pub include_in_replay_projection: bool,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputsSpec {
    #[serde(default)]
    pub subject: BTreeMap<String, FieldSpec>,
    #[serde(default)]
    pub context: BTreeMap<String, FieldSpec>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutcomeTypeSpec {
    pub kind: ValueKind,
    pub nullable: bool,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub fields: BTreeMap<String, FieldSpec>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionStrategy {
    HighestPrioritySingleWinner,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CoveragePolicy {
    #[default]
    Optional,
    DefaultRequired,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LimitsSpec {
    #[serde(default = "default_max_expression_depth")]
    pub max_expression_depth: usize,
    #[serde(default = "default_max_expression_nodes")]
    pub max_expression_nodes: usize,
    #[serde(default = "default_max_diagnostic_keys")]
    pub max_diagnostic_keys: usize,
    #[serde(default = "default_max_snapshot_bytes")]
    pub max_snapshot_bytes: usize,
}

fn default_max_expression_depth() -> usize {
    DEFAULT_MAX_EXPRESSION_DEPTH
}
fn default_max_expression_nodes() -> usize {
    DEFAULT_MAX_EXPRESSION_NODES
}
fn default_max_diagnostic_keys() -> usize {
    DEFAULT_MAX_DIAGNOSTIC_KEYS
}
fn default_max_snapshot_bytes() -> usize {
    DEFAULT_MAX_SNAPSHOT_BYTES
}

impl Default for LimitsSpec {
    fn default() -> Self {
        Self {
            max_expression_depth: DEFAULT_MAX_EXPRESSION_DEPTH,
            max_expression_nodes: DEFAULT_MAX_EXPRESSION_NODES,
            max_diagnostic_keys: DEFAULT_MAX_DIAGNOSTIC_KEYS,
            max_snapshot_bytes: DEFAULT_MAX_SNAPSHOT_BYTES,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidityPeriod {
    pub from: Option<String>,
    pub until: Option<String>,
}

impl ValidityPeriod {
    /// Validate half-open `[from, until)` and return parsed `(from_instant, until_instant)`.
    pub fn parse_bounds(&self) -> Result<(Option<ParsedInstant>, Option<ParsedInstant>), String> {
        let from = match &self.from {
            Some(s) => Some(ParsedInstant::parse(s)?),
            None => None,
        };
        let until = match &self.until {
            Some(s) => Some(ParsedInstant::parse(s)?),
            None => None,
        };
        if let (Some(f), Some(u)) = (from, until) {
            if f == u {
                return Err(format!(
                    "empty validity interval: from ({}) == until ({})",
                    f.to_canonical_utc(),
                    u.to_canonical_utc()
                ));
            }
            if f > u {
                return Err(format!(
                    "inverted validity interval: from ({}) > until ({})",
                    f.to_canonical_utc(),
                    u.to_canonical_utc()
                ));
            }
        }
        Ok((from, until))
    }

    /// Normalize bounds to canonical UTC RFC 3339 strings.
    pub fn normalized(&self) -> Result<Self, String> {
        let (f, u) = self.parse_bounds()?;
        Ok(Self {
            from: f.map(ParsedInstant::to_canonical_utc),
            until: u.map(ParsedInstant::to_canonical_utc),
        })
    }

    /// Half-open `[from, until)` membership check.
    pub fn contains(&self, instant: ParsedInstant) -> Result<bool, String> {
        let (from, until) = self.parse_bounds()?;
        let after_start = from.is_none_or(|f| instant >= f);
        let before_end = until.is_none_or(|u| instant < u);
        Ok(after_start && before_end)
    }

    /// Return the non-empty intersection of two half-open intervals, if any.
    pub fn intersection(&self, other: &Self) -> Result<Option<Self>, String> {
        let (f1, u1) = self.parse_bounds()?;
        let (f2, u2) = other.parse_bounds()?;
        let start = match (f1, f2) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let end = match (u1, u2) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        if let (Some(s), Some(e)) = (start, end) {
            if s >= e {
                return Ok(None);
            }
        }
        Ok(Some(Self {
            from: start.map(ParsedInstant::to_canonical_utc),
            until: end.map(ParsedInstant::to_canonical_utc),
        }))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoneyValue {
    pub amount: String,
    pub currency: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum TypedValue {
    Null,
    Boolean(bool),
    Integer(i64),
    Decimal(String),
    String(String),
    Money(MoneyValue),
    Object(BTreeMap<String, TypedValue>),
}

impl TypedValue {
    pub fn validate_portable(&self, depth: usize) -> Result<(), String> {
        if depth > MAX_OBJECT_DEPTH {
            return Err(format!(
                "portable value exceeds max depth {MAX_OBJECT_DEPTH}"
            ));
        }
        match self {
            Self::Null | Self::Boolean(_) | Self::Integer(_) => Ok(()),
            Self::Decimal(s) => {
                parse_decimal_scaled(s)?;
                Ok(())
            }
            Self::String(s) => {
                if s.len() > MAX_STRING_LEN {
                    return Err(format!("string value exceeds max length {MAX_STRING_LEN}"));
                }
                Ok(())
            }
            Self::Money(m) => {
                parse_decimal_scaled(&m.amount)?;
                if !is_valid_currency(&m.currency) {
                    return Err(format!("invalid ISO-4217 currency code '{}'", m.currency));
                }
                Ok(())
            }
            Self::Object(map) => {
                if map.len() > MAX_OBJECT_PROPS {
                    return Err(format!(
                        "object value exceeds max properties {MAX_OBJECT_PROPS}"
                    ));
                }
                for (k, v) in map {
                    if k.is_empty() || k.len() > 128 {
                        return Err(format!("invalid object key '{k}'"));
                    }
                    v.validate_portable(depth + 1)?;
                }
                Ok(())
            }
        }
    }

    /// Normalize decimal/money representations so equal mathematical values compare equal.
    pub fn canonicalize(&self) -> Result<Self, String> {
        self.validate_portable(0)?;
        Ok(match self {
            Self::Null => Self::Null,
            Self::Boolean(b) => Self::Boolean(*b),
            Self::Integer(i) => Self::Integer(*i),
            Self::Decimal(s) => Self::Decimal(format_decimal_scaled(parse_decimal_scaled(s)?, 0)),
            Self::String(s) => Self::String(s.clone()),
            Self::Money(m) => Self::Money(MoneyValue {
                amount: format_decimal_scaled(parse_decimal_scaled(&m.amount)?, 2),
                currency: m.currency.clone(),
            }),
            Self::Object(map) => {
                let mut out = BTreeMap::new();
                for (k, v) in map {
                    out.insert(k.clone(), v.canonicalize()?);
                }
                Self::Object(out)
            }
        })
    }

    pub fn matches_outcome_type(&self, spec: &OutcomeTypeSpec) -> Result<(), String> {
        self.validate_portable(0)?;
        match self {
            Self::Null => {
                if spec.nullable {
                    Ok(())
                } else {
                    Err(
                        "null outcome is not permitted when outcomeType.nullable is false"
                            .to_owned(),
                    )
                }
            }
            Self::Boolean(_) if spec.kind == ValueKind::Boolean => Ok(()),
            Self::Integer(_) if spec.kind == ValueKind::Integer => Ok(()),
            Self::Decimal(_) if spec.kind == ValueKind::Decimal => Ok(()),
            Self::String(_) if spec.kind == ValueKind::String => Ok(()),
            Self::Money(m) if spec.kind == ValueKind::Money => {
                if let Some(expected_currency) = &spec.currency {
                    if &m.currency != expected_currency {
                        return Err(format!(
                            "money currency '{}' does not match declared outcomeType currency '{}'",
                            m.currency, expected_currency
                        ));
                    }
                }
                Ok(())
            }
            Self::Object(map) if spec.kind == ValueKind::Object => {
                for (field_name, field_spec) in &spec.fields {
                    match map.get(field_name) {
                        None if field_spec.required => {
                            return Err(format!(
                                "object outcome missing required field '{field_name}'"
                            ));
                        }
                        None => {}
                        Some(val) => val.matches_field_spec(field_name, field_spec)?,
                    }
                }
                Ok(())
            }
            _ => Err(format!(
                "value kind does not match declared outcomeType {:?}",
                spec.kind
            )),
        }
    }

    pub fn matches_field_spec(&self, name: &str, spec: &FieldSpec) -> Result<(), String> {
        self.validate_portable(0)?;
        match self {
            Self::Null => {
                if spec.nullable {
                    Ok(())
                } else {
                    Err(format!("field '{name}' does not allow null"))
                }
            }
            Self::Boolean(_) if spec.field_type == ValueKind::Boolean => Ok(()),
            Self::Integer(_) if spec.field_type == ValueKind::Integer => Ok(()),
            Self::Decimal(_) if spec.field_type == ValueKind::Decimal => Ok(()),
            Self::String(_) if spec.field_type == ValueKind::String => Ok(()),
            Self::Money(m) if spec.field_type == ValueKind::Money => {
                if let Some(c) = &spec.currency {
                    if &m.currency != c {
                        return Err(format!("field '{name}' currency '{}' != '{c}'", m.currency));
                    }
                }
                Ok(())
            }
            Self::Object(_) if spec.field_type == ValueKind::Object => Ok(()),
            _ => Err(format!(
                "field '{name}' value does not match declared type {:?}",
                spec.field_type
            )),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DiagnosticScalar {
    String(String),
    Integer(i64),
    Boolean(bool),
    Null,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Expr {
    pub op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<TypedValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub values: Option<Vec<TypedValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Box<Expr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<Box<Expr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg: Option<Box<Expr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<Expr>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Expr {
    pub fn stats(&self) -> (usize, usize) {
        let mut max_child_depth = 0usize;
        let mut nodes = 1usize;
        for child in self.children() {
            let (d, n) = child.stats();
            max_child_depth = max_child_depth.max(d);
            nodes += n;
        }
        (1 + max_child_depth, nodes)
    }

    pub fn children(&self) -> Vec<&Expr> {
        let mut out = Vec::new();
        if let Some(l) = &self.left {
            out.push(l.as_ref());
        }
        if let Some(r) = &self.right {
            out.push(r.as_ref());
        }
        if let Some(a) = &self.arg {
            out.push(a.as_ref());
        }
        if let Some(args) = &self.args {
            for a in args {
                out.push(a);
            }
        }
        out
    }

    pub fn is_literal_true(&self) -> bool {
        self.op == "literal" && matches!(self.value, Some(TypedValue::Boolean(true)))
    }

    pub fn contains_opaque(&self) -> bool {
        if self.op == "opaque" {
            return true;
        }
        self.children().into_iter().any(Expr::contains_opaque)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub policy_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub priority: i64,
    #[serde(default)]
    pub is_default: bool,
    pub validity: ValidityPeriod,
    pub condition: Expr,
    pub outcome: Expr,
    pub reason: String,
    #[serde(default)]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_applicable_reason: Option<String>,
    #[serde(default)]
    pub diagnostic_data: BTreeMap<String, DiagnosticScalar>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionSet {
    pub schema_version: String,
    pub identity: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub policy_version: String,
    pub semantics_version: String,
    pub implementation_revision: String,
    #[serde(default)]
    pub model_ref: Option<ModelPin>,
    #[serde(default)]
    pub ir_ref: Option<IrPin>,
    pub resolution_strategy: ResolutionStrategy,
    #[serde(default)]
    pub coverage_policy: CoveragePolicy,
    pub outcome_type: OutcomeTypeSpec,
    pub inputs: InputsSpec,
    #[serde(default)]
    pub limits: LimitsSpec,
    pub rules: Vec<Rule>,
}

impl DecisionSet {
    pub fn digest(&self) -> Result<String, String> {
        canonical_sha256(self)
    }

    pub fn provenance(&self) -> Result<Provenance, String> {
        Ok(Provenance {
            decision_set_id: self.id.clone(),
            decision_set_digest: self.digest()?,
            policy_version: self.policy_version.clone(),
            semantics_version: self.semantics_version.clone(),
            implementation_revision: self.implementation_revision.clone(),
            model_ref: self.model_ref.clone(),
            ir_ref: self.ir_ref.clone(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Provenance {
    pub decision_set_id: String,
    pub decision_set_digest: String,
    pub policy_version: String,
    pub semantics_version: String,
    pub implementation_revision: String,
    pub model_ref: Option<ModelPin>,
    pub ir_ref: Option<IrPin>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FactBag {
    #[serde(default)]
    pub subject: BTreeMap<String, TypedValue>,
    #[serde(default)]
    pub context: BTreeMap<String, TypedValue>,
}

impl FactBag {
    pub fn validate_portable(&self) -> Result<(), String> {
        if self.subject.len() > 64 || self.context.len() > 64 {
            return Err("input fact bag exceeds maximum 64 fields per namespace".to_owned());
        }
        for (k, v) in &self.subject {
            v.validate_portable(0)
                .map_err(|e| format!("subject.{k}: {e}"))?;
        }
        for (k, v) in &self.context {
            v.validate_portable(0)
                .map_err(|e| format!("context.{k}: {e}"))?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluationInput {
    pub effective_at: String,
    pub executed_at: String,
    #[serde(default)]
    pub subject: BTreeMap<String, TypedValue>,
    #[serde(default)]
    pub context: BTreeMap<String, TypedValue>,
    /// Optional explicit operational faults (keyed by field path like
    /// `context.fx_rate` or rule id) used to test dependency failure isolation
    /// deterministically without I/O.
    #[serde(default)]
    pub operational_faults: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Timing {
    pub effective_at: String,
    pub effective_at_input: String,
    pub executed_at: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ApplicabilityStatus {
    Applicable,
    DoesNotApply,
    OutsideValidity,
    OperationalError,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CandidateRole {
    Winner,
    Shadowed,
    Conflicting,
    NotApplicable,
    OutsideValidity,
    Errored,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResolutionStatus {
    Winner,
    NoMatch,
    Conflict,
    OperationalError,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CandidateEvaluation {
    pub rule_id: String,
    pub policy_version: String,
    pub priority: i64,
    pub validity: ValidityPeriod,
    pub evaluated: bool,
    pub applicability: ApplicabilityStatus,
    pub role: CandidateRole,
    pub reason: String,
    pub reason_code: Option<String>,
    pub outcome_present: bool,
    pub candidate_outcome: Option<TypedValue>,
    pub diagnostic_data: BTreeMap<String, DiagnosticScalar>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resolution {
    pub strategy: ResolutionStrategy,
    pub status: ResolutionStatus,
    pub winner_rule_id: Option<String>,
    pub conflicting_rule_ids: Vec<String>,
    pub outcome_present: bool,
    pub outcome: Option<TypedValue>,
    pub reason: String,
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsupported_detail: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluationReport {
    pub schema_version: String,
    pub identity: String,
    pub execution_mode: String,
    pub provenance: Provenance,
    pub timing: Timing,
    pub resolution: Resolution,
    pub candidates: Vec<CandidateEvaluation>,
    pub canonical_candidate_order: String,
    pub unsupported_capabilities: Vec<String>,
    pub limitations: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ValidationStatus {
    Valid,
    Invalid,
    Unsupported,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidationDiagnostic {
    pub code: String,
    pub severity: DiagnosticSeverity,
    pub rule_id: Option<String>,
    pub related_rule_id: Option<String>,
    pub message: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverlapClassification {
    DefiniteConflict,
    PotentialConflict,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OverlapFinding {
    pub priority: i64,
    pub left_rule_id: String,
    pub right_rule_id: String,
    pub classification: OverlapClassification,
    pub overlap_window: ValidityPeriod,
    pub reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoverageAnalysis {
    pub policy: CoveragePolicy,
    pub has_unconditional_default: bool,
    pub complete_coverage_proven: bool,
    pub note: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ValidationReport {
    pub schema_version: String,
    pub identity: String,
    pub status: ValidationStatus,
    pub provenance: Provenance,
    pub rule_count: usize,
    pub diagnostics: Vec<ValidationDiagnostic>,
    pub overlaps: Vec<OverlapFinding>,
    pub opaque_predicates: Vec<String>,
    pub coverage_analysis: CoverageAnalysis,
    pub limitations: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionEvidence {
    pub outcome_type_kind: ValueKind,
    pub outcome_nullable: bool,
    pub resolution: Resolution,
    pub candidates: Vec<CandidateEvaluation>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputFactProjection {
    pub mode: String,
    pub projected_facts: FactBag,
    pub omitted_fields: Vec<String>,
    pub retention_policy: String,
    pub privacy_notice: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplayCompleteness {
    Complete,
    Partial,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplayMaterial {
    pub completeness: ReplayCompleteness,
    pub frozen_inputs: FactBag,
    pub dependency_versions: BTreeMap<String, String>,
    pub executable_semantics_version: String,
    pub limitations: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BusinessRecordRef {
    pub kind: String,
    pub id: String,
    pub association: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PersistenceBoundary {
    pub owner: String,
    pub atomicity_required: bool,
    pub canonical_model_unmodified: bool,
    pub note: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionSnapshot {
    pub schema_version: String,
    pub identity: String,
    pub snapshot_id: String,
    pub integrity_digest: String,
    pub provenance: Provenance,
    pub timing: Timing,
    pub business_record_ref: BusinessRecordRef,
    pub persistence_boundary: PersistenceBoundary,
    pub decision_evidence: DecisionEvidence,
    pub input_fact_projection: InputFactProjection,
    pub replay_material: Option<ReplayMaterial>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotVerifyReport {
    pub schema_version: String,
    pub snapshot_id: String,
    pub valid: bool,
    pub expected_digest: String,
    pub actual_digest: String,
    pub has_complete_replay_material: bool,
    pub issues: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReplayStatus {
    Reproduced,
    Diverged,
    ReplayMaterialMissing,
    Unsupported,
    InvalidSnapshot,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotReplayReport {
    pub schema_version: String,
    pub snapshot_id: String,
    pub status: ReplayStatus,
    pub decision_set_digest_match: bool,
    pub semantics_version_match: bool,
    pub outcome_matched: Option<bool>,
    pub winner_matched: Option<bool>,
    pub resolution_status_matched: Option<bool>,
    pub explanation_matched: Option<bool>,
    pub reason: String,
    pub limitations: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScenarioCase {
    pub case_id: String,
    #[serde(default)]
    pub description: Option<String>,
    pub effective_at: String,
    pub executed_at: String,
    #[serde(default)]
    pub subject: BTreeMap<String, TypedValue>,
    #[serde(default)]
    pub context: BTreeMap<String, TypedValue>,
    #[serde(default)]
    pub operational_faults: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScenarioCorpus {
    pub id: String,
    #[serde(default)]
    pub description: Option<String>,
    pub cases: Vec<ScenarioCase>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RevisionPin {
    pub decision_set_id: String,
    pub decision_set_digest: String,
    pub policy_version: String,
    pub implementation_revision: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CorpusPin {
    pub id: String,
    pub digest: String,
    pub case_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiffProvenance {
    pub base: RevisionPin,
    pub candidate: RevisionPin,
    pub corpus: CorpusPin,
    pub semantics_version: String,
    pub implementation_revision: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleModification {
    pub rule_id: String,
    pub changed_fields: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StructuralDiff {
    pub changed: bool,
    pub set_level_changes: Vec<String>,
    pub rules_added: Vec<String>,
    pub rules_removed: Vec<String>,
    pub rules_modified: Vec<RuleModification>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DiffVerdict {
    EquivalentOnTestedCorpus,
    BehaviorChanged,
    Inconclusive,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaseClassification {
    Unchanged,
    OutcomeChanged,
    WinnerChangedSameOutcome,
    ReasonChangedSameWinner,
    ResolutionTransition,
    ApplicabilityChanged,
    ErrorOrUnsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolutionSummary {
    pub status: ResolutionStatus,
    pub winner_rule_id: Option<String>,
    pub conflicting_rule_ids: Vec<String>,
    pub outcome_present: bool,
    pub outcome: Option<TypedValue>,
    pub reason: String,
    pub reason_code: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiffCounterexample {
    pub privacy_safe: bool,
    pub effective_at: String,
    pub projected_facts: FactBag,
    pub omitted_fields: Vec<String>,
    pub base_evidence_digest: String,
    pub candidate_evidence_digest: String,
    pub base_resolution: ResolutionSummary,
    pub candidate_resolution: ResolutionSummary,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaseDiff {
    pub case_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub effective_at: String,
    pub classification: CaseClassification,
    pub change_tags: Vec<String>,
    pub base: ResolutionSummary,
    pub candidate: ResolutionSummary,
    pub counterexample: Option<DiffCounterexample>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BehavioralDiffSummary {
    pub total_cases: usize,
    pub unchanged: usize,
    pub outcome_changed: usize,
    pub winner_changed_same_outcome: usize,
    pub reason_changed_same_winner: usize,
    pub resolution_transition: usize,
    pub applicability_changed: usize,
    pub error_or_unsupported: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BehavioralDiff {
    pub verdict: DiffVerdict,
    pub summary: BehavioralDiffSummary,
    pub cases: Vec<CaseDiff>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScopeAndLimits {
    pub tested_corpus_only: bool,
    pub universal_equivalence_claimed: bool,
    pub tested_effective_dates: Vec<String>,
    pub covered_base_rule_ids: Vec<String>,
    pub covered_candidate_rule_ids: Vec<String>,
    pub uncovered_candidate_rule_ids: Vec<String>,
    pub issue99_boundary_note: String,
    pub limitations: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BehavioralDiffReport {
    pub schema_version: String,
    pub identity: String,
    pub provenance: DiffProvenance,
    pub structural_diff: StructuralDiff,
    pub behavioral_diff: BehavioralDiff,
    pub scope_and_limits: ScopeAndLimits,
}
