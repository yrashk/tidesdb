//! Error types for TidesDB
//!
//! This module defines all error types used throughout TidesDB,
//! matching the C error codes from tidesdb.h.

use thiserror::Error;

/// Error codes matching TDB_ERR_* from C implementation
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum ErrorCode {
    /// TDB_SUCCESS (0)
    Success = 0,
    /// TDB_ERR_MEMORY (-1)
    Memory = -1,
    /// TDB_ERR_INVALID_ARGS (-2)
    InvalidArgs = -2,
    /// TDB_ERR_NOT_FOUND (-3)
    NotFound = -3,
    /// TDB_ERR_IO (-4)
    Io = -4,
    /// TDB_ERR_CORRUPTION (-5)
    Corruption = -5,
    /// TDB_ERR_EXISTS (-6)
    Exists = -6,
    /// TDB_ERR_LOCK (-7)
    Lock = -7,
    /// TDB_ERR_CONFLICT (-8)
    Conflict = -8,
    /// TDB_ERR_OVERFLOW (-9)
    Overflow = -9,
    /// TDB_ERR_TOO_LARGE (-10)
    TooLarge = -10,
    /// TDB_ERR_MEMORY_LIMIT (-11)
    MemoryLimit = -11,
}

impl ErrorCode {
    /// Convert from i32 error code
    pub fn from_i32(code: i32) -> Option<Self> {
        match code {
            0 => Some(ErrorCode::Success),
            -1 => Some(ErrorCode::Memory),
            -2 => Some(ErrorCode::InvalidArgs),
            -3 => Some(ErrorCode::NotFound),
            -4 => Some(ErrorCode::Io),
            -5 => Some(ErrorCode::Corruption),
            -6 => Some(ErrorCode::Exists),
            -7 => Some(ErrorCode::Lock),
            -8 => Some(ErrorCode::Conflict),
            -9 => Some(ErrorCode::Overflow),
            -10 => Some(ErrorCode::TooLarge),
            -11 => Some(ErrorCode::MemoryLimit),
            _ => None,
        }
    }

    /// Convert to i32 error code
    pub fn to_i32(self) -> i32 {
        self as i32
    }
}

/// TidesDB error type
#[derive(Debug, Error)]
pub enum Error {
    /// Memory allocation failure (TDB_ERR_MEMORY)
    #[error("memory allocation failed")]
    Memory,

    /// Invalid arguments passed to function (TDB_ERR_INVALID_ARGS)
    #[error("invalid arguments: {0}")]
    InvalidArgs(String),

    /// Key or resource not found (TDB_ERR_NOT_FOUND)
    #[error("not found")]
    NotFound,

    /// I/O error (TDB_ERR_IO)
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Data corruption detected (TDB_ERR_CORRUPTION)
    #[error("data corruption: {0}")]
    Corruption(String),

    /// Resource already exists (TDB_ERR_EXISTS)
    #[error("already exists: {0}")]
    Exists(String),

    /// Lock acquisition failed (TDB_ERR_LOCK)
    #[error("lock error: {0}")]
    Lock(String),

    /// Transaction conflict (TDB_ERR_CONFLICT)
    #[error("transaction conflict")]
    Conflict,

    /// Numeric overflow (TDB_ERR_OVERFLOW)
    #[error("overflow")]
    Overflow,

    /// Value too large (TDB_ERR_TOO_LARGE)
    #[error("value too large: {0} bytes exceeds limit")]
    TooLarge(usize),

    /// Memory limit exceeded (TDB_ERR_MEMORY_LIMIT)
    #[error("memory limit exceeded")]
    MemoryLimit,

    /// Compression/decompression error
    #[error("compression error: {0}")]
    Compression(String),

    /// Database is closed
    #[error("database is closed")]
    Closed,

    /// Invalid state
    #[error("invalid state: {0}")]
    InvalidState(String),
}

