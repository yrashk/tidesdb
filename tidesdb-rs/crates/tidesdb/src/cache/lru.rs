//! Lock-free LRU cache with epoch-based reclamation
//!
//! This module implements a concurrent LRU cache using:
//! - Hash table with separate chaining for O(1) lookup
//! - Clock algorithm for LRU approximation
//! - crossbeam-epoch for safe memory reclamation
//! - Atomic reference counting for entries

use crossbeam_epoch::{self as epoch, Atomic, Guard, Owned, Shared};
use parking_lot::{Mutex, MutexGuard};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use xxhash_rust::xxh64::xxh64;

/// Entry states for lock-free operations
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EntryState {
    /// Entry is active and valid
    Active = 0,
    /// Entry marked for deletion
    Deleted = 1,
    /// Entry is being updated
    Updating = 2,
}

impl From<u8> for EntryState {
    fn from(v: u8) -> Self {
        match v {
            0 => EntryState::Active,
            1 => EntryState::Deleted,
            2 => EntryState::Updating,
            _ => EntryState::Active,
        }
    }
}

/// Eviction callback function type
pub type EvictCallback<V> = Arc<dyn Fn(&str, &V) + Send + Sync>;

/// A single entry in the LRU cache
pub struct LruEntry<V> {
    /// The key string
    pub key: String,
    /// The value (wrapped in Option for safe extraction)
    value: Mutex<Option<V>>,
    /// Eviction callback for this entry
    evict_cb: Option<EvictCallback<V>>,
    /// Atomic counter for LRU approximation (clock algorithm)
    access_count: AtomicU64,
    /// Atomic state for lock-free deletion
    state: AtomicU32,
    /// Atomic reference count for safe memory reclamation
    ref_count: AtomicU32,
    /// Atomic pointer to next entry in hash chain
    hash_next: Atomic<LruEntry<V>>,
}

impl<V> LruEntry<V> {
    fn new(key: String, value: V, evict_cb: Option<EvictCallback<V>>) -> Self {
        Self {
            key,
            value: Mutex::new(Some(value)),
            evict_cb,
            access_count: AtomicU64::new(1),
            state: AtomicU32::new(EntryState::Active as u32),
            ref_count: AtomicU32::new(1),
            hash_next: Atomic::null(),
        }
    }

    fn state(&self) -> EntryState {
        EntryState::from(self.state.load(Ordering::Acquire) as u8)
    }

    fn set_state(&self, state: EntryState) {
        self.state.store(state as u32, Ordering::Release);
    }

    fn compare_exchange_state(&self, current: EntryState, new: EntryState) -> bool {
        self.state
            .compare_exchange(
                current as u32,
                new as u32,
                Ordering::AcqRel,
                Ordering::Relaxed,
            )
            .is_ok()
    }

    /// Try to acquire a reference. Returns true if successful.
    fn try_acquire(&self) -> bool {
        let mut old_ref = self.ref_count.load(Ordering::Acquire);
        loop {
            if old_ref == 0 {
                return false;
            }
            match self.ref_count.compare_exchange_weak(
                old_ref,
                old_ref + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(x) => old_ref = x,
            }
        }
    }

    /// Release a reference. Returns true if this was the last reference.
    fn release(&self) -> bool {
        let old_ref = self.ref_count.fetch_sub(1, Ordering::AcqRel);
        old_ref == 1
    }

    fn increment_access(&self) {
        self.access_count.fetch_add(1, Ordering::Relaxed);
    }

    fn decrement_access(&self) {
        self.access_count.fetch_sub(1, Ordering::Relaxed);
    }

    fn access_count(&self) -> u64 {
        self.access_count.load(Ordering::Relaxed)
    }

    fn take_value(&self) -> Option<V> {
        self.value.lock().take()
    }

    fn get_value(&self) -> Option<MutexGuard<'_, Option<V>>> {
        let guard = self.value.lock();
        if guard.is_some() {
            Some(guard)
        } else {
            None
        }
    }

    fn set_value(&self, value: V) -> Option<V> {
        let mut guard = self.value.lock();
        guard.replace(value)
    }
}

