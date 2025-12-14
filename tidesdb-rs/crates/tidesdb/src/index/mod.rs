//! Index structures for TidesDB
//!
//! This module provides index structures used for efficient key lookup:
//! - [`BloomFilter`]: Probabilistic membership testing for SSTable key filtering
//! - [`SuccinctTrie`]: LOUDS-encoded trie for sparse SSTable block index lookup

pub mod bloom;
pub mod succinct_trie;

pub use bloom::BloomFilter;
pub use succinct_trie::{SuccinctTrie, SuccinctTrieBuilder};
