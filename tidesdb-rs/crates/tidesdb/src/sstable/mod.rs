//! SSTable (Sorted String Table) implementation
//!
//! An SSTable consists of two files:
//! - `.klog` (key log): Contains key metadata and small inline values
//! - `.vlog` (value log): Contains large values (above value_threshold)
//!
//! The klog file format:
//! ```text
//! [data blocks][index (succinct trie)][bloom filter][metadata]
//! ```
//!
//! Each data block contains multiple KlogEntry records with their keys and values.

pub mod builder;
pub mod iter;

use std::path::PathBuf;
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::Arc;

use crate::block::BlockManager;
use crate::compression::CompressionType;
use crate::error::{Error, Result};
use crate::index::{BloomFilter, SuccinctTrie};

/// Current klog entry format version (matches BLOCK_MANAGER_VERSION from C)
pub const KLOG_ENTRY_VERSION: u8 = 5;

/// File extension for klog files
pub const KLOG_EXT: &str = ".klog";

/// File extension for vlog files
pub const VLOG_EXT: &str = ".vlog";

/// Cache key prefix for SSTables
pub const SSTABLE_CACHE_PREFIX: &str = "sst_";

/// Prefix for partition identifiers in SSTable names
pub const LEVEL_PARTITION_PREFIX: &str = "P";

/// Default klog block size (32KB)
pub const DEFAULT_KLOG_BLOCK_SIZE: usize = 32 * 1024;

/// Default vlog block size (4KB)
pub const DEFAULT_VLOG_BLOCK_SIZE: usize = 4 * 1024;

/// Default value threshold - values >= this go to vlog (1KB)
pub const DEFAULT_VALUE_THRESHOLD: usize = 1024;

/// Default max open SSTables
pub const DEFAULT_MAX_OPEN_SSTABLES: usize = 512;

/// Default L0 compaction threshold (trigger when L0 has this many SSTables)
pub const DEFAULT_L0_COMPACTION_THRESHOLD: usize = 4;

/// Key-value flags
pub mod kv_flags {
    /// Entry is a tombstone (deletion marker)
    pub const TOMBSTONE: u8 = 0x01;
}

/// Multi-CF transaction sequence flag (high bit set = global sequence)
pub const MULTI_CF_SEQ_FLAG: u64 = 1u64 << 63;

/// Size of serialized KlogEntry in bytes
pub const KLOG_ENTRY_SIZE: usize = 34;

/// Entry in the klog (key log)
///
/// Stores key metadata and either inline value or vlog offset.
/// Binary layout (34 bytes, packed):
/// ```text
/// version:     u8  (1 byte)  - format version
/// flags:       u8  (1 byte)  - TDB_KV_FLAG_TOMBSTONE, etc.
/// key_size:    u32 (4 bytes) - size of key in bytes
/// value_size:  u32 (4 bytes) - size of value in bytes
/// ttl:         i64 (8 bytes) - unix timestamp (0 = no expiration)
/// seq:         u64 (8 bytes) - sequence number for MVCC
/// vlog_offset: u64 (8 bytes) - offset in vlog (0 if inline)
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KlogEntry {
    /// Format version
    pub version: u8,
    /// Flags (TOMBSTONE, etc.)
    pub flags: u8,
    /// Size of key in bytes
    pub key_size: u32,
    /// Size of value in bytes (actual, not stored size)
    pub value_size: u32,
    /// TTL as unix timestamp (0 = no expiration)
    pub ttl: i64,
    /// Sequence number for MVCC
    pub seq: u64,
    /// Offset in vlog (0 if value is inline in klog)
    pub vlog_offset: u64,
}

impl KlogEntry {
    /// Create a new KlogEntry with default version
    pub fn new(
        key_size: u32,
        value_size: u32,
        seq: u64,
        ttl: i64,
        is_tombstone: bool,
        vlog_offset: u64,
    ) -> Self {
        let flags = if is_tombstone { kv_flags::TOMBSTONE } else { 0 };
        Self {
            version: KLOG_ENTRY_VERSION,
            flags,
            key_size,
            value_size,
            ttl,
            seq,
            vlog_offset,
        }
    }

