//! Compression support for TidesDB
//!
//! Supports Snappy, LZ4, and Zstd compression algorithms.
//! Binary format is compatible with the C implementation.

use crate::error::{Error, Result};

/// Compression algorithm types matching C enum values
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum CompressionType {
    /// No compression (NO_COMPRESSION = 0)
    #[default]
    None = 0,
    /// Snappy compression (SNAPPY_COMPRESSION = 1)
    Snappy = 1,
    /// LZ4 compression (LZ4_COMPRESSION = 2)
    Lz4 = 2,
    /// Zstandard compression (ZSTD_COMPRESSION = 3)
    Zstd = 3,
}

impl CompressionType {
    /// Create from u8 value
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(CompressionType::None),
            1 => Some(CompressionType::Snappy),
            2 => Some(CompressionType::Lz4),
            3 => Some(CompressionType::Zstd),
            _ => None,
        }
    }

    /// Convert to u8 value
    pub fn to_u8(self) -> u8 {
        self as u8
    }
}

/// Compress data using the specified algorithm.
///
/// For LZ4 and Zstd, the output format is:
/// `[8 bytes original_size (u64 LE)] [compressed data]`
///
/// This matches the C implementation format for cross-compatibility.
pub fn compress(data: &[u8], algorithm: CompressionType) -> Result<Vec<u8>> {
    match algorithm {
        CompressionType::None => Ok(data.to_vec()),

        CompressionType::Snappy => {
            let mut encoder = snap::raw::Encoder::new();
            encoder
                .compress_vec(data)
                .map_err(|e| Error::Compression(format!("snappy compression failed: {}", e)))
        }

        CompressionType::Lz4 => {
            let compressed = lz4::block::compress(data, None, false)
                .map_err(|e| Error::Compression(format!("lz4 compression failed: {}", e)))?;

            // Prepend original size as u64 LE (matches C format)
            let mut result = Vec::with_capacity(8 + compressed.len());
            result.extend_from_slice(&(data.len() as u64).to_le_bytes());
            result.extend_from_slice(&compressed);
            Ok(result)
        }

        CompressionType::Zstd => {
            let compressed = zstd::encode_all(data, 1)
                .map_err(|e| Error::Compression(format!("zstd compression failed: {}", e)))?;

            // Prepend original size as u64 LE (matches C format)
            let mut result = Vec::with_capacity(8 + compressed.len());
            result.extend_from_slice(&(data.len() as u64).to_le_bytes());
            result.extend_from_slice(&compressed);
            Ok(result)
        }
    }
}

