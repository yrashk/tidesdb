# TidesDB C to Rust Conversion Plan

## Executive Summary

This document outlines a faithful conversion of TidesDB from C to idiomatic Rust while preserving the architectural decisions, performance characteristics, and correctness guarantees of the original implementation.

---

## 1. Project Structure

### Proposed Crate Organization

```
tidesdb-rs/
├── Cargo.toml                 # Workspace root
├── crates/
│   ├── tidesdb/               # Main library crate
│   │   ├── src/
│   │   │   ├── lib.rs
│   │   │   ├── db.rs          # Core database (from tidesdb.c)
│   │   │   ├── column_family.rs
│   │   │   ├── memtable/
│   │   │   │   ├── mod.rs
│   │   │   │   └── skip_list.rs
│   │   │   ├── sstable/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── klog.rs
│   │   │   │   ├── vlog.rs
│   │   │   │   └── builder.rs
│   │   │   ├── block/
│   │   │   │   ├── mod.rs
│   │   │   │   └── manager.rs
│   │   │   ├── cache/
│   │   │   │   ├── mod.rs
│   │   │   │   └── lru.rs
│   │   │   ├── index/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── bloom.rs
│   │   │   │   └── succinct_trie.rs
│   │   │   ├── compaction/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── strategy.rs
│   │   │   │   └── merge.rs
│   │   │   ├── wal/
│   │   │   │   └── mod.rs
│   │   │   ├── txn/
│   │   │   │   ├── mod.rs
│   │   │   │   ├── buffer.rs
│   │   │   │   └── isolation.rs
│   │   │   ├── config.rs
│   │   │   ├── error.rs
│   │   │   ├── comparator.rs
│   │   │   ├── compression.rs
│   │   │   └── queue.rs
│   │   └── Cargo.toml
│   ├── tidesdb-bench/         # Benchmarks
│   └── tidesdb-ffi/           # Optional C FFI bindings
├── tests/                     # Integration tests
└── examples/
```

---

## 2. Dependency Mapping

| C Component | Rust Equivalent |
|-------------|-----------------|
| `<stdatomic.h>` | `std::sync::atomic` |
| `pthread_rwlock_t` | `parking_lot::RwLock` or `std::sync::RwLock` |
| `pthread_mutex_t` | `parking_lot::Mutex` or `std::sync::Mutex` |
| `pthread_cond_t` | `std::sync::Condvar` or `crossbeam::sync` |
| `xxhash` (external) | `xxhash-rust` crate |
| `inih` (external) | `rust-ini` or `configparser` crate |
| Snappy compression | `snap` crate |
| LZ4 compression | `lz4` crate |
| Zstandard compression | `zstd` crate |
| Manual memory (`malloc`/`free`) | Rust ownership + `Box`, `Vec`, `Arc` |
| File I/O (`fopen`, `fread`) | `std::fs::File`, `std::io::{Read, Write, Seek}` |
| Platform compat (`compat.h`) | `cfg` attributes + conditional compilation |

### Cargo.toml Dependencies

```toml
[dependencies]
parking_lot = "0.12"
crossbeam = "0.8"
crossbeam-epoch = "0.9"      # For hazard pointer replacement
bytes = "1.5"
thiserror = "1.0"
snap = "1.1"                  # Snappy
lz4 = "1.24"
zstd = "0.13"
xxhash-rust = { version = "0.8", features = ["xxh64"] }
configparser = "3.0"
memmap2 = "0.9"               # Optional memory-mapped I/O
rand = "0.8"                  # For skip list level generation

[dev-dependencies]
criterion = "0.5"
tempfile = "3.10"
proptest = "1.4"              # Property-based testing
```

---

## 3. Type Mapping Strategy

### Core Types

| C Type | Rust Type |
|--------|-----------|
| `uint8_t*` (byte buffer) | `Vec<u8>` or `Bytes` |
| `char*` (owned string) | `String` or `Vec<u8>` |
| `const char*` (borrowed) | `&[u8]` or `&str` |
| `size_t` | `usize` |
| `int64_t` | `i64` |
| `uint64_t` | `u64` |
| `_Atomic uint64_t` | `AtomicU64` |
| `bool` | `bool` |
| Packed structs | `#[repr(C, packed)]` or manual serialization |

### Error Handling

