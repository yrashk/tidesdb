//! Bloom filter with sparse encoding
//!
//! A probabilistic data structure for membership testing. This implementation
//! matches the C TidesDB bloom filter, including the sparse serialization format.

use crate::error::{Error, Result};

const BITS_PER_WORD: usize = 64;

/// Bloom filter with packed bits in u64 words
#[derive(Debug, Clone)]
pub struct BloomFilter {
    /// Packed bitset in u64 words
    bitset: Vec<u64>,
    /// Size of the bloom filter in bits
    m: i32,
    /// Number of hash functions
    h: i32,
}

impl BloomFilter {
    /// Creates a new bloom filter with the given false positive rate and expected element count.
    ///
    /// # Arguments
    /// * `p` - False positive rate (0.0 < p < 1.0)
    /// * `n` - Expected number of elements
    ///
    /// # Errors
    /// Returns an error if p or n are invalid.
    pub fn new(p: f64, n: i32) -> Result<Self> {
        if p <= 0.0 || p >= 1.0 || n <= 0 {
            return Err(Error::InvalidArgs("invalid bloom filter parameters".into()));
        }

        // Calculate m (bits) using: m = -n * ln(p) / (ln(2)^2)
        let ln2 = std::f64::consts::LN_2;
        let m = (-((n as f64) * p.ln()) / (ln2 * ln2)).ceil() as i32;

        // Calculate h (hash functions) using: h = (m / n) * ln(2)
        let h = (((m as f64) / (n as f64)) * ln2).ceil() as i32;

        // Calculate number of u64 words needed
        let size_in_words = ((m as usize) + BITS_PER_WORD - 1) / BITS_PER_WORD;

        Ok(Self {
            bitset: vec![0u64; size_in_words],
            m,
            h,
        })
    }

    /// Returns the size of the filter in bits
    pub fn m(&self) -> i32 {
        self.m
    }

    /// Returns the number of hash functions
    pub fn h(&self) -> i32 {
        self.h
    }

    /// Adds an entry to the bloom filter.
    pub fn add(&mut self, entry: &[u8]) {
        for i in 0..self.h {
            let hash = bloom_hash(entry, i);
            let index = (hash % (self.m as u32)) as usize;
            self.set_bit(index);
        }
    }

    /// Checks if an entry might be in the bloom filter.
    ///
    /// Returns `true` if the entry might be in the set (with possible false positives),
    /// or `false` if the entry is definitely not in the set.
    pub fn contains(&self, entry: &[u8]) -> bool {
        for i in 0..self.h {
            let hash = bloom_hash(entry, i);
            let index = (hash % (self.m as u32)) as usize;
            if !self.get_bit(index) {
                return false; // Definitely not in set
            }
        }
        true // Probably in set
    }

    /// Checks if the bloom filter is full (all bits set).
    pub fn is_full(&self) -> bool {
        let size_in_words = self.bitset.len();
        if size_in_words == 0 {
            return true;
        }

        // Check all words except the last
        for i in 0..size_in_words.saturating_sub(1) {
            if self.bitset[i] != u64::MAX {
                return false;
            }
        }

        // Check last word (may be partial)
        let remaining_bits = (self.m as usize) % BITS_PER_WORD;
        if remaining_bits == 0 {
            self.bitset[size_in_words - 1] == u64::MAX
        } else {
            let mask = (1u64 << remaining_bits) - 1;
            (self.bitset[size_in_words - 1] & mask) == mask
        }
    }

    /// Serializes the bloom filter to compact binary format using:
    /// - varint encoding for header fields (m, h, non_zero_count)
    /// - sparse encoding: only stores non-zero words with their indices
    ///
    /// This format is compatible with the C implementation.
    pub fn serialize(&self) -> Vec<u8> {
        // Count non-zero words
        let non_zero_count = self.bitset.iter().filter(|&&w| w != 0).count() as u32;

        // Allocate worst-case size:
        // - header: 3 varint32s (m, h, non_zero_count) = 15 bytes max
        // - sparse data: each non-zero word = 5 bytes (index) + 10 bytes (value) = 15 bytes max
        let max_size = 15 + (non_zero_count as usize) * 15;
        let mut buffer = Vec::with_capacity(max_size);

        // Write header with varint encoding
        encode_varint32(&mut buffer, self.m as u32);
        encode_varint32(&mut buffer, self.h as u32);
        encode_varint32(&mut buffer, non_zero_count);

        // Write sparse bitset: only non-zero words with their indices
        for (i, &word) in self.bitset.iter().enumerate() {
            if word != 0 {
                encode_varint32(&mut buffer, i as u32);
                encode_varint64(&mut buffer, word);
            }
        }

        buffer
    }