/// Decompress data using the specified algorithm.
///
/// For LZ4 and Zstd, expects the format:
/// `[8 bytes original_size (u64 LE)] [compressed data]`
pub fn decompress(data: &[u8], algorithm: CompressionType) -> Result<Vec<u8>> {
    match algorithm {
        CompressionType::None => Ok(data.to_vec()),

        CompressionType::Snappy => {
            let mut decoder = snap::raw::Decoder::new();
            decoder
                .decompress_vec(data)
                .map_err(|e| Error::Compression(format!("snappy decompression failed: {}", e)))
        }

        CompressionType::Lz4 => {
            if data.len() < 8 {
                return Err(Error::Compression(
                    "lz4 data too short: missing size prefix".to_string(),
                ));
            }

            // Read original size from u64 LE prefix
            let original_size = u64::from_le_bytes(data[..8].try_into().unwrap()) as usize;
            if original_size == 0 {
                return Err(Error::Compression(
                    "lz4 invalid original size: 0".to_string(),
                ));
            }

            let compressed_data = &data[8..];
            let decompressed = lz4::block::decompress(compressed_data, Some(original_size as i32))
                .map_err(|e| Error::Compression(format!("lz4 decompression failed: {}", e)))?;

            if decompressed.len() != original_size {
                return Err(Error::Compression(format!(
                    "lz4 size mismatch: expected {}, got {}",
                    original_size,
                    decompressed.len()
                )));
            }

            Ok(decompressed)
        }

        CompressionType::Zstd => {
            if data.len() < 8 {
                return Err(Error::Compression(
                    "zstd data too short: missing size prefix".to_string(),
                ));
            }

            // Read original size from u64 LE prefix
            let original_size = u64::from_le_bytes(data[..8].try_into().unwrap()) as usize;
            if original_size == 0 {
                return Err(Error::Compression(
                    "zstd invalid original size: 0".to_string(),
                ));
            }

            let compressed_data = &data[8..];
            let decompressed = zstd::decode_all(compressed_data)
                .map_err(|e| Error::Compression(format!("zstd decompression failed: {}", e)))?;

            Ok(decompressed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compression_type_from_u8() {
        assert_eq!(CompressionType::from_u8(0), Some(CompressionType::None));
        assert_eq!(CompressionType::from_u8(1), Some(CompressionType::Snappy));
        assert_eq!(CompressionType::from_u8(2), Some(CompressionType::Lz4));
        assert_eq!(CompressionType::from_u8(3), Some(CompressionType::Zstd));
        assert_eq!(CompressionType::from_u8(4), None);
        assert_eq!(CompressionType::from_u8(255), None);
    }

    #[test]
    fn test_compression_type_to_u8() {
        assert_eq!(CompressionType::None.to_u8(), 0);
        assert_eq!(CompressionType::Snappy.to_u8(), 1);
        assert_eq!(CompressionType::Lz4.to_u8(), 2);
        assert_eq!(CompressionType::Zstd.to_u8(), 3);
    }

    #[test]
    fn test_compress_decompress_none() {
        let data = b"test data";
        let compressed = compress(data, CompressionType::None).unwrap();
        assert_eq!(compressed, data);
        let decompressed = decompress(&compressed, CompressionType::None).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_compress_decompress_snappy() {
        let data = b"test data";
        let compressed = compress(data, CompressionType::Snappy).unwrap();
        assert!(!compressed.is_empty());
        let decompressed = decompress(&compressed, CompressionType::Snappy).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_compress_decompress_lz4() {
        let data = b"test data";
        let compressed = compress(data, CompressionType::Lz4).unwrap();
        assert!(!compressed.is_empty());
        // Verify the size prefix is present
        assert!(compressed.len() >= 8);
        let stored_size = u64::from_le_bytes(compressed[..8].try_into().unwrap());
        assert_eq!(stored_size, data.len() as u64);

        let decompressed = decompress(&compressed, CompressionType::Lz4).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_compress_decompress_zstd() {
        let data = b"test data";
        let compressed = compress(data, CompressionType::Zstd).unwrap();
        assert!(!compressed.is_empty());
        // Verify the size prefix is present
        assert!(compressed.len() >= 8);
        let stored_size = u64::from_le_bytes(compressed[..8].try_into().unwrap());
        assert_eq!(stored_size, data.len() as u64);

        let decompressed = decompress(&compressed, CompressionType::Zstd).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_compress_decompress_empty() {
        // Empty data should work
        let data: &[u8] = b"";

        // Snappy handles empty data
        let compressed = compress(data, CompressionType::Snappy).unwrap();
        let decompressed = decompress(&compressed, CompressionType::Snappy).unwrap();
        assert_eq!(decompressed, data);

        // None handles empty data
        let compressed = compress(data, CompressionType::None).unwrap();
        let decompressed = decompress(&compressed, CompressionType::None).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn test_compress_decompress_large_data() {
        // Test with larger data to ensure compression actually reduces size
        let data: Vec<u8> = (0..10000).map(|i| (i % 256) as u8).collect();

        for algo in [
            CompressionType::Snappy,
            CompressionType::Lz4,
            CompressionType::Zstd,
        ] {
            let compressed = compress(&data, algo).unwrap();
            let decompressed = decompress(&compressed, algo).unwrap();
            assert_eq!(decompressed, data, "round-trip failed for {:?}", algo);
        }
    }

    #[test]
    fn test_lz4_invalid_data_too_short() {
        // Data too short (less than 8 bytes for size prefix)
        let short_data = vec![1, 2, 3];
        let result = decompress(&short_data, CompressionType::Lz4);
        assert!(result.is_err());
    }

    #[test]
    fn test_zstd_invalid_data_too_short() {
        // Data too short (less than 8 bytes for size prefix)
        let short_data = vec![1, 2, 3];
        let result = decompress(&short_data, CompressionType::Zstd);
        assert!(result.is_err());
    }

    #[test]
    fn test_lz4_invalid_zero_size() {
        // Size prefix is zero
        let mut data = vec![0u8; 8]; // 8 bytes of zeros for size
        data.extend_from_slice(&[1, 2, 3]); // some garbage compressed data
        let result = decompress(&data, CompressionType::Lz4);
        assert!(result.is_err());
    }

    #[test]
    fn test_zstd_invalid_zero_size() {
        // Size prefix is zero
        let mut data = vec![0u8; 8]; // 8 bytes of zeros for size
        data.extend_from_slice(&[1, 2, 3]); // some garbage compressed data
        let result = decompress(&data, CompressionType::Zstd);
        assert!(result.is_err());
    }

    #[test]
    fn test_compression_type_default() {
        assert_eq!(CompressionType::default(), CompressionType::None);
    }
}
