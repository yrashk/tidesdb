//! Database iterator with proper lifetime bounds.
//!
//! # Rust Concept: Multiple Lifetimes
//!
//! The iterator has two lifetime parameters: `'txn` and `'db`.
//!
//! - `'txn`: The iterator borrows from a transaction
//! - `'db`: The transaction borrows from a database
//!
//! This creates a hierarchy:
//! ```text
//! Database (owned) -> Transaction<'db> (borrows db) -> Iter<'txn, 'db> (borrows txn)
//! ```
//!
//! The compiler enforces that:
//! - `'txn` must be shorter than or equal to `'db`
//! - The iterator can't outlive the transaction
//! - The transaction can't outlive the database
//!
//! # Rust Concept: Iterator Trait
//!
//! By implementing `std::iter::Iterator`, we enable:
//! - for-loop syntax: `for item in iter { ... }`
//! - Iterator adapters: `.map()`, `.filter()`, `.collect()`, etc.
//! - Lazy evaluation: items are produced one at a time

use std::marker::PhantomData;
use std::ptr::{self, NonNull};

use tidesdb_sys::{
    TDB_ERR_NOT_FOUND, tidesdb_iter_free, tidesdb_iter_key, tidesdb_iter_new, tidesdb_iter_next,
    tidesdb_iter_prev, tidesdb_iter_seek, tidesdb_iter_seek_for_prev, tidesdb_iter_seek_to_first,
    tidesdb_iter_seek_to_last, tidesdb_iter_t, tidesdb_iter_valid, tidesdb_iter_value,
};

use crate::column_family::ColumnFamily;
use crate::error::{Error, ErrorKind, Result, check_err};
use crate::transaction::Transaction;

/// An iterator over key-value pairs in a column family.
///
/// # Lifetime Parameters
///
/// - `'txn`: The lifetime of the transaction we borrow from
/// - `'db`: The lifetime of the database the transaction borrows from
///
/// Both lifetimes are needed to express the full dependency chain.
///
/// # Example: Manual Iteration
///
/// ```rust,ignore
/// let mut iter = txn.iter(&cf)?;
/// iter.seek_to_first()?;
///
/// while iter.valid() {
///     let key = iter.key()?;
///     let value = iter.value()?;
///     println!("{:?} = {:?}", key, value);
///     iter.next()?;
/// }
/// ```
///
/// # Example: For-Loop via Iterator Trait
///
/// ```rust,ignore
/// for result in txn.iter(&cf)? {
///     let (key, value) = result?;
///     println!("{:?} = {:?}", key, value);
/// }
/// ```
pub struct Iter<'txn, 'db> {
    /// Raw pointer to the C iterator struct.
    handle: NonNull<tidesdb_iter_t>,

    /// Whether we've started iteration (needed for Iterator trait).
    started: bool,

    /// Phantom data for lifetime tracking.
    ///
    /// # Why `&'txn Transaction<'db>`?
    ///
    /// This tells Rust that:
    /// - We borrow from a Transaction (the `&'txn` part)
    /// - That Transaction itself borrows from a Database (the `<'db>` part)
    ///
    /// Without this, Rust wouldn't know about the lifetime dependencies.
    _txn: PhantomData<&'txn Transaction<'db>>,
}

impl<'txn, 'db> Iter<'txn, 'db> {
    /// Create a new iterator over a column family.
    pub(crate) fn new(txn: &'txn Transaction<'db>, cf: &ColumnFamily<'db>) -> Result<Self> {
        let mut iter_ptr: *mut tidesdb_iter_t = ptr::null_mut();

        let result = unsafe { tidesdb_iter_new(txn.as_ptr(), cf.as_ptr(), &mut iter_ptr) };

        check_err!(result, "failed to create iterator")?;

        let handle = NonNull::new(iter_ptr).ok_or_else(|| {
            Error::new(ErrorKind::Unknown).with_context("tidesdb_iter_new returned null")
        })?;

        Ok(Iter {
            handle,
            started: false,
            _txn: PhantomData,
        })
    }