```rust
// Convert C error codes to Rust Result type
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("memory allocation failed")]
    Memory,
    #[error("invalid argument: {0}")]
    InvalidArgs(String),
    #[error("key not found")]
    NotFound,
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("data corruption detected")]
    Corruption,
    #[error("transaction conflict")]
    Conflict,
    #[error("lock acquisition failed")]
    Lock,
    #[error("value too large")]
    TooLarge,
    #[error("column family not found: {0}")]
    CfNotFound(String),
    #[error("column family already exists: {0}")]
    CfExists(String),
}

pub type Result<T> = std::result::Result<T, Error>;
```

---

## 4. Module-by-Module Conversion

### Phase 1: Foundation (No Dependencies on Other Modules)

#### 4.1 Error Types (`error.rs`)
- Define `Error` enum matching all `TDB_ERR_*` codes
- Implement `std::error::Error` trait
- Create `Result<T>` type alias

#### 4.2 Compression (`compression.rs`)
```rust
pub enum CompressionType {
    None,
    Snappy,
    Lz4,
    Zstd,
}

pub trait Compressor: Send + Sync {
    fn compress(&self, input: &[u8]) -> Result<Vec<u8>>;
    fn decompress(&self, input: &[u8], output: &mut Vec<u8>) -> Result<()>;
}
```

#### 4.3 Bloom Filter (`index/bloom.rs`)
- Implement sparse-encoded bloom filter
- Use xxhash for hashing
- Match serialization format for compatibility

```rust
pub struct BloomFilter {
    bits: Vec<u64>,
    num_hashes: u32,
    num_bits: u64,
}

impl BloomFilter {
    pub fn new(expected_items: usize, false_positive_rate: f64) -> Self;
    pub fn insert(&mut self, key: &[u8]);
    pub fn may_contain(&self, key: &[u8]) -> bool;
    pub fn serialize(&self) -> Vec<u8>;  // Sparse encoding
    pub fn deserialize(data: &[u8]) -> Result<Self>;
}
```

#### 4.4 Queue (`queue.rs`)
- Lock-free FIFO queue using `crossbeam`
- Or implement custom with `AtomicPtr`

```rust
pub struct Queue<T> {
    // Use crossbeam-queue or custom implementation
}

impl<T> Queue<T> {
    pub fn push(&self, item: T);
    pub fn pop(&self) -> Option<T>;
    pub fn pop_blocking(&self) -> T;  // With condvar
}
```

#### 4.5 Comparator (`comparator.rs`)
```rust
pub type CompareFn = fn(&[u8], &[u8]) -> std::cmp::Ordering;

pub struct Comparator {
    name: String,
    compare: CompareFn,
}

// Built-in comparators
pub fn memcmp_comparator(a: &[u8], b: &[u8]) -> Ordering;
pub fn reverse_memcmp_comparator(a: &[u8], b: &[u8]) -> Ordering;
```

---

### Phase 2: Storage Layer

#### 4.6 Block Manager (`block/manager.rs`)

```rust
pub struct BlockManager {
    file: File,
    block_size: usize,
    compression: CompressionType,
}

impl BlockManager {
    pub fn create(path: &Path, block_size: usize, compression: CompressionType) -> Result<Self>;
    pub fn open(path: &Path) -> Result<Self>;
    pub fn write_block(&mut self, data: &[u8]) -> Result<u64>;  // Returns offset
    pub fn read_block(&self, offset: u64) -> Result<Vec<u8>>;
    pub fn sync(&self) -> Result<()>;
}

pub struct BlockCursor {
    manager: Arc<BlockManager>,
    current_offset: u64,
}
```

#### 4.7 LRU Cache (`cache/lru.rs`)

Faithful translation of lock-free LRU with hazard pointers:

```rust
use crossbeam_epoch::{self as epoch, Atomic, Owned, Shared};

pub struct LruCache<K, V> {
    capacity: usize,
    entries: Vec<Atomic<CacheEntry<K, V>>>,
    // Clock hand for approximation
    clock_hand: AtomicUsize,
}

struct CacheEntry<K, V> {
    key: K,
    value: V,
    ref_count: AtomicU32,
    accessed: AtomicBool,
}

impl<K: Hash + Eq, V> LruCache<K, V> {
    pub fn get(&self, key: &K) -> Option<Guard<V>>;  // Returns guarded reference
    pub fn insert(&self, key: K, value: V);
    pub fn remove(&self, key: &K) -> Option<V>;
}
```