    /// Check if this entry is a tombstone (deletion marker)
    #[inline]
    pub fn is_tombstone(&self) -> bool {
        self.flags & kv_flags::TOMBSTONE != 0
    }

    /// Check if the value is stored inline (in klog) vs in vlog
    #[inline]
    pub fn is_inline(&self) -> bool {
        self.vlog_offset == 0
    }

    /// Check if this entry has a multi-CF transaction sequence
    #[inline]
    pub fn is_multi_cf(&self) -> bool {
        self.seq & MULTI_CF_SEQ_FLAG != 0
    }

    /// Get the actual sequence number (without multi-CF flag)
    #[inline]
    pub fn sequence(&self) -> u64 {
        self.seq & !MULTI_CF_SEQ_FLAG
    }

    /// Check if this entry has expired
    pub fn is_expired(&self) -> bool {
        if self.ttl == 0 {
            return false;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        now >= self.ttl
    }

    /// Serialize to bytes (little-endian, packed format)
    ///
    /// Returns exactly KLOG_ENTRY_SIZE (34) bytes
    pub fn serialize(&self) -> [u8; KLOG_ENTRY_SIZE] {
        let mut buf = [0u8; KLOG_ENTRY_SIZE];
        let mut offset = 0;

        buf[offset] = self.version;
        offset += 1;

        buf[offset] = self.flags;
        offset += 1;

        buf[offset..offset + 4].copy_from_slice(&self.key_size.to_le_bytes());
        offset += 4;

        buf[offset..offset + 4].copy_from_slice(&self.value_size.to_le_bytes());
        offset += 4;

        buf[offset..offset + 8].copy_from_slice(&self.ttl.to_le_bytes());
        offset += 8;

        buf[offset..offset + 8].copy_from_slice(&self.seq.to_le_bytes());
        offset += 8;

        buf[offset..offset + 8].copy_from_slice(&self.vlog_offset.to_le_bytes());

        buf
    }

    /// Serialize into a provided buffer starting at offset
    ///
    /// Returns the number of bytes written (always KLOG_ENTRY_SIZE)
    pub fn serialize_into(&self, buf: &mut [u8], start: usize) -> usize {
        let data = self.serialize();
        buf[start..start + KLOG_ENTRY_SIZE].copy_from_slice(&data);
        KLOG_ENTRY_SIZE
    }

    /// Deserialize from bytes (little-endian, packed format)
    ///
    /// Expects exactly KLOG_ENTRY_SIZE (34) bytes
    pub fn deserialize(buf: &[u8]) -> Result<Self> {
        if buf.len() < KLOG_ENTRY_SIZE {
            return Err(Error::Corruption(format!(
                "klog entry too short: {} bytes, expected {}",
                buf.len(),
                KLOG_ENTRY_SIZE
            )));
        }

        let mut offset = 0;

        let version = buf[offset];
        offset += 1;

        let flags = buf[offset];
        offset += 1;

        let key_size = u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap());
        offset += 4;

        let value_size = u32::from_le_bytes(buf[offset..offset + 4].try_into().unwrap());
        offset += 4;

        let ttl = i64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let seq = u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap());
        offset += 8;

        let vlog_offset = u64::from_le_bytes(buf[offset..offset + 8].try_into().unwrap());

        Ok(Self {
            version,
            flags,
            key_size,
            value_size,
            ttl,
            seq,
            vlog_offset,
        })
    }

    /// Deserialize from a buffer starting at the given offset
    pub fn deserialize_at(buf: &[u8], start: usize) -> Result<Self> {
        if buf.len() < start + KLOG_ENTRY_SIZE {
            return Err(Error::Corruption(format!(
                "buffer too short for klog entry at offset {}: {} bytes available, need {}",
                start,
                buf.len() - start,
                KLOG_ENTRY_SIZE
            )));
        }
        Self::deserialize(&buf[start..])
    }
}

