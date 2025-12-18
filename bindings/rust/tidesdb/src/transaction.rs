//! Transaction API with ACID guarantees.
//!
//! # ACID Properties
//!
//! Transactions in TidesDB provide:
//! - **Atomicity**: All operations in a transaction succeed or fail together
//! - **Consistency**: The database remains in a valid state
//! - **Isolation**: Concurrent transactions don't interfere (level configurable)
//! - **Durability**: Committed changes survive crashes
//!
//! # Rust Concept: Consuming Methods
//!
//! Methods like `commit(self)` take ownership of `self`, consuming the transaction.
//! After calling `commit()`, you can't use the transaction anymore - the compiler
//! enforces this! This prevents bugs like double-commit or use-after-commit.
//!
//! # Rust Concept: Automatic Rollback
//!
//! If a transaction is dropped without being committed, it automatically rolls back.
//! This is implemented via the `Drop` trait - cleanup happens even on panic.

use std::marker::PhantomData;
use std::ptr::{self, NonNull};
use std::time::Duration;

#[cfg(feature = "serde")]
use bincode;

use tidesdb_sys::*;

use crate::column_family::ColumnFamily;
use crate::config::IsolationLevel;
use crate::db::Database;
use crate::error::{Error, ErrorKind, Result, check_err};
use crate::iterator::Iter;

/// A database transaction.
///
/// # Lifetime Parameter `'db`
///
/// The `'db` lifetime ties this transaction to its database. This ensures
/// you can't use a transaction after its database is closed.
///
/// # Thread Safety
///
/// Transactions are `Send` but NOT `Sync`. You can move a transaction to
/// another thread, but you can't share it between threads. Each thread
/// should have its own transaction.
///
/// # Automatic Cleanup
///
/// If dropped without committing, the transaction automatically rolls back.
/// This ensures uncommitted changes don't leak.
///
/// # Example
///
/// ```rust,ignore
/// let txn = db.begin_transaction()?;
///
/// // Put a key-value pair
/// txn.put(&cf, b"user:123", b"Alice", None)?;
///
/// // Commit makes changes permanent
/// txn.commit()?;
///
/// // txn is consumed - can't use it anymore
/// // txn.get(&cf, b"user:123");  // COMPILE ERROR
/// ```
pub struct Transaction<'db> {
    /// Raw pointer to the C transaction struct.
    handle: NonNull<tidesdb_txn_t>,

    /// Whether the transaction has been committed or rolled back.
    /// Used to decide whether to rollback in Drop.
    finished: bool,

    /// Phantom data for lifetime tracking.
    _db: PhantomData<&'db Database>,
}

impl<'db> Transaction<'db> {
    /// Begin a new transaction with default isolation level.
    pub(crate) fn begin(db: &'db Database) -> Result<Self> {
        let mut txn_ptr: *mut tidesdb_txn_t = ptr::null_mut();

        let result = unsafe { tidesdb_txn_begin(db.as_ptr(), &mut txn_ptr) };

        check_err!(result, "failed to begin transaction")?;

        let handle = NonNull::new(txn_ptr).ok_or_else(|| {
            Error::new(ErrorKind::Unknown).with_context("tidesdb_txn_begin returned null")
        })?;

        Ok(Transaction {
            handle,
            finished: false,
            _db: PhantomData,
        })
    }

    /// Begin a transaction with a specific isolation level.
    pub(crate) fn begin_with_isolation(
        db: &'db Database,
        isolation: IsolationLevel,
    ) -> Result<Self> {
        let mut txn_ptr: *mut tidesdb_txn_t = ptr::null_mut();

        let result = unsafe {
            tidesdb_txn_begin_with_isolation(db.as_ptr(), isolation.to_ffi(), &mut txn_ptr)
        };

        check_err!(result, "failed to begin transaction with isolation level")?;

        let handle = NonNull::new(txn_ptr).ok_or_else(|| {
            Error::new(ErrorKind::Unknown)
                .with_context("tidesdb_txn_begin_with_isolation returned null")
        })?;

        Ok(Transaction {
            handle,
            finished: false,
            _db: PhantomData,
        })
    }

    /// Store a key-value pair in a column family.
    ///
    /// # Arguments
    ///
    /// * `cf` - The column family to write to
    /// * `key` - The key (any byte slice)
    /// * `value` - The value (any byte slice)
    /// * `ttl` - Optional time-to-live (after which the key expires)
    ///
    /// # Rust Concept: Slice References `&[u8]`
    ///
    /// `&[u8]` is a "slice" - a reference to a contiguous sequence of bytes.
    /// It can come from:
    /// - Byte string literals: `b"hello"`
    /// - Vec: `&my_vec` or `&my_vec[..]`
    /// - Arrays: `&[1, 2, 3]`
    ///
    /// Slices are fat pointers: they contain both a pointer and a length.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// // Simple put
    /// txn.put(&cf, b"key", b"value", None)?;
    ///
    /// // With TTL (expires in 1 hour)
    /// txn.put(&cf, b"session:abc", b"data", Some(Duration::from_secs(3600)))?;
    /// ```
    pub fn put(
        &self,
        cf: &ColumnFamily<'db>,
        key: &[u8],
        value: &[u8],
        ttl: Option<Duration>,
    ) -> Result<()> {
        let ttl_secs = ttl.map(|d| d.as_secs() as i64).unwrap_or(0);

        let result = unsafe {
            tidesdb_txn_put(
                self.handle.as_ptr(),
                cf.as_ptr(),
                key.as_ptr(),
                key.len(),
                value.as_ptr(),
                value.len(),
                ttl_secs,
            )
        };

        check_err!(result, "put operation failed")
    }

