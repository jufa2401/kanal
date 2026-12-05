//! DR's live channels from the list 155156 (plus DRTV Ekstra). Moved to `api::schedules`, which also has the
//! schedules; this keeps the old path for `main.rs`.

pub use crate::api::schedules::{channels, Channel};
