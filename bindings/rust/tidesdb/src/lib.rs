//! TidesDB Rust bindings.
//!
//! This crate provides safe, idiomatic Rust bindings for TidesDB,
//! an embedded key-value database with ACID transactions.
//!
//! # Rust Concept: Crate Organization
//!
//! A Rust crate is the unit of compilation. This `lib.rs` file is the
//! "crate root" - it defines what's public and how the crate is organized.
//!
//! The `mod` keyword declares submodules (separate files).
//! The `pub use` statements re-export types to make them accessible
//! from the crate root.
//!
//! # Quick Start
//!
//! ```rust,ignore
//! use tidesdb::{Database, Config, ColumnFamilyConfig, Compression};
//!
//! // Open or create a database
//! let config = Config::builder()
//!     .path("/tmp/mydb")
//!     .flush_threads(4)
//!     .build();
//!
//! let db = Database::open(config)?;
//!
//! // Create a column family
//! let cf_config = ColumnFamilyConfig::builder()
//!     .compression(Compression::Lz4)
//!     .build();
//!
//! db.create_column_family("users", &cf_config)?;
//!
//! // Get a reference to the column family
//! let cf = db.column_family("users").unwrap();
//!
//! // Write data in a transaction
//! let txn = db.begin_transaction()?;
//! txn.put(&cf, b"user:1", b"Alice", None)?;
//! txn.put(&cf, b"user:2", b"Bob", None)?;
//! txn.commit()?;
//!
//! // Read data
//! let txn = db.begin_transaction()?;
//! if let Some(value) = txn.get(&cf, b"user:1")? {
//!     println!("Found: {:?}", String::from_utf8_lossy(&value));
//! }
//!
//! // Iterate over all keys
//! for result in txn.iter(&cf)? {
//!     let (key, value) = result?;
//!     println!("{:?} = {:?}", key, value);
//! }
//! ```
//!
//! # Architecture
//!
//! The crate follows a hierarchy of ownership:
//!
//! ```text
//! Database (owned)
//!   ├── ColumnFamily<'db> (borrowed from db)
//!   └── Transaction<'db> (borrowed from db)
//!         └── Iter<'txn, 'db> (borrowed from txn)
//! ```
//!
//! This ensures you can't:
//! - Use a column family after its database is closed
//! - Use a transaction after its database is closed
//! - Use an iterator after its transaction is finished
//!
//! The Rust compiler enforces these rules at compile time!
//!
//! # Thread Safety
//!
//! - `Database`: `Send + Sync` - can be shared across threads via `Arc<Database>`
//! - `ColumnFamily`: `Send + Sync` - references can be shared
//! - `Transaction`: `Send` only - can be moved to another thread, but not shared
//! - `Iter`: `Send` only - same as Transaction
//!
//! Each thread should have its own transaction for concurrent access.
//!
//! # Error Handling
//!
//! All fallible operations return `Result<T, Error>`. The `Error` type
//! contains an `ErrorKind` enum and optional context string.
//!
//! ```rust,ignore
//! use tidesdb::{Result, ErrorKind};
//!
//! fn example(db: &Database) -> Result<()> {
//!     let txn = db.begin_transaction()?;
//!     // ... operations that might fail
//!     txn.commit()?;
//!     Ok(())
//! }
//! ```
//!
//! # Feature Flags
//!
//! - `serde`: Enables typed serialization with `put_typed` and `get_typed` methods

// Declare submodules
mod column_family;
mod config;
mod db;
mod error;
mod iterator;
mod transaction;

// Re-export public types
//
// # Rust Concept: Re-exports
//
// `pub use` makes types available at the crate root, so users can write:
//   use tidesdb::Database;
// instead of:
//   use tidesdb::db::Database;
//
// This creates a flat, user-friendly API while keeping the implementation
// organized in separate files.

pub use column_family::ColumnFamily;
pub use config::{
    ColumnFamilyConfig, ColumnFamilyConfigBuilder, Compression, Config, ConfigBuilder,
    IsolationLevel, LogLevel, SyncMode,
};
pub use db::Database;
pub use error::{Error, ErrorKind, Result};
pub use iterator::Iter;
pub use transaction::Transaction;

// Re-export the sys crate for advanced users who need raw FFI access
//
// # When to Use tidesdb_sys
//
// Most users should use the safe wrappers in this crate. The sys crate
// is re-exported for:
// - Accessing features not yet wrapped
// - Performance-critical code that needs to avoid overhead
// - Debugging and testing
pub use tidesdb_sys;
