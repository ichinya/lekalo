//! Rollback classification and the typed reverse plan (issue #57).
//!
//! Every planned step is classified from its closed kind — never by
//! parsing SQL — into one of three classes:
//!
//! - [`RollbackClass::Reversible`]: the inverse restores the schema
//!   exactly. The planner records the inverse together with the forward step.
//! - [`RollbackClass::DataLossOnRollback`]: the inverse statement is
//!   renderable but destroys data created since the migration
//!   applied; `down()` exists only with explicit rollback permission.
//! - [`RollbackClass::Irreversible`]: no faithful inverse exists
//!   (dropped data, written business values, unpublishable type
//!   history); any `down()` refuses before the first statement.
//!
//! Schema reversibility is deliberately not data recovery: restoring
//! a dropped column never returns its rows, so `drop_*` classifies as
//! irreversible even though the DDL text would be easy to fake.

use serde::Serialize;

use super::migration::Step;

/// The closed rollback classification of one step.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub enum RollbackClass {
    /// The inverse restores the schema exactly.
    Reversible,
    /// The inverse applies but drops data created since.
    DataLossOnRollback,
    /// No faithful inverse exists; `down()` refuses.
    Irreversible,
}

impl RollbackClass {
    /// The exact wire key.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Reversible => "reversible",
            Self::DataLossOnRollback => "data-loss-on-rollback",
            Self::Irreversible => "irreversible",
        }
    }
}

/// Classify one planned step from its closed kind and declared risk.
/// Pure and total: every step classifies.
pub fn classify(step: &Step) -> RollbackClass {
    match step.kind() {
        // Drops lose the object and its history: the inverse text
        // would recreate an empty shell, never the object's state.
        "drop_table" | "drop_column" | "drop_sequence" | "drop_index" | "drop_constraint"
        | "drop_check" | "drop_policy" => RollbackClass::Irreversible,
        // A backfill writes business values; no inverse restores the
        // pre-migration rows.
        "backfill" => RollbackClass::Irreversible,
        // Enum type alteration is a one-way value union in v1: the
        // added member cannot be unpublished without the type's full
        // usage history, which the plan does not carry.
        "alter_enum_type" => RollbackClass::Irreversible,
        // Creates: the inverse drops data rows created since the
        // migration applied, so the rollback loses data even though
        // the schema restores exactly.
        "create_table" | "add_column" | "create_sequence" | "create_enum_type"
        | "create_extension" => RollbackClass::DataLossOnRollback,
        // A type change may narrow or rewrite values in place; the
        // forward step's declared destructive risk marks it.
        "alter_column_type" => RollbackClass::DataLossOnRollback,
        // A column default change restores the schema but silently
        // rewrites the derived values of rows inserted or updated
        // while the forward default was live: the plan carries no
        // pre-change default value, so no faithful inverse exists.
        // (The plan v1 contract also renders a reversible step's
        // inverse inline; without one the whole document refuses.)
        "set_column_default" => RollbackClass::Irreversible,
        // Everything else restores exactly: renames (a validated
        // column rename swaps two names exactly like a table rename),
        // constraint and index re-derivations, RLS and policy
        // toggles, ownership bindings.
        _ => RollbackClass::Reversible,
    }
}

/// Return the inverse captured from the model when building the forward step.
pub fn reverse_statement(step: &Step) -> Option<String> {
    step.statement.inverse.clone()
}

/// The typed reverse plan: the inverse statements of every step whose
/// rollback is renderable, in reverse dependency order. A plan with
/// any non-reversible step yields `None` per step; the emitter
/// refuses `down()` unless *every* step carries an inverse.
pub fn build_reverse_plan(steps: &[Step]) -> Vec<Option<String>> {
    let mut ordered: Vec<&Step> = steps.iter().collect();
    ordered.reverse();
    ordered.iter().map(|step| reverse_statement(step)).collect()
}

#[cfg(test)]
mod tests {
    use super::super::migration_statement::Statement;
    use super::*;
    use crate::storage_projection::id::StorageName;
    use crate::storage_projection::DataRisk;

    fn name(id: &str) -> StorageName {
        StorageName::parse(id).unwrap()
    }

    fn reversible(
        object: Option<StorageName>,
        forward: impl Into<String>,
        inverse: impl Into<String>,
    ) -> Statement {
        Statement {
            forward: forward.into(),
            object,
            inverse: Some(inverse.into()),
        }
    }

    fn step(kind: &'static str, statement: Statement, risk: DataRisk) -> Step {
        Step {
            id: 1,
            kind,
            statement,
            risk,
            requires: Vec::new(),
            explain: None,
        }
    }

