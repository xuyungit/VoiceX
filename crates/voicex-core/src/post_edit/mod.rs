//! Pure observation and edit tracking. Native hosts supply snapshots.
pub use crate::storage::edits::CompositionState;
use std::ops::Range;
use std::time::Instant;

pub mod diff;
pub mod observation;
pub mod range;

#[derive(Debug)]
pub struct OwnedSnapshot {
    pub target: u64,
    pub process_id: u32,
    pub text: String,
    pub selection_utf16: Option<Range<usize>>,
    pub read_at: Instant,
    pub event_driven: bool,
    pub composition: CompositionState,
    /// The reader can positively identify a reset to non-editable display
    /// text for this target, and would report it as `FieldCleared`.
    pub reset_detection: bool,
}
