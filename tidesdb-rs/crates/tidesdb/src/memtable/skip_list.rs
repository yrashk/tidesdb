//! Lock-free skip list with MVCC support
//!
//! This module implements a concurrent skip list used as the in-memory
//! data structure (memtable) for TidesDB. It supports:
//!
//! - MVCC (Multi-Version Concurrency Control) with version chains
//! - Lock-free concurrent access using atomic operations
//! - Custom key comparators
//! - TTL (time-to-live) support for entries
//! - Tombstone markers for deletions

use std::cmp::Ordering;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, AtomicI32};
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::{SystemTime, UNIX_EPOCH};

use crossbeam_epoch::{self as epoch, Atomic, Guard, Owned, Shared};
use rand::Rng;

use crate::comparator::Comparator;
use crate::error::{Error, Result};

// ============================================================================
// Constants and Flags
// ============================================================================

/// Default maximum level for skip list nodes
pub const DEFAULT_MAX_LEVEL: usize = 16;

/// Default probability for level generation (0.5 = coin flip)
pub const DEFAULT_PROBABILITY: f32 = 0.5;

/// Version flag: entry is a tombstone (deleted)
const VERSION_FLAG_DELETED: u8 = 0x01;

/// Node flag: node is a sentinel (header or tail)
const NODE_FLAG_SENTINEL: u8 = 0x01;

// ============================================================================
// Version Structure (MVCC)
// ============================================================================

/// A single version of a key's value.
///
/// Versions form a linked list from newest to oldest, allowing MVCC
/// (Multi-Version Concurrency Control) for snapshot isolation.
pub struct Version {
    /// Version flags (deleted, etc.)
    flags: AtomicU8,
    /// Sequence number for MVCC (monotonically increasing)
    seq: AtomicU64,
    /// Value data (None for tombstones)
    value: Option<Box<[u8]>>,
    /// Time-to-live (0 for no expiration, Unix timestamp)
    ttl: i64,
    /// Next older version in the chain
    next: Atomic<Version>,
}

impl Version {
    /// Creates a new version.
    fn new(value: Option<&[u8]>, ttl: i64, deleted: bool, seq: u64) -> Self {
        let flags = if deleted { VERSION_FLAG_DELETED } else { 0 };
        Self {
            flags: AtomicU8::new(flags),
            seq: AtomicU64::new(seq),
            value: value.map(|v| v.to_vec().into_boxed_slice()),
            ttl,
            next: Atomic::null(),
        }
    }

    /// Returns true if this version is a tombstone.
    #[inline]
    pub fn is_deleted(&self) -> bool {
        self.flags.load(AtomicOrdering::Acquire) & VERSION_FLAG_DELETED != 0
    }

    /// Returns the sequence number.
    #[inline]
    pub fn seq(&self) -> u64 {
        self.seq.load(AtomicOrdering::Acquire)
    }

    /// Returns the value, if any.
    #[inline]
    pub fn value(&self) -> Option<&[u8]> {
        self.value.as_ref().map(|v| v.as_ref())
    }

    /// Returns the value size.
    #[inline]
    pub fn value_size(&self) -> usize {
        self.value.as_ref().map(|v| v.len()).unwrap_or(0)
    }

    /// Returns the TTL.
    #[inline]
    pub fn ttl(&self) -> i64 {
        self.ttl
    }

    /// Returns true if this version has expired.
    #[inline]
    pub fn is_expired(&self) -> bool {
        if self.ttl <= 0 {
            return false;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.ttl < now
    }
}

// ============================================================================
// Node Structure
// ============================================================================

/// A node in the skip list.
///
/// Each node contains a key and a chain of versions (for MVCC).
/// Nodes have forward pointers at each level and optionally backward
/// pointers for reverse iteration.
pub struct Node {
    /// Node level (0 to max_level)
    level: u8,
    /// Node flags (sentinel, etc.)
    node_flags: u8,
    /// Key data (None for sentinel nodes)
    key: Option<Box<[u8]>>,
    /// Head of the version chain (newest first)
    versions: Atomic<Version>,
    /// Forward pointers for each level (stored inline)
    /// Layout: forward[0..=level] then backward[0..=level]
    forward: Box<[Atomic<Node>]>,
}

impl Node {
    /// Creates a new sentinel node (header or tail).
    fn new_sentinel(max_level: usize) -> Self {
        // Sentinels have forward and backward pointers for all levels
        let total_pointers = (max_level + 1) * 2;
        let mut forward = Vec::with_capacity(total_pointers);
        for _ in 0..total_pointers {
            forward.push(Atomic::null());
        }

        Self {
            level: max_level as u8,
            node_flags: NODE_FLAG_SENTINEL,
            key: None,
            versions: Atomic::null(),
            forward: forward.into_boxed_slice(),
        }
    }

    /// Creates a new data node.
    fn new(level: usize, key: &[u8], value: Option<&[u8]>, ttl: i64, deleted: bool, seq: u64) -> Self {
        // Data nodes have forward and backward pointers for their level
        let total_pointers = (level + 1) * 2;
        let mut forward = Vec::with_capacity(total_pointers);
        for _ in 0..total_pointers {
            forward.push(Atomic::null());
        }

        // Create initial version
        let initial_version = if value.is_some() || deleted {
            Atomic::new(Version::new(value, ttl, deleted, seq))
        } else {
            Atomic::null()
        };

        Self {
            level: level as u8,
            node_flags: 0,
            key: Some(key.to_vec().into_boxed_slice()),
            versions: initial_version,
            forward: forward.into_boxed_slice(),
        }
    }

    /// Returns true if this is a sentinel node.
    #[inline]
    pub fn is_sentinel(&self) -> bool {
        self.node_flags & NODE_FLAG_SENTINEL != 0
    }

    /// Returns the key, if this is a data node.
    #[inline]
    pub fn key(&self) -> Option<&[u8]> {
        self.key.as_ref().map(|k| k.as_ref())
    }

    /// Returns the node level.
    #[inline]
    pub fn level(&self) -> usize {
        self.level as usize
    }

    /// Gets the forward pointer at the given level.
    #[inline]
    fn forward(&self, level: usize) -> &Atomic<Node> {
        &self.forward[level]
    }

    /// Gets the backward pointer at the given level.
    #[inline]
    fn backward(&self, level: usize) -> &Atomic<Node> {
        &self.forward[self.level as usize + 1 + level]
    }

    /// Loads the forward pointer at the given level.
    #[inline]
    fn load_forward<'g>(&self, level: usize, guard: &'g Guard) -> Shared<'g, Node> {
        self.forward(level).load(AtomicOrdering::Acquire, guard)
    }

    /// Loads the backward pointer at the given level.
    #[inline]
    fn load_backward<'g>(&self, level: usize, guard: &'g Guard) -> Shared<'g, Node> {
        self.backward(level).load(AtomicOrdering::Acquire, guard)
    }
}

// ============================================================================
// Skip List Structure
// ============================================================================

/// A lock-free skip list with MVCC support.
///
/// This is the core data structure used for TidesDB's memtables. It provides:
/// - O(log n) average case for insert, search, and delete
/// - Lock-free concurrent access
/// - MVCC version chains for snapshot isolation
/// - TTL support for automatic expiration
///
/// # Example
///
/// ```
/// use tidesdb::memtable::skip_list::SkipList;
/// use tidesdb::comparator::Comparator;
///
/// let list = SkipList::new(16, 0.5, Comparator::default());
/// list.put(b"key1", b"value1", 0).unwrap();
///
/// let result = list.get(b"key1").unwrap();
/// assert_eq!(result.as_deref(), Some(b"value1".as_ref()));
/// ```
pub struct SkipList {
    /// Current maximum level in use
    level: AtomicI32,
    /// Maximum allowed level
    max_level: usize,
    /// Probability for level generation
    probability: f32,
    /// Header sentinel node
    header: Atomic<Node>,
    /// Tail sentinel node
    tail: Atomic<Node>,
    /// Total size of all entries (approximate, for triggering flushes)
    total_size: AtomicUsize,
    /// Entry count (number of unique keys)
    entry_count: AtomicI32,
    /// Key comparator
    comparator: Comparator,
}

