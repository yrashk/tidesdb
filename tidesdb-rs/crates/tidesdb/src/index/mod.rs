//! Index structures for TidesDB
//!
//! This module provides index structures used for efficient key lookup:
//! - [`BloomFilter`]: Probabilistic membership testing for SSTable key filtering
//! - Succinct trie: Compact trie index for SSTable block lookup (future)

pub mod bloom;
pub mod succinct_trie;

pub use bloom::BloomFilter;