    /// Get a value by key.
    ///
    /// Returns `Ok(None)` if the key doesn't exist.
    /// Returns `Err` on actual errors (I/O, corruption, etc.).
    ///
    /// # Rust Concept: Option vs Result
    ///
    /// - `Option<T>`: Represents "maybe a value" (Some or None)
    /// - `Result<T, E>`: Represents "success or failure"
    ///
    /// We return `Result<Option<Vec<u8>>>` because:
    /// - The outer Result handles actual errors (disk failure, etc.)
    /// - The inner Option handles "key not found" (which is not an error)
    ///
    /// # Memory Ownership
    ///
    /// The returned `Vec<u8>` owns its data. We copy from the C allocation
    /// into Rust-managed memory, then free the C allocation.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// match txn.get(&cf, b"user:123")? {
    ///     Some(value) => println!("Found: {:?}", value),
    ///     None => println!("Key not found"),
    /// }
    /// ```
    pub fn get(&self, cf: &ColumnFamily<'db>, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut value_ptr: *mut u8 = ptr::null_mut();
        let mut value_size: usize = 0;

        let result = unsafe {
            tidesdb_txn_get(
                self.handle.as_ptr(),
                cf.as_ptr(),
                key.as_ptr(),
                key.len(),
                &mut value_ptr,
                &mut value_size,
            )
        };

        // TDB_ERR_NOT_FOUND is not an error, just means key doesn't exist
        if result == TDB_ERR_NOT_FOUND {
            return Ok(None);
        }

        check_err!(result, "get operation failed")?;

        if value_ptr.is_null() {
            return Ok(None);
        }

        // Copy data to Rust-owned Vec and free C allocation
        let value = unsafe {
            let slice = std::slice::from_raw_parts(value_ptr, value_size);
            let owned = slice.to_vec();
            libc::free(value_ptr as *mut _);
            owned
        };

        Ok(Some(value))
    }

    /// Delete a key from a column family.
    ///
    /// Deleting a non-existent key is not an error - it's a no-op.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// txn.delete(&cf, b"user:123")?;
    /// ```
    pub fn delete(&self, cf: &ColumnFamily<'db>, key: &[u8]) -> Result<()> {
        let result = unsafe {
            tidesdb_txn_delete(self.handle.as_ptr(), cf.as_ptr(), key.as_ptr(), key.len())
        };

        check_err!(result, "delete operation failed")
    }

    /// Commit the transaction, making all changes durable.
    ///
    /// # Rust Concept: Consuming `self`
    ///
    /// This method takes `self` (not `&self`), which means it takes
    /// ownership of the transaction. After calling `commit()`, the
    /// transaction is consumed and cannot be used again.
    ///
    /// This prevents bugs like:
    /// - Double commit
    /// - Using a transaction after commit
    /// - Forgetting to commit (if you don't call it, Drop will rollback)
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - A transaction conflict occurred (at higher isolation levels)
    /// - Disk I/O failed
    /// - The database is closed
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let txn = db.begin_transaction()?;
    /// txn.put(&cf, b"key", b"value", None)?;
    /// txn.commit()?;  // Transaction is consumed here
    /// // txn.put(&cf, b"key2", b"value2", None)?;  // COMPILE ERROR!
    /// ```
    pub fn commit(mut self) -> Result<()> {
        let result = unsafe { tidesdb_txn_commit(self.handle.as_ptr()) };

        // Mark as finished BEFORE checking error to prevent double-free
        self.finished = true;

        check_err!(result, "commit failed")
        // Transaction is dropped here, but won't rollback since finished=true
    }

    /// Explicitly roll back the transaction, discarding all changes.
    ///
    /// Like `commit()`, this consumes the transaction.
    ///
    /// # When to Use
    ///
    /// Usually you don't need to call this explicitly - if a transaction
    /// is dropped without committing, it automatically rolls back.
    ///
    /// Use explicit rollback when:
    /// - You want to handle rollback errors
    /// - You want to make the intent clear in code
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let txn = db.begin_transaction()?;
    /// txn.put(&cf, b"key", b"value", None)?;
    ///
    /// if some_condition {
    ///     txn.rollback()?;  // Explicitly discard changes
    /// } else {
    ///     txn.commit()?;
    /// }
    /// ```
    pub fn rollback(mut self) -> Result<()> {
        let result = unsafe { tidesdb_txn_rollback(self.handle.as_ptr()) };

        self.finished = true;

        check_err!(result, "rollback failed")
    }

