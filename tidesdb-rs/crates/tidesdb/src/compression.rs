//! Compression support for TidesDB

/// Compression algorithm types
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionType {
    /// No compression
    None,
    /// Snappy compression
    Snappy,
    /// LZ4 compression
    Lz4,
    /// Zstandard compression
    Zstd,
}