    #[test]
    fn drops_classify_irreversible_even_when_text_recovers() {
        let drop = step(
            "drop_column",
            "ALTER TABLE \"task\" DROP COLUMN \"due_date\";"
                .to_owned()
                .into(),
            DataRisk::Destructive,
        );
        assert_eq!(classify(&drop), RollbackClass::Irreversible);
        assert!(reverse_statement(&drop).is_none());
    }

    #[test]
    fn a_reversible_index_inverts_to_its_drop() {
        let add = step(
            "add_index",
            reversible(
                Some(name("idx_task_due")),
                "CREATE INDEX \"idx_task_due\" ON \"task\" (\"due_date\");",
                "DROP INDEX \"idx_task_due\";",
            ),
            DataRisk::None,
        );
        assert_eq!(classify(&add), RollbackClass::Reversible);
        assert_eq!(
            reverse_statement(&add).expect("inverse"),
            "DROP INDEX \"idx_task_due\";"
        );
    }

    #[test]
    fn a_table_create_loses_data_on_rollback() {
        let create = step(
            "create_table",
            "CREATE TABLE \"task_tag\" (\"tag_id\" uuid NOT NULL);"
                .to_owned()
                .into(),
            DataRisk::None,
        );
        assert_eq!(classify(&create), RollbackClass::DataLossOnRollback);
        assert!(reverse_statement(&create).is_none());
    }

    #[test]
    fn a_rename_inverts_exactly() {
        let rename = step(
            "rename_table",
            reversible(
                None,
                "ALTER TABLE \"focus_session\" RENAME TO \"session\";",
                "ALTER TABLE \"session\" RENAME TO \"focus_session\";",
            ),
            DataRisk::Destructive,
        );
        assert_eq!(classify(&rename), RollbackClass::Reversible);
        assert_eq!(
            reverse_statement(&rename).expect("inverse"),
            "ALTER TABLE \"session\" RENAME TO \"focus_session\";"
        );
    }

    #[test]
    fn a_default_change_refuses_instead_of_faking_an_inverse() {
        // The catch-all must not mark a default change Reversible:
        // there is no renderable inverse, and a reversible step
        // without one would make the whole input document
        // un-emittable at the adapter boundary.
        let set_default = step(
            "set_column_default",
            "ALTER TABLE \"task\" ALTER COLUMN \"minutes\" SET DEFAULT 0;"
                .to_owned()
                .into(),
            DataRisk::None,
        );
        assert_eq!(classify(&set_default), RollbackClass::Irreversible);
        assert!(reverse_statement(&set_default).is_none());
        let drop_default = step(
            "set_column_default",
            "ALTER TABLE \"task\" ALTER COLUMN \"minutes\" DROP DEFAULT;"
                .to_owned()
                .into(),
            DataRisk::None,
        );
        assert_eq!(classify(&drop_default), RollbackClass::Irreversible);
        assert!(reverse_statement(&drop_default).is_none());
    }

    #[test]
    fn a_column_rename_inverts_to_the_exact_swap() {
        // A validated column rename swaps two names exactly, the same
        // discipline as a table rename: the inverse renames the new
        // name back to the old one on the same table.
        let rename = step(
            "rename_column",
            reversible(
                None,
                "ALTER TABLE \"task\" RENAME COLUMN \"title\" TO \"summary\";",
                "ALTER TABLE \"task\" RENAME COLUMN \"summary\" TO \"title\";",
            ),
            DataRisk::Destructive,
        );
        assert_eq!(classify(&rename), RollbackClass::Reversible);
        assert_eq!(
            reverse_statement(&rename).expect("inverse"),
            "ALTER TABLE \"task\" RENAME COLUMN \"summary\" TO \"title\";"
        );
    }

    #[test]
    fn constraint_inverses_target_the_constraint_not_a_column() {
        // ADD CONSTRAINT "fk_…" FOREIGN KEY ("focus_task_id") …: the
        // last quoted pair is a column name; the inverse must drop
        // the constraint the statement created.
        let add_fk = step(
            "add_foreign_key",
            reversible(
                Some(name("fk_session_focus_task_id")),
                "ALTER TABLE \"session\" ADD CONSTRAINT \"fk_session_focus_task_id\" FOREIGN KEY (\"focus_task_id\") REFERENCES \"task\"(\"id\") ON DELETE RESTRICT;",
                "ALTER TABLE \"session\" DROP CONSTRAINT \"fk_session_focus_task_id\";",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&add_fk).expect("inverse"),
            "ALTER TABLE \"session\" DROP CONSTRAINT \"fk_session_focus_task_id\";"
        );
        let add_check = step(
            "add_check",
            reversible(
                Some(name("chk_task_minutes")),
                "ALTER TABLE \"task\" ADD CONSTRAINT \"chk_task_minutes\" CHECK (\"minutes\" >= 0);",
                "ALTER TABLE \"task\" DROP CONSTRAINT \"chk_task_minutes\";",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&add_check).expect("inverse"),
            "ALTER TABLE \"task\" DROP CONSTRAINT \"chk_task_minutes\";"
        );
        let add_pk = step(
            "add_primary_key",
            reversible(
                Some(name("pk_session")),
                "ALTER TABLE \"session\" ADD CONSTRAINT \"pk_session\" PRIMARY KEY (\"id\");",
                "ALTER TABLE \"session\" DROP CONSTRAINT \"pk_session\";",
            ),
            DataRisk::Destructive,
        );
        assert_eq!(
            reverse_statement(&add_pk).expect("inverse"),
            "ALTER TABLE \"session\" DROP CONSTRAINT \"pk_session\";"
        );
    }