impl Default for KlogEntry {
    fn default() -> Self {
        Self {
            version: KLOG_ENTRY_VERSION,
            flags: 0,
            key_size: 0,
            value_size: 0,
            ttl: 0,
            seq: 0,
            vlog_offset: 0,
        }
    }
}

/// Size of serialized MultiCfTxnMetadata header (without cf names)
pub const MULTI_CF_TXN_METADATA_SIZE: usize = 9;

/// Metadata for multi-CF transaction entries
///
/// Written before KlogEntry when entry has the multi-CF flag set.
/// Binary layout (9 bytes header, then variable cf names):
/// ```text
/// num_participant_cfs: u8  (1 byte)  - number of CFs in transaction
/// checksum:            u64 (8 bytes) - xxhash64 of num_cfs + cf_names
/// [cf_names: variable length, null-terminated strings]
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MultiCfTxnMetadata {
    /// Number of column families participating in this transaction
    pub num_participant_cfs: u8,
    /// XXHash64 checksum of num_participant_cfs + cf_names
    pub checksum: u64,
    /// Names of participating column families
    pub cf_names: Vec<String>,
}

impl MultiCfTxnMetadata {
    /// Create new metadata and compute checksum
    pub fn new(cf_names: Vec<String>) -> Self {
        let num_participant_cfs = cf_names.len() as u8;
        let checksum = Self::compute_checksum(num_participant_cfs, &cf_names);
        Self {
            num_participant_cfs,
            checksum,
            cf_names,
        }
    }

    /// Compute xxhash64 checksum of metadata
    fn compute_checksum(num_cfs: u8, cf_names: &[String]) -> u64 {
        use xxhash_rust::xxh64::xxh64;

        let mut data = vec![num_cfs];
        for name in cf_names {
            data.extend_from_slice(name.as_bytes());
            data.push(0); // null terminator
        }
        xxh64(&data, 0)
    }

    /// Verify the checksum
    pub fn verify_checksum(&self) -> bool {
        let expected = Self::compute_checksum(self.num_participant_cfs, &self.cf_names);
        self.checksum == expected
    }

    /// Serialize header only (9 bytes)
    pub fn serialize_header(&self) -> [u8; MULTI_CF_TXN_METADATA_SIZE] {
        let mut buf = [0u8; MULTI_CF_TXN_METADATA_SIZE];
        buf[0] = self.num_participant_cfs;
        buf[1..9].copy_from_slice(&self.checksum.to_le_bytes());
        buf
    }

    /// Serialize complete metadata including CF names
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.push(self.num_participant_cfs);
        buf.extend_from_slice(&self.checksum.to_le_bytes());
        for name in &self.cf_names {
            buf.extend_from_slice(name.as_bytes());
            buf.push(0); // null terminator
        }
        buf
    }

    /// Deserialize from bytes
    pub fn deserialize(buf: &[u8]) -> Result<Self> {
        if buf.len() < MULTI_CF_TXN_METADATA_SIZE {
            return Err(Error::Corruption(format!(
                "multi-cf metadata too short: {} bytes, expected at least {}",
                buf.len(),
                MULTI_CF_TXN_METADATA_SIZE
            )));
        }

        let num_participant_cfs = buf[0];
        let checksum = u64::from_le_bytes(buf[1..9].try_into().unwrap());

        // Parse CF names (null-terminated strings)
        let mut cf_names = Vec::with_capacity(num_participant_cfs as usize);
        let mut offset = MULTI_CF_TXN_METADATA_SIZE;

        for _ in 0..num_participant_cfs {
            if offset >= buf.len() {
                return Err(Error::Corruption(
                    "multi-cf metadata: unexpected end of cf names".to_string(),
                ));
            }

            // Find null terminator
            let end = buf[offset..]
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(|| {
                    Error::Corruption("multi-cf metadata: missing null terminator".to_string())
                })?;

            let name = String::from_utf8(buf[offset..offset + end].to_vec()).map_err(|_| {
                Error::Corruption("multi-cf metadata: invalid utf8 in cf name".to_string())
            })?;

            cf_names.push(name);
            offset += end + 1; // skip past null terminator
        }

        let metadata = Self {
            num_participant_cfs,
            checksum,
            cf_names,
        };

        if !metadata.verify_checksum() {
            return Err(Error::Corruption(
                "multi-cf metadata: checksum mismatch".to_string(),
            ));
        }

        Ok(metadata)
    }
}

