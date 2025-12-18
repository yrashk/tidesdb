//! Column family handle.
//!
//! # What is a Column Family?
//!
//! A column family is a separate key-value namespace within a database.
//! Each column family has its own:
//! - Key space (keys don't conflict between families)
//! - Configuration (compression, bloom filters, etc.)
//! - Storage (separate memtables and SSTables)
//!
//! Think of column families like tables in a relational database.
//!
//! # Rust Concept: Lifetimes
//!
//! The `'db` lifetime parameter ties this `ColumnFamily` to a `Database`.
//! This prevents using a column family after its database is closed.
//!
//! ```rust,ignore
//! let cf = db.column_family("users").unwrap();
//! drop(db);  // Database is closed
//! cf.name(); // COMPILE ERROR: cf borrows db, but db is gone
//! ```
//!
//! The compiler enforces this at compile time - no runtime overhead!

use std::ffi::CStr;
use std::marker::PhantomData;
use std::ptr::NonNull;

use tidesdb_sys::tidesdb_column_family_t;

use crate::db::Database;

/// A reference to a column family within a database.
///
/// # Lifetime Parameter `'db`
///
/// The `'db` lifetime indicates that this `ColumnFamily` borrows from a
/// `Database` and cannot outlive it.
///
/// # Rust Concept: PhantomData
///
/// We store a raw pointer to the C struct, but we need to tell Rust about
/// the lifetime relationship. `PhantomData<&'db Database>` does this:
/// - It's zero-sized (no runtime cost)
/// - It makes the compiler treat `ColumnFamily` as if it holds a `&'db Database`
/// - This enables lifetime checking
pub struct ColumnFamily<'db> {
    /// Raw pointer to the C column family struct.
    ///
    /// # Rust Concept: NonNull<T>
    ///
    /// `NonNull<T>` is like `*mut T` but guarantees the pointer is never null.
    /// This enables the null pointer optimization: `Option<NonNull<T>>` is
    /// the same size as `*mut T`.
    pub(crate) handle: NonNull<tidesdb_column_family_t>,

    /// Phantom data to track the lifetime relationship with Database.
    ///
    /// Without this, the compiler wouldn't know that ColumnFamily depends
    /// on Database, and would allow use-after-free bugs.
    pub(crate) _db: PhantomData<&'db Database>,
}

impl<'db> ColumnFamily<'db> {
    /// Get the column family name.
    ///
    /// # Safety
    ///
    /// This reads from the C struct's `name` field. We assume:
    /// - The pointer is valid (guaranteed by NonNull)
    /// - The name is a valid null-terminated UTF-8 string
    /// - The name lives as long as the column family
    pub fn name(&self) -> &str {
        unsafe {
            // Access the name field from the C struct
            let name_ptr = (*self.handle.as_ptr()).name;

            // Convert C string to Rust &str
            CStr::from_ptr(name_ptr)
                .to_str()
                .unwrap_or("<invalid utf-8>")
        }
    }

    /// Get the raw pointer for FFI calls.
    pub(crate) fn as_ptr(&self) -> *mut tidesdb_column_family_t {
        self.handle.as_ptr()
    }
}

// # Rust Concept: Send and Sync
//
// Send: Safe to move to another thread
// Sync: Safe to share references between threads
//
// Column families are retrieved from a thread-safe database, and
// operations on them go through transactions (which handle locking).
// So it's safe to share column family handles across threads.

/// SAFETY: Column family handles can be sent between threads.
/// The underlying data is protected by the database's internal locking.
unsafe impl Send for ColumnFamily<'_> {}

/// SAFETY: Column family handles can be shared between threads.
/// All mutable operations go through transactions which are not shared.
unsafe impl Sync for ColumnFamily<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time test: ColumnFamily should be Send + Sync
    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn column_family_is_send_sync() {
        assert_send_sync::<ColumnFamily<'static>>();
    }
}
