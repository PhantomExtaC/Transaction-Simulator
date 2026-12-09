//! Whole-dataset streaming invariant checker (`styx check <dir>`) and statistical validation.

pub mod checker;
pub mod report;

pub use checker::{CheckConfig, CheckError, check_export_dir};
pub use report::{CheckReport, DEFAULT_MAX_EXAMPLES, ViolationBucket, ViolationExample};