/// Hash function for keys using xxhash
fn hash_key(key: &str, table_size: usize) -> usize {
    let hash = xxh64(key.as_bytes(), 0);
    (hash as usize) % table_size
}

/// Lock-free LRU cache using clock algorithm for eviction
pub struct LruCache<V> {
    /// Maximum number of entries
    capacity: usize,
    /// Current number of entries
    size: AtomicUsize,
    /// Hash table with atomic bucket heads
    table: Vec<Atomic<LruEntry<V>>>,
    /// Hash table size
    table_size: usize,
    /// Clock hand index for clock algorithm sweep
    clock_hand: AtomicUsize,
    /// Array of entry pointers for clock algorithm
    entries: Vec<Atomic<LruEntry<V>>>,
    /// Global access counter
    _global_clock: AtomicU64,
}

impl<V: Send + Sync + 'static> LruCache<V> {
    /// Creates a new lock-free LRU cache with the specified capacity
    pub fn new(capacity: usize) -> Option<Self> {
        if capacity == 0 {
            return None;
        }

        let table_size = capacity * 2;

        let mut table = Vec::with_capacity(table_size);
        for _ in 0..table_size {
            table.push(Atomic::null());
        }

        let mut entries = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            entries.push(Atomic::null());
        }

        Some(Self {
            capacity,
            size: AtomicUsize::new(0),
            table,
            table_size,
            clock_hand: AtomicUsize::new(0),
            entries,
            _global_clock: AtomicU64::new(0),
        })
    }

    /// Returns the current number of entries in the cache
    pub fn size(&self) -> usize {
        self.size.load(Ordering::Relaxed)
    }

    /// Returns the maximum capacity of the cache
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Find an entry in the hash table
    fn find_entry<'g>(&self, key: &str, guard: &'g Guard) -> Option<Shared<'g, LruEntry<V>>> {
        let index = hash_key(key, self.table_size);
        let mut restart_count = 0;
        const MAX_RESTARTS: i32 = 100;

        'restart: loop {
            if restart_count > MAX_RESTARTS {
                return None;
            }
            restart_count += 1;

            let mut entry = self.table[index].load(Ordering::Acquire, guard);

            while !entry.is_null() {
                let entry_ref = unsafe { entry.deref() };

                // Check if entry is being deleted
                if entry_ref.state() == EntryState::Deleted {
                    entry = entry_ref.hash_next.load(Ordering::Acquire, guard);
                    continue;
                }

                // Try to acquire a reference
                if !entry_ref.try_acquire() {
                    continue 'restart;
                }

                // Check if entry is still active after acquiring
                if entry_ref.state() == EntryState::Active && entry_ref.key == key {
                    // Found it - return with reference held
                    return Some(entry);
                }

                // Not our key or not active, release and continue
                entry_ref.release();
                entry = entry_ref.hash_next.load(Ordering::Acquire, guard);
            }

            return None;
        }
    }

    /// Find an empty slot in the entries array
    fn find_slot(&self, guard: &Guard) -> Option<usize> {
        for i in 0..self.capacity {
            let entry = self.entries[i].load(Ordering::Relaxed, guard);
            if entry.is_null() {
                return Some(i);
            }
        }
        None
    }

    /// Evict one entry using clock algorithm
    fn evict_one(&self, guard: &Guard) -> bool {
        let start_hand = self.clock_hand.load(Ordering::Relaxed);
        let mut hand = start_hand;
        let mut passes = 0;
        const MAX_PASSES: usize = 3;

        while passes < MAX_PASSES {
            let entry = self.entries[hand].load(Ordering::Acquire, guard);

            if !entry.is_null() {
                let entry_ref = unsafe { entry.deref() };

                // Try to acquire a reference before doing anything
                if !entry_ref.try_acquire() {
                    hand = (hand + 1) % self.capacity;
                    if hand == start_hand {
                        passes += 1;
                    }
                    continue;
                }

                if entry_ref.state() == EntryState::Active {
                    let access = entry_ref.access_count();

                    if access == 0 {
                        // Try to mark for deletion
                        if entry_ref.compare_exchange_state(EntryState::Active, EntryState::Deleted)
                        {
                            // Successfully marked for deletion

                            // Remove from entries array first
                            self.entries[hand].store(Shared::null(), Ordering::Release);

                            // Remove from hash table
                            let hash_idx = hash_key(&entry_ref.key, self.table_size);
                            self.remove_from_hash_chain(hash_idx, entry, guard);

                            // Decrement size
                            self.size.fetch_sub(1, Ordering::Relaxed);

                            // Advance clock hand
                            let next_hand = (hand + 1) % self.capacity;
                            self.clock_hand.store(next_hand, Ordering::Relaxed);

                            // Release our reference
                            entry_ref.release();

                            // Call eviction callback and schedule for deferred destruction
                            self.retire_entry(entry, true, guard);

                            return true;
                        }
                    } else {
                        // Decrement access count (give it another chance)
                        entry_ref.decrement_access();
                    }
                }

                entry_ref.release();
            }

            hand = (hand + 1) % self.capacity;
            if hand == start_hand {
                passes += 1;
            }
        }

        false
    }

    /// Remove entry from hash chain
    fn remove_from_hash_chain(&self, hash_idx: usize, target: Shared<LruEntry<V>>, guard: &Guard) {
        for _ in 0..100 {
            let head = self.table[hash_idx].load(Ordering::Acquire, guard);

            if head == target {
                // Entry is at head of chain
                let next = unsafe { target.deref() }
                    .hash_next
                    .load(Ordering::Relaxed, guard);
                if self.table[hash_idx]
                    .compare_exchange(head, next, Ordering::AcqRel, Ordering::Relaxed, guard)
                    .is_ok()
                {
                    return;
                }
            } else if !head.is_null() {
                // Search for entry in chain
                let mut prev = head;
                let mut curr = unsafe { head.deref() }
                    .hash_next
                    .load(Ordering::Acquire, guard);

                while !curr.is_null() && curr != target {
                    prev = curr;
                    curr = unsafe { curr.deref() }
                        .hash_next
                        .load(Ordering::Acquire, guard);
                }

                if curr == target {
                    let next = unsafe { target.deref() }
                        .hash_next
                        .load(Ordering::Relaxed, guard);
                    if unsafe { prev.deref() }
                        .hash_next
                        .compare_exchange(curr, next, Ordering::AcqRel, Ordering::Relaxed, guard)
                        .is_ok()
                    {
                        return;
                    }
                } else {
                    // Entry not in chain (already removed)
                    return;
                }
            } else {
                // Chain is empty
                return;
            }
        }
    }

    /// Retire an entry for deferred destruction
    fn retire_entry(&self, entry: Shared<LruEntry<V>>, call_evict: bool, guard: &Guard) {
        if entry.is_null() {
            return;
        }

        let entry_ref = unsafe { entry.deref() };

        // Call eviction callback if requested
        if call_evict {
            if let Some(value) = entry_ref.take_value() {
                if let Some(ref cb) = entry_ref.evict_cb {
                    cb(&entry_ref.key, &value);
                }
            }
        }

        // Schedule for deferred destruction
        unsafe {
            guard.defer_destroy(entry);
        }
    }

    /// Inserts or updates an entry in the cache
    /// Returns: 0 on new insertion, 1 on update, -1 on failure
    pub fn put(&self, key: &str, value: V, evict_cb: Option<EvictCallback<V>>) -> i32 {
        let guard = &epoch::pin();

        // Check if entry already exists
        if let Some(existing) = self.find_entry(key, guard) {
            let existing_ref = unsafe { existing.deref() };

            // Update existing entry
            let old_value = existing_ref.set_value(value);

            // Call eviction callback on old value
            if let Some(old_v) = old_value {
                if let Some(ref cb) = existing_ref.evict_cb {
                    cb(&existing_ref.key, &old_v);
                }
            }

            // Bump access count
            existing_ref.increment_access();

            // Release reference
            existing_ref.release();

            return 1; // updated
        }

        // Need to insert new entry
        let mut current_size = self.size.load(Ordering::Relaxed);
        while current_size >= self.capacity {
            if !self.evict_one(guard) {
                // Couldn't evict
                if let Some(ref cb) = evict_cb {
                    cb(key, &value);
                }
                return -1;
            }
            current_size = self.size.load(Ordering::Relaxed);
        }

        // Create new entry
        let entry = Owned::new(LruEntry::new(key.to_string(), value, evict_cb)).into_shared(guard);
        let entry_ref = unsafe { entry.deref() };

        // Find a slot in entries array
        let slot = match self.find_slot(guard) {
            Some(s) => s,
            None => {
                if !self.evict_one(guard) {
                    // Call callback and fail
                    if let Some(v) = entry_ref.take_value() {
                        if let Some(ref cb) = entry_ref.evict_cb {
                            cb(&entry_ref.key, &v);
                        }
                    }
                    unsafe {
                        guard.defer_destroy(entry);
                    }
                    return -1;
                }
                match self.find_slot(guard) {
                    Some(s) => s,
                    None => {
                        if let Some(v) = entry_ref.take_value() {
                            if let Some(ref cb) = entry_ref.evict_cb {
                                cb(&entry_ref.key, &v);
                            }
                        }
                        unsafe {
                            guard.defer_destroy(entry);
                        }
                        return -1;
                    }
                }
            }
        };

        // Add to entries array first
        if self.entries[slot]
            .compare_exchange(
                Shared::null(),
                entry,
                Ordering::AcqRel,
                Ordering::Relaxed,
                guard,
            )
            .is_err()
        {
            // Slot was taken, try to find another
            if let Some(new_slot) = self.find_slot(guard) {
                if self.entries[new_slot]
                    .compare_exchange(
                        Shared::null(),
                        entry,
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                        guard,
                    )
                    .is_err()
                {
                    if let Some(v) = entry_ref.take_value() {
                        if let Some(ref cb) = entry_ref.evict_cb {
                            cb(&entry_ref.key, &v);
                        }
                    }
                    unsafe {
                        guard.defer_destroy(entry);
                    }
                    return -1;
                }
            } else {
                if let Some(v) = entry_ref.take_value() {
                    if let Some(ref cb) = entry_ref.evict_cb {
                        cb(&entry_ref.key, &v);
                    }
                }
                unsafe {
                    guard.defer_destroy(entry);
                }
                return -1;
            }
        }

        // Add to hash table
        let hash_idx = hash_key(key, self.table_size);
        loop {
            let head = self.table[hash_idx].load(Ordering::Acquire, guard);
            entry_ref.hash_next.store(head, Ordering::Relaxed);
            if self.table[hash_idx]
                .compare_exchange_weak(head, entry, Ordering::Release, Ordering::Relaxed, guard)
                .is_ok()
            {
                break;
            }
        }

        self.size.fetch_add(1, Ordering::Relaxed);

        // Check for duplicates that may have been inserted concurrently
        let mut curr = self.table[hash_idx].load(Ordering::Acquire, guard);
        while !curr.is_null() {
            let curr_ref = unsafe { curr.deref() };
            if curr != entry && curr_ref.key == key {
                // Found a duplicate
                if curr_ref.try_acquire() {
                    if curr_ref.state() == EntryState::Active {
                        // There's an active duplicate, remove our entry
                        entry_ref.set_state(EntryState::Deleted);

                        // Remove our entry from hash chain
                        self.remove_from_hash_chain(hash_idx, entry, guard);

                        // Remove from entries array
                        for i in 0..self.capacity {
                            let e = self.entries[i].load(Ordering::Relaxed, guard);
                            if e == entry {
                                self.entries[i].store(Shared::null(), Ordering::Release);
                                break;
                            }
                        }

                        self.size.fetch_sub(1, Ordering::Relaxed);

                        // Extract our value and call callback
                        if let Some(v) = entry_ref.take_value() {
                            if let Some(ref cb) = entry_ref.evict_cb {
                                cb(&entry_ref.key, &v);
                            }
                        }

                        // Bump access count on existing entry
                        curr_ref.increment_access();

                        curr_ref.release();
                        entry_ref.release();

                        // Retire our entry
                        unsafe {
                            guard.defer_destroy(entry);
                        }

                        return 1; // updated existing
                    }
                    curr_ref.release();
                }
            }
            curr = curr_ref.hash_next.load(Ordering::Acquire, guard);
        }

        0 // inserted
    }

    /// Retrieves a value from the cache
    pub fn get<F, R>(&self, key: &str, f: F) -> Option<R>
    where
        F: FnOnce(&V) -> R,
    {
        let guard = &epoch::pin();

        let entry = self.find_entry(key, guard)?;
        let entry_ref = unsafe { entry.deref() };

        // Bump access count
        entry_ref.increment_access();

        // Get value under lock
        let result = {
            let guard_opt = entry_ref.get_value();
            guard_opt.map(|g| f(g.as_ref().unwrap()))
        };

        entry_ref.release();

        result
    }

    /// Retrieves and copies a value from the cache
    pub fn get_copy<F>(&self, key: &str, copy_fn: F) -> Option<V>
    where
        F: FnOnce(&V) -> V,
    {
        self.get(key, copy_fn)
    }

    /// Removes an entry from the cache
    /// Returns: 0 on success, -1 if not found
    pub fn remove(&self, key: &str) -> i32 {
        let guard = &epoch::pin();

        let entry = match self.find_entry(key, guard) {
            Some(e) => e,
            None => return -1,
        };

        let entry_ref = unsafe { entry.deref() };

        // Try to mark for deletion
        if !entry_ref.compare_exchange_state(EntryState::Active, EntryState::Deleted) {
            // Already being deleted or updated
            entry_ref.release();
            return -1;
        }

        // Remove from entries array first
        for i in 0..self.capacity {
            let e = self.entries[i].load(Ordering::Relaxed, guard);
            if e == entry {
                self.entries[i].store(Shared::null(), Ordering::Release);
                break;
            }
        }

        // Remove from hash table
        let hash_idx = hash_key(key, self.table_size);
        self.remove_from_hash_chain(hash_idx, entry, guard);

        self.size.fetch_sub(1, Ordering::Relaxed);

        // Release our reference (from find)
        entry_ref.release();

        // Retire the entry (will call eviction callback)
        self.retire_entry(entry, true, guard);

        0
    }

    /// Removes all entries from the cache, calling eviction callbacks
    /// Note: This is not lock-free and should only be called when no other threads are accessing
    pub fn clear(&self) {
        let guard = &epoch::pin();

        // Clear entries array
        for i in 0..self.capacity {
            self.entries[i].store(Shared::null(), Ordering::Release);
        }

        // Clear hash table and free entries
        for i in 0..self.table_size {
            let entry = self.table[i].swap(Shared::null(), Ordering::AcqRel, guard);
            let mut current = entry;

            while !current.is_null() {
                let current_ref = unsafe { current.deref() };
                let next = current_ref.hash_next.load(Ordering::Relaxed, guard);

                // Call eviction callback
                if let Some(value) = current_ref.take_value() {
                    if let Some(ref cb) = current_ref.evict_cb {
                        cb(&current_ref.key, &value);
                    }
                }

                unsafe {
                    guard.defer_destroy(current);
                }

                current = next;
            }
        }

        self.size.store(0, Ordering::Release);
        self.clock_hand.store(0, Ordering::Release);
    }

    /// Iterates over all entries in the cache
    /// Returns the number of entries visited
    pub fn foreach<F>(&self, mut callback: F) -> usize
    where
        F: FnMut(&str, &V) -> bool,
    {
        let guard = &epoch::pin();
        let mut count = 0;

        for i in 0..self.capacity {
            let entry = self.entries[i].load(Ordering::Acquire, guard);

            if !entry.is_null() {
                let entry_ref = unsafe { entry.deref() };

                if entry_ref.try_acquire() {
                    if entry_ref.state() == EntryState::Active {
                        if let Some(value_guard) = entry_ref.get_value() {
                            let should_continue = callback(&entry_ref.key, value_guard.as_ref().unwrap());
                            count += 1;
                            entry_ref.release();

                            if !should_continue {
                                break;
                            }
                        } else {
                            entry_ref.release();
                        }
                    } else {
                        entry_ref.release();
                    }
                }
            }
        }

        count
    }
}

