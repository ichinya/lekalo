//! SQL and its planning metadata are produced together from validated names.
//! Forward text is opaque when ordering changes and building rollback plans.

use super::postgres::quoting::quote;
use crate::storage_projection::id::StorageName;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Statement {
    pub forward: String,
    pub object: Option<StorageName>,
    pub inverse: Option<String>,
}

impl From<String> for Statement {
    fn from(forward: String) -> Self {
        Self {
            forward,
            ..Self::default()
        }
    }
}

impl Statement {
    pub fn named(object: &StorageName, forward: String) -> Self {
        Self {
            object: Some(object.clone()),
            ..forward.into()
        }
    }

    fn reversible(forward: String, inverse: String) -> Self {
        Self {
            inverse: Some(inverse),
            ..forward.into()
        }
    }

    pub fn index(name: &StorageName, forward: String) -> Self {
        Self {
            inverse: Some(format!("DROP INDEX {};", quote(name))),
            ..Self::named(name, forward)
        }
    }

    pub fn constraint(table: &StorageName, name: &StorageName, forward: String) -> Self {
        Self {
            inverse: Some(format!(
                "ALTER TABLE {} DROP CONSTRAINT {};",
                quote(table),
                quote(name)
            )),
            ..Self::named(name, forward)
        }
    }

    pub fn policy(table: &StorageName, name: &StorageName, forward: String) -> Self {
        Self::reversible(
            forward,
            format!("DROP POLICY {} ON {};", quote(name), quote(table)),
        )
    }

    pub fn rename_relation(family: &str, from: &StorageName, to: &StorageName) -> Self {
        let rename = |old, new| format!("ALTER {family} {} RENAME TO {};", quote(old), quote(new));
        Self::reversible(rename(from, to), rename(to, from))
    }

    pub fn rename_member(
        table: &StorageName,
        family: &str,
        from: &StorageName,
        to: &StorageName,
    ) -> Self {
        let rename = |old, new| {
            format!(
                "ALTER TABLE {} RENAME {family} {} TO {};",
                quote(table),
                quote(old),
                quote(new)
            )
        };
        Self::reversible(rename(from, to), rename(to, from))
    }

    pub fn sequence_owner(name: &StorageName, owner: &str) -> Self {
        let sequence = quote(name);
        Self::reversible(
            format!("ALTER SEQUENCE {sequence} OWNED BY {owner};"),
            format!("ALTER SEQUENCE {sequence} OWNED BY NONE;"),
        )
    }

    pub fn nullable(table: &StorageName, column: &StorageName, nullable: bool) -> Self {
        let prefix = format!(
            "ALTER TABLE {} ALTER COLUMN {}",
            quote(table),
            quote(column)
        );
        let change = |allow_null| {
            format!(
                "{prefix} {} NOT NULL;",
                if allow_null { "DROP" } else { "SET" }
            )
        };
        Self::reversible(change(nullable), change(!nullable))
    }

    pub fn row_security(table: &StorageName, forward: &str, reverse: &str) -> Self {
        let change = |action| format!("ALTER TABLE {} {action} ROW LEVEL SECURITY;", quote(table));
        Self::reversible(change(forward), change(reverse))
    }
}
