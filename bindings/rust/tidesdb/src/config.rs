//! Configuration types for TidesDB.
//!
//! # Rust Concept: Builder Pattern
//!
//! The builder pattern provides a flexible, readable way to construct objects:
//!
//! ```rust,ignore
//! let config = Config::builder()
//!     .path("/tmp/mydb")
//!     .flush_threads(4)
//!     .compaction_threads(2)
//!     .build();
//! ```
//!
//! Benefits:
//! - Named parameters (clearer than positional)
//! - Optional parameters with sensible defaults
//! - Validation at build time
//! - Immutable final object

use std::ffi::CString;
use std::path::Path;
use tidesdb_sys::*;

// ============================================================================
// Enums for configuration options
// ============================================================================

/// Compression algorithm for column family data.
///
/// # Rust Concept: Enums with Methods
///
/// Rust enums are "algebraic data types" - each variant is a distinct type.
/// We can add methods to enums just like structs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Compression {
    /// No compression (fastest writes, largest storage)
    #[default]
    None,

    /// LZ4 compression (fast, good compression ratio)
    Lz4,

    /// Zstandard compression (slower, better compression)
    Zstd,

    /// Snappy compression (Google's fast compressor)
    /// Note: Not available on Solaris
    #[cfg(not(target_os = "solaris"))]
    Snappy,
}

impl Compression {
    /// Convert to the C enum type.
    pub(crate) fn to_ffi(self) -> compression_algorithm {
        match self {
            Compression::None => compression_algorithm::NO_COMPRESSION,
            Compression::Lz4 => compression_algorithm::LZ4_COMPRESSION,
            Compression::Zstd => compression_algorithm::ZSTD_COMPRESSION,
            #[cfg(not(target_os = "solaris"))]
            Compression::Snappy => compression_algorithm::SNAPPY_COMPRESSION,
        }
    }
}

/// Transaction isolation level.
///
/// # Isolation Levels Explained
///
/// Isolation levels control what data a transaction can see:
///
/// | Level | Dirty Reads | Non-Repeatable | Phantom |
/// |-------|-------------|----------------|---------|
/// | ReadUncommitted | Yes | Yes | Yes |
/// | ReadCommitted | No | Yes | Yes |
/// | RepeatableRead | No | No | Yes |
/// | Snapshot | No | No | Partial |
/// | Serializable | No | No | No |
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IsolationLevel {
    /// Sees uncommitted changes from other transactions (dirty reads).
    /// Fastest but least consistent.
    ReadUncommitted,

    /// Only sees committed data. Each read may see different values
    /// if other transactions commit between reads.
    #[default]
    ReadCommitted,

    /// Takes a snapshot at transaction start. Point reads are consistent,
    /// but range queries may see new rows (phantom reads).
    RepeatableRead,

    /// Snapshot isolation with first-committer-wins conflict detection.
    /// Good for financial transactions.
    Snapshot,

    /// Full serializability using SSI (Serializable Snapshot Isolation).
    /// Highest consistency but lowest concurrency.
    Serializable,
}

impl IsolationLevel {
    /// Convert to the C enum type.
    pub(crate) fn to_ffi(self) -> tidesdb_isolation_level_t {
        match self {
            IsolationLevel::ReadUncommitted => {
                tidesdb_isolation_level_t::TDB_ISOLATION_READ_UNCOMMITTED
            }
            IsolationLevel::ReadCommitted => {
                tidesdb_isolation_level_t::TDB_ISOLATION_READ_COMMITTED
            }
            IsolationLevel::RepeatableRead => {
                tidesdb_isolation_level_t::TDB_ISOLATION_REPEATABLE_READ
            }
            IsolationLevel::Snapshot => tidesdb_isolation_level_t::TDB_ISOLATION_SNAPSHOT,
            IsolationLevel::Serializable => tidesdb_isolation_level_t::TDB_ISOLATION_SERIALIZABLE,
        }
    }
}

/// WAL (Write-Ahead Log) synchronization mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// OS-managed flushing. Best performance but may lose recent writes on crash.
    #[default]
    None,

    /// fsync on every write. Safest but slowest.
    Full,

    /// Periodic syncing at configured interval. Balanced approach.
    Interval,
}

impl SyncMode {
    pub(crate) fn to_ffi(self) -> tidesdb_sync_mode_t {
        match self {
            SyncMode::None => tidesdb_sync_mode_t::TDB_SYNC_NONE,
            SyncMode::Full => tidesdb_sync_mode_t::TDB_SYNC_FULL,
            SyncMode::Interval => tidesdb_sync_mode_t::TDB_SYNC_INTERVAL,
        }
    }
}

/// Logging verbosity level.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LogLevel {
    /// Detailed debugging information
    Debug,

    /// General informational messages
    #[default]
    Info,

    /// Warnings (recoverable issues)
    Warn,

    /// Errors (operation failures)
    Error,

    /// Fatal errors (unrecoverable)
    Fatal,

    /// Disable all logging
    None,
}

