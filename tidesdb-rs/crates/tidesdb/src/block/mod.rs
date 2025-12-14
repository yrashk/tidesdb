//! Block-based file I/O
//!
//! This module provides block-level storage operations for TidesDB,
//! including the `BlockManager` for reading/writing blocks with checksums
//! and overflow support.

pub mod manager;

pub use manager::{
    Block, BlockCursor, BlockManager, SyncMode,
    BLOCK_HEADER_SIZE, CHECKSUM_LENGTH, HEADER_SIZE, MAGIC, MAX_INLINE_BLOCK_SIZE,
    OVERFLOW_OFFSET_SIZE, SIZE_FIELD_SIZE, VERSION,
};