    /// Position the iterator at the first key.
    ///
    /// Returns `Ok(())` even if there are no entries (empty database/CF).
    /// Use `valid()` to check if there's a current entry.
    pub fn seek_to_first(&mut self) -> Result<()> {
        let result = unsafe { tidesdb_iter_seek_to_first(self.handle.as_ptr()) };
        self.started = true;
        // NOT_FOUND means no entries - not an error
        if result == TDB_ERR_NOT_FOUND {
            return Ok(());
        }
        check_err!(result)
    }

    /// Position the iterator at the last key.
    ///
    /// Returns `Ok(())` even if there are no entries.
    /// Use `valid()` to check if there's a current entry.
    pub fn seek_to_last(&mut self) -> Result<()> {
        let result = unsafe { tidesdb_iter_seek_to_last(self.handle.as_ptr()) };
        self.started = true;
        // NOT_FOUND means no entries - not an error
        if result == TDB_ERR_NOT_FOUND {
            return Ok(());
        }
        check_err!(result)
    }

    /// Seek to a specific key (or the first key >= target).
    ///
    /// If the exact key exists, positions at that key.
    /// Otherwise, positions at the next key after the target.
    /// Returns `Ok(())` even if no key is found.
    /// Use `valid()` to check if there's a current entry.
    pub fn seek(&mut self, key: &[u8]) -> Result<()> {
        let result = unsafe { tidesdb_iter_seek(self.handle.as_ptr(), key.as_ptr(), key.len()) };
        self.started = true;
        // NOT_FOUND means no matching/subsequent key - not an error
        if result == TDB_ERR_NOT_FOUND {
            return Ok(());
        }
        check_err!(result)
    }

    /// Seek to the key just before the target.
    ///
    /// Returns `Ok(())` even if no key is found.
    /// Use `valid()` to check if there's a current entry.
    pub fn seek_for_prev(&mut self, key: &[u8]) -> Result<()> {
        let result =
            unsafe { tidesdb_iter_seek_for_prev(self.handle.as_ptr(), key.as_ptr(), key.len()) };
        self.started = true;
        // NOT_FOUND means no matching/preceding key - not an error
        if result == TDB_ERR_NOT_FOUND {
            return Ok(());
        }
        check_err!(result)
    }

    /// Move to the next key.
    ///
    /// Returns `Ok(())` even when reaching the end of iteration.
    /// Use `valid()` to check if there's a current entry.
    pub fn advance(&mut self) -> Result<()> {
        let result = unsafe { tidesdb_iter_next(self.handle.as_ptr()) };
        // NOT_FOUND means we've reached the end - not an error
        if result == TDB_ERR_NOT_FOUND {
            return Ok(());
        }
        check_err!(result)
    }

    /// Move to the previous key.
    ///
    /// Returns `Ok(())` even when reaching the beginning of iteration.
    /// Use `valid()` to check if there's a current entry.
    pub fn prev(&mut self) -> Result<()> {
        let result = unsafe { tidesdb_iter_prev(self.handle.as_ptr()) };
        // NOT_FOUND means we've reached the beginning - not an error
        if result == TDB_ERR_NOT_FOUND {
            return Ok(());
        }
        check_err!(result)
    }

    /// Check if the iterator is at a valid position.
    ///
    /// Returns `false` if:
    /// - The iterator hasn't been positioned yet
    /// - The iterator has moved past the end or before the beginning
    /// - An error occurred
    pub fn valid(&self) -> bool {
        let result = unsafe { tidesdb_iter_valid(self.handle.as_ptr()) };
        result > 0
    }

