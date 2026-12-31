use super::{cards, contains, keys, reason, rows, Gate};
use lekalo_contract_gates::Result;
use serde_json::Value;

const FOCUS: &str = "def:planner.focus_task";
const REFOCUS: &str = "def:planner.refocus_task";
const FIELD: &str = "planner.user_task_planning.focused_at";

fn effects(gate: &mut Gate) -> Result<()> {
    let exact = gate.query(&["find", "--writes", FIELD], true)?;
    gate.check("ac1-exact-writers-exit", exact.code() == Some(0))?;
    let document = exact.json()?;
    gate.check(
        "ac1-exact-writers-selection",
        document["selection"] == "multiple",
    )?;
    let mut exact_keys = keys(&document)?;
    exact_keys.sort_unstable();
    gate.check("ac1-exact-writers-members", exact_keys == [FOCUS, REFOCUS])?;
    for card in cards(&document) {
        let witness = rows(&card["effects"])
            .iter()
            .find(|row| row["relation"] == "writes:planner.user_task_planning:focused_at");
        gate.check("ac1-exact-witness", witness.is_some())?;
        gate.check(
            "ac1-witness-trust",
            witness.is_some_and(|row| row["trust"] == "detected"),
        )?;
    }
    let overlap = gate.query(
        &["find", "--writes", FIELD, "--effect-scope", "overlapping"],
        true,
    )?;
    gate.check("ac1-overlapping-exit", overlap.code() == Some(0))?;
    let document = overlap.json()?;
    let overlap_keys = keys(&document)?;
    gate.check(
        "ac1-overlapping-superset",
        overlap_keys.len() > exact_keys.len() && contains(&overlap_keys, &exact_keys),
    )?;
    let readers = gate.query(&["find", "--reads", FIELD], true)?;
    gate.check("ac1-readers-exit", readers.code() == Some(0))?;
    let result = readers.json()?;
    gate.check("ac1-readers-unique", result["selection"] == "unique")?;
    gate.check(
        "ac1-reader-member",
        result["items"][0]["card"]["key"] == "def:planner.get_focused_task",
    )
}

fn rankings(gate: &mut Gate) -> Result<Value> {
    let exact = gate.query(&["search", "planner.focus_task"], true)?;
    gate.check("ac2-exact-exit", exact.code() == Some(0))?;
    let result = exact.json()?;
    let items = rows(&result["items"]);
    gate.check(
        "ac2-exact-tier",
        result["items"][0]["match"]["tier"] == "exact-id",
    )?;
    let group = items
        .iter()
        .take_while(|row| row["match"]["tier"] == "exact-id")
        .count();
    gate.check(
        "ac2-exact-first",
        items[..group].iter().any(|row| row["card"]["key"] == FOCUS)
            && items[group..]
                .iter()
                .all(|row| row["match"]["tier"] != "exact-id"),
    )?;
    gate.check("ac2-exact-edits", result["items"][0]["match"]["edits"] == 0)?;
    let off = gate.query(&["search", "fokus"], true)?.json()?;
    gate.check("ac2-fuzzy-off-none", off["selection"] == "none")?;
    let on = gate.query(&["search", "fokus", "--fuzzy"], true)?.json()?;
    let fuzzy = rows(&on["items"]);
    gate.check("ac2-fuzzy-on-hits", fuzzy.len() >= 2)?;
    gate.check(
        "ac2-fuzzy-labeled",
        fuzzy
            .iter()
            .all(|row| row["match"]["tier"] == "fuzzy" && row["match"]["label"] == "lexical-fuzzy"),
    )?;
    gate.check("ac2-fuzzy-ambiguous", on["selection"] == "ambiguous")?;
    gate.check("ac2-fuzzy-diagnostic", reason(&on, "search.ambiguous"))?;
    Ok(result)
}