    /// Deserializes a bloom filter from binary data.
    ///
    /// # Errors
    /// Returns an error if the data is corrupted or invalid.
    pub fn deserialize(data: &[u8]) -> Result<Self> {
        let mut pos = 0;

        // Read header with varint decoding
        let (m, new_pos) = decode_varint32(data, pos)?;
        pos = new_pos;
        let (h, new_pos) = decode_varint32(data, pos)?;
        pos = new_pos;
        let (non_zero_count, new_pos) = decode_varint32(data, pos)?;
        pos = new_pos;

        let m = m as i32;
        let h = h as i32;

        // Validate deserialized values
        if m <= 0 || h <= 0 {
            return Err(Error::Corruption("invalid bloom filter header".into()));
        }

        // Check for potential integer overflow
        if m > i32::MAX - BITS_PER_WORD as i32 {
            return Err(Error::Corruption("bloom filter size overflow".into()));
        }

        let size_in_words = ((m as usize) + BITS_PER_WORD - 1) / BITS_PER_WORD;

        // Allocate and zero-initialize bitset
        let mut bitset = vec![0u64; size_in_words];

        // Read sparse bitset: only non-zero words
        for _ in 0..non_zero_count {
            let (index, new_pos) = decode_varint32(data, pos)?;
            pos = new_pos;
            let (value, new_pos) = decode_varint64(data, pos)?;
            pos = new_pos;

            // Validate index is within bounds
            if (index as usize) >= size_in_words {
                return Err(Error::Corruption("bloom filter index out of bounds".into()));
            }

            bitset[index as usize] = value;
        }

        Ok(Self { bitset, m, h })
    }

    #[inline]
    fn set_bit(&mut self, bit: usize) {
        let word_index = bit / BITS_PER_WORD;
        let bit_index = bit % BITS_PER_WORD;
        self.bitset[word_index] |= 1u64 << bit_index;
    }

    #[inline]
    fn get_bit(&self, bit: usize) -> bool {
        let word_index = bit / BITS_PER_WORD;
        let bit_index = bit % BITS_PER_WORD;
        (self.bitset[word_index] >> bit_index) & 1 != 0
    }
}

/// LevelDB-style hash function used by the bloom filter.
/// This matches the C implementation exactly for binary compatibility.
fn bloom_hash(entry: &[u8], seed: i32) -> u32 {
    const M: u32 = 0xc6a4a793; // Large prime
    const R: u32 = 24; // Right shift value

    // Initial hash: seed ^ (size * m)
    let mut h: u32 = (seed as u32) ^ ((entry.len() as u32).wrapping_mul(M));

    let mut i = 0;
    while i + 4 <= entry.len() {
        // Read 4 bytes in little-endian
        let w = u32::from_le_bytes([entry[i], entry[i + 1], entry[i + 2], entry[i + 3]]);
        i += 4;
        h = h.wrapping_add(w);
        h = h.wrapping_mul(M);
        h ^= h >> 16;
    }

    // Process remaining bytes (less than 4)
    match entry.len() - i {
        3 => {
            h = h.wrapping_add((entry[i + 2] as u32) << 16);
            h = h.wrapping_add((entry[i + 1] as u32) << 8);
            h = h.wrapping_add(entry[i] as u32);
            h = h.wrapping_mul(M);
            h ^= h >> R;
        }
        2 => {
            h = h.wrapping_add((entry[i + 1] as u32) << 8);
            h = h.wrapping_add(entry[i] as u32);
            h = h.wrapping_mul(M);
            h ^= h >> R;
        }
        1 => {
            h = h.wrapping_add(entry[i] as u32);
            h = h.wrapping_mul(M);
            h ^= h >> R;
        }
        _ => {}
    }

    h
}

/// Encodes a u32 value as a varint (variable-length integer).
fn encode_varint32(buf: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        buf.push((value as u8) | 0x80);
        value >>= 7;
    }
    buf.push(value as u8);
}

/// Encodes a u64 value as a varint (variable-length integer).
fn encode_varint64(buf: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        buf.push((value as u8) | 0x80);
        value >>= 7;
    }
    buf.push(value as u8);
}

