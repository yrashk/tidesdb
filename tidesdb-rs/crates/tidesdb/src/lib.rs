//! TidesDB - A high-performance LSM-tree key-value storage engine
//!
//! This is a Rust port of the TidesDB C implementation, preserving
//! architectural decisions, performance characteristics, and binary compatibility.

pub mod error;
pub mod compression;
pub mod comparator;
pub mod queue;

pub mod block;
pub mod cache;
pub mod memtable;
pub mod index;
pub mod sstable;
pub mod wal;
pub mod txn;
pub mod compaction;

pub mod column_family;
pub mod db;

// Re-export main types
pub use error::{Error, ErrorCode, Result};
pub use compression::{compress, decompress, CompressionType};
pub use comparator::{
    Comparator, ComparatorRegistry, CompareFn,
    memcmp, lexicographic, uint64, int64, reverse_memcmp, case_insensitive,
};
pub use queue::Queue;
pub use index::{BloomFilter, SuccinctTrie, SuccinctTrieBuilder};
pub use block::{Block, BlockCursor, BlockManager, SyncMode};
pub use db::TidesDb;
