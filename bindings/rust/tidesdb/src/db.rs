//! Database handle and operations.
//!
//! # Rust Concept: RAII (Resource Acquisition Is Initialization)
//!
//! RAII is a pattern where resource lifetime is tied to object lifetime:
//! - When you create a `Database`, it opens the database
//! - When the `Database` is dropped, it closes the database
//!
//! This guarantees cleanup even if errors occur or you forget to call close:
//!
//! ```rust,ignore
//! fn example() -> Result<()> {
//!     let db = Database::open(config)?;
//!     do_something_that_might_fail()?;  // Even if this fails...
//!     // ...db is automatically closed when it goes out of scope
//!     Ok(())
//! }
//! ```
//!
//! # Rust Concept: Drop Trait
//!
//! The `Drop` trait is Rust's destructor. It runs automatically when a value
//! goes out of scope, even during panic unwinding (unless `panic=abort`).

use std::ffi::CString;
use std::marker::PhantomData;
use std::ptr::{self, NonNull};

use tidesdb_sys::*;

use crate::column_family::ColumnFamily;
use crate::config::{ColumnFamilyConfig, Config, IsolationLevel};
use crate::error::{Error, ErrorKind, Result, check_err};
use crate::transaction::Transaction;

/// A TidesDB database instance.
///
/// # Thread Safety
///
/// The database handle is thread-safe. You can share it across threads
/// using `Arc<Database>`:
///
/// ```rust,ignore
/// use std::sync::Arc;
/// use std::thread;
///
/// let db = Arc::new(Database::open(config)?);
///
/// let handles: Vec<_> = (0..4).map(|i| {
///     let db = Arc::clone(&db);
///     thread::spawn(move || {
///         let txn = db.begin_transaction()?;
///         // ... each thread has its own transaction
///     })
/// }).collect();
/// ```
///
/// # Ownership
///
/// The `Database` owns the underlying C handle. When dropped, it will
/// call `tidesdb_close()` to release all resources.
pub struct Database {
    /// The raw C database handle.
    ///
    /// # Rust Concept: NonNull<T>
    ///
    /// NonNull is a non-null pointer wrapper. It:
    /// - Guarantees the pointer is never null
    /// - Enables null pointer optimization for Option<NonNull<T>>
    /// - Is covariant (important for advanced lifetime stuff)
    handle: NonNull<tidesdb_t>,

    /// Keep the config alive because the C library might reference its strings.
    ///
    /// # Rust Concept: Keeping Data Alive
    ///
    /// The `tidesdb_config_t` struct contains a pointer to the path string.
    /// If we dropped the Config, the C library might access freed memory.
    /// By storing it here, we ensure it lives as long as the database.
    _config: Config,
}

impl Database {
    /// Open or create a database at the configured path.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use tidesdb::{Database, Config};
    ///
    /// let config = Config::builder()
    ///     .path("/tmp/mydb")
    ///     .flush_threads(4)
    ///     .build();
    ///
    /// let db = Database::open(config)?;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The path is invalid
    /// - Disk I/O fails
    /// - The database is corrupted
    /// - Memory allocation fails
    pub fn open(config: Config) -> Result<Self> {
        let ffi_config = config.to_ffi();
        let mut db_ptr: *mut tidesdb_t = ptr::null_mut();

        // SAFETY: tidesdb_open writes to db_ptr on success
        // ffi_config borrows from config, which we keep alive
        let result = unsafe { tidesdb_open(&ffi_config, &mut db_ptr) };

        check_err!(result, "failed to open database")?;

        let handle = NonNull::new(db_ptr).ok_or_else(|| {
            Error::new(ErrorKind::Unknown).with_context("tidesdb_open returned null")
        })?;

        Ok(Database {
            handle,
            _config: config,
        })
    }

    /// Create a new column family.
    ///
    /// Column families provide separate key namespaces within the database.
    /// Each column family has its own configuration and storage.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let cf_config = ColumnFamilyConfig::builder()
    ///     .compression(Compression::Lz4)
    ///     .build();
    ///
    /// db.create_column_family("users", &cf_config)?;
    /// ```
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The column family already exists
    /// - The name is invalid
    /// - Disk I/O fails
    pub fn create_column_family(&self, name: &str, config: &ColumnFamilyConfig) -> Result<()> {
        let c_name = CString::new(name)?;
        let ffi_config = config.to_ffi();

        // SAFETY: Valid db handle and null-terminated string
        let result = unsafe {
            tidesdb_create_column_family(self.handle.as_ptr(), c_name.as_ptr(), &ffi_config)
        };

        check_err!(result, format!("failed to create column family '{}'", name))
    }

    /// Drop (delete) a column family and all its data.
    ///
    /// # Warning
    ///
    /// This permanently deletes all data in the column family!
    ///
    /// # Errors
    ///
    /// Returns an error if:
    /// - The column family doesn't exist
    /// - There are active transactions using this column family
    pub fn drop_column_family(&self, name: &str) -> Result<()> {
        let c_name = CString::new(name)?;

        let result = unsafe { tidesdb_drop_column_family(self.handle.as_ptr(), c_name.as_ptr()) };

        check_err!(result, format!("failed to drop column family '{}'", name))
    }