    #[test]
    fn inverse_is_independent_of_forward_text() {
        let create = step(
            "add_index",
            reversible(
                Some(name("idx_task")),
                "opaque provider output",
                "DROP INDEX \"idx_task\";",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&create).as_deref(),
            Some("DROP INDEX \"idx_task\";")
        );
    }

    #[test]
    fn a_policy_inverse_names_the_policy_on_its_table() {
        let create = step(
            "create_policy",
            reversible(
                None,
                "CREATE POLICY \"pol_session_tenant\" ON \"session\" USING (\"tenant_id\" = current_setting('lekalo.tenant_id')::uuid);",
                "DROP POLICY \"pol_session_tenant\" ON \"session\";",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&create).expect("inverse"),
            "DROP POLICY \"pol_session_tenant\" ON \"session\";"
        );
    }

    #[test]
    fn dropping_not_null_inverts_to_setting_it() {
        let drop_not_null = step(
            "set_column_null",
            reversible(
                None,
                "ALTER TABLE \"task\" ALTER COLUMN \"note\" DROP NOT NULL;",
                "ALTER TABLE \"task\" ALTER COLUMN \"note\" SET NOT NULL;",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&drop_not_null).expect("inverse"),
            "ALTER TABLE \"task\" ALTER COLUMN \"note\" SET NOT NULL;"
        );
        let set_not_null = step(
            "set_column_null",
            reversible(
                None,
                "ALTER TABLE \"task\" ALTER COLUMN \"minutes\" SET NOT NULL;",
                "ALTER TABLE \"task\" ALTER COLUMN \"minutes\" DROP NOT NULL;",
            ),
            DataRisk::BackfillRequired,
        );
        assert_eq!(
            reverse_statement(&set_not_null).expect("inverse"),
            "ALTER TABLE \"task\" ALTER COLUMN \"minutes\" DROP NOT NULL;"
        );
    }

    #[test]
    fn forced_rls_inverts_to_no_force() {
        let force = step(
            "enable_rls",
            reversible(
                None,
                "ALTER TABLE \"task\" FORCE ROW LEVEL SECURITY;",
                "ALTER TABLE \"task\" NO FORCE ROW LEVEL SECURITY;",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&force).expect("inverse"),
            "ALTER TABLE \"task\" NO FORCE ROW LEVEL SECURITY;"
        );
        let enable = step(
            "enable_rls",
            reversible(
                None,
                "ALTER TABLE \"task\" ENABLE ROW LEVEL SECURITY;",
                "ALTER TABLE \"task\" DISABLE ROW LEVEL SECURITY;",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&enable).expect("inverse"),
            "ALTER TABLE \"task\" DISABLE ROW LEVEL SECURITY;"
        );
        let disable = step(
            "disable_rls",
            reversible(
                None,
                "ALTER TABLE \"task\" DISABLE ROW LEVEL SECURITY;",
                "ALTER TABLE \"task\" ENABLE ROW LEVEL SECURITY;",
            ),
            DataRisk::None,
        );
        assert_eq!(
            reverse_statement(&disable).expect("inverse"),
            "ALTER TABLE \"task\" ENABLE ROW LEVEL SECURITY;"
        );
    }

    #[test]
    fn the_reverse_plan_runs_in_reverse_order_and_refuses_unsafe_steps() {
        let add = step(
            "add_index",
            reversible(
                Some(name("idx_a")),
                "CREATE INDEX \"idx_a\" ON \"task\" (\"x\");",
                "DROP INDEX \"idx_a\";",
            ),
            DataRisk::None,
        );
        let drop = step(
            "drop_column",
            "ALTER TABLE \"task\" DROP COLUMN \"y\";".to_owned().into(),
            DataRisk::Destructive,
        );
        let reverse = build_reverse_plan(&[add, drop]);
        assert_eq!(reverse.len(), 2);
        assert!(reverse[0].is_none(), "the drop refuses");
        assert!(reverse[1].is_some(), "the add inverts");
    }
}