impl LogLevel {
    pub(crate) fn to_ffi(self) -> tidesdb_log_level_t {
        match self {
            LogLevel::Debug => tidesdb_log_level_t::TDB_LOG_DEBUG,
            LogLevel::Info => tidesdb_log_level_t::TDB_LOG_INFO,
            LogLevel::Warn => tidesdb_log_level_t::TDB_LOG_WARN,
            LogLevel::Error => tidesdb_log_level_t::TDB_LOG_ERROR,
            LogLevel::Fatal => tidesdb_log_level_t::TDB_LOG_FATAL,
            LogLevel::None => tidesdb_log_level_t::TDB_LOG_NONE,
        }
    }
}

// ============================================================================
// Database Configuration
// ============================================================================

/// Builder for database configuration.
///
/// # Rust Concept: Default Trait
///
/// The `#[derive(Default)]` generates a `default()` method that creates
/// an instance with all fields set to their default values.
#[derive(Debug, Clone)]
pub struct ConfigBuilder {
    path: Option<String>,
    flush_threads: i32,
    compaction_threads: i32,
    log_level: LogLevel,
    block_cache_size: usize,
    max_open_sstables: usize,
    wait_for_txns_on_close: bool,
}

impl Default for ConfigBuilder {
    fn default() -> Self {
        Self {
            path: None,
            flush_threads: 2,
            compaction_threads: 2,
            log_level: LogLevel::Info,
            block_cache_size: 64 * 1024 * 1024, // 64 MB
            max_open_sstables: 512,
            wait_for_txns_on_close: false,
        }
    }
}

impl ConfigBuilder {
    /// Set the database directory path (required).
    ///
    /// # Rust Concept: `impl AsRef<Path>`
    ///
    /// This accepts any type that can be converted to a `Path` reference:
    /// - `&str`
    /// - `String`
    /// - `&Path`
    /// - `PathBuf`
    ///
    /// This makes the API more flexible without runtime overhead.
    pub fn path(mut self, path: impl AsRef<Path>) -> Self {
        self.path = Some(path.as_ref().to_string_lossy().into_owned());
        self
    }

    /// Set the number of threads for flushing memtables to disk.
    pub fn flush_threads(mut self, n: i32) -> Self {
        self.flush_threads = n;
        self
    }

    /// Set the number of threads for compacting SSTables.
    pub fn compaction_threads(mut self, n: i32) -> Self {
        self.compaction_threads = n;
        self
    }

    /// Set the logging verbosity level.
    pub fn log_level(mut self, level: LogLevel) -> Self {
        self.log_level = level;
        self
    }

    /// Set the block cache size in bytes.
    ///
    /// The block cache caches SSTable blocks in memory for faster reads.
    pub fn block_cache_size(mut self, size: usize) -> Self {
        self.block_cache_size = size;
        self
    }

    /// Set the maximum number of open SSTable files.
    pub fn max_open_sstables(mut self, max: usize) -> Self {
        self.max_open_sstables = max;
        self
    }

    /// Whether to wait for active transactions when closing.
    ///
    /// - `false` (default): Close immediately, active transactions will fail
    /// - `true`: Wait up to a timeout for transactions to complete
    pub fn wait_for_txns_on_close(mut self, wait: bool) -> Self {
        self.wait_for_txns_on_close = wait;
        self
    }

    /// Build the configuration.
    ///
    /// # Panics
    ///
    /// Panics if the path was not set.
    pub fn build(self) -> Config {
        let path = self.path.expect("database path must be set with .path()");
        Config {
            path: CString::new(path).expect("path contains null byte"),
            flush_threads: self.flush_threads,
            compaction_threads: self.compaction_threads,
            log_level: self.log_level,
            block_cache_size: self.block_cache_size,
            max_open_sstables: self.max_open_sstables,
            wait_for_txns_on_close: self.wait_for_txns_on_close,
        }
    }
}

/// Database configuration.
///
/// Create using `Config::builder()`.
pub struct Config {
    pub(crate) path: CString,
    pub(crate) flush_threads: i32,
    pub(crate) compaction_threads: i32,
    pub(crate) log_level: LogLevel,
    pub(crate) block_cache_size: usize,
    pub(crate) max_open_sstables: usize,
    pub(crate) wait_for_txns_on_close: bool,
}

impl Config {
    /// Create a new configuration builder.
    pub fn builder() -> ConfigBuilder {
        ConfigBuilder::default()
    }

    /// Convert to the C struct.
    ///
    /// # Safety
    ///
    /// The returned struct contains a pointer to `self.path`. The caller
    /// must ensure `self` outlives any use of the returned struct.
    pub(crate) fn to_ffi(&self) -> tidesdb_config_t {
        tidesdb_config_t {
            db_path: self.path.as_ptr() as *mut _,
            num_flush_threads: self.flush_threads,
            num_compaction_threads: self.compaction_threads,
            log_level: self.log_level.to_ffi(),
            block_cache_size: self.block_cache_size,
            max_open_sstables: self.max_open_sstables,
            wait_for_txns_on_close: if self.wait_for_txns_on_close { 1 } else { 0 },
        }
    }
}