/// Decodes a varint32 from data starting at position pos.
/// Returns the decoded value and the new position.
fn decode_varint32(data: &[u8], mut pos: usize) -> Result<(u32, usize)> {
    let mut result: u32 = 0;
    let mut shift = 0;

    while pos < data.len() && data[pos] & 0x80 != 0 {
        if shift >= 32 {
            return Err(Error::Corruption("varint32 overflow".into()));
        }
        result |= ((data[pos] & 0x7F) as u32) << shift;
        shift += 7;
        pos += 1;
    }

    if pos >= data.len() {
        return Err(Error::Corruption("unexpected end of varint32".into()));
    }

    if shift >= 32 {
        return Err(Error::Corruption("varint32 overflow".into()));
    }

    result |= (data[pos] as u32) << shift;
    Ok((result, pos + 1))
}

/// Decodes a varint64 from data starting at position pos.
/// Returns the decoded value and the new position.
fn decode_varint64(data: &[u8], mut pos: usize) -> Result<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift = 0;

    while pos < data.len() && data[pos] & 0x80 != 0 {
        if shift >= 64 {
            return Err(Error::Corruption("varint64 overflow".into()));
        }
        result |= ((data[pos] & 0x7F) as u64) << shift;
        shift += 7;
        pos += 1;
    }

    if pos >= data.len() {
        return Err(Error::Corruption("unexpected end of varint64".into()));
    }

    if shift >= 64 {
        return Err(Error::Corruption("varint64 overflow".into()));
    }

    result |= (data[pos] as u64) << shift;
    Ok((result, pos + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bloom_filter_new() {
        let bf = BloomFilter::new(0.01, 1000).unwrap();
        assert!(bf.m() > 0);
        assert!(bf.h() > 0);
    }

    #[test]
    fn test_bloom_filter_add_and_contains() {
        let mut bf = BloomFilter::new(0.01, 1000).unwrap();

        let key = b"test_key";
        bf.add(key);
        assert!(bf.contains(key));

        let non_existent_key = b"non_existent_key";
        assert!(!bf.contains(non_existent_key));
    }

    #[test]
    fn test_bloom_filter_is_full() {
        let mut bf = BloomFilter::new(0.01, 10).unwrap();

        let key = b"test_key";
        for _ in 0..10 {
            bf.add(key);
        }
        assert!(!bf.is_full());
    }

    #[test]
    fn test_bloom_filter_serialize_deserialize() {
        let mut bf = BloomFilter::new(0.01, 1000).unwrap();

        let keys = ["key1", "key2", "key3", "key4", "key5"];
        for key in &keys {
            bf.add(key.as_bytes());
        }

        let serialized_data = bf.serialize();
        assert!(!serialized_data.is_empty());

        let deserialized_bf = BloomFilter::deserialize(&serialized_data).unwrap();

        assert_eq!(deserialized_bf.m(), bf.m());
        assert_eq!(deserialized_bf.h(), bf.h());

        for key in &keys {
            assert!(deserialized_bf.contains(key.as_bytes()));
        }

        assert!(!deserialized_bf.contains(b"nonexistent"));
    }

    #[test]
    fn test_false_positive_rate() {
        let p = 0.01;
        let n = 10000;
        let mut bf = BloomFilter::new(p, n).unwrap();

        // Insert n elements
        for i in 0..n {
            let key = format!("inserted_key_{}", i);
            bf.add(key.as_bytes());
        }

        // Test with m different elements that were not inserted
        let m = 10000;
        let mut false_positives = 0;
        for i in 0..m {
            let key = format!("test_key_{}", i + n); // Different from inserted keys
            if bf.contains(key.as_bytes()) {
                false_positives += 1;
            }
        }

        let actual_fp_rate = (false_positives as f64) / (m as f64);
        println!("Expected false positive rate: {}", p);
        println!("Actual false positive rate: {}", actual_fp_rate);

        // Allow some deviation since it's a probabilistic data structure
        assert!(
            (actual_fp_rate - p).abs() < 0.02,
            "False positive rate {} is too far from expected {}",
            actual_fp_rate,
            p
        );
    }

    #[test]
    fn test_boundary_conditions() {
        // Very low false positive rate
        let bf = BloomFilter::new(0.0001, 1000).unwrap();
        assert!(bf.m() > 0);
        assert!(bf.h() > 0);

        // Very high false positive rate
        let bf = BloomFilter::new(0.9, 1000).unwrap();
        assert!(bf.m() > 0);
        assert!(bf.h() > 0);

        // Empty key
        let mut bf = BloomFilter::new(0.01, 1000).unwrap();
        let empty_key = b"";
        bf.add(empty_key);
        assert!(bf.contains(empty_key));
    }

    #[test]
    fn test_bloom_filter_edge_cases() {
        let mut bf = BloomFilter::new(0.01, 100).unwrap();

        // Empty key
        bf.add(b"");
        assert!(bf.contains(b""));

        // Fairly large key
        let large_key = vec![b'A'; 10000];
        bf.add(&large_key);
        assert!(bf.contains(&large_key));
    }

    #[test]
    fn test_bloom_filter_boundary_values() {
        // Min n (1 element)
        let mut bf = BloomFilter::new(0.01, 1).unwrap();
        bf.add(b"key");
        assert!(bf.contains(b"key"));

        // Very high false positive rate (0.99)
        let _ = BloomFilter::new(0.99, 100).unwrap();

        // Very low false positive rate (0.0001)
        let _ = BloomFilter::new(0.0001, 100).unwrap();
    }

    #[test]
    fn test_bloom_filter_serialize_empty() {
        let bf = BloomFilter::new(0.01, 100).unwrap();

        // Serialize without adding any keys
        let data = bf.serialize();
        assert!(!data.is_empty());

        // Deserialize and verify it's still empty
        let bf2 = BloomFilter::deserialize(&data).unwrap();
        assert!(!bf2.contains(b"anything"));
    }

    #[test]
    fn test_bloom_filter_duplicate_keys() {
        let mut bf = BloomFilter::new(0.01, 100).unwrap();

        // Add the same key many times
        for _ in 0..10 {
            bf.add(b"duplicate");
        }

        assert!(bf.contains(b"duplicate"));
    }

    #[test]
    fn test_bloom_filter_invalid_inputs() {
        // Invalid p values
        assert!(BloomFilter::new(0.0, 100).is_err()); // p = 0
        assert!(BloomFilter::new(1.0, 100).is_err()); // p = 1
        assert!(BloomFilter::new(-0.5, 100).is_err()); // negative p
        assert!(BloomFilter::new(1.5, 100).is_err()); // p > 1

        // Invalid n values
        assert!(BloomFilter::new(0.01, 0).is_err()); // n = 0
        assert!(BloomFilter::new(0.01, -10).is_err()); // negative n
    }

    #[test]
    fn test_bloom_filter_hash_distribution() {
        let mut bf = BloomFilter::new(0.01, 1000).unwrap();

        // Add keys with similar patterns to test hash distribution
        for i in 0..100 {
            let key = format!("key_{}", i);
            bf.add(key.as_bytes());
        }

        // All should be found
        for i in 0..100 {
            let key = format!("key_{}", i);
            assert!(bf.contains(key.as_bytes()));
        }
    }

    #[test]
    fn test_bloom_filter_deserialize_corrupted() {
        let mut bf = BloomFilter::new(0.01, 100).unwrap();
        bf.add(b"test");

        let mut data = bf.serialize();

        // Corrupt it
        if data.len() >= 4 {
            data[0] = 0xFF;
            data[1] = 0xFF;
            data[2] = 0xFF;
            data[3] = 0xFF;
        }

        // May succeed with corrupted but valid-looking data, or may fail
        // The important thing is it doesn't panic
        let _ = BloomFilter::deserialize(&data);
    }

    #[test]
    fn test_bloom_filter_binary_keys() {
        let mut bf = BloomFilter::new(0.01, 100).unwrap();

        // Binary keys with null bytes
        let binary_key: [u8; 5] = [0x00, 0xFF, 0x00, 0xAA, 0x55];
        bf.add(&binary_key);
        assert!(bf.contains(&binary_key));
    }

    #[test]
    fn test_varint_encoding() {
        // Test varint encoding/decoding
        let test_values: &[u32] = &[0, 1, 127, 128, 16383, 16384, u32::MAX];

        for &value in test_values {
            let mut buf = Vec::new();
            encode_varint32(&mut buf, value);
            let (decoded, _) = decode_varint32(&buf, 0).unwrap();
            assert_eq!(decoded, value, "varint32 roundtrip failed for {}", value);
        }

        let test_values64: &[u64] = &[0, 1, 127, 128, 16383, 16384, u64::MAX];

        for &value in test_values64 {
            let mut buf = Vec::new();
            encode_varint64(&mut buf, value);
            let (decoded, _) = decode_varint64(&buf, 0).unwrap();
            assert_eq!(decoded, value, "varint64 roundtrip failed for {}", value);
        }
    }

    #[test]
    fn test_bloom_hash_consistency() {
        // Test that hash is consistent for same inputs
        let key = b"test_key";
        let h1 = bloom_hash(key, 0);
        let h2 = bloom_hash(key, 0);
        assert_eq!(h1, h2);

        // Different seeds should produce different hashes (usually)
        let h3 = bloom_hash(key, 1);
        assert_ne!(h1, h3);
    }
}