impl<V> Drop for LruCache<V> {
    fn drop(&mut self) {
        // Clear entries array
        let guard = &epoch::pin();
        for i in 0..self.capacity {
            self.entries[i].store(Shared::null(), Ordering::Release);
        }

        // Clear hash table and free entries
        for i in 0..self.table_size {
            let entry = self.table[i].swap(Shared::null(), Ordering::AcqRel, guard);
            let mut current = entry;

            while !current.is_null() {
                let current_ref = unsafe { current.deref() };
                let next = current_ref.hash_next.load(Ordering::Relaxed, guard);

                // Note: We don't call eviction callbacks in Drop because we can't
                // require V: 'static here. Use clear() explicitly before drop if
                // you need callbacks to be called.
                unsafe {
                    guard.defer_destroy(current);
                }

                current = next;
            }
        }

        self.size.store(0, Ordering::Release);
        self.clock_hand.store(0, Ordering::Release);

        // Force epoch advancement to actually free memory
        guard.flush();
    }
}

// Ensure LruCache is thread-safe
unsafe impl<V: Send + Sync> Send for LruCache<V> {}
unsafe impl<V: Send + Sync> Sync for LruCache<V> {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicI32;
    use std::sync::Arc;
    use std::thread;

    #[test]
    fn test_new_free() {
        let cache: LruCache<i32> = LruCache::new(10).unwrap();
        assert_eq!(cache.capacity(), 10);
        assert_eq!(cache.size(), 0);
    }