// ============================================================================
// Column Family Configuration
// ============================================================================

/// Builder for column family configuration.
#[derive(Debug, Clone)]
pub struct ColumnFamilyConfigBuilder {
    write_buffer_size: usize,
    compression: Compression,
    enable_bloom_filter: bool,
    bloom_fpr: f64,
    sync_mode: SyncMode,
    sync_interval_us: u64,
    default_isolation: IsolationLevel,
}

impl Default for ColumnFamilyConfigBuilder {
    fn default() -> Self {
        Self {
            write_buffer_size: 64 * 1024 * 1024, // 64 MB
            compression: Compression::None,
            enable_bloom_filter: true,
            bloom_fpr: 0.01,
            sync_mode: SyncMode::None,
            sync_interval_us: 128000,
            default_isolation: IsolationLevel::ReadCommitted,
        }
    }
}

impl ColumnFamilyConfigBuilder {
    /// Set the write buffer (memtable) size in bytes.
    ///
    /// Larger buffers mean fewer flushes but more memory usage.
    pub fn write_buffer_size(mut self, size: usize) -> Self {
        self.write_buffer_size = size;
        self
    }

    /// Set the compression algorithm.
    pub fn compression(mut self, algo: Compression) -> Self {
        self.compression = algo;
        self
    }

    /// Configure the bloom filter.
    ///
    /// - `enabled`: Whether to use bloom filters
    /// - `fpr`: False positive rate (0.01 = 1%)
    ///
    /// Bloom filters speed up negative lookups (key doesn't exist).
    pub fn bloom_filter(mut self, enabled: bool, fpr: f64) -> Self {
        self.enable_bloom_filter = enabled;
        self.bloom_fpr = fpr;
        self
    }

    /// Set the WAL sync mode.
    pub fn sync_mode(mut self, mode: SyncMode) -> Self {
        self.sync_mode = mode;
        self
    }

    /// Set the sync interval in microseconds (for SyncMode::Interval).
    pub fn sync_interval_us(mut self, us: u64) -> Self {
        self.sync_interval_us = us;
        self
    }

    /// Set the default isolation level for transactions.
    pub fn default_isolation(mut self, level: IsolationLevel) -> Self {
        self.default_isolation = level;
        self
    }

    /// Build the column family configuration.
    pub fn build(self) -> ColumnFamilyConfig {
        ColumnFamilyConfig {
            write_buffer_size: self.write_buffer_size,
            compression: self.compression,
            enable_bloom_filter: self.enable_bloom_filter,
            bloom_fpr: self.bloom_fpr,
            sync_mode: self.sync_mode,
            sync_interval_us: self.sync_interval_us,
            default_isolation: self.default_isolation,
        }
    }
}

/// Column family configuration.
///
/// Create using `ColumnFamilyConfig::builder()`.
#[derive(Debug, Clone)]
pub struct ColumnFamilyConfig {
    pub(crate) write_buffer_size: usize,
    pub(crate) compression: Compression,
    pub(crate) enable_bloom_filter: bool,
    pub(crate) bloom_fpr: f64,
    pub(crate) sync_mode: SyncMode,
    pub(crate) sync_interval_us: u64,
    pub(crate) default_isolation: IsolationLevel,
}

impl ColumnFamilyConfig {
    /// Create a new configuration builder.
    pub fn builder() -> ColumnFamilyConfigBuilder {
        ColumnFamilyConfigBuilder::default()
    }

    /// Convert to the C struct.
    pub(crate) fn to_ffi(&self) -> tidesdb_column_family_config_t {
        // Start with defaults from C
        let mut config = unsafe { tidesdb_default_column_family_config() };

        // Override with our settings
        config.write_buffer_size = self.write_buffer_size;
        config.compression_algorithm = self.compression.to_ffi();
        config.enable_bloom_filter = if self.enable_bloom_filter { 1 } else { 0 };
        config.bloom_fpr = self.bloom_fpr;
        config.sync_mode = self.sync_mode.to_ffi() as i32;
        config.sync_interval_us = self.sync_interval_us;
        config.default_isolation_level = self.default_isolation.to_ffi();

        config
    }
}

impl Default for ColumnFamilyConfig {
    fn default() -> Self {
        ColumnFamilyConfigBuilder::default().build()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_builder() {
        let config = Config::builder()
            .path("/tmp/test")
            .flush_threads(4)
            .compaction_threads(2)
            .build();

        assert_eq!(config.flush_threads, 4);
        assert_eq!(config.compaction_threads, 2);
    }

    #[test]
    fn test_column_family_config_builder() {
        let cf_config = ColumnFamilyConfig::builder()
            .compression(Compression::Lz4)
            .bloom_filter(true, 0.05)
            .build();

        assert_eq!(cf_config.compression, Compression::Lz4);
        assert!(cf_config.enable_bloom_filter);
        assert!((cf_config.bloom_fpr - 0.05).abs() < f64::EPSILON);
    }

    #[test]
    fn test_isolation_level_default() {
        assert_eq!(IsolationLevel::default(), IsolationLevel::ReadCommitted);
    }
}