---

### Phase 3: Index Structures

#### 4.8 Skip List (`memtable/skip_list.rs`)

Lock-free skip list with MVCC:

```rust
const MAX_LEVEL: usize = 32;
const PROBABILITY: f64 = 0.25;

pub struct SkipList<C: Fn(&[u8], &[u8]) -> Ordering> {
    head: AtomicPtr<Node>,
    comparator: C,
    max_level: AtomicUsize,
    len: AtomicUsize,
}

struct Node {
    key: Vec<u8>,
    versions: AtomicPtr<Version>,  // MVCC chain
    forward: [AtomicPtr<Node>; MAX_LEVEL],
    backward: AtomicPtr<Node>,
    level: usize,
}

struct Version {
    value: Option<Vec<u8>>,  // None = tombstone
    seq_num: u64,
    ttl: Option<u64>,
    next: AtomicPtr<Version>,
    deleted: AtomicBool,
}

impl<C> SkipList<C> {
    pub fn insert(&self, key: &[u8], value: &[u8], seq: u64, ttl: Option<u64>) -> Result<()>;
    pub fn get(&self, key: &[u8], snapshot_seq: u64) -> Option<Vec<u8>>;
    pub fn delete(&self, key: &[u8], seq: u64) -> Result<()>;
    pub fn iter(&self) -> SkipListIter;
    pub fn iter_from(&self, key: &[u8]) -> SkipListIter;
}
```

#### 4.9 Succinct Trie (`index/succinct_trie.rs`)

LOUDS-encoded trie for block indexes:

```rust
pub struct SuccinctTrie {
    louds: BitVec,       // LOUDS bit sequence
    labels: Vec<u8>,     // Node labels
    values: Vec<u64>,    // Associated block offsets
    // Rank/select support structures
    rank_cache: Vec<u32>,
}

impl SuccinctTrie {
    pub fn build(keys: &[(&[u8], u64)]) -> Self;
    pub fn lookup(&self, key: &[u8]) -> Option<u64>;
    pub fn predecessor(&self, key: &[u8]) -> Option<(Vec<u8>, u64)>;
    pub fn serialize(&self) -> Vec<u8>;
    pub fn deserialize(data: &[u8]) -> Result<Self>;
}

// Streaming builder for large datasets
pub struct SuccinctTrieBuilder {
    // Disk-based construction for memory efficiency
}
```

---

### Phase 4: SSTable Layer

#### 4.10 SSTable (`sstable/mod.rs`)

```rust
pub struct SSTable {
    klog: BlockManager,
    vlog: Option<BlockManager>,  // Separate value log
    bloom: BloomFilter,
    index: SuccinctTrie,
    min_key: Vec<u8>,
    max_key: Vec<u8>,
    entry_count: u64,
    ref_count: AtomicU32,
}

#[repr(C, packed)]
struct KlogEntry {
    version: u8,
    flags: u8,
    key_size: u32,
    value_size: u32,
    ttl: u64,
    seq_num: u64,
    vlog_offset: u64,  // 0 if inline
}

impl SSTable {
    pub fn get(&self, key: &[u8], snapshot_seq: u64) -> Result<Option<Vec<u8>>>;
    pub fn iter(&self) -> SSTableIter;
    pub fn iter_from(&self, key: &[u8]) -> SSTableIter;
}

pub struct SSTableBuilder {
    config: SSTableConfig,
    klog_builder: BlockManager,
    vlog_builder: Option<BlockManager>,
    bloom_builder: BloomFilter,
    index_entries: Vec<(Vec<u8>, u64)>,
}
```

---

### Phase 5: WAL and Recovery

#### 4.11 Write-Ahead Log (`wal/mod.rs`)

```rust
pub struct Wal {
    block_manager: BlockManager,
    current_seq: AtomicU64,
}

pub struct WalEntry {
    seq_num: u64,
    key: Vec<u8>,
    value: Option<Vec<u8>>,  // None = tombstone
    ttl: Option<u64>,
    // Multi-CF transaction metadata
    txn_id: Option<u64>,
    participating_cfs: Option<Vec<String>>,
}

impl Wal {
    pub fn append(&mut self, entry: &WalEntry) -> Result<()>;
    pub fn sync(&self) -> Result<()>;
    pub fn iter(&self) -> WalIter;
    pub fn rotate(&mut self) -> Result<()>;
}

pub fn recover_wal(path: &Path) -> Result<Vec<WalEntry>>;
```

