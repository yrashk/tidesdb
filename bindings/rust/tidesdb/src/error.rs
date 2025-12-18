//! Error types for TidesDB operations.
//!
//! # Rust Concept: Error Handling with Result
//!
//! Rust doesn't have exceptions. Instead, fallible operations return `Result<T, E>`:
//! - `Ok(value)` - Operation succeeded, here's the result
//! - `Err(error)` - Operation failed, here's why
//!
//! This forces callers to handle errors explicitly, preventing silent failures.
//!
//! ## The `?` Operator
//!
//! The `?` operator provides ergonomic error propagation:
//! ```rust,ignore
//! fn example() -> Result<(), Error> {
//!     let db = Database::open(config)?;  // Returns early if Err
//!     let txn = db.begin_transaction()?;
//!     txn.commit()?;
//!     Ok(())
//! }
//! ```
//!
//! ## Custom Error Types
//!
//! We define our own `Error` type that:
//! 1. Categorizes errors via `ErrorKind` enum
//! 2. Optionally carries context (what operation failed)
//! 3. Implements standard traits (`Display`, `Error`)

use std::ffi::NulError;
use std::fmt;
use tidesdb_sys::*;

/// Categories of errors that can occur in TidesDB operations.
///
/// # Rust Concept: `#[non_exhaustive]`
///
/// This attribute means the enum might gain new variants in future versions.
/// It prevents external code from exhaustively matching, ensuring forward
/// compatibility:
///
/// ```rust,ignore
/// match error.kind() {
///     ErrorKind::NotFound => { /* handle */ }
///     ErrorKind::Io => { /* handle */ }
///     _ => { /* handle unknown/future errors */ }  // Required!
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// Memory allocation failed (malloc returned NULL)
    OutOfMemory,

    /// Invalid arguments passed to a function (NULL pointer, empty name, etc.)
    InvalidArgument,

    /// Key or column family not found
    NotFound,

    /// I/O error (file read/write failed, disk full, etc.)
    Io,

    /// Data corruption detected (checksum mismatch, invalid format)
    Corruption,

    /// Key or column family already exists
    AlreadyExists,

    /// Transaction conflict due to isolation level violation
    Conflict,

    /// Numeric overflow in size calculation
    Overflow,

    /// Value exceeds maximum allowed size
    TooLarge,

    /// Memory limit exceeded
    MemoryLimit,

    /// Database handle is invalid (closed or corrupted)
    InvalidDatabase,

    /// Unknown or unexpected error
    Unknown,
}

impl ErrorKind {
    /// Convert a C error code to an ErrorKind.
    ///
    /// # Rust Concept: `pub(crate)`
    ///
    /// This visibility modifier means the function is public within this crate
    /// but not to external users. It's our internal API.
    pub(crate) fn from_code(code: i32) -> Self {
        match code {
            TDB_ERR_MEMORY => ErrorKind::OutOfMemory,
            TDB_ERR_INVALID_ARGS => ErrorKind::InvalidArgument,
            TDB_ERR_NOT_FOUND => ErrorKind::NotFound,
            TDB_ERR_IO => ErrorKind::Io,
            TDB_ERR_CORRUPTION => ErrorKind::Corruption,
            TDB_ERR_EXISTS => ErrorKind::AlreadyExists,
            TDB_ERR_CONFLICT => ErrorKind::Conflict,
            TDB_ERR_OVERFLOW => ErrorKind::Overflow,
            TDB_ERR_TOO_LARGE => ErrorKind::TooLarge,
            TDB_ERR_MEMORY_LIMIT => ErrorKind::MemoryLimit,
            TDB_ERR_INVALID_DB => ErrorKind::InvalidDatabase,
            _ => ErrorKind::Unknown,
        }
    }

    /// Get a human-readable description of this error kind.
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorKind::OutOfMemory => "memory allocation failed",
            ErrorKind::InvalidArgument => "invalid argument",
            ErrorKind::NotFound => "not found",
            ErrorKind::Io => "I/O error",
            ErrorKind::Corruption => "data corruption",
            ErrorKind::AlreadyExists => "already exists",
            ErrorKind::Conflict => "transaction conflict",
            ErrorKind::Overflow => "numeric overflow",
            ErrorKind::TooLarge => "value too large",
            ErrorKind::MemoryLimit => "memory limit exceeded",
            ErrorKind::InvalidDatabase => "invalid database handle",
            ErrorKind::Unknown => "unknown error",
        }
    }
}