impl SkipList {
    /// Creates a new skip list with the specified parameters.
    ///
    /// # Arguments
    ///
    /// * `max_level` - Maximum level for nodes (typically 16-32)
    /// * `probability` - Probability for level promotion (typically 0.5)
    /// * `comparator` - Key comparison function
    ///
    /// # Panics
    ///
    /// Panics if `max_level` is 0 or `probability` is not in (0, 1).
    pub fn new(max_level: usize, probability: f32, comparator: Comparator) -> Self {
        assert!(max_level > 0, "max_level must be positive");
        assert!(
            probability > 0.0 && probability < 1.0,
            "probability must be in (0, 1)"
        );

        // Create sentinel nodes
        let header = Node::new_sentinel(max_level);
        let tail = Node::new_sentinel(max_level);

        let list = Self {
            level: AtomicI32::new(0),
            max_level,
            probability,
            header: Atomic::new(header),
            tail: Atomic::new(tail),
            total_size: AtomicUsize::new(0),
            entry_count: AtomicI32::new(0),
            comparator,
        };

        // Link header to tail at all levels
        let guard = epoch::pin();
        let header_ptr = list.header.load(AtomicOrdering::Acquire, &guard);
        let tail_ptr = list.tail.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let header_ref = header_ptr.deref();
            let tail_ref = tail_ptr.deref();

            for i in 0..=max_level {
                header_ref
                    .forward(i)
                    .store(tail_ptr, AtomicOrdering::Relaxed);
                tail_ref
                    .backward(i)
                    .store(header_ptr, AtomicOrdering::Relaxed);
            }
        }