---

### Phase 6: Transaction Layer

#### 4.12 Transaction Buffer (`txn/buffer.rs`)

ABA-protected slot allocation:

```rust
pub struct TxnBuffer {
    slots: Vec<AtomicU64>,  // Packed: (epoch << 32) | slot_data
    capacity: usize,
}

pub struct TxnSlot {
    index: usize,
    epoch: u32,
}

impl TxnBuffer {
    pub fn acquire(&self) -> Option<TxnSlot>;
    pub fn release(&self, slot: TxnSlot);
    pub fn is_active(&self, slot: &TxnSlot) -> bool;
}
```

#### 4.13 Transaction (`txn/mod.rs`)

```rust
pub enum IsolationLevel {
    ReadUncommitted,
    ReadCommitted,
    RepeatableRead,
    Snapshot,
    Serializable,  // SSI
}

pub struct Transaction {
    id: u64,
    snapshot_seq: u64,
    isolation: IsolationLevel,
    read_set: HashSet<Vec<u8>>,
    write_set: HashMap<Vec<u8>, Option<Vec<u8>>>,
    // For multi-CF
    participating_cfs: Vec<String>,
    is_multi_cf: bool,
}

impl Transaction {
    pub fn get(&mut self, cf: &ColumnFamily, key: &[u8]) -> Result<Option<Vec<u8>>>;
    pub fn put(&mut self, cf: &ColumnFamily, key: &[u8], value: &[u8]) -> Result<()>;
    pub fn delete(&mut self, cf: &ColumnFamily, key: &[u8]) -> Result<()>;
    pub fn commit(self) -> Result<()>;
    pub fn rollback(self);
}
```

---

### Phase 7: Compaction

#### 4.14 Merge Heap (`compaction/merge.rs`)

```rust
pub struct MergeHeap<'a> {
    heap: BinaryHeap<MergeEntry<'a>>,
    comparator: CompareFn,
}

struct MergeEntry<'a> {
    key: &'a [u8],
    value: Option<&'a [u8]>,
    seq_num: u64,
    source: MergeSource,
}

enum MergeSource {
    Memtable(usize),
    SSTable(usize, usize),  // level, index
}
```

#### 4.15 Compaction Strategy (`compaction/strategy.rs`)

```rust
pub enum CompactionStrategy {
    FullPreemptive,   // L0 -> L1
    Dividing,         // L1 -> L(dividing)
    Partitioned,      // Deep levels
}

pub struct CompactionJob {
    cf_name: String,
    source_level: usize,
    target_level: usize,
    strategy: CompactionStrategy,
    input_sstables: Vec<Arc<SSTable>>,
}

pub fn select_compaction(cf: &ColumnFamily) -> Option<CompactionJob>;
pub fn execute_compaction(job: CompactionJob) -> Result<Vec<SSTable>>;
```

---

### Phase 8: Column Family and Database

#### 4.16 Column Family (`column_family.rs`)

```rust
pub struct ColumnFamily {
    name: String,
    config: ColumnFamilyConfig,

    // Memory layer
    active_memtable: RwLock<Arc<SkipList>>,
    immutable_memtables: RwLock<VecDeque<Arc<SkipList>>>,

    // Persistent layer
    levels: RwLock<Vec<Vec<Arc<SSTable>>>>,

    // WAL
    wal: Mutex<Wal>,

    // Sequences
    next_seq: AtomicU64,
    commit_seq: AtomicU64,

    // Locks
    flush_lock: Mutex<()>,
    compaction_lock: Mutex<()>,

    // Active transactions
    txn_buffer: TxnBuffer,
}
```

#### 4.17 Database (`db.rs`)