/// Error type for TidesDB operations.
///
/// # Rust Concept: Struct with Private Fields
///
/// The fields are private, so users can only inspect errors through methods.
/// This lets us change the internal representation without breaking users.
#[derive(Debug)]
pub struct Error {
    kind: ErrorKind,
    context: Option<String>,
}

impl Error {
    /// Create a new error with the given kind.
    pub fn new(kind: ErrorKind) -> Self {
        Self {
            kind,
            context: None,
        }
    }

    /// Add context describing what operation failed.
    ///
    /// # Rust Concept: Builder-style Methods
    ///
    /// This method takes `self` and returns `Self`, allowing chaining:
    /// ```rust,ignore
    /// Error::new(ErrorKind::Io).with_context("failed to open database")
    /// ```
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }

    /// Get the error kind.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Get the context message, if any.
    pub fn context(&self) -> Option<&str> {
        self.context.as_deref()
    }

    /// Create an error from a C return code.
    pub(crate) fn from_code(code: i32) -> Self {
        Self::new(ErrorKind::from_code(code))
    }
}

/// # Rust Concept: Display Trait
///
/// Implementing `Display` lets us print errors with `{}` formatting
/// and is required for the `Error` trait.
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.context {
            Some(ctx) => write!(f, "{}: {}", self.kind.as_str(), ctx),
            None => write!(f, "{}", self.kind.as_str()),
        }
    }
}

/// # Rust Concept: std::error::Error Trait
///
/// Implementing this trait makes our error type compatible with the
/// broader Rust error handling ecosystem (anyhow, thiserror, etc.).
impl std::error::Error for Error {}

/// Convert CString creation errors to our error type.
///
/// # Rust Concept: From Trait
///
/// The `From` trait enables automatic conversion with `?`:
/// ```rust,ignore
/// let c_string = CString::new(name)?;  // NulError -> Error automatically
/// ```
impl From<NulError> for Error {
    fn from(_: NulError) -> Self {
        Error::new(ErrorKind::InvalidArgument).with_context("string contains interior null byte")
    }
}

/// Result type alias for TidesDB operations.
///
/// # Rust Concept: Type Aliases
///
/// This saves typing `Result<T, Error>` everywhere:
/// ```rust,ignore
/// fn example() -> Result<()> {  // Same as Result<(), Error>
///     Ok(())
/// }
/// ```
pub type Result<T> = std::result::Result<T, Error>;

/// Helper macro to check C return codes and convert to Result.
///
/// # Rust Concept: Declarative Macros
///
/// `macro_rules!` defines pattern-matching macros that expand at compile time.
/// This reduces boilerplate when checking C function returns.
macro_rules! check_err {
    ($code:expr) => {
        match $code {
            code if code >= 0 => Ok(()),
            code => Err($crate::error::Error::from_code(code)),
        }
    };
    ($code:expr, $context:expr) => {
        match $code {
            code if code >= 0 => Ok(()),
            code => Err($crate::error::Error::from_code(code).with_context($context)),
        }
    };
}

pub(crate) use check_err;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_kind_from_code() {
        assert_eq!(ErrorKind::from_code(TDB_ERR_MEMORY), ErrorKind::OutOfMemory);
        assert_eq!(ErrorKind::from_code(TDB_ERR_NOT_FOUND), ErrorKind::NotFound);
        assert_eq!(ErrorKind::from_code(-999), ErrorKind::Unknown);
    }

    #[test]
    fn test_error_display() {
        let err = Error::new(ErrorKind::NotFound);
        assert_eq!(format!("{}", err), "not found");

        let err = Error::new(ErrorKind::Io).with_context("failed to read file");
        assert_eq!(format!("{}", err), "I/O error: failed to read file");
    }

    #[test]
    fn test_error_kind() {
        let err = Error::new(ErrorKind::Conflict);
        assert_eq!(err.kind(), ErrorKind::Conflict);
    }
}