        list
    }

    /// Creates a new skip list with default parameters.
    pub fn with_default_params(comparator: Comparator) -> Self {
        Self::new(DEFAULT_MAX_LEVEL, DEFAULT_PROBABILITY, comparator)
    }

    /// Generates a random level for a new node.
    fn random_level(&self) -> usize {
        let mut rng = rand::thread_rng();
        let mut level = 0;
        while rng.gen::<f32>() < self.probability && level < self.max_level {
            level += 1;
        }
        level
    }

    /// Compares two keys using the configured comparator.
    #[inline]
    fn compare_keys(&self, key1: &[u8], key2: &[u8]) -> Ordering {
        self.comparator.compare(key1, key2)
    }

    /// Inserts or updates a key-value pair.
    ///
    /// If the key already exists, a new version is prepended to the version chain.
    /// The old versions remain accessible for MVCC snapshot reads.
    ///
    /// # Arguments
    ///
    /// * `key` - The key to insert
    /// * `value` - The value to associate with the key
    /// * `ttl` - Time-to-live in seconds (0 for no expiration)
    ///
    /// # Returns
    ///
    /// Returns `Ok(())` on success, or an error if the operation fails.
    pub fn put(&self, key: &[u8], value: &[u8], ttl: i64) -> Result<()> {
        self.put_internal(key, Some(value), ttl, false, 0)
    }

    /// Inserts or updates a key-value pair with a specific sequence number.
    ///
    /// This is used for WAL recovery and replication to preserve ordering.
    pub fn put_with_seq(
        &self,
        key: &[u8],
        value: &[u8],
        ttl: i64,
        seq: u64,
        deleted: bool,
    ) -> Result<()> {
        self.put_internal(key, if deleted { None } else { Some(value) }, ttl, deleted, seq)
    }

    /// Internal insert implementation.
    fn put_internal(
        &self,
        key: &[u8],
        value: Option<&[u8]>,
        ttl: i64,
        deleted: bool,
        seq: u64,
    ) -> Result<()> {
        if key.is_empty() {
            return Err(Error::InvalidArgs("key cannot be empty".into()));
        }
        if !deleted && value.is_none() {
            return Err(Error::InvalidArgs("value cannot be empty for non-delete".into()));
        }

        let guard = epoch::pin();

        // Build update array (predecessors at each level)
        let mut update: Vec<Shared<Node>> = vec![Shared::null(); self.max_level + 1];

        // Search for the insert position
        let header = self.header.load(AtomicOrdering::Acquire, &guard);
        unsafe {
            // Initialize update to header at all levels
            for i in 0..=self.max_level {
                update[i] = header;
            }

            let mut current = header;
            let current_level = self.level.load(AtomicOrdering::Acquire);

            for i in (0..=current_level as usize).rev() {
                loop {
                    let next = current.deref().load_forward(i, &guard);
                    if next.is_null() {
                        break;
                    }
                    let next_ref = next.deref();
                    if next_ref.is_sentinel() {
                        break;
                    }

                    let cmp = self.compare_keys(next_ref.key().unwrap(), key);
                    if cmp != Ordering::Less {
                        break;
                    }
                    current = next;
                }
                update[i] = current;
            }

            // Check if key already exists
            let existing = current.deref().load_forward(0, &guard);
            if !existing.is_null() {
                let existing_ref = existing.deref();
                if !existing_ref.is_sentinel() {
                    if let Some(existing_key) = existing_ref.key() {
                        if self.compare_keys(existing_key, key) == Ordering::Equal {
                            // Key exists - add new version
                            let mut new_version = Owned::new(Version::new(value, ttl, deleted, seq));

                            loop {
                                let old_head = existing_ref.versions.load(AtomicOrdering::Acquire, &guard);
                                new_version.next.store(old_head, AtomicOrdering::Relaxed);

                                match existing_ref.versions.compare_exchange(
                                    old_head,
                                    new_version,
                                    AtomicOrdering::Release,
                                    AtomicOrdering::Acquire,
                                    &guard,
                                ) {
                                    Ok(_) => {
                                        // Update total_size
                                        let old_size = if !old_head.is_null() {
                                            old_head.deref().value_size()
                                        } else {
                                            0
                                        };
                                        let new_size = value.map(|v| v.len()).unwrap_or(0);
                                        if new_size > old_size {
                                            self.total_size.fetch_add(new_size - old_size, AtomicOrdering::Relaxed);
                                        } else {
                                            self.total_size.fetch_sub(old_size - new_size, AtomicOrdering::Relaxed);
                                        }
                                        return Ok(());
                                    }
                                    Err(e) => {
                                        // CAS failed, retry with the returned owned
                                        new_version = e.new;
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Key doesn't exist - create new node
            let new_level = self.random_level();
            let current_level = self.level.load(AtomicOrdering::Acquire) as usize;

            // Update level if needed
            if new_level > current_level {
                for i in (current_level + 1)..=new_level {
                    update[i] = header;
                }
                self.level.store(new_level as i32, AtomicOrdering::Release);
            }

            // Create new node
            let new_node = Owned::new(Node::new(new_level, key, value, ttl, deleted, seq));
            let new_node_ptr = new_node.into_shared(&guard);

            // Insert at each level
            for i in 0..=new_level {
                loop {
                    let next = update[i].deref().load_forward(i, &guard);
                    new_node_ptr.deref().forward(i).store(next, AtomicOrdering::Relaxed);

                    match update[i].deref().forward(i).compare_exchange(
                        next,
                        new_node_ptr,
                        AtomicOrdering::Release,
                        AtomicOrdering::Acquire,
                        &guard,
                    ) {
                        Ok(_) => break,
                        Err(_) => continue,
                    }
                }

                // Set backward pointer
                new_node_ptr.deref().backward(i).store(update[i], AtomicOrdering::Release);

                // Update successor's backward pointer (including tail sentinel)
                let next = new_node_ptr.deref().load_forward(i, &guard);
                if !next.is_null() {
                    let _ = next.deref().backward(i).compare_exchange(
                        update[i],
                        new_node_ptr,
                        AtomicOrdering::Release,
                        AtomicOrdering::Acquire,
                        &guard,
                    );
                }
            }

            // Update statistics
            let node_size = std::mem::size_of::<Node>()
                + key.len()
                + value.map(|v| v.len()).unwrap_or(0);
            self.total_size.fetch_add(node_size, AtomicOrdering::Relaxed);
            self.entry_count.fetch_add(1, AtomicOrdering::Relaxed);
        }

        Ok(())
    }

    /// Deletes a key by inserting a tombstone marker.
    ///
    /// The key remains in the skip list with a tombstone version.
    /// This supports MVCC - older snapshots can still see the value.
    pub fn delete(&self, key: &[u8]) -> Result<()> {
        if key.is_empty() {
            return Err(Error::InvalidArgs("key cannot be empty".into()));
        }

        let guard = epoch::pin();

        // Find the key
        let header = self.header.load(AtomicOrdering::Acquire, &guard);
        unsafe {
            let mut current = header;
            let current_level = self.level.load(AtomicOrdering::Acquire);

            for i in (0..=current_level as usize).rev() {
                loop {
                    let next = current.deref().load_forward(i, &guard);
                    if next.is_null() {
                        break;
                    }
                    let next_ref = next.deref();
                    if next_ref.is_sentinel() {
                        break;
                    }

                    let cmp = self.compare_keys(next_ref.key().unwrap(), key);
                    if cmp != Ordering::Less {
                        break;
                    }
                    current = next;
                }
            }

            // Check if key exists
            let target = current.deref().load_forward(0, &guard);
            if target.is_null() {
                return Ok(()); // Key not found, nothing to delete
            }

            let target_ref = target.deref();
            if target_ref.is_sentinel() {
                return Ok(()); // Hit tail sentinel
            }

            if let Some(target_key) = target_ref.key() {
                if self.compare_keys(target_key, key) != Ordering::Equal {
                    return Ok(()); // Key not found
                }

                // Add tombstone version
                let mut tombstone = Owned::new(Version::new(None, -1, true, 0));

                loop {
                    let old_head = target_ref.versions.load(AtomicOrdering::Acquire, &guard);
                    tombstone.next.store(old_head, AtomicOrdering::Relaxed);

                    match target_ref.versions.compare_exchange(
                        old_head,
                        tombstone,
                        AtomicOrdering::Release,
                        AtomicOrdering::Acquire,
                        &guard,
                    ) {
                        Ok(_) => return Ok(()),
                        Err(e) => {
                            // CAS failed, retry with the returned owned
                            tombstone = e.new;
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Retrieves the value for a key.
    ///
    /// Returns the latest non-expired, non-deleted version of the key.
    ///
    /// # Returns
    ///
    /// - `Ok(Some(value))` if the key exists and is not deleted/expired
    /// - `Ok(None)` if the key doesn't exist or is deleted/expired
    /// - `Err(...)` if an error occurs
    pub fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let (value, _ttl, deleted) = self.get_internal(key)?;
        if deleted {
            Ok(None)
        } else {
            Ok(value)
        }
    }

    /// Retrieves the value, TTL, and deleted flag for a key.
    ///
    /// This provides more detailed information than `get()`.
    pub fn get_full(&self, key: &[u8]) -> Result<(Option<Vec<u8>>, i64, bool)> {
        self.get_internal(key)
    }

    /// Internal get implementation.
    fn get_internal(&self, key: &[u8]) -> Result<(Option<Vec<u8>>, i64, bool)> {
        if key.is_empty() {
            return Err(Error::InvalidArgs("key cannot be empty".into()));
        }

        let guard = epoch::pin();

        // Search for the key
        let header = self.header.load(AtomicOrdering::Acquire, &guard);
        unsafe {
            let mut current = header;
            let current_level = self.level.load(AtomicOrdering::Acquire);

            for i in (0..=current_level as usize).rev() {
                loop {
                    let next = current.deref().load_forward(i, &guard);
                    if next.is_null() {
                        break;
                    }
                    let next_ref = next.deref();
                    if next_ref.is_sentinel() {
                        break;
                    }

                    let cmp = self.compare_keys(next_ref.key().unwrap(), key);
                    if cmp != Ordering::Less {
                        break;
                    }
                    current = next;
                }
            }

            // Check if key exists
            let target = current.deref().load_forward(0, &guard);
            if target.is_null() {
                return Ok((None, 0, false)); // Key not found
            }

            let target_ref = target.deref();
            if target_ref.is_sentinel() {
                return Ok((None, 0, false)); // Hit tail sentinel
            }

            if let Some(target_key) = target_ref.key() {
                if self.compare_keys(target_key, key) != Ordering::Equal {
                    return Ok((None, 0, false)); // Key not found
                }

                // Get latest version
                let version = target_ref.versions.load(AtomicOrdering::Acquire, &guard);
                if version.is_null() {
                    return Ok((None, 0, false)); // No version
                }

                let version_ref = version.deref();
                let ttl = version_ref.ttl();

                // Check TTL expiration
                if version_ref.is_expired() {
                    return Ok((None, ttl, true));
                }

                // Check if deleted
                if version_ref.is_deleted() {
                    return Ok((None, ttl, true));
                }

                // Return value
                let value = version_ref.value().map(|v| v.to_vec());
                Ok((value, ttl, false))
            } else {
                Ok((None, 0, false))
            }
        }
    }

    /// Retrieves a value with snapshot isolation.
    ///
    /// Returns the version visible at the given snapshot sequence number.
    /// A snapshot_seq of 0 returns the latest version.
    pub fn get_with_seq(
        &self,
        key: &[u8],
        snapshot_seq: u64,
    ) -> Result<(Option<Vec<u8>>, i64, bool, u64)> {
        if key.is_empty() {
            return Err(Error::InvalidArgs("key cannot be empty".into()));
        }

        let guard = epoch::pin();

        // Search for the key
        let header = self.header.load(AtomicOrdering::Acquire, &guard);
        unsafe {
            let mut current = header;
            let current_level = self.level.load(AtomicOrdering::Acquire);

            for i in (0..=current_level as usize).rev() {
                loop {
                    let next = current.deref().load_forward(i, &guard);
                    if next.is_null() {
                        break;
                    }
                    let next_ref = next.deref();
                    if next_ref.is_sentinel() {
                        break;
                    }

                    let cmp = self.compare_keys(next_ref.key().unwrap(), key);
                    if cmp != Ordering::Less {
                        break;
                    }
                    current = next;
                }
            }

            // Check if key exists
            let target = current.deref().load_forward(0, &guard);
            if target.is_null() {
                return Ok((None, 0, false, 0));
            }

            let target_ref = target.deref();
            if target_ref.is_sentinel() {
                return Ok((None, 0, false, 0));
            }

            if let Some(target_key) = target_ref.key() {
                if self.compare_keys(target_key, key) != Ordering::Equal {
                    return Ok((None, 0, false, 0));
                }

                // Find version visible at snapshot_seq
                let mut version = target_ref.versions.load(AtomicOrdering::Acquire, &guard);

                if snapshot_seq == 0 {
                    // Return latest version
                    if version.is_null() {
                        return Ok((None, 0, false, 0));
                    }

                    let version_ref = version.deref();
                    let ttl = version_ref.ttl();
                    let seq = version_ref.seq();

                    if version_ref.is_expired() || version_ref.is_deleted() {
                        return Ok((None, ttl, true, seq));
                    }

                    let value = version_ref.value().map(|v| v.to_vec());
                    return Ok((value, ttl, false, seq));
                }

                // Find version with seq <= snapshot_seq
                while !version.is_null() {
                    let version_ref = version.deref();
                    if version_ref.seq() <= snapshot_seq {
                        let ttl = version_ref.ttl();
                        let seq = version_ref.seq();

                        if version_ref.is_expired() || version_ref.is_deleted() {
                            return Ok((None, ttl, true, seq));
                        }

                        let value = version_ref.value().map(|v| v.to_vec());
                        return Ok((value, ttl, false, seq));
                    }
                    version = version_ref.next.load(AtomicOrdering::Acquire, &guard);
                }

                Ok((None, 0, false, 0))
            } else {
                Ok((None, 0, false, 0))
            }
        }
    }

    /// Returns the total size of all entries in bytes (approximate).
    pub fn size(&self) -> usize {
        self.total_size.load(AtomicOrdering::Acquire)
    }

    /// Returns the number of unique keys.
    pub fn count(&self) -> i32 {
        self.entry_count.load(AtomicOrdering::Acquire)
    }

    /// Returns true if the skip list is empty.
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Clears all entries from the skip list.
    ///
    /// Note: This is NOT thread-safe with concurrent operations.
    /// Use only when you have exclusive access to the skip list.
    pub fn clear(&self) {
        let guard = epoch::pin();

        unsafe {
            let header = self.header.load(AtomicOrdering::Acquire, &guard);
            let tail = self.tail.load(AtomicOrdering::Acquire, &guard);
            let header_ref = header.deref();

            // Unlink all nodes between header and tail
            let mut current = header_ref.load_forward(0, &guard);
            while !current.is_null() {
                let current_ref = current.deref();
                if current_ref.is_sentinel() {
                    break;
                }

                let next = current_ref.load_forward(0, &guard);

                // Defer drop of the node
                guard.defer_destroy(current);

                current = next;
            }

            // Reset header to point to tail
            for i in 0..=self.max_level {
                header_ref.forward(i).store(tail, AtomicOrdering::Release);
            }

            // Reset statistics
            self.level.store(0, AtomicOrdering::Release);
            self.total_size.store(0, AtomicOrdering::Release);
            self.entry_count.store(0, AtomicOrdering::Release);
        }
    }

    /// Returns the minimum key in the skip list.
    pub fn min_key(&self) -> Option<Vec<u8>> {
        let guard = epoch::pin();

        unsafe {
            let header = self.header.load(AtomicOrdering::Acquire, &guard);
            let first = header.deref().load_forward(0, &guard);

            if first.is_null() {
                return None;
            }

            let first_ref = first.deref();
            if first_ref.is_sentinel() {
                return None;
            }

            // Check if first node is deleted or expired
            let version = first_ref.versions.load(AtomicOrdering::Acquire, &guard);
            if !version.is_null() {
                let version_ref = version.deref();
                if version_ref.is_deleted() || version_ref.is_expired() {
                    // Need to find next non-deleted key
                    let mut current = first_ref.load_forward(0, &guard);
                    while !current.is_null() {
                        let current_ref = current.deref();
                        if current_ref.is_sentinel() {
                            return None;
                        }

                        let ver = current_ref.versions.load(AtomicOrdering::Acquire, &guard);
                        if !ver.is_null() {
                            let ver_ref = ver.deref();
                            if !ver_ref.is_deleted() && !ver_ref.is_expired() {
                                return current_ref.key().map(|k| k.to_vec());
                            }
                        }
                        current = current_ref.load_forward(0, &guard);
                    }
                    return None;
                }
            }

            first_ref.key().map(|k| k.to_vec())
        }
    }

    /// Returns the maximum key in the skip list.
    pub fn max_key(&self) -> Option<Vec<u8>> {
        let guard = epoch::pin();

        unsafe {
            let tail = self.tail.load(AtomicOrdering::Acquire, &guard);
            let last = tail.deref().load_backward(0, &guard);

            if last.is_null() {
                return None;
            }

            let last_ref = last.deref();
            if last_ref.is_sentinel() {
                return None;
            }

            // Check if last node is deleted or expired
            let version = last_ref.versions.load(AtomicOrdering::Acquire, &guard);
            if !version.is_null() {
                let version_ref = version.deref();
                if version_ref.is_deleted() || version_ref.is_expired() {
                    // Need to find prev non-deleted key
                    let mut current = last_ref.load_backward(0, &guard);
                    while !current.is_null() {
                        let current_ref = current.deref();
                        if current_ref.is_sentinel() {
                            return None;
                        }

                        let ver = current_ref.versions.load(AtomicOrdering::Acquire, &guard);
                        if !ver.is_null() {
                            let ver_ref = ver.deref();
                            if !ver_ref.is_deleted() && !ver_ref.is_expired() {
                                return current_ref.key().map(|k| k.to_vec());
                            }
                        }
                        current = current_ref.load_backward(0, &guard);
                    }
                    return None;
                }
            }

            last_ref.key().map(|k| k.to_vec())
        }
    }
}

impl Drop for SkipList {
    fn drop(&mut self) {
        // Clear all nodes (this will defer their destruction)
        self.clear();

        // Ensure deferred operations complete
        let guard = epoch::pin();
        drop(guard);

        // Drop header and tail
        unsafe {
            let guard = epoch::pin();
            let header = self.header.load(AtomicOrdering::Acquire, &guard);
            let tail = self.tail.load(AtomicOrdering::Acquire, &guard);

            if !header.is_null() {
                drop(header.into_owned());
            }
            if !tail.is_null() {
                drop(tail.into_owned());
            }
        }
    }
}

// Safety: SkipList is safe to share between threads
unsafe impl Send for SkipList {}
unsafe impl Sync for SkipList {}

// ============================================================================
// Skip List Iterator (Cursor)
// ============================================================================

/// A cursor for iterating through a skip list.
///
/// The cursor maintains a position within the skip list and allows
/// forward and backward iteration. It supports seeking to specific keys.
///
/// # Example
///
/// ```
/// use tidesdb::memtable::skip_list::{SkipList, SkipListIter};
/// use tidesdb::comparator::Comparator;
///
/// let list = SkipList::new(16, 0.5, Comparator::default());
/// list.put(b"key1", b"value1", 0).unwrap();
/// list.put(b"key2", b"value2", 0).unwrap();
///
/// let mut iter = SkipListIter::new(&list);
/// while iter.valid() {
///     println!("key: {:?}", iter.key());
///     iter.next();
/// }
/// ```
pub struct SkipListIter<'a> {
    /// Reference to the skip list
    list: &'a SkipList,
    /// Current position (node pointer)
    current: Shared<'static, Node>,
    /// Epoch guard for memory safety
    _guard: Guard,
}

impl<'a> SkipListIter<'a> {
    /// Creates a new iterator positioned at the first element.
    pub fn new(list: &'a SkipList) -> Self {
        let guard = epoch::pin();
        let current = {
            let header = list.header.load(AtomicOrdering::Acquire, &guard);
            unsafe { header.deref().load_forward(0, &guard) }
        };

        // Extend guard lifetime - safe because we keep the reference to the list
        // and the guard prevents memory reclamation while we hold it
        let current: Shared<'static, Node> = unsafe { std::mem::transmute(current) };
        let guard: Guard = unsafe { std::mem::transmute(guard) };

        Self {
            list,
            current,
            _guard: guard,
        }
    }

    /// Returns true if the cursor is at a valid position (not at sentinel).
    pub fn valid(&self) -> bool {
        if self.current.is_null() {
            return false;
        }
        unsafe {
            let node = self.current.deref();
            !node.is_sentinel()
        }
    }

    /// Moves the cursor to the next entry.
    ///
    /// Returns true if successful, false if already at end.
    pub fn next(&mut self) -> bool {
        if self.current.is_null() {
            return false;
        }

        let guard = epoch::pin();
        let tail = self.list.tail.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            if self.current.as_raw() == tail.as_raw() {
                return false;
            }

            let next = self.current.deref().load_forward(0, &guard);
            self.current = std::mem::transmute(next);

            !next.is_null() && next.as_raw() != tail.as_raw()
        }
    }

    /// Moves the cursor to the previous entry.
    ///
    /// Returns true if successful, false if already at start.
    pub fn prev(&mut self) -> bool {
        if self.current.is_null() {
            return false;
        }

        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            if self.current.as_raw() == header.as_raw() {
                return false;
            }

            let prev = self.current.deref().load_backward(0, &guard);
            if prev.is_null() || prev.as_raw() == header.as_raw() {
                return false;
            }

            self.current = std::mem::transmute(prev);
            true
        }
    }

    /// Moves the cursor to the first entry.
    ///
    /// Returns true if successful, false if list is empty.
    pub fn goto_first(&mut self) -> bool {
        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let first = header.deref().load_forward(0, &guard);
            if first.is_null() {
                return false;
            }

            let first_ref = first.deref();
            if first_ref.is_sentinel() {
                return false;
            }

            self.current = std::mem::transmute(first);
            true
        }
    }

    /// Moves the cursor to the last entry.
    ///
    /// Returns true if successful, false if list is empty.
    pub fn goto_last(&mut self) -> bool {
        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let mut current = header.deref().load_forward(0, &guard);
            if current.is_null() || current.deref().is_sentinel() {
                return false;
            }

            // Traverse forward to find last non-sentinel node
            let mut last = current;
            while !current.is_null() {
                let current_ref = current.deref();
                if current_ref.is_sentinel() {
                    break;
                }
                last = current;
                current = current_ref.load_forward(0, &guard);
            }

            self.current = std::mem::transmute(last);
            true
        }
    }

    /// Returns true if there's a next entry after current position.
    pub fn has_next(&self) -> bool {
        if !self.valid() {
            return false;
        }

        let guard = epoch::pin();
        let tail = self.list.tail.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let next = self.current.deref().load_forward(0, &guard);
            !next.is_null() && next.as_raw() != tail.as_raw()
        }
    }

    /// Returns true if there's a previous entry before current position.
    pub fn has_prev(&self) -> bool {
        if !self.valid() {
            return false;
        }

        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let first = header.deref().load_forward(0, &guard);
            // Has prev if we're not at the first element
            self.current.as_raw() != first.as_raw()
        }
    }

    /// Seeks to the first key >= target.
    ///
    /// After seek, cursor is positioned at the predecessor of the target key.
    /// Call `next()` to get to the actual target or first key >= target.
    pub fn seek(&mut self, key: &[u8]) -> bool {
        if key.is_empty() {
            return false;
        }

        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let mut current = header;
            let current_level = self.list.level.load(AtomicOrdering::Acquire);

            // Search for the node before the target key
            for i in (0..=current_level as usize).rev() {
                loop {
                    let next = current.deref().load_forward(i, &guard);
                    if next.is_null() {
                        break;
                    }
                    let next_ref = next.deref();
                    if next_ref.is_sentinel() {
                        break;
                    }

                    let cmp = self.list.compare_keys(next_ref.key().unwrap(), key);
                    if cmp != Ordering::Less {
                        break; // stop before target or equal
                    }
                    current = next;
                }
            }

            // Position cursor at the node before target
            self.current = std::mem::transmute(current);
            true
        }
    }

    /// Seeks to the last key <= target.
    ///
    /// After seek, cursor is positioned at the target key or the last key
    /// that is less than the target.
    pub fn seek_for_prev(&mut self, key: &[u8]) -> bool {
        if key.is_empty() {
            return false;
        }

        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let mut current = header;
            let current_level = self.list.level.load(AtomicOrdering::Acquire);

            // Search for the last node with key <= target
            for i in (0..=current_level as usize).rev() {
                loop {
                    let next = current.deref().load_forward(i, &guard);
                    if next.is_null() {
                        break;
                    }
                    let next_ref = next.deref();
                    if next_ref.is_sentinel() {
                        break;
                    }

                    let cmp = self.list.compare_keys(next_ref.key().unwrap(), key);
                    if cmp == Ordering::Greater {
                        break; // stop when key > target
                    }
                    current = next;
                }
            }

            // If current is still header (sentinel), no key <= target exists
            self.current = std::mem::transmute(current);
            !current.deref().is_sentinel()
        }
    }

    /// Returns the key at the current position.
    pub fn key(&self) -> Option<&[u8]> {
        if !self.valid() {
            return None;
        }
        unsafe { self.current.deref().key() }
    }

    /// Returns the value at the current position (latest version).
    pub fn value(&self) -> Option<Vec<u8>> {
        if !self.valid() {
            return None;
        }

        let guard = epoch::pin();
        unsafe {
            let node = self.current.deref();
            let version = node.versions.load(AtomicOrdering::Acquire, &guard);
            if version.is_null() {
                return None;
            }

            let version_ref = version.deref();
            version_ref.value().map(|v| v.to_vec())
        }
    }

    /// Gets the key, value, TTL, and deleted flag at the current position.
    ///
    /// Returns `(key, value, ttl, deleted)` or `None` if not at a valid position.
    pub fn get(&self) -> Option<(Vec<u8>, Option<Vec<u8>>, i64, bool)> {
        if !self.valid() {
            return None;
        }

        let guard = epoch::pin();
        unsafe {
            let node = self.current.deref();
            let key = node.key()?.to_vec();

            let version = node.versions.load(AtomicOrdering::Acquire, &guard);
            if version.is_null() {
                return Some((key, None, 0, false));
            }

            let version_ref = version.deref();
            let ttl = version_ref.ttl();

            // Check TTL expiration
            if version_ref.is_expired() {
                return Some((key, None, ttl, true));
            }

            // Check if deleted
            if version_ref.is_deleted() {
                return Some((key, None, ttl, true));
            }

            let value = version_ref.value().map(|v| v.to_vec());
            Some((key, value, ttl, false))
        }
    }

    /// Gets the key, value, TTL, deleted flag, and sequence number at current position.
    ///
    /// Returns `(key, value, ttl, deleted, seq)` or `None` if not at a valid position.
    pub fn get_with_seq(&self) -> Option<(Vec<u8>, Option<Vec<u8>>, i64, bool, u64)> {
        if !self.valid() {
            return None;
        }

        let guard = epoch::pin();
        unsafe {
            let node = self.current.deref();
            let key = node.key()?.to_vec();

            let version = node.versions.load(AtomicOrdering::Acquire, &guard);
            if version.is_null() {
                return Some((key, None, 0, false, 0));
            }

            let version_ref = version.deref();
            let ttl = version_ref.ttl();
            let seq = version_ref.seq();

            // Check TTL expiration
            if version_ref.is_expired() {
                return Some((key, None, ttl, true, seq));
            }

            // Check if deleted
            if version_ref.is_deleted() {
                return Some((key, None, ttl, true, seq));
            }

            let value = version_ref.value().map(|v| v.to_vec());
            Some((key, value, ttl, false, seq))
        }
    }

    /// Checks if cursor is at the start position.
    pub fn at_start(&self) -> bool {
        let guard = epoch::pin();
        let header = self.list.header.load(AtomicOrdering::Acquire, &guard);

        unsafe {
            let first = header.deref().load_forward(0, &guard);
            self.current.as_raw() == first.as_raw()
        }
    }

    /// Checks if cursor is at the end position (tail sentinel).
    pub fn at_end(&self) -> bool {
        let guard = epoch::pin();
        let tail = self.list.tail.load(AtomicOrdering::Acquire, &guard);
        self.current.as_raw() == tail.as_raw()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn new_test_list() -> SkipList {
        SkipList::new(16, 0.5, Comparator::default())
    }

    #[test]
    fn test_new() {
        let list = new_test_list();
        assert_eq!(list.count(), 0);
        assert_eq!(list.size(), 0);
        assert!(list.is_empty());
    }

    #[test]
    fn test_put_get_basic() {
        let list = new_test_list();

        list.put(b"key1", b"value1", 0).unwrap();
        list.put(b"key2", b"value2", 0).unwrap();
        list.put(b"key3", b"value3", 0).unwrap();

        assert_eq!(list.get(b"key1").unwrap(), Some(b"value1".to_vec()));
        assert_eq!(list.get(b"key2").unwrap(), Some(b"value2".to_vec()));
        assert_eq!(list.get(b"key3").unwrap(), Some(b"value3".to_vec()));
        assert_eq!(list.get(b"nonexistent").unwrap(), None);
    }

    #[test]
    fn test_put_update() {
        let list = new_test_list();

        list.put(b"key", b"value1", 0).unwrap();
        assert_eq!(list.get(b"key").unwrap(), Some(b"value1".to_vec()));

        list.put(b"key", b"value2", 0).unwrap();
        assert_eq!(list.get(b"key").unwrap(), Some(b"value2".to_vec()));

        list.put(b"key", b"value3", 0).unwrap();
        assert_eq!(list.get(b"key").unwrap(), Some(b"value3".to_vec()));
    }

    #[test]
    fn test_delete() {
        let list = new_test_list();

        list.put(b"key", b"value", 0).unwrap();
        assert_eq!(list.get(b"key").unwrap(), Some(b"value".to_vec()));

        list.delete(b"key").unwrap();
        assert_eq!(list.get(b"key").unwrap(), None);
    }

    #[test]
    fn test_delete_nonexistent() {
        let list = new_test_list();
        // Deleting a non-existent key should not error
        list.delete(b"nonexistent").unwrap();
    }

    #[test]
    fn test_empty_key_error() {
        let list = new_test_list();

        assert!(list.put(b"", b"value", 0).is_err());
        assert!(list.get(b"").is_err());
        assert!(list.delete(b"").is_err());
    }

    #[test]
    fn test_count() {
        let list = new_test_list();

        assert_eq!(list.count(), 0);

        list.put(b"key1", b"value1", 0).unwrap();
        assert_eq!(list.count(), 1);

        list.put(b"key2", b"value2", 0).unwrap();
        assert_eq!(list.count(), 2);

        // Updating existing key shouldn't change count
        list.put(b"key1", b"new_value", 0).unwrap();
        assert_eq!(list.count(), 2);

        list.put(b"key3", b"value3", 0).unwrap();
        assert_eq!(list.count(), 3);
    }

    #[test]
    fn test_min_max_key() {
        let list = new_test_list();

        assert_eq!(list.min_key(), None);
        assert_eq!(list.max_key(), None);

        list.put(b"bbb", b"value", 0).unwrap();
        assert_eq!(list.min_key(), Some(b"bbb".to_vec()));
        assert_eq!(list.max_key(), Some(b"bbb".to_vec()));

        list.put(b"aaa", b"value", 0).unwrap();
        assert_eq!(list.min_key(), Some(b"aaa".to_vec()));
        assert_eq!(list.max_key(), Some(b"bbb".to_vec()));

        list.put(b"ccc", b"value", 0).unwrap();
        assert_eq!(list.min_key(), Some(b"aaa".to_vec()));
        assert_eq!(list.max_key(), Some(b"ccc".to_vec()));
    }

    #[test]
    fn test_clear() {
        let list = new_test_list();

        list.put(b"key1", b"value1", 0).unwrap();
        list.put(b"key2", b"value2", 0).unwrap();
        list.put(b"key3", b"value3", 0).unwrap();

        assert_eq!(list.count(), 3);
        assert!(!list.is_empty());

        list.clear();

        assert_eq!(list.count(), 0);
        assert!(list.is_empty());
        assert_eq!(list.get(b"key1").unwrap(), None);
        assert_eq!(list.get(b"key2").unwrap(), None);
        assert_eq!(list.get(b"key3").unwrap(), None);
    }

    #[test]
    fn test_many_keys() {
        let list = new_test_list();

        // Insert many keys
        for i in 0..100 {
            let key = format!("key{:03}", i);
            let value = format!("value{:03}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        assert_eq!(list.count(), 100);

        // Verify all keys
        for i in 0..100 {
            let key = format!("key{:03}", i);
            let expected = format!("value{:03}", i);
            assert_eq!(
                list.get(key.as_bytes()).unwrap(),
                Some(expected.into_bytes())
            );
        }
    }

    #[test]
    fn test_binary_keys() {
        let list = new_test_list();

        let key1 = vec![0u8, 1, 2, 3];
        let key2 = vec![0u8, 0, 0, 0];
        let key3 = vec![255u8, 255, 255, 255];

        list.put(&key1, b"value1", 0).unwrap();
        list.put(&key2, b"value2", 0).unwrap();
        list.put(&key3, b"value3", 0).unwrap();

        assert_eq!(list.get(&key1).unwrap(), Some(b"value1".to_vec()));
        assert_eq!(list.get(&key2).unwrap(), Some(b"value2".to_vec()));
        assert_eq!(list.get(&key3).unwrap(), Some(b"value3".to_vec()));
    }

    #[test]
    fn test_large_value() {
        let list = new_test_list();

        let key = b"key";
        let large_value: Vec<u8> = (0..10000).map(|i| (i % 256) as u8).collect();

        list.put(key, &large_value, 0).unwrap();
        assert_eq!(list.get(key).unwrap(), Some(large_value));
    }

    #[test]
    fn test_ordering() {
        let list = new_test_list();

        // Insert in random order
        list.put(b"charlie", b"3", 0).unwrap();
        list.put(b"alpha", b"1", 0).unwrap();
        list.put(b"delta", b"4", 0).unwrap();
        list.put(b"bravo", b"2", 0).unwrap();

        // Verify min/max respect ordering
        assert_eq!(list.min_key(), Some(b"alpha".to_vec()));
        assert_eq!(list.max_key(), Some(b"delta".to_vec()));
    }

    #[test]
    fn test_get_full() {
        let list = new_test_list();

        list.put(b"key", b"value", 0).unwrap();
        let (value, ttl, deleted) = list.get_full(b"key").unwrap();
        assert_eq!(value, Some(b"value".to_vec()));
        assert_eq!(ttl, 0);
        assert!(!deleted);

        list.delete(b"key").unwrap();
        let (value, _ttl, deleted) = list.get_full(b"key").unwrap();
        assert_eq!(value, None);
        assert!(deleted);
    }

    #[test]
    fn test_random_level_distribution() {
        let list = new_test_list();
        let mut level_counts = vec![0usize; list.max_level + 1];

        // Generate many random levels
        for _ in 0..10000 {
            let level = list.random_level();
            assert!(level <= list.max_level);
            level_counts[level] += 1;
        }

        // Level 0 should be most common (about 50%)
        // Each subsequent level should be roughly half as common
        assert!(level_counts[0] > 4000); // Should be around 5000

        // Higher levels should be progressively less common
        for i in 1..=4 {
            assert!(
                level_counts[i] < level_counts[i - 1],
                "Level {} count ({}) should be less than level {} count ({})",
                i,
                level_counts[i],
                i - 1,
                level_counts[i - 1]
            );
        }
    }

    #[test]
    fn test_concurrent_reads() {
        use std::sync::Arc;
        use std::thread;

        let list = Arc::new(new_test_list());

        // Insert some data
        for i in 0..100 {
            let key = format!("key{:03}", i);
            let value = format!("value{:03}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        // Spawn multiple reader threads
        let mut handles = vec![];
        for _ in 0..4 {
            let list_clone = Arc::clone(&list);
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    for i in 0..100 {
                        let key = format!("key{:03}", i);
                        let expected = format!("value{:03}", i);
                        let result = list_clone.get(key.as_bytes()).unwrap();
                        assert_eq!(result, Some(expected.into_bytes()));
                    }
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }
    }

    // ========================================================================
    // Iterator Tests
    // ========================================================================

    #[test]
    fn test_iter_basic() {
        let list = new_test_list();

        list.put(b"key1", b"value1", 0).unwrap();
        list.put(b"key2", b"value2", 0).unwrap();
        list.put(b"key3", b"value3", 0).unwrap();

        let mut iter = SkipListIter::new(&list);
        assert!(iter.valid());

        // Should iterate in sorted order
        assert_eq!(iter.key(), Some(b"key1".as_ref()));
        assert!(iter.next());
        assert_eq!(iter.key(), Some(b"key2".as_ref()));
        assert!(iter.next());
        assert_eq!(iter.key(), Some(b"key3".as_ref()));
        assert!(!iter.next()); // No more elements
    }

    #[test]
    fn test_iter_empty_list() {
        let list = new_test_list();

        let iter = SkipListIter::new(&list);
        assert!(!iter.valid());
        assert!(!iter.has_next());
    }

    #[test]
    fn test_iter_goto_first_last() {
        let list = new_test_list();

        list.put(b"aaa", b"1", 0).unwrap();
        list.put(b"bbb", b"2", 0).unwrap();
        list.put(b"ccc", b"3", 0).unwrap();

        let mut iter = SkipListIter::new(&list);

        // Go to last
        assert!(iter.goto_last());
        assert_eq!(iter.key(), Some(b"ccc".as_ref()));
        assert!(!iter.has_next());
        assert!(iter.has_prev());

        // Go to first
        assert!(iter.goto_first());
        assert_eq!(iter.key(), Some(b"aaa".as_ref()));
        assert!(!iter.has_prev());
        assert!(iter.has_next());
    }

    #[test]
    fn test_iter_prev() {
        let list = new_test_list();

        list.put(b"key1", b"value1", 0).unwrap();
        list.put(b"key2", b"value2", 0).unwrap();
        list.put(b"key3", b"value3", 0).unwrap();

        let mut iter = SkipListIter::new(&list);
        assert!(iter.goto_last());
        assert_eq!(iter.key(), Some(b"key3".as_ref()));

        assert!(iter.prev());
        assert_eq!(iter.key(), Some(b"key2".as_ref()));

        assert!(iter.prev());
        assert_eq!(iter.key(), Some(b"key1".as_ref()));

        assert!(!iter.prev()); // At start
    }

    #[test]
    fn test_iter_seek() {
        let list = new_test_list();

        // Insert keys 00, 10, 20, ..., 90
        for i in (0..=90).step_by(10) {
            let key = format!("key_{:02}", i);
            let value = format!("value_{:02}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        let mut iter = SkipListIter::new(&list);

        // Seek to exact key "key_50"
        assert!(iter.seek(b"key_50"));
        assert!(iter.next()); // Move to >= target
        assert_eq!(iter.key(), Some(b"key_50".as_ref()));

        // Seek to non-existent key "key_55" (should find next: key_60)
        assert!(iter.seek(b"key_55"));
        assert!(iter.next());
        assert_eq!(iter.key(), Some(b"key_60".as_ref()));

        // Seek to key before all keys
        assert!(iter.seek(b"key_"));
        assert!(iter.next());
        assert_eq!(iter.key(), Some(b"key_00".as_ref()));
    }

    #[test]
    fn test_iter_seek_for_prev() {
        let list = new_test_list();

        // Insert keys 00, 10, 20, ..., 90
        for i in (0..=90).step_by(10) {
            let key = format!("key_{:02}", i);
            let value = format!("value_{:02}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        let mut iter = SkipListIter::new(&list);

        // Seek for prev to exact key "key_50"
        assert!(iter.seek_for_prev(b"key_50"));
        assert_eq!(iter.key(), Some(b"key_50".as_ref()));

        // Seek for prev to non-existent key "key_55" (should find key_50)
        assert!(iter.seek_for_prev(b"key_55"));
        assert_eq!(iter.key(), Some(b"key_50".as_ref()));

        // Seek for prev to key after all keys
        assert!(iter.seek_for_prev(b"key_99"));
        assert_eq!(iter.key(), Some(b"key_90".as_ref()));
    }

    #[test]
    fn test_iter_get() {
        let list = new_test_list();

        list.put(b"key", b"value", 0).unwrap();

        let iter = SkipListIter::new(&list);
        let (key, value, ttl, deleted) = iter.get().unwrap();

        assert_eq!(key, b"key".to_vec());
        assert_eq!(value, Some(b"value".to_vec()));
        assert_eq!(ttl, 0);
        assert!(!deleted);
    }

    #[test]
    fn test_iter_get_with_deletes() {
        let list = new_test_list();

        list.put(b"key1", b"value1", 0).unwrap();
        list.put(b"key2", b"value2", 0).unwrap();
        list.put(b"key3", b"value3", 0).unwrap();
        list.delete(b"key2").unwrap();

        let mut iter = SkipListIter::new(&list);

        // key1: not deleted
        let (key, value, _ttl, deleted) = iter.get().unwrap();
        assert_eq!(key, b"key1".to_vec());
        assert_eq!(value, Some(b"value1".to_vec()));
        assert!(!deleted);

        // key2: deleted
        iter.next();
        let (key, value, _ttl, deleted) = iter.get().unwrap();
        assert_eq!(key, b"key2".to_vec());
        assert!(value.is_none());
        assert!(deleted);

        // key3: not deleted
        iter.next();
        let (key, value, _ttl, deleted) = iter.get().unwrap();
        assert_eq!(key, b"key3".to_vec());
        assert_eq!(value, Some(b"value3".to_vec()));
        assert!(!deleted);
    }

    #[test]
    fn test_iter_count_with_deletes() {
        let list = new_test_list();

        // Insert 50 keys
        for i in 0..50 {
            let key = format!("key_{:03}", i);
            let value = format!("value_{}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        // Delete keys 10-19
        for i in 10..20 {
            let key = format!("key_{:03}", i);
            list.delete(key.as_bytes()).unwrap();
        }

        // Iterate and count
        let mut iter = SkipListIter::new(&list);
        let mut total_count = 0;
        let mut deleted_count = 0;
        let mut active_count = 0;

        while iter.valid() {
            let (_, _, _, deleted) = iter.get().unwrap();
            total_count += 1;
            if deleted {
                deleted_count += 1;
            } else {
                active_count += 1;
            }
            iter.next();
        }

        assert_eq!(total_count, 50);
        assert_eq!(deleted_count, 10);
        assert_eq!(active_count, 40);
    }

    #[test]
    fn test_iter_at_start_end() {
        let list = new_test_list();

        list.put(b"key1", b"value1", 0).unwrap();
        list.put(b"key2", b"value2", 0).unwrap();

        let mut iter = SkipListIter::new(&list);

        // At start
        assert!(iter.at_start());
        assert!(!iter.at_end());

        // Move to end
        iter.next();
        assert!(!iter.at_start());
        assert!(!iter.at_end());

        iter.next();
        assert!(iter.at_end());
    }

    // ========================================================================
    // Concurrent Write Tests
    // ========================================================================

    #[test]
    fn test_concurrent_read_write() {
        use std::sync::Arc;
        use std::thread;

        let list = Arc::new(new_test_list());

        // Pre-populate
        for i in 0..10 {
            let key = format!("key{}", i);
            let value = format!("initial_value{}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        let num_readers = 4;
        let num_writers = 2;
        let ops_per_thread = 1000;

        let mut handles = vec![];

        // Spawn readers
        for _ in 0..num_readers {
            let list_clone = Arc::clone(&list);
            handles.push(thread::spawn(move || {
                let mut reads = 0;
                for _ in 0..ops_per_thread {
                    for i in 0..10 {
                        let key = format!("key{}", i);
                        if list_clone.get(key.as_bytes()).is_ok() {
                            reads += 1;
                        }
                    }
                }
                reads
            }));
        }

        // Spawn writers
        for t in 0..num_writers {
            let list_clone = Arc::clone(&list);
            handles.push(thread::spawn(move || {
                let mut writes = 0;
                for i in 0..ops_per_thread {
                    let key = format!("key{}", i % 10);
                    let value = format!("thread{}_value{}", t, i);
                    if list_clone.put(key.as_bytes(), value.as_bytes(), 0).is_ok() {
                        writes += 1;
                    }
                }
                writes
            }));
        }

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        // Verify reads completed
        let total_reads: i32 = results[..num_readers].iter().sum();
        assert_eq!(total_reads, (num_readers as i32) * ops_per_thread * 10);

        // Verify writes completed
        let total_writes: i32 = results[num_readers..].iter().sum();
        assert_eq!(total_writes, (num_writers as i32) * ops_per_thread);
    }

    #[test]
    fn test_lockfree_stress() {
        use std::sync::Arc;
        use std::thread;

        let list = Arc::new(new_test_list());
        let num_writers = 8;
        let ops_per_thread = 1000;

        let mut handles = vec![];

        for t in 0..num_writers {
            let list_clone = Arc::clone(&list);
            handles.push(thread::spawn(move || {
                let mut writes = 0;
                for i in 0..ops_per_thread {
                    // Use overlapping keys to maximize contention
                    let key_id = i % 100;
                    let key = format!("key{}", key_id);
                    let value = format!("t{}_v{}", t, i);

                    if list_clone.put(key.as_bytes(), value.as_bytes(), 0).is_ok() {
                        writes += 1;
                    }
                }
                writes
            }));
        }

        let total_writes: i32 = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total_writes, (num_writers as i32) * ops_per_thread);

        // Verify all keys exist
        let mut keys_found = 0;
        for i in 0..100 {
            let key = format!("key{}", i);
            if list.get(key.as_bytes()).unwrap().is_some() {
                keys_found += 1;
            }
        }
        assert_eq!(keys_found, 100);
    }

    #[test]
    fn test_delete_existing_keys() {
        let list = new_test_list();

        // Insert 100 keys
        for i in 0..100 {
            let key = format!("key_{}", i);
            let value = format!("value_{}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }
        assert_eq!(list.count(), 100);

        // Delete every other key
        for i in (0..100).step_by(2) {
            let key = format!("key_{}", i);
            list.delete(key.as_bytes()).unwrap();
        }

        // Verify deleted keys return deleted flag
        for i in 0..100 {
            let key = format!("key_{}", i);
            let (_, _, deleted) = list.get_full(key.as_bytes()).unwrap();
            if i % 2 == 0 {
                assert!(deleted, "key_{} should be deleted", i);
            } else {
                assert!(!deleted, "key_{} should not be deleted", i);
            }
        }
    }

    #[test]
    fn test_delete_and_reinsert() {
        let list = new_test_list();

        list.put(b"key", b"value1", 0).unwrap();
        assert_eq!(list.get(b"key").unwrap(), Some(b"value1".to_vec()));

        list.delete(b"key").unwrap();
        assert_eq!(list.get(b"key").unwrap(), None);

        // Re-insert with new value
        list.put(b"key", b"value2", 0).unwrap();
        assert_eq!(list.get(b"key").unwrap(), Some(b"value2".to_vec()));
    }

    #[test]
    fn test_version_chain_mvcc() {
        let list = new_test_list();

        // Insert with sequence numbers
        list.put_with_seq(b"key", b"v1", 0, 1, false).unwrap();
        list.put_with_seq(b"key", b"v2", 0, 2, false).unwrap();
        list.put_with_seq(b"key", b"v3", 0, 3, false).unwrap();

        // Get latest (seq=0 means latest)
        let (value, _, _, seq) = list.get_with_seq(b"key", 0).unwrap();
        assert_eq!(value, Some(b"v3".to_vec()));
        assert_eq!(seq, 3);

        // Get version at seq=2
        let (value, _, _, seq) = list.get_with_seq(b"key", 2).unwrap();
        assert_eq!(value, Some(b"v2".to_vec()));
        assert_eq!(seq, 2);

        // Get version at seq=1
        let (value, _, _, seq) = list.get_with_seq(b"key", 1).unwrap();
        assert_eq!(value, Some(b"v1".to_vec()));
        assert_eq!(seq, 1);
    }

    #[test]
    fn test_update_patterns() {
        let list = new_test_list();

        // Write version 1 for 50 keys
        for i in 0..50 {
            let key = format!("update_key_{}", i);
            let value = format!("version_1_value_{}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }
        assert_eq!(list.count(), 50);

        // Update same keys multiple times
        for version in 2..=5 {
            for i in 0..50 {
                let key = format!("update_key_{}", i);
                let value = format!("version_{}_value_{}", version, i);
                list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
            }
            // Count should stay at 50 (updates, not new inserts)
            assert_eq!(list.count(), 50);
        }

        // Verify all keys return version 5
        for i in 0..50 {
            let key = format!("update_key_{}", i);
            let expected = format!("version_5_value_{}", i);
            assert_eq!(
                list.get(key.as_bytes()).unwrap(),
                Some(expected.into_bytes())
            );
        }
    }

    #[test]
    fn test_reverse_comparator() {
        use crate::comparator::reverse_memcmp;

        // Create a skip list with reverse comparator
        let reverse_comparator = Comparator::new("reverse", reverse_memcmp);
        let list = SkipList::new(16, 0.5, reverse_comparator);

        // Insert keys 0-9
        for i in 0..10 {
            let key = format!("key_{:03}", i);
            let value = format!("value_{:03}", i);
            list.put(key.as_bytes(), value.as_bytes(), 0).unwrap();
        }

        // Iterate forward - should get keys in reverse order (9, 8, 7, ..., 0)
        let mut iter = SkipListIter::new(&list);
        let mut expected = 9i32;

        while iter.valid() {
            let expected_key = format!("key_{:03}", expected);
            assert_eq!(
                iter.key(),
                Some(expected_key.as_bytes() as &[u8]),
                "Expected key_{:03}, got {:?}",
                expected,
                iter.key().map(|k| String::from_utf8_lossy(k))
            );
            expected -= 1;
            iter.next();
        }

        assert_eq!(expected, -1); // Should have iterated through all 10 keys
    }

    #[test]
    fn test_iter_get_with_seq() {
        let list = new_test_list();

        list.put_with_seq(b"key", b"value", 0, 42, false).unwrap();

        let iter = SkipListIter::new(&list);
        let (key, value, ttl, deleted, seq) = iter.get_with_seq().unwrap();

        assert_eq!(key, b"key".to_vec());
        assert_eq!(value, Some(b"value".to_vec()));
        assert_eq!(ttl, 0);
        assert!(!deleted);
        assert_eq!(seq, 42);
    }
}