```rust
pub struct TidesDb {
    path: PathBuf,
    config: Config,

    // Column families
    column_families: RwLock<HashMap<String, Arc<ColumnFamily>>>,

    // Block cache (shared)
    block_cache: Arc<LruCache<(String, u64), Vec<u8>>>,

    // Comparators
    comparators: Mutex<HashMap<String, Comparator>>,

    // Background threads
    flush_pool: ThreadPool,
    compaction_pool: ThreadPool,
    sync_thread: Option<JoinHandle<()>>,

    // State
    is_open: AtomicBool,
    global_txn_seq: AtomicU64,
}

impl TidesDb {
    pub fn open(path: &Path, config: Config) -> Result<Self>;
    pub fn close(self) -> Result<()>;

    // Column family management
    pub fn create_column_family(&self, name: &str, config: ColumnFamilyConfig) -> Result<()>;
    pub fn drop_column_family(&self, name: &str) -> Result<()>;
    pub fn get_column_family(&self, name: &str) -> Result<Arc<ColumnFamily>>;

    // Single-key operations
    pub fn get(&self, cf: &str, key: &[u8]) -> Result<Option<Vec<u8>>>;
    pub fn put(&self, cf: &str, key: &[u8], value: &[u8]) -> Result<()>;
    pub fn delete(&self, cf: &str, key: &[u8]) -> Result<()>;

    // Transactions
    pub fn begin_transaction(&self, isolation: IsolationLevel) -> Transaction;

    // Iteration
    pub fn iter(&self, cf: &str) -> Result<DbIter>;
    pub fn range(&self, cf: &str, start: &[u8], end: &[u8]) -> Result<DbIter>;

    // Maintenance
    pub fn flush(&self, cf: &str) -> Result<()>;
    pub fn compact(&self, cf: &str) -> Result<()>;
}
```

---

## 5. Concurrency Model Translation

### Atomic Operations

| C Pattern | Rust Pattern |
|-----------|--------------|
| `atomic_load(&x)` | `x.load(Ordering::Acquire)` |
| `atomic_store(&x, v)` | `x.store(v, Ordering::Release)` |
| `atomic_compare_exchange_weak` | `x.compare_exchange_weak(..., Ordering::AcqRel, Ordering::Acquire)` |
| `atomic_fetch_add` | `x.fetch_add(v, Ordering::AcqRel)` |

### Lock Patterns

```rust
// Read-heavy workloads: use parking_lot for performance
use parking_lot::{RwLock, Mutex};

// Lock ordering (maintain hierarchy from C):
// 1. cf_list_lock (database level)
// 2. levels_lock (column family level)
// 3. flush_lock (column family level)
// 4. compaction_lock (column family level)
```

### Hazard Pointers

Replace C hazard pointers with `crossbeam-epoch`:

```rust
use crossbeam_epoch::{self as epoch, Atomic, Guard, Owned, Shared};

fn safe_read<T>(atomic: &Atomic<T>) -> Option<&T> {
    let guard = epoch::pin();
    let shared = atomic.load(Ordering::Acquire, &guard);
    // Data is protected while guard is alive
    unsafe { shared.as_ref() }
}
```

---

## 6. Platform Compatibility

```rust
// Conditional compilation for platform-specific code
#[cfg(target_os = "linux")]
fn sync_file(file: &File) -> io::Result<()> {
    file.sync_data()  // fdatasync
}

#[cfg(target_os = "macos")]
fn sync_file(file: &File) -> io::Result<()> {
    file.sync_all()  // fsync (no fdatasync on macOS)
}

#[cfg(windows)]
fn sync_file(file: &File) -> io::Result<()> {
    file.sync_all()
}

// Endianness handling for cross-platform file format
fn write_u64_le(buf: &mut [u8], val: u64) {
    buf[..8].copy_from_slice(&val.to_le_bytes());
}
```

---

## 7. Testing Strategy

### Unit Tests

```rust
#[cfg(test)]
mod tests {
    // Port all tests from *__tests.c files
    // Use proptest for property-based testing

    #[test]
    fn skip_list_concurrent_insert() { ... }

    #[test]
    fn bloom_filter_false_positive_rate() { ... }

    proptest! {
        #[test]
        fn skip_list_invariants(ops: Vec<Op>) { ... }
    }
}
```

### Integration Tests

```rust
// tests/integration.rs
#[test]
fn test_acid_properties() { ... }

#[test]
fn test_crash_recovery() { ... }

#[test]
fn test_concurrent_compaction() { ... }
```

### Benchmarks

```rust
// benches/benchmark.rs
use criterion::{criterion_group, criterion_main, Criterion};

fn bench_random_writes(c: &mut Criterion) { ... }
fn bench_sequential_reads(c: &mut Criterion) { ... }
fn bench_range_scans(c: &mut Criterion) { ... }
```

---

## 8. Implementation Phases

