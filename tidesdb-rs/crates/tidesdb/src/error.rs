//! Error types for TidesDB

/// Placeholder for TidesDB error types
#[derive(Debug)]
pub struct Error;

/// Result type alias for TidesDB operations
pub type Result<T> = std::result::Result<T, Error>;