    /// Create an iterator over a column family.
    ///
    /// # Lifetime Relationship
    ///
    /// The iterator borrows from the transaction (`&'txn self`), which
    /// borrows from the database (`'db`). This creates a chain:
    ///
    /// ```text
    /// Database<'static> -> Transaction<'db> -> Iter<'txn, 'db>
    /// ```
    ///
    /// The compiler ensures you can't:
    /// - Use the iterator after dropping the transaction
    /// - Commit the transaction while an iterator exists
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let txn = db.begin_transaction()?;
    /// let mut iter = txn.iter(&cf)?;
    ///
    /// iter.seek_to_first()?;
    /// while iter.valid() {
    ///     let key = iter.key()?;
    ///     let value = iter.value()?;
    ///     println!("{:?} = {:?}", key, value);
    ///     iter.next()?;
    /// }
    ///
    /// drop(iter);  // Must drop iterator before committing
    /// txn.commit()?;
    /// ```
    pub fn iter<'txn>(&'txn self, cf: &ColumnFamily<'db>) -> Result<Iter<'txn, 'db>> {
        Iter::new(self, cf)
    }

    /// Get raw pointer for internal use.
    pub(crate) fn as_ptr(&self) -> *mut tidesdb_txn_t {
        self.handle.as_ptr()
    }

    // =========================================================================
    // Serde-based typed methods (feature-gated)
    // =========================================================================

    /// Store a typed key-value pair, serializing with bincode.
    ///
    /// # Feature
    ///
    /// This method is only available with the `serde` feature enabled.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use serde::{Serialize, Deserialize};
    ///
    /// #[derive(Serialize, Deserialize)]
    /// struct User { name: String, age: u32 }
    ///
    /// let user = User { name: "Alice".into(), age: 30 };
    /// txn.put_typed(&cf, &"user:1", &user, None)?;
    /// ```
    #[cfg(feature = "serde")]
    pub fn put_typed<K, V>(
        &self,
        cf: &ColumnFamily<'db>,
        key: &K,
        value: &V,
        ttl: Option<Duration>,
    ) -> Result<()>
    where
        K: serde::Serialize,
        V: serde::Serialize,
    {
        let key_bytes = bincode::serialize(key).map_err(|e| {
            Error::new(ErrorKind::InvalidArgument)
                .with_context(format!("failed to serialize key: {}", e))
        })?;
        let value_bytes = bincode::serialize(value).map_err(|e| {
            Error::new(ErrorKind::InvalidArgument)
                .with_context(format!("failed to serialize value: {}", e))
        })?;
        self.put(cf, &key_bytes, &value_bytes, ttl)
    }

    /// Get a typed value by key, deserializing with bincode.
    ///
    /// # Feature
    ///
    /// This method is only available with the `serde` feature enabled.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let user: Option<User> = txn.get_typed(&cf, &"user:1")?;
    /// ```
    #[cfg(feature = "serde")]
    pub fn get_typed<K, V>(&self, cf: &ColumnFamily<'db>, key: &K) -> Result<Option<V>>
    where
        K: serde::Serialize,
        V: serde::de::DeserializeOwned,
    {
        let key_bytes = bincode::serialize(key).map_err(|e| {
            Error::new(ErrorKind::InvalidArgument)
                .with_context(format!("failed to serialize key: {}", e))
        })?;

        match self.get(cf, &key_bytes)? {
            Some(value_bytes) => {
                let value = bincode::deserialize(&value_bytes).map_err(|e| {
                    Error::new(ErrorKind::Corruption)
                        .with_context(format!("failed to deserialize value: {}", e))
                })?;
                Ok(Some(value))
            }
            None => Ok(None),
        }
    }
}

/// Automatic cleanup when a transaction goes out of scope.
///
/// # Rust Concept: Drop for Cleanup
///
/// If the transaction wasn't committed or explicitly rolled back,
/// we automatically roll it back. This ensures:
/// - Uncommitted changes don't accidentally persist
/// - Resources are always cleaned up
/// - Even panics don't leave the database in a bad state
impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        // Only rollback if not already finished
        if !self.finished {
            // Best effort rollback - ignore errors during cleanup
            unsafe {
                tidesdb_txn_rollback(self.handle.as_ptr());
            }
        }

        // Always free the transaction handle
        unsafe {
            tidesdb_txn_free(self.handle.as_ptr());
        }
    }
}

// Transactions can be moved to another thread, but not shared
unsafe impl Send for Transaction<'_> {}

// Note: Transaction is NOT Sync - it cannot be shared between threads.
// Each thread should have its own transaction.

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time test: Transaction should be Send but not Sync
    fn assert_send<T: Send>() {}

    #[test]
    fn transaction_is_send() {
        assert_send::<Transaction<'static>>();
    }

    // This test would fail to compile if uncommented, proving !Sync:
    // fn assert_sync<T: Sync>() {}
    // fn transaction_is_sync() { assert_sync::<Transaction<'static>>(); }
}