### Phase 1: Foundation (Week 1-2)
- [ ] Project structure setup
- [ ] Error types
- [ ] Compression wrappers
- [ ] Bloom filter
- [ ] Queue
- [ ] Comparator traits
- [ ] Unit tests for above

### Phase 2: Storage (Week 3-4)
- [ ] Block manager
- [ ] LRU cache with epoch-based reclamation
- [ ] Unit tests

### Phase 3: Data Structures (Week 5-7)
- [ ] Lock-free skip list with MVCC
- [ ] Succinct trie (LOUDS encoding)
- [ ] Extensive concurrency tests

### Phase 4: SSTable (Week 8-9)
- [ ] KLog/VLog implementation
- [ ] SSTable reader/writer
- [ ] SSTable builder
- [ ] Integration tests

### Phase 5: WAL & Recovery (Week 10)
- [ ] WAL implementation
- [ ] Recovery logic
- [ ] Crash recovery tests

### Phase 6: Transactions (Week 11-12)
- [ ] Transaction buffer
- [ ] Isolation levels (SI, SSI)
- [ ] Multi-CF transactions
- [ ] ACID tests

### Phase 7: Compaction (Week 13-14)
- [ ] Merge heap
- [ ] Compaction strategies (full, dividing, partitioned)
- [ ] Background threads
- [ ] Compaction tests

### Phase 8: Integration (Week 15-16)
- [ ] Column family implementation
- [ ] Main database API
- [ ] Configuration persistence
- [ ] Full integration tests

### Phase 9: Polish (Week 17-18)
- [ ] Performance optimization
- [ ] Benchmark comparison with C version
- [ ] Documentation
- [ ] Optional: C FFI bindings

---

## 9. Key Conversion Challenges

### 9.1 Packed Structures

C uses `#pragma pack(push, 1)` for on-disk structures. In Rust:

```rust
// Option 1: repr(C, packed) - careful with alignment
#[repr(C, packed)]
struct KlogEntry { ... }

// Option 2: Manual serialization (safer, recommended)
impl KlogEntry {
    fn serialize(&self, buf: &mut [u8]) { ... }
    fn deserialize(buf: &[u8]) -> Self { ... }
}
```

### 9.2 Pointer Arithmetic

Replace C pointer arithmetic with slice indexing:

```rust
// C: ptr + offset
// Rust: &slice[offset..]

// C: *(uint64_t*)ptr
// Rust: u64::from_le_bytes(slice[..8].try_into().unwrap())
```

### 9.3 Variable-Length Arrays

C uses flexible array members; Rust uses `Vec`:

```rust
// C: struct { int n; char data[]; }
// Rust:
struct VarLen {
    data: Vec<u8>,
}
```

### 9.4 Goto for Cleanup

Replace with RAII and `?` operator:

```rust
// C: goto cleanup;
// Rust: Use Drop trait and ? for early returns
fn operation() -> Result<()> {
    let _guard = CleanupGuard::new();  // Drop handles cleanup
    risky_operation()?;
    Ok(())
}
```

---

## 10. File Format Compatibility

To maintain compatibility with existing TidesDB data files:

1. **Preserve exact binary layouts** for:
   - KLog entry headers
   - VLog entry headers
   - Bloom filter serialization
   - Succinct trie serialization
   - WAL entry format

2. **Use little-endian** encoding consistently

3. **Match block sizes** and compression framing

4. **Verify with round-trip tests** against C implementation

---

## 11. Safety Considerations

### Unsafe Code Audit

Minimize `unsafe` to:
- Lock-free data structure internals (skip list, LRU cache)
- Memory-mapped I/O (if used)
- FFI bindings (if provided)

### Memory Safety

- Use `Arc` for shared ownership across threads
- Use epoch-based reclamation instead of manual hazard pointers
- Avoid raw pointers except in carefully audited lock-free code

### Thread Safety

- All public types should be `Send + Sync` where appropriate
- Use `parking_lot` for better performance than std locks
- Maintain lock ordering discipline from C implementation

---

## 12. Success Criteria

1. **Correctness**: Pass all ported tests from C implementation
2. **Performance**: Within 10% of C implementation on benchmarks
3. **Safety**: Zero undefined behavior, minimal unsafe code
4. **Compatibility**: Read/write files compatible with C version
5. **Idiomatic**: Follow Rust conventions and best practices
6. **Documentation**: Full API documentation with examples