impl Error {
    /// Convert error to corresponding error code
    pub fn code(&self) -> ErrorCode {
        match self {
            Error::Memory => ErrorCode::Memory,
            Error::InvalidArgs(_) => ErrorCode::InvalidArgs,
            Error::NotFound => ErrorCode::NotFound,
            Error::Io(_) => ErrorCode::Io,
            Error::Corruption(_) => ErrorCode::Corruption,
            Error::Exists(_) => ErrorCode::Exists,
            Error::Lock(_) => ErrorCode::Lock,
            Error::Conflict => ErrorCode::Conflict,
            Error::Overflow => ErrorCode::Overflow,
            Error::TooLarge(_) => ErrorCode::TooLarge,
            Error::MemoryLimit => ErrorCode::MemoryLimit,
            Error::Compression(_) => ErrorCode::Io,
            Error::Closed => ErrorCode::InvalidArgs,
            Error::InvalidState(_) => ErrorCode::InvalidArgs,
        }
    }

    /// Convert error to i32 error code (for C FFI compatibility)
    pub fn to_i32(&self) -> i32 {
        self.code().to_i32()
    }
}

/// Result type alias for TidesDB operations
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_code_values() {
        // Verify error codes match C definitions
        assert_eq!(ErrorCode::Success.to_i32(), 0);
        assert_eq!(ErrorCode::Memory.to_i32(), -1);
        assert_eq!(ErrorCode::InvalidArgs.to_i32(), -2);
        assert_eq!(ErrorCode::NotFound.to_i32(), -3);
        assert_eq!(ErrorCode::Io.to_i32(), -4);
        assert_eq!(ErrorCode::Corruption.to_i32(), -5);
        assert_eq!(ErrorCode::Exists.to_i32(), -6);
        assert_eq!(ErrorCode::Lock.to_i32(), -7);
        assert_eq!(ErrorCode::Conflict.to_i32(), -8);
        assert_eq!(ErrorCode::Overflow.to_i32(), -9);
        assert_eq!(ErrorCode::TooLarge.to_i32(), -10);
        assert_eq!(ErrorCode::MemoryLimit.to_i32(), -11);
    }

    #[test]
    fn test_error_code_from_i32() {
        assert_eq!(ErrorCode::from_i32(0), Some(ErrorCode::Success));
        assert_eq!(ErrorCode::from_i32(-3), Some(ErrorCode::NotFound));
        assert_eq!(ErrorCode::from_i32(-11), Some(ErrorCode::MemoryLimit));
        assert_eq!(ErrorCode::from_i32(-100), None);
        assert_eq!(ErrorCode::from_i32(1), None);
    }

    #[test]
    fn test_error_to_code() {
        assert_eq!(Error::Memory.code(), ErrorCode::Memory);
        assert_eq!(Error::NotFound.code(), ErrorCode::NotFound);
        assert_eq!(Error::Conflict.code(), ErrorCode::Conflict);
        assert_eq!(
            Error::InvalidArgs("test".to_string()).code(),
            ErrorCode::InvalidArgs
        );
        assert_eq!(
            Error::Corruption("checksum mismatch".to_string()).code(),
            ErrorCode::Corruption
        );
    }

    #[test]
    fn test_error_display() {
        assert_eq!(format!("{}", Error::Memory), "memory allocation failed");
        assert_eq!(format!("{}", Error::NotFound), "not found");
        assert_eq!(format!("{}", Error::Conflict), "transaction conflict");
        assert_eq!(
            format!("{}", Error::InvalidArgs("null pointer".to_string())),
            "invalid arguments: null pointer"
        );
        assert_eq!(
            format!("{}", Error::TooLarge(1024)),
            "value too large: 1024 bytes exceeds limit"
        );
    }

    #[test]
    fn test_error_from_io() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "file not found");
        let err: Error = io_err.into();
        assert_eq!(err.code(), ErrorCode::Io);
        assert!(format!("{}", err).contains("file not found"));
    }

    #[test]
    fn test_result_ok() {
        let result: Result<i32> = Ok(42);
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), 42);
    }

    #[test]
    fn test_result_err() {
        let result: Result<i32> = Err(Error::NotFound);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().code(), ErrorCode::NotFound);
    }

    #[test]
    fn test_error_debug() {
        // Ensure Debug is implemented and produces reasonable output
        let err = Error::InvalidArgs("test".to_string());
        let debug_str = format!("{:?}", err);
        assert!(debug_str.contains("InvalidArgs"));
    }
}
