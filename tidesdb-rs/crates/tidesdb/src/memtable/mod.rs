//! In-memory table (memtable) implementation
//!
//! The memtable is the first destination for writes in TidesDB. It is
//! implemented as a lock-free skip list with MVCC support for concurrent
//! access and snapshot isolation.

pub mod skip_list;

pub use skip_list::{SkipList, SkipListIter, DEFAULT_MAX_LEVEL, DEFAULT_PROBABILITY};