    /// Get the key at the current position.
    ///
    /// # Errors
    ///
    /// Returns an error if the iterator is not at a valid position.
    ///
    /// # Memory Note
    ///
    /// We copy the key into a new Vec. The C library retains ownership
    /// of the original buffer - we don't need to free it.
    pub fn key(&self) -> Result<Vec<u8>> {
        let mut key_ptr: *mut u8 = ptr::null_mut();
        let mut key_size: usize = 0;

        let result = unsafe { tidesdb_iter_key(self.handle.as_ptr(), &mut key_ptr, &mut key_size) };

        check_err!(result)?;

        if key_ptr.is_null() {
            return Err(
                Error::new(ErrorKind::InvalidArgument).with_context("iterator at invalid position")
            );
        }

        // Copy to Rust Vec - we don't own this memory, just borrow it
        let key = unsafe { std::slice::from_raw_parts(key_ptr, key_size).to_vec() };
        Ok(key)
    }

    /// Get the value at the current position.
    ///
    /// # Errors
    ///
    /// Returns an error if the iterator is not at a valid position.
    pub fn value(&self) -> Result<Vec<u8>> {
        let mut value_ptr: *mut u8 = ptr::null_mut();
        let mut value_size: usize = 0;

        let result =
            unsafe { tidesdb_iter_value(self.handle.as_ptr(), &mut value_ptr, &mut value_size) };

        check_err!(result)?;

        if value_ptr.is_null() {
            return Err(
                Error::new(ErrorKind::InvalidArgument).with_context("iterator at invalid position")
            );
        }

        // Copy to Rust Vec
        let value = unsafe { std::slice::from_raw_parts(value_ptr, value_size).to_vec() };
        Ok(value)
    }

    /// Get both key and value at the current position.
    ///
    /// Convenience method that combines `key()` and `value()`.
    pub fn key_value(&self) -> Result<(Vec<u8>, Vec<u8>)> {
        Ok((self.key()?, self.value()?))
    }
}

/// Clean up the C iterator when the Rust wrapper is dropped.
impl Drop for Iter<'_, '_> {
    fn drop(&mut self) {
        unsafe {
            tidesdb_iter_free(self.handle.as_ptr());
        }
    }
}

/// # Rust Concept: Iterator Trait
///
/// Implementing `std::iter::Iterator` enables:
///
/// 1. **For-loop syntax**:
///    ```rust,ignore
///    for result in iter {
///        let (key, value) = result?;
///    }
///    ```
///
/// 2. **Iterator adapters**:
///    ```rust,ignore
///    iter.filter(|r| r.is_ok())
///        .map(|r| r.unwrap().0)  // Just keys
///        .collect::<Vec<_>>()
///    ```
///
/// 3. **Lazy evaluation**: Items are only fetched when needed.
///
/// # Implementation Note
///
/// We return `Option<Result<...>>`:
/// - `None` means iteration is complete
/// - `Some(Ok(...))` is a successful item
/// - `Some(Err(...))` is an error
///
/// This is a common pattern for fallible iterators in Rust.
impl<'txn, 'db> std::iter::Iterator for Iter<'txn, 'db> {
    /// The type of items this iterator produces.
    ///
    /// # Rust Concept: Associated Types
    ///
    /// `type Item = ...` defines what `next()` returns. This is more
    /// ergonomic than a generic parameter like `Iterator<Item=T>` because
    /// each iterator type has exactly one item type.
    type Item = Result<(Vec<u8>, Vec<u8>)>;

    /// Get the next item from the iterator.
    ///
    /// Returns `None` when iteration is complete.
    fn next(&mut self) -> Option<Self::Item> {
        // If we haven't started, seek to first
        if !self.started {
            if let Err(e) = self.seek_to_first() {
                return Some(Err(e));
            }
        } else {
            // Move to next position
            if let Err(e) = self.advance() {
                return Some(Err(e));
            }
        }

        // Check if we're at a valid position
        if !self.valid() {
            return None;
        }

        // Get the key-value pair
        Some(self.key_value())
    }
}

// Iterators can be moved between threads but not shared
unsafe impl Send for Iter<'_, '_> {}

// Note: Iter is NOT Sync - it maintains internal position state

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}

    #[test]
    fn iter_is_send() {
        assert_send::<Iter<'static, 'static>>();
    }
}