/// In-memory representation of a key-value pair
#[derive(Debug, Clone)]
pub struct KvPair {
    /// Klog entry metadata
    pub entry: KlogEntry,
    /// Key data
    pub key: Vec<u8>,
    /// Value data
    pub value: Vec<u8>,
}

impl KvPair {
    /// Create a new key-value pair
    pub fn new(key: Vec<u8>, value: Vec<u8>, seq: u64, ttl: i64) -> Self {
        let entry = KlogEntry::new(
            key.len() as u32,
            value.len() as u32,
            seq,
            ttl,
            false,
            0, // inline by default
        );
        Self { entry, key, value }
    }

    /// Create a tombstone (deletion marker)
    pub fn tombstone(key: Vec<u8>, seq: u64) -> Self {
        let entry = KlogEntry::new(
            key.len() as u32,
            0,
            seq,
            0,
            true, // is_tombstone
            0,
        );
        Self {
            entry,
            key,
            value: Vec::new(),
        }
    }

    /// Check if this is a tombstone
    #[inline]
    pub fn is_tombstone(&self) -> bool {
        self.entry.is_tombstone()
    }

    /// Check if this entry has expired
    #[inline]
    pub fn is_expired(&self) -> bool {
        self.entry.is_expired()
    }
}

/// Configuration for column family (subset relevant to SSTable)
#[derive(Debug, Clone)]
pub struct SSTableConfig {
    /// Compression type for klog blocks
    pub compression: CompressionType,
    /// Size of klog blocks in bytes
    pub klog_block_size: usize,
    /// Size of vlog blocks in bytes
    pub vlog_block_size: usize,
    /// Values >= this size go to vlog
    pub value_threshold: usize,
    /// Bloom filter false positive rate
    pub bloom_fpr: f64,
}

impl Default for SSTableConfig {
    fn default() -> Self {
        Self {
            compression: CompressionType::None,
            klog_block_size: DEFAULT_KLOG_BLOCK_SIZE,
            vlog_block_size: DEFAULT_VLOG_BLOCK_SIZE,
            value_threshold: DEFAULT_VALUE_THRESHOLD,
            bloom_fpr: 0.01, // 1% false positive rate
        }
    }
}

/// SSTable - An immutable sorted string table on disk
///
/// Consists of two files:
/// - `.klog`: Keys + metadata + inline small values + index + bloom filter
/// - `.vlog`: Large values (>= value_threshold bytes)
pub struct SSTable {
    /// Unique identifier
    pub id: u64,
    /// Path to .klog file
    pub klog_path: PathBuf,
    /// Path to .vlog file
    pub vlog_path: PathBuf,
    /// Minimum key in this SSTable
    pub min_key: Vec<u8>,
    /// Maximum key in this SSTable
    pub max_key: Vec<u8>,
    /// Total number of entries
    pub num_entries: u64,
    /// Number of klog blocks
    pub num_klog_blocks: AtomicU64,
    /// Number of vlog blocks
    pub num_vlog_blocks: AtomicU64,
    /// File offset where data blocks end (before index/bloom/metadata)
    pub klog_data_end_offset: u64,
    /// Size of klog file in bytes
    pub klog_size: u64,
    /// Size of vlog file in bytes
    pub vlog_size: u64,
    /// Maximum sequence number in this SSTable
    pub max_seq: u64,
    /// Bloom filter for fast negative lookups
    pub bloom_filter: Option<BloomFilter>,
    /// Succinct trie index for block lookup
    pub block_index: Option<Arc<SuccinctTrie>>,
    /// Reference count for safe deletion
    pub refcount: AtomicI32,
    /// Block manager for klog file
    pub klog_bm: Option<BlockManager>,
    /// Block manager for vlog file
    pub vlog_bm: Option<BlockManager>,
    /// Configuration
    pub config: SSTableConfig,
    /// Marked for deletion (waiting for refcount to reach 0)
    pub marked_for_deletion: AtomicI32,
}