    /// Get a reference to an existing column family.
    ///
    /// Returns `None` if the column family doesn't exist.
    ///
    /// # Lifetime Relationship
    ///
    /// The returned `ColumnFamily<'_>` borrows from `self`. The `'_` is
    /// an anonymous lifetime that the compiler infers. This ensures the
    /// column family cannot be used after the database is dropped.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// if let Some(cf) = db.column_family("users") {
    ///     println!("Column family: {}", cf.name());
    /// }
    /// ```
    pub fn column_family(&self, name: &str) -> Option<ColumnFamily<'_>> {
        let c_name = CString::new(name).ok()?;

        // SAFETY: Valid db handle and null-terminated string
        let cf_ptr = unsafe { tidesdb_get_column_family(self.handle.as_ptr(), c_name.as_ptr()) };

        NonNull::new(cf_ptr).map(|handle| ColumnFamily {
            handle,
            _db: PhantomData,
        })
    }

    /// List all column family names.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// for name in db.list_column_families()? {
    ///     println!("Column family: {}", name);
    /// }
    /// ```
    pub fn list_column_families(&self) -> Result<Vec<String>> {
        let mut names_ptr: *mut *mut i8 = ptr::null_mut();
        let mut count: i32 = 0;

        let result = unsafe {
            tidesdb_list_column_families(self.handle.as_ptr(), &mut names_ptr, &mut count)
        };

        check_err!(result)?;

        if count == 0 || names_ptr.is_null() {
            return Ok(Vec::new());
        }

        // Convert C strings to Rust strings and free the C memory
        let mut names = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            unsafe {
                let c_str_ptr = *names_ptr.add(i);
                if !c_str_ptr.is_null() {
                    let c_str = std::ffi::CStr::from_ptr(c_str_ptr);
                    names.push(c_str.to_string_lossy().into_owned());
                    // Free each individual string
                    libc::free(c_str_ptr as *mut _);
                }
            }
        }
        // Free the array itself
        unsafe { libc::free(names_ptr as *mut _) };

        Ok(names)
    }

    /// Begin a new transaction with the default isolation level.
    ///
    /// The default isolation level is `ReadCommitted`.
    ///
    /// # Lifetime Relationship
    ///
    /// The returned `Transaction<'_>` borrows from `self`. This ensures
    /// transactions cannot outlive their database.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// let txn = db.begin_transaction()?;
    /// let cf = db.column_family("data").unwrap();
    ///
    /// txn.put(&cf, b"key", b"value", None)?;
    /// txn.commit()?;
    /// ```
    pub fn begin_transaction(&self) -> Result<Transaction<'_>> {
        Transaction::begin(self)
    }

    /// Begin a transaction with a specific isolation level.
    ///
    /// # Example
    ///
    /// ```rust,ignore
    /// use tidesdb::IsolationLevel;
    ///
    /// let txn = db.begin_transaction_with_isolation(IsolationLevel::Serializable)?;
    /// ```
    pub fn begin_transaction_with_isolation(
        &self,
        isolation: IsolationLevel,
    ) -> Result<Transaction<'_>> {
        Transaction::begin_with_isolation(self, isolation)
    }

    /// Get the raw C handle for internal use.
    pub(crate) fn as_ptr(&self) -> *mut tidesdb_t {
        self.handle.as_ptr()
    }
}

/// # Rust Concept: Drop Trait (Destructor)
///
/// The `Drop` trait is called automatically when a value goes out of scope.
/// This is how Rust implements RAII - resources are released in destructors.
///
/// Unlike C++ destructors, Rust's `Drop::drop` cannot fail (return an error).
/// Any cleanup errors must be handled or ignored.
impl Drop for Database {
    fn drop(&mut self) {
        // SAFETY: We own the handle and this is the last use
        unsafe {
            tidesdb_close(self.handle.as_ptr());
        }
    }
}

// # Rust Concept: Send and Sync Traits
//
// Send: The type can be moved to another thread
// Sync: The type can be shared (via &T) between threads
//
// Raw pointers are neither Send nor Sync by default because Rust
// can't verify thread safety. We manually implement these traits
// because we know tidesdb_t is internally thread-safe.

/// SAFETY: The tidesdb_t handle is documented as thread-safe.
/// Internal locking ensures concurrent access is safe.
unsafe impl Send for Database {}

/// SAFETY: The database can be shared between threads via &Database.
/// All mutable operations (like creating column families) are internally synchronized.
unsafe impl Sync for Database {}

#[cfg(test)]
mod tests {
    use super::*;

    // Compile-time test that Database is Send + Sync
    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn database_is_send_sync() {
        assert_send_sync::<Database>();
    }
}
