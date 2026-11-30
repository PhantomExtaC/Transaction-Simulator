//! Simulated event-time timestamps and resolution enforcement.

use serde::{Deserialize, Serialize};

use crate::error::TimeError;

/// Minimum allowed simulated timestamp (`1970-01-01T00:00:00Z`).
pub const MIN_EPOCH_SECS: i64 = 0;

/// Maximum allowed simulated timestamp (`2100-01-01T00:00:00Z`).
pub const MAX_EPOCH_SECS: i64 = 4_102_444_800;

/// Native timestamp resolution of a dataset or simulation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeResolution {
    /// 60-second granularity (e.g., IBM AML HI-Small).
    Minute,
    /// 1-second granularity.
    Second,
}

impl TimeResolution {
    /// Returns the alignment interval in seconds.
    #[must_use]
    pub const fn seconds(self) -> i64 {
        match self {
            Self::Minute => 60,
            Self::Second => 1,
        }
    }
}

/// Naive UTC simulated timestamp stored as integer epoch seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SimTimestamp {
    /// Seconds since `1970-01-01T00:00:00Z`.
    pub epoch_secs: i64,
}

impl SimTimestamp {
    /// Constructs a validated `SimTimestamp` checked against range and resolution alignment.
    pub fn new(epoch_secs: i64, resolution: TimeResolution) -> Result<Self, TimeError> {
        if !(MIN_EPOCH_SECS..=MAX_EPOCH_SECS).contains(&epoch_secs) {
            return Err(TimeError::OutOfRange { epoch_secs });
        }
        let step = resolution.seconds();
        if epoch_secs % step != 0 {
            return Err(TimeError::Misaligned {
                epoch_secs,
                resolution_secs: step,
            });
        }
        Ok(Self { epoch_secs })
    }
}