impl SSTable {
    /// Create SSTable file paths from directory and id
    pub fn paths_from_id(dir: &std::path::Path, id: u64) -> (PathBuf, PathBuf) {
        let klog_path = dir.join(format!("{:016x}{}", id, KLOG_EXT));
        let vlog_path = dir.join(format!("{:016x}{}", id, VLOG_EXT));
        (klog_path, vlog_path)
    }

    /// Increment reference count
    pub fn add_ref(&self) -> i32 {
        self.refcount.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Decrement reference count
    /// Returns true if refcount reached 0
    pub fn release(&self) -> bool {
        let prev = self.refcount.fetch_sub(1, Ordering::SeqCst);
        prev == 1
    }

    /// Get current reference count
    pub fn ref_count(&self) -> i32 {
        self.refcount.load(Ordering::SeqCst)
    }

    /// Mark this SSTable for deletion
    pub fn mark_for_deletion(&self) {
        self.marked_for_deletion.store(1, Ordering::SeqCst);
    }

    /// Check if marked for deletion
    pub fn is_marked_for_deletion(&self) -> bool {
        self.marked_for_deletion.load(Ordering::SeqCst) != 0
    }

    /// Check if key might exist (using bloom filter)
    pub fn may_contain(&self, key: &[u8]) -> bool {
        match &self.bloom_filter {
            Some(bf) => bf.contains(key),
            None => true, // No bloom filter, assume key might exist
        }
    }

    /// Check if key is within range [min_key, max_key]
    pub fn key_in_range(&self, key: &[u8]) -> bool {
        key >= self.min_key.as_slice() && key <= self.max_key.as_slice()
    }
}

impl Default for SSTable {
    fn default() -> Self {
        Self {
            id: 0,
            klog_path: PathBuf::new(),
            vlog_path: PathBuf::new(),
            min_key: Vec::new(),
            max_key: Vec::new(),
            num_entries: 0,
            num_klog_blocks: AtomicU64::new(0),
            num_vlog_blocks: AtomicU64::new(0),
            klog_data_end_offset: 0,
            klog_size: 0,
            vlog_size: 0,
            max_seq: 0,
            bloom_filter: None,
            block_index: None,
            refcount: AtomicI32::new(0),
            klog_bm: None,
            vlog_bm: None,
            config: SSTableConfig::default(),
            marked_for_deletion: AtomicI32::new(0),
        }
    }
}

// Re-exports
pub use builder::SSTableBuilder;
pub use iter::SSTableIter;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_klog_entry_size() {
        // Verify the size constant matches actual serialized size
        let entry = KlogEntry::default();
        let serialized = entry.serialize();
        assert_eq!(serialized.len(), KLOG_ENTRY_SIZE);
        assert_eq!(KLOG_ENTRY_SIZE, 34);
    }

    #[test]
    fn test_klog_entry_new() {
        let entry = KlogEntry::new(10, 100, 42, 1234567890, false, 0);
        assert_eq!(entry.version, KLOG_ENTRY_VERSION);
        assert_eq!(entry.flags, 0);
        assert_eq!(entry.key_size, 10);
        assert_eq!(entry.value_size, 100);
        assert_eq!(entry.seq, 42);
        assert_eq!(entry.ttl, 1234567890);
        assert_eq!(entry.vlog_offset, 0);
        assert!(!entry.is_tombstone());
        assert!(entry.is_inline());
    }

    #[test]
    fn test_klog_entry_tombstone() {
        let entry = KlogEntry::new(10, 0, 42, 0, true, 0);
        assert!(entry.is_tombstone());
        assert_eq!(entry.flags, kv_flags::TOMBSTONE);
    }

    #[test]
    fn test_klog_entry_vlog_reference() {
        let entry = KlogEntry::new(10, 1024, 42, 0, false, 12345);
        assert!(!entry.is_inline());
        assert_eq!(entry.vlog_offset, 12345);
    }

