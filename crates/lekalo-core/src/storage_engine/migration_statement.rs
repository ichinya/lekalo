//! SQL and its planning metadata are produced together by the external storage provider.
//! Forward text is opaque when ordering changes and building rollback plans.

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