fn requirements(gate: &mut Gate) -> Result<()> {
    let unqualified = gate
        .query(&["find", "--requirement", "PLANNER-REQ-001"], true)?
        .json()?;
    gate.check(
        "ac3-unqualified-ambiguous",
        unqualified["selection"] == "ambiguous",
    )?;
    gate.check(
        "ac3-both-providers-visible",
        contains(
            &keys(&unqualified)?,
            &["req:openspec:PLANNER-REQ-001", "req:aifhub:PLANNER-REQ-001"],
        ),
    )?;
    gate.check(
        "ac3-symbols-joined",
        [FOCUS, REFOCUS].into_iter().all(|key| {
            cards(&unqualified).any(|card| card["kind"] == "command" && card["key"] == key)
        }),
    )?;
    let qualified = gate
        .query(
            &[
                "find",
                "--requirement",
                "PLANNER-REQ-001",
                "--requirement-source",
                "openspec",
            ],
            true,
        )?
        .json()?;
    gate.check(
        "ac3-qualified-chain",
        contains(
            &keys(&qualified)?,
            &[
                "req:openspec:PLANNER-REQ-001",
                FOCUS,
                "def:planner.focus_flow",
            ],
        ),
    )?;
    gate.check(
        "ac3-qualified-selection",
        qualified["selection"] == "multiple",
    )?;
    gate.check(
        "ac3-qualified-trace-partial",
        rows(&qualified["coverage"])
            .iter()
            .any(|row| row["domain"] == "trace" && row["state"] == "partial"),
    )?;
    let names = gate.query(&["search", "get_status"], true)?.json()?;
    gate.check("ac5-same-name-ambiguous", names["selection"] == "ambiguous")?;
    gate.check(
        "ac5-same-name-candidates",
        contains(
            &keys(&names)?,
            &["def:notify.get_status", "def:planner.get_status"],
        ),
    )
}

fn cards_and_bindings(gate: &mut Gate, exact: &Value) -> Result<()> {
    let card = cards(exact)
        .find(|card| card["key"] == FOCUS)
        .ok_or("missing focus command card")?;
    for (field, expected) in [("kind", "command"), ("module", "planner")] {
        gate.check(&format!("ac4-{field}"), card[field] == expected)?;
    }
    gate.check(
        "ac4-signature",
        rows(&card["signatures"])
            .iter()
            .any(|row| row["id"] == "planner.task_id" && row["role"] == "input"),
    )?;
    gate.check(
        "ac4-description",
        card["description"]
            .as_str()
            .is_some_and(|text| (1..=512).contains(&text.encode_utf16().count())),
    )?;
    gate.check(
        "ac4-requirement",
        rows(&card["requirements"])
            .iter()
            .any(|id| *id == "PLANNER-REQ-001"),
    )?;
    gate.check(
        "ac4-relations",
        rows(&card["relations"]).iter().any(|row| {
            row["relation"] == "command-effect" && row["other"] == "def:planner.mark_task_focused"
        }),
    )?;
    for (field, expected) in [
        ("provenance", "ir"),
        ("freshness", "current"),
        ("completeness", "complete"),
    ] {
        gate.check(&format!("ac4-{field}"), card[field] == expected)?;
    }
    let bindings = gate.query(&["find", "--binding-path", "apps/api/src/planner"], true)?;
    gate.check("ac4-bindings-exit", bindings.code() == Some(0))?;
    gate.check("ac4-bindings-hit", keys(&bindings.json()?)?.len() >= 3)?;
    let crossing = gate
        .query(
            &["find", "--binding-path", "apps/api/src/planner-old"],
            true,
        )?
        .json()?;
    gate.check("ac4-prefix-no-crossing", crossing["selection"] == "none")?;
    let native = gate
        .query(
            &[
                "find",
                "--native-symbol",
                "apps/api/src/planner/focus-task.ts#focusTaskById",
            ],
            true,
        )?
        .json()?;
    gate.check(
        "ac4-native-symbol",
        native["selection"] == "multiple"
            && contains(&keys(&native)?, &["bind:planner.focus_task", FOCUS]),
    )
}

pub(super) fn verify(gate: &mut Gate) -> Result<()> {
    let cold = gate.query(&["--no-cache", "find", "--id", "planner.focus_task"], false)?;
    gate.check(
        "r11-cold-result-schema",
        cold.code() == Some(0) && rows(&cold.json()?["coverage"]).len() == 9,
    )?;
    effects(gate)?;
    let exact = rankings(gate)?;
    requirements(gate)?;
    cards_and_bindings(gate, &exact)?;
    let revoked = gate
        .query(&["find", "--waiver", "lint-focus-debt-revoked"], true)?
        .json()?;
    gate.check("ac5-revoked-excluded", revoked["selection"] == "none")?;
    let stale = gate
        .query(
            &[
                "find",
                "--waiver",
                "lint-focus-debt-revoked",
                "--include-stale",
            ],
            true,
        )?
        .json()?;
    gate.check("ac5-include-stale", stale["selection"] == "unique")?;
    gate.check(
        "ac5-stale-freshness",
        stale["items"][0]["card"]["freshness"] == "stale",
    )?;
    let unmatched = gate.query(&["search", "xyzzynomatch"], false)?;
    let result = unmatched.json()?;
    gate.check(
        "ac5-zero-valid",
        unmatched.code() == Some(0) && result["status"] == "valid" && result["selection"] == "none",
    )
}