    #[test]
    fn test_klog_entry_multi_cf() {
        let entry = KlogEntry::new(10, 100, MULTI_CF_SEQ_FLAG | 42, 0, false, 0);
        assert!(entry.is_multi_cf());
        assert_eq!(entry.sequence(), 42);

        let normal_entry = KlogEntry::new(10, 100, 42, 0, false, 0);
        assert!(!normal_entry.is_multi_cf());
        assert_eq!(normal_entry.sequence(), 42);
    }

    #[test]
    fn test_klog_entry_serialize_deserialize() {
        let original = KlogEntry::new(255, 1024 * 1024, 0xDEADBEEF, -12345, true, 0x123456789ABC);

        let serialized = original.serialize();
        assert_eq!(serialized.len(), KLOG_ENTRY_SIZE);

        let deserialized = KlogEntry::deserialize(&serialized).unwrap();
        assert_eq!(original, deserialized);
    }

    #[test]
    fn test_klog_entry_serialize_into() {
        let entry = KlogEntry::new(10, 100, 42, 0, false, 0);
        let mut buf = [0u8; 100];
        let written = entry.serialize_into(&mut buf, 10);
        assert_eq!(written, KLOG_ENTRY_SIZE);

        let deserialized = KlogEntry::deserialize_at(&buf, 10).unwrap();
        assert_eq!(entry, deserialized);
    }

    #[test]
    fn test_klog_entry_binary_layout() {
        // Test that binary layout matches C struct exactly
        let entry = KlogEntry {
            version: 5,
            flags: 1,
            key_size: 0x04030201,
            value_size: 0x08070605,
            ttl: 0x100F0E0D0C0B0A09_u64 as i64,
            seq: 0x1817161514131211,
            vlog_offset: 0x201F1E1D1C1B1A19,
        };

        let serialized = entry.serialize();

        // Check byte-by-byte layout
        assert_eq!(serialized[0], 5);   // version
        assert_eq!(serialized[1], 1);   // flags
        assert_eq!(&serialized[2..6], &[0x01, 0x02, 0x03, 0x04]);   // key_size LE
        assert_eq!(&serialized[6..10], &[0x05, 0x06, 0x07, 0x08]);  // value_size LE
        assert_eq!(&serialized[10..18], &[0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10]); // ttl LE
        assert_eq!(&serialized[18..26], &[0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18]); // seq LE
        assert_eq!(&serialized[26..34], &[0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E, 0x1F, 0x20]); // vlog_offset LE
    }