    #[test]
    fn test_zero_capacity() {
        let cache: Option<LruCache<i32>> = LruCache::new(0);
        assert!(cache.is_none());
    }

    #[test]
    fn test_put_get() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        assert_eq!(cache.put("key1", 100, None), 0);
        assert_eq!(cache.put("key2", 200, None), 0);
        assert_eq!(cache.put("key3", 300, None), 0);

        assert_eq!(cache.size(), 3);

        assert_eq!(cache.get("key1", |v| *v), Some(100));
        assert_eq!(cache.get("key2", |v| *v), Some(200));
        assert_eq!(cache.get("key3", |v| *v), Some(300));
        assert_eq!(cache.get("nonexistent", |v| *v), None);
    }

    #[test]
    fn test_update() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        assert_eq!(cache.put("key1", 100, None), 0);
        assert_eq!(cache.size(), 1);

        assert_eq!(cache.get("key1", |v| *v), Some(100));

        // Update should return 1
        assert_eq!(cache.put("key1", 200, None), 1);
        assert_eq!(cache.size(), 1);

        assert_eq!(cache.get("key1", |v| *v), Some(200));
    }

    #[test]
    fn test_eviction() {
        let eviction_count = Arc::new(AtomicI32::new(0));
        let eviction_count_clone = eviction_count.clone();

        let cache: LruCache<i32> = LruCache::new(3).unwrap();

        let cb: EvictCallback<i32> = Arc::new(move |_key, _value| {
            eviction_count_clone.fetch_add(1, Ordering::SeqCst);
        });

        assert_eq!(cache.put("key1", 1, Some(cb.clone())), 0);
        assert_eq!(cache.put("key2", 2, Some(cb.clone())), 0);
        assert_eq!(cache.put("key3", 3, Some(cb.clone())), 0);

        assert_eq!(cache.size(), 3);
        assert_eq!(eviction_count.load(Ordering::SeqCst), 0);

        // Adding 4th item should evict one entry
        assert_eq!(cache.put("key4", 4, Some(cb)), 0);

        assert_eq!(cache.size(), 3);
        assert_eq!(eviction_count.load(Ordering::SeqCst), 1);

        // key4 should exist
        assert!(cache.get("key4", |v| *v).is_some());
    }

    #[test]
    fn test_get_updates_order() {
        let cache: LruCache<i32> = LruCache::new(3).unwrap();

        assert_eq!(cache.put("key1", 1, None), 0);
        assert_eq!(cache.put("key2", 2, None), 0);
        assert_eq!(cache.put("key3", 3, None), 0);

        // Access key1 multiple times to increase its access count
        for _ in 0..5 {
            assert!(cache.get("key1", |v| *v).is_some());
        }

        // Add key4 - key1 should NOT be evicted since it was recently accessed
        assert_eq!(cache.put("key4", 4, None), 0);

        // key1 should still exist
        assert!(cache.get("key1", |v| *v).is_some());

        // key4 should exist
        assert!(cache.get("key4", |v| *v).is_some());
    }

    #[test]
    fn test_remove() {
        let eviction_count = Arc::new(AtomicI32::new(0));
        let eviction_count_clone = eviction_count.clone();

        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        let cb: EvictCallback<i32> = Arc::new(move |_key, _value| {
            eviction_count_clone.fetch_add(1, Ordering::SeqCst);
        });

        assert_eq!(cache.put("key1", 1, Some(cb.clone())), 0);
        assert_eq!(cache.put("key2", 2, Some(cb.clone())), 0);
        assert_eq!(cache.put("key3", 3, Some(cb)), 0);

        assert_eq!(cache.size(), 3);

        assert_eq!(cache.remove("key2"), 0);
        assert_eq!(cache.size(), 2);
        assert_eq!(eviction_count.load(Ordering::SeqCst), 1);

        // key2 should be gone
        assert!(cache.get("key2", |v| *v).is_none());

        // key1 and key3 should still exist
        assert!(cache.get("key1", |v| *v).is_some());
        assert!(cache.get("key3", |v| *v).is_some());

        // removing non-existent key should fail
        assert_eq!(cache.remove("nonexistent"), -1);
    }

    #[test]
    fn test_clear() {
        let eviction_count = Arc::new(AtomicI32::new(0));
        let eviction_count_clone = eviction_count.clone();

        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        let cb: EvictCallback<i32> = Arc::new(move |_key, _value| {
            eviction_count_clone.fetch_add(1, Ordering::SeqCst);
        });

        assert_eq!(cache.put("key1", 1, Some(cb.clone())), 0);
        assert_eq!(cache.put("key2", 2, Some(cb.clone())), 0);
        assert_eq!(cache.put("key3", 3, Some(cb)), 0);

        assert_eq!(cache.size(), 3);

        cache.clear();

        assert_eq!(cache.size(), 0);
        assert_eq!(eviction_count.load(Ordering::SeqCst), 3);

        // all keys should be gone
        assert!(cache.get("key1", |v| *v).is_none());
        assert!(cache.get("key2", |v| *v).is_none());
        assert!(cache.get("key3", |v| *v).is_none());
    }

    #[test]
    fn test_foreach() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        assert_eq!(cache.put("key1", 1, None), 0);
        assert_eq!(cache.put("key2", 2, None), 0);
        assert_eq!(cache.put("key3", 3, None), 0);

        let mut count = 0;
        let visited = cache.foreach(|_key, _value| {
            count += 1;
            true // continue
        });

        assert_eq!(visited, 3);
        assert_eq!(count, 3);

        // Test early termination
        count = 0;
        let visited = cache.foreach(|_key, _value| {
            count += 1;
            count < 2 // stop after 2
        });

        assert_eq!(visited, 2);
        assert_eq!(count, 2);
    }

    #[test]
    fn test_long_keys() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        // 1KB key
        let long_key: String = std::iter::repeat('A').take(1024).collect();

        assert_eq!(cache.put(&long_key, 123, None), 0);
        assert_eq!(cache.get(&long_key, |v| *v), Some(123));
    }

    #[test]
    fn test_empty_key() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        assert_eq!(cache.put("", 1, None), 0);
        assert_eq!(cache.get("", |v| *v), Some(1));
    }

    #[test]
    fn test_hash_collisions() {
        let cache: LruCache<i32> = LruCache::new(100).unwrap();

        // Add many keys to test hash collision handling
        for i in 0..50 {
            let key = format!("key_{}", i);
            assert_eq!(cache.put(&key, i, None), 0);
        }

        // Verify all are retrievable
        for i in 0..50 {
            let key = format!("key_{}", i);
            assert_eq!(cache.get(&key, |v| *v), Some(i));
        }
    }

    #[test]
    fn test_edge_case_capacity_one() {
        let cache: LruCache<i32> = LruCache::new(1).unwrap();

        assert_eq!(cache.put("key1", 1, None), 0);
        assert_eq!(cache.size(), 1);

        assert_eq!(cache.put("key2", 2, None), 0);
        assert_eq!(cache.size(), 1);

        assert!(cache.get("key1", |v| *v).is_none());
        assert!(cache.get("key2", |v| *v).is_some());
    }

    #[test]
    fn test_concurrent_access() {
        let cache = Arc::new(LruCache::new(100).unwrap());
        let num_threads = 4;
        let ops_per_thread = 100;

        let mut handles = vec![];

        // Spawn writer threads
        for thread_id in 0..num_threads / 2 {
            let cache_clone = cache.clone();
            handles.push(thread::spawn(move || {
                for i in 0..ops_per_thread {
                    let key = format!("thread{}_{}", thread_id, i);
                    cache_clone.put(&key, thread_id * 1000 + i, None);
                }
            }));
        }

        // Spawn reader threads
        for thread_id in num_threads / 2..num_threads {
            let cache_clone = cache.clone();
            handles.push(thread::spawn(move || {
                for i in 0..ops_per_thread {
                    let key = format!("thread{}_{}", thread_id % 2, i % 50);
                    let _ = cache_clone.get(&key, |v| *v);
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // Cache should have at most 100 entries
        assert!(cache.size() <= 100);
    }

    #[test]
    fn test_get_copy() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        assert_eq!(cache.put("key1", 42, None), 0);

        let copy = cache.get_copy("key1", |v| *v);
        assert_eq!(copy, Some(42));

        // Test with non-existent key
        let copy = cache.get_copy("nonexistent", |v| *v);
        assert!(copy.is_none());
    }

    #[test]
    fn test_put_return_values() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        // First put should return 0 (new insertion)
        let result = cache.put("key1", 100, None);
        assert_eq!(result, 0);

        // Second put with same key should return 1 (update)
        let result = cache.put("key1", 200, None);
        assert_eq!(result, 1);

        // Verify value was updated
        assert_eq!(cache.get("key1", |v| *v), Some(200));

        // Size should still be 1
        assert_eq!(cache.size(), 1);
    }

    #[test]
    fn test_access_pattern_lru() {
        let cache: LruCache<i32> = LruCache::new(5).unwrap();

        // Fill cache
        for i in 0..5 {
            let key = format!("key{}", i);
            assert_eq!(cache.put(&key, i * 100, None), 0);
        }

        // Access key0 many times to make it "hot"
        for _ in 0..10 {
            assert!(cache.get("key0", |v| *v).is_some());
        }

        // Insert 5 more items, which should evict some of the original items
        for i in 5..10 {
            let key = format!("key{}", i);
            assert_eq!(cache.put(&key, i * 100, None), 0);
        }

        // key0 should still be in cache because it was frequently accessed
        assert!(cache.get("key0", |v| *v).is_some());
    }

    #[test]
    fn test_concurrent_same_key() {
        let cache = Arc::new(LruCache::new(100).unwrap());
        let shared_key = "shared_key";
        let num_threads = 10;

        let mut handles = vec![];

        for thread_id in 0..num_threads {
            let cache_clone = cache.clone();
            let key = shared_key.to_string();
            handles.push(thread::spawn(move || {
                cache_clone.put(&key, thread_id, None);
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // Should have exactly 1 entry with the shared key
        assert_eq!(cache.size(), 1);
        assert!(cache.get(shared_key, |v| *v).is_some());
    }
}
