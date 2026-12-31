//! The storage provider checks the project tree before each sandbox launch.
//! Run separately from tests that create and remove projects under the package
//! directory while Windows is enumerating paths and checking their ACLs.

#[path = "storage_engine.rs"]
mod storage_engine;
#[path = "storage_engine_profile.rs"]
mod storage_engine_profile;
#[path = "storage_introspection.rs"]
mod storage_introspection;
#[path = "storage_projection.rs"]
mod storage_projection;
