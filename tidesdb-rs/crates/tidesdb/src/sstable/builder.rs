//! SSTable builder for creating new SSTables

/// SSTable builder (to be implemented in step 5.2a)
pub struct SSTableBuilder {
    _placeholder: (),
}

impl SSTableBuilder {
    /// Create a new SSTable builder (placeholder)
    pub fn new() -> Self {
        Self { _placeholder: () }
    }
}

impl Default for SSTableBuilder {
    fn default() -> Self {
        Self::new()
    }
}