    #[test]
    fn test_klog_entry_deserialize_too_short() {
        let buf = [0u8; 10];
        let result = KlogEntry::deserialize(&buf);
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), Error::Corruption(_)));
    }

    #[test]
    fn test_multi_cf_txn_metadata_new() {
        let cf_names = vec!["default".to_string(), "users".to_string(), "logs".to_string()];
        let metadata = MultiCfTxnMetadata::new(cf_names.clone());

        assert_eq!(metadata.num_participant_cfs, 3);
        assert_eq!(metadata.cf_names, cf_names);
        assert!(metadata.verify_checksum());
    }

    #[test]
    fn test_multi_cf_txn_metadata_serialize_deserialize() {
        let cf_names = vec!["cf1".to_string(), "cf2".to_string()];
        let original = MultiCfTxnMetadata::new(cf_names);

        let serialized = original.serialize();
        let deserialized = MultiCfTxnMetadata::deserialize(&serialized).unwrap();

        assert_eq!(original.num_participant_cfs, deserialized.num_participant_cfs);
        assert_eq!(original.cf_names, deserialized.cf_names);
        assert_eq!(original.checksum, deserialized.checksum);
    }

    #[test]
    fn test_multi_cf_txn_metadata_checksum_validation() {
        let cf_names = vec!["test".to_string()];
        let mut metadata = MultiCfTxnMetadata::new(cf_names);

        // Corrupt the checksum
        metadata.checksum ^= 0xFF;
        assert!(!metadata.verify_checksum());
    }

    #[test]
    fn test_kv_pair_new() {
        let key = b"test_key".to_vec();
        let value = b"test_value".to_vec();
        let kv = KvPair::new(key.clone(), value.clone(), 42, 0);

        assert_eq!(kv.key, key);
        assert_eq!(kv.value, value);
        assert_eq!(kv.entry.key_size, 8);
        assert_eq!(kv.entry.value_size, 10);
        assert_eq!(kv.entry.seq, 42);
        assert!(!kv.is_tombstone());
    }

    #[test]
    fn test_kv_pair_tombstone() {
        let key = b"deleted_key".to_vec();
        let kv = KvPair::tombstone(key.clone(), 100);

        assert_eq!(kv.key, key);
        assert!(kv.value.is_empty());
        assert_eq!(kv.entry.value_size, 0);
        assert!(kv.is_tombstone());
    }

    #[test]
    fn test_sstable_paths_from_id() {
        let dir = std::path::Path::new("/data/db/cf");
        let (klog, vlog) = SSTable::paths_from_id(dir, 0x123);

        assert_eq!(klog.to_str().unwrap(), "/data/db/cf/0000000000000123.klog");
        assert_eq!(vlog.to_str().unwrap(), "/data/db/cf/0000000000000123.vlog");
    }

    #[test]
    fn test_sstable_refcount() {
        let sst = SSTable::default();

        assert_eq!(sst.ref_count(), 0);
        assert_eq!(sst.add_ref(), 1);
        assert_eq!(sst.ref_count(), 1);
        assert_eq!(sst.add_ref(), 2);
        assert_eq!(sst.ref_count(), 2);

        assert!(!sst.release()); // 2 -> 1, not zero
        assert_eq!(sst.ref_count(), 1);

        assert!(sst.release()); // 1 -> 0, reached zero
        assert_eq!(sst.ref_count(), 0);
    }

    #[test]
    fn test_sstable_marked_for_deletion() {
        let sst = SSTable::default();

        assert!(!sst.is_marked_for_deletion());
        sst.mark_for_deletion();
        assert!(sst.is_marked_for_deletion());
    }

    #[test]
    fn test_sstable_key_in_range() {
        let mut sst = SSTable::default();
        sst.min_key = b"aaa".to_vec();
        sst.max_key = b"zzz".to_vec();

        assert!(sst.key_in_range(b"aaa"));
        assert!(sst.key_in_range(b"mmm"));
        assert!(sst.key_in_range(b"zzz"));
        assert!(!sst.key_in_range(b"AAA"));
        assert!(!sst.key_in_range(b"000"));
    }

    #[test]
    fn test_sstable_config_default() {
        let config = SSTableConfig::default();

        assert_eq!(config.compression, CompressionType::None);
        assert_eq!(config.klog_block_size, DEFAULT_KLOG_BLOCK_SIZE);
        assert_eq!(config.vlog_block_size, DEFAULT_VLOG_BLOCK_SIZE);
        assert_eq!(config.value_threshold, DEFAULT_VALUE_THRESHOLD);
        assert!((config.bloom_fpr - 0.01).abs() < f64::EPSILON);
    }

    #[test]
    fn test_constants_match_c() {
        // Verify constants match C definitions
        assert_eq!(KLOG_EXT, ".klog");
        assert_eq!(VLOG_EXT, ".vlog");
        assert_eq!(SSTABLE_CACHE_PREFIX, "sst_");
        assert_eq!(LEVEL_PARTITION_PREFIX, "P");
        assert_eq!(DEFAULT_KLOG_BLOCK_SIZE, 32 * 1024);
        assert_eq!(DEFAULT_VLOG_BLOCK_SIZE, 4 * 1024);
        assert_eq!(DEFAULT_VALUE_THRESHOLD, 1024);
        assert_eq!(DEFAULT_MAX_OPEN_SSTABLES, 512);
        assert_eq!(DEFAULT_L0_COMPACTION_THRESHOLD, 4);
        assert_eq!(kv_flags::TOMBSTONE, 0x01);
        assert_eq!(MULTI_CF_SEQ_FLAG, 1u64 << 63);
    }
}
