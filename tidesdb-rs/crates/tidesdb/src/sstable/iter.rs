//! SSTable iterator for sequential access

/// SSTable iterator (to be implemented in step 5.1c)
pub struct SSTableIter {
    _placeholder: (),
}

impl SSTableIter {
    /// Create a new SSTable iterator (placeholder)
    pub fn new() -> Self {
        Self { _placeholder: () }
    }
}

impl Default for SSTableIter {
    fn default() -> Self {
        Self::new()
    }
}
