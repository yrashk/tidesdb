# TidesDB Rust Conversion: Step-by-Step Execution Plan

This document breaks the conversion into discrete, context-independent steps. Each step can be completed in a single session. After completing a step, mark it done and start fresh.

---

## How to Use This Plan

1. **Start each session** by telling Claude: "Continue TidesDB Rust conversion from CONVERSION_STEPS.md"
2. **Claude will read this file**, find the next uncompleted step, and execute it
3. **After completing a step**, Claude will mark it `[x]` and prompt you to clear context
4. **Clear context** and repeat from step 1

---

## Token Usage Estimates

Steps are sized to fit within context limits (~200K tokens). Estimates include reading reference files + writing Rust code + conversation overhead.

| Step | Description | Est. Tokens | Risk |
|------|-------------|-------------|------|
| 1.1 | Project setup | ~12K | ✅ Safe |
| 2.1 | Error types | ~5K | ✅ Safe |
| 2.2 | Compression | ~8K | ✅ Safe |
| 2.3 | Bloom filter | ~15K | ✅ Safe |
| 2.4 | Queue | ~20K | ✅ Safe |
| 2.5 | Comparator | ~7K | ✅ Safe |
| 3.1 | Block manager | ~50K | ⚠️ Medium |
| 3.2 | LRU cache | ~40K | ⚠️ Medium |
| 4.1a | Skip list core | ~35K | ⚠️ Medium |
| 4.1b | Skip list MVCC + tests | ~35K | ⚠️ Medium |
| 4.2 | Succinct trie | ~45K | ⚠️ Medium |
| 5.1a | SSTable structs | ~25K | ✅ Safe |
| 5.1b | SSTable reader | ~35K | ⚠️ Medium |
| 5.1c | SSTable iterator | ~30K | ⚠️ Medium |
| 5.2a | SSTable builder core | ~35K | ⚠️ Medium |
| 5.2b | SSTable builder index | ~30K | ⚠️ Medium |
| 6.1 | WAL core | ~35K | ⚠️ Medium |
| 6.2 | WAL recovery | ~35K | ⚠️ Medium |
| 7.1 | Transaction buffer | ~22K | ✅ Safe |
| 7.2a | Transaction struct | ~30K | ⚠️ Medium |
| 7.2b | Isolation levels | ~35K | ⚠️ Medium |
| 7.2c | Multi-CF transactions | ~30K | ⚠️ Medium |
| 8.1 | Merge heap | ~30K | ⚠️ Medium |
| 8.2a | Compaction L0→L1 | ~35K | ⚠️ Medium |
| 8.2b | Compaction dividing/partitioned | ~35K | ⚠️ Medium |
| 9.1a | Column family struct | ~35K | ⚠️ Medium |
| 9.1b | Column family memtable ops | ~35K | ⚠️ Medium |
| 9.1c | Column family flush | ~35K | ⚠️ Medium |
| 9.1d | Column family config | ~25K | ✅ Safe |
| 10.1a | Database struct + open/close | ~35K | ⚠️ Medium |
| 10.1b | Database CRUD operations | ~35K | ⚠️ Medium |
| 10.2 | Background threads | ~40K | ⚠️ Medium |
| 11.1a | Integration tests: CRUD | ~35K | ⚠️ Medium |
| 11.1b | Integration tests: transactions | ~35K | ⚠️ Medium |
| 11.1c | Integration tests: compaction/recovery | ~35K | ⚠️ Medium |
| 11.2 | Benchmarks & docs | ~30K | ⚠️ Medium |

**Total steps: 37** (expanded from original 18 to manage context)

---

## Progress Tracker

```
Phase 1:  Project Setup ............. [ ]
Phase 2:  Foundation ................ [ ] [ ] [ ] [ ] [ ]
Phase 3:  Storage ................... [ ] [ ]
Phase 4:  Index Structures .......... [ ] [ ] [ ]
Phase 5:  SSTable ................... [ ] [ ] [ ] [ ] [ ]
Phase 6:  WAL & Recovery ............ [ ] [ ]
Phase 7:  Transactions .............. [ ] [ ] [ ] [ ]
Phase 8:  Compaction ................ [ ] [ ] [ ]
Phase 9:  Column Family ............. [ ] [ ] [ ] [ ]
Phase 10: Database Core ............. [ ] [ ] [ ]
Phase 11: Integration & Polish ...... [ ] [ ] [ ] [ ]
```

---

## PHASE 1: PROJECT SETUP

### Step 1.1: Initialize Rust Workspace
- [ ] **PENDING** | Est. ~12K tokens

**Task:** Create the Rust workspace structure and Cargo.toml files.

**Actions:**
1. Create `tidesdb-rs/` directory alongside the C code
2. Create workspace `Cargo.toml`
3. Create `crates/tidesdb/Cargo.toml` with all dependencies
4. Create `crates/tidesdb/src/lib.rs` with module declarations (empty modules)
5. Create all subdirectory module files as stubs
6. Verify `cargo check` passes

**Reference files to read:**
- `RUST_CONVERSION_PLAN.md` (sections 1, 2)

**Deliverables:**
- Working Rust workspace that compiles (empty)
- All module stubs in place

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 2: FOUNDATION MODULES

### Step 2.1: Error Types
- [ ] **PENDING** | Est. ~5K tokens

**Task:** Implement error handling module.

**Actions:**
1. Read `src/tidesdb.h` lines 1-150 for all `TDB_ERR_*` error codes
2. Create `crates/tidesdb/src/error.rs`
3. Define `Error` enum with all variants
4. Implement `std::error::Error` trait via `thiserror`
5. Create `Result<T>` type alias
6. Add unit tests

**Reference files to read:**
- `src/tidesdb.h` (lines 1-150 only - error codes section)

**Deliverables:**
- `error.rs` with complete error types
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 2.2: Compression Module
- [ ] **PENDING** | Est. ~8K tokens

**Task:** Implement compression wrappers.

**Actions:**
1. Read `src/compress.h` and `src/compress.c`
2. Create `crates/tidesdb/src/compression.rs`
3. Define `CompressionType` enum
4. Implement compress/decompress functions wrapping `snap`, `lz4`, `zstd` crates
5. Add unit tests matching `test/compress__tests.c`

**Reference files to read:**
- `src/compress.h` (64 lines)
- `src/compress.c` (170 lines)
- `test/compress__tests.c` (92 lines)

**Deliverables:**
- `compression.rs` with all algorithms
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 2.3: Bloom Filter
- [ ] **PENDING** | Est. ~15K tokens

**Task:** Implement bloom filter with sparse encoding.

**Actions:**
1. Read `src/bloom_filter.h` and `src/bloom_filter.c`
2. Create `crates/tidesdb/src/index/mod.rs` and `bloom.rs`
3. Implement `BloomFilter` struct with calculated m (bits) and h (hashes)
4. Implement sparse serialization format (must match C for compatibility)
5. Use `xxhash-rust` for hashing
6. Add unit tests matching `test/bloom_filter__tests.c`

**Reference files to read:**
- `src/bloom_filter.h` (114 lines)
- `src/bloom_filter.c` (289 lines)
- `test/bloom_filter__tests.c` (373 lines)

**Deliverables:**
- `index/bloom.rs` with serialization
- Tests passing including false positive rate verification

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 2.4: Queue
- [ ] **PENDING** | Est. ~20K tokens

**Task:** Implement lock-free queue for work distribution.

**Actions:**
1. Read `src/queue.h` and `src/queue.c`
2. Create `crates/tidesdb/src/queue.rs`
3. Implement thread-safe FIFO queue (can use `crossbeam-queue` or custom)
4. Include blocking `pop` with condvar for worker threads
5. Add unit tests matching `test/queue__tests.c`

**Reference files to read:**
- `src/queue.h` (167 lines)
- `src/queue.c` (401 lines)
- `test/queue__tests.c` (695 lines)

**Deliverables:**
- `queue.rs` with thread-safe operations
- Concurrent tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 2.5: Comparator
- [ ] **PENDING** | Est. ~7K tokens

**Task:** Implement comparator registry.

**Actions:**
1. Use grep to find comparator-related code: `grep -n "comparator\|compare" src/tidesdb.h src/tidesdb.c`
2. Create `crates/tidesdb/src/comparator.rs`
3. Define `Comparator` struct and `CompareFn` type
4. Implement built-in comparators (memcmp, reverse memcmp)
5. Add unit tests

**Reference files to read:**
- `src/tidesdb.h` (grep for comparator typedefs)
- `src/tidesdb.c` (grep for comparator - ~50 relevant lines)

**Deliverables:**
- `comparator.rs` with built-in comparators
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 3: STORAGE LAYER

### Step 3.1: Block Manager
- [ ] **PENDING** | Est. ~50K tokens

**Task:** Implement block-based file I/O.

**Actions:**
1. Read `src/block_manager.h` and `src/block_manager.c`
2. Create `crates/tidesdb/src/block/mod.rs` and `manager.rs`
3. Implement `BlockManager` struct with file handle, block size, compression
4. Implement block read/write with compression integration
5. Implement `BlockCursor` for sequential iteration
6. Handle checksums using xxhash
7. Add unit tests matching `test/block_manager__tests.c`

**Reference files to read:**
- `src/block_manager.h` (388 lines)
- `src/block_manager.c` (1,389 lines)
- `test/block_manager__tests.c` (1,341 lines)

**Deliverables:**
- `block/manager.rs` with full I/O support
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 3.2: LRU Cache
- [ ] **PENDING** | Est. ~40K tokens

**Task:** Implement lock-free LRU cache with epoch-based reclamation.

**Actions:**
1. Read `src/lru.h` and `src/lru.c`
2. Create `crates/tidesdb/src/cache/mod.rs` and `lru.rs`
3. Implement `LruCache` using `crossbeam-epoch` for safe memory reclamation
4. Implement clock algorithm for LRU approximation
5. Implement atomic reference counting for entries
6. Add concurrent unit tests matching `test/lru__tests.c`

**Reference files to read:**
- `src/lru.h` (246 lines)
- `src/lru.c` (1,192 lines)
- `test/lru__tests.c` (1,094 lines)

**Deliverables:**
- `cache/lru.rs` with lock-free operations
- Concurrent tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 4: INDEX STRUCTURES

### Step 4.1a: Skip List Core Structure
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement skip list node structure and basic operations.

**Actions:**
1. Read `src/skip_list.h` for structure definitions
2. Read `src/skip_list.c` lines 1-600 (node creation, basic insert/search)
3. Create `crates/tidesdb/src/memtable/mod.rs` and `skip_list.rs`
4. Implement `Node` struct with atomic forward/backward pointers
5. Implement `SkipList` struct with head, comparator, max_level
6. Implement `new()`, `random_level()`, basic `insert()`, basic `get()`
7. Add basic unit tests (single-threaded)

**Reference files to read:**
- `src/skip_list.h` (522 lines)
- `src/skip_list.c` (lines 1-600)

**Deliverables:**
- `memtable/skip_list.rs` with core structure
- Basic single-threaded tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 4.1b: Skip List MVCC and Concurrency
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Add MVCC version chains and concurrent tests.

**Actions:**
1. Read `src/skip_list.c` lines 600-1168 (version chains, iteration, concurrent ops)
2. Read `test/skip_list__tests.c`
3. Implement `Version` struct with sequence number, TTL, tombstone flag
4. Implement version chain management (add version, garbage collect)
5. Implement `get()` with snapshot sequence visibility
6. Implement forward/backward iteration with `SkipListIter`
7. Add extensive concurrent tests

**Reference files to read:**
- `src/skip_list.c` (lines 600-1168)
- `test/skip_list__tests.c` (1,851 lines)

**Deliverables:**
- Full MVCC support in skip list
- All concurrent tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 4.2: Succinct Trie
- [ ] **PENDING** | Est. ~45K tokens

**Task:** Implement LOUDS-encoded succinct trie.

**Actions:**
1. Read `src/succinct_trie.h` and `src/succinct_trie.c`
2. Create `crates/tidesdb/src/index/succinct_trie.rs`
3. Implement LOUDS bit-vector encoding
4. Implement rank/select operations (with cache for performance)
5. Implement `build()` from sorted key-value pairs
6. Implement `lookup()` and `predecessor()` search
7. Implement serialization/deserialization (must match C format)
8. Add unit tests matching `test/succinct_trie__tests.c`

**Reference files to read:**
- `src/succinct_trie.h` (262 lines)
- `src/succinct_trie.c` (1,738 lines)
- `test/succinct_trie__tests.c` (658 lines)

**Deliverables:**
- `index/succinct_trie.rs` with serialization
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 5: SSTABLE LAYER

### Step 5.1a: SSTable Data Structures
- [ ] **PENDING** | Est. ~25K tokens

**Task:** Define SSTable structs and binary formats.

**Actions:**
1. Read `src/tidesdb.h` and grep for `sstable`, `klog`, `vlog` structs
2. Create `crates/tidesdb/src/sstable/mod.rs`
3. Define `KlogEntry` struct with exact binary layout (packed, 32 bytes)
4. Define `SSTable` struct skeleton (file paths, metadata)
5. Implement `KlogEntry` serialization/deserialization
6. Add unit tests for binary format

**Reference files to read:**
- `src/tidesdb.h` (grep for sstable/klog/vlog - ~200 relevant lines)

**Deliverables:**
- `sstable/mod.rs` with data structures
- Binary format tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 5.1b: SSTable Reader
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement SSTable point lookup.

**Actions:**
1. Grep `src/tidesdb.c` for `sstable.*get\|sstable.*read\|sstable.*open`
2. Read relevant functions (~500 lines)
3. Implement `SSTable::open()` - load metadata, bloom filter, index
4. Implement `SSTable::get()` - bloom check, index lookup, block read
5. Implement value retrieval from vlog for large values
6. Add unit tests

**Reference files to read:**
- `src/tidesdb.c` (grep for sstable get/read/open functions)

**Deliverables:**
- `SSTable::open()` and `get()` working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 5.1c: SSTable Iterator
- [ ] **PENDING** | Est. ~30K tokens

**Task:** Implement SSTable iteration.

**Actions:**
1. Grep `src/tidesdb.c` for `sstable.*iter\|sstable.*cursor\|sstable.*seek`
2. Read relevant functions (~400 lines)
3. Create `crates/tidesdb/src/sstable/iter.rs`
4. Implement `SSTableIter` with forward iteration
5. Implement `seek()` to position at key
6. Implement `seek_to_first()` and `seek_to_last()`
7. Add unit tests

**Reference files to read:**
- `src/tidesdb.c` (grep for sstable iter/cursor/seek functions)

**Deliverables:**
- `SSTableIter` with seek support
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 5.2a: SSTable Builder Core
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement SSTable writing (klog).

**Actions:**
1. Grep `src/tidesdb.c` for `sstable.*build\|sstable.*write\|sstable.*create\|flush`
2. Read relevant functions (~600 lines)
3. Create `crates/tidesdb/src/sstable/builder.rs`
4. Implement `SSTableBuilder::new()` with config
5. Implement `add()` to append key-value entries
6. Implement klog block writing with compression
7. Add unit tests

**Reference files to read:**
- `src/tidesdb.c` (grep for sstable build/write/create/flush functions)

**Deliverables:**
- `SSTableBuilder` writes klog blocks
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 5.2b: SSTable Builder Index & Finalization
- [ ] **PENDING** | Est. ~30K tokens

**Task:** Complete SSTable builder with vlog, bloom, and index.

**Actions:**
1. Review builder code from previous step
2. Implement vlog writing for large values (above threshold)
3. Implement bloom filter building during `add()`
4. Implement succinct trie index building on `finish()`
5. Implement `finish()` - write metadata, sync files
6. Add round-trip tests (write then read back)

**Reference files to read:**
- Previously written `sstable/builder.rs`
- `src/tidesdb.c` (bloom/index building sections)

**Deliverables:**
- Complete `SSTableBuilder` with index
- Round-trip tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 6: WAL & RECOVERY

### Step 6.1: Write-Ahead Log
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement WAL for durability.

**Actions:**
1. Grep `src/tidesdb.c` for `wal` (~40 matches, read relevant functions)
2. Read `src/tidesdb.h` for WAL structs
3. Create `crates/tidesdb/src/wal/mod.rs`
4. Define `WalEntry` struct with key, value, seq_num, ttl, txn metadata
5. Implement `Wal::new()`, `append()`, `sync()`, `rotate()`
6. Implement entry serialization using block manager
7. Add unit tests

**Reference files to read:**
- `src/tidesdb.h` (WAL structs - ~50 lines)
- `src/tidesdb.c` (grep for wal - ~400 relevant lines)

**Deliverables:**
- `wal/mod.rs` with full WAL support
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 6.2: WAL Recovery
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement crash recovery from WAL.

**Actions:**
1. Grep `src/tidesdb.c` for `recover` (~20 matches, read relevant functions)
2. Implement `Wal::iter()` to read entries sequentially
3. Implement `recover_wal()` function:
   - Scan WAL files in order
   - Track multi-CF transaction completeness (hash table)
   - Only apply complete multi-CF transactions
   - Reconstruct memtable entries
4. Add crash recovery tests (write, simulate crash, recover)

**Reference files to read:**
- `src/tidesdb.c` (grep for recover - ~300 relevant lines)

**Deliverables:**
- Recovery implementation
- Crash recovery tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 7: TRANSACTION LAYER

### Step 7.1: Transaction Buffer
- [ ] **PENDING** | Est. ~22K tokens

**Task:** Implement ABA-protected transaction slot buffer.

**Actions:**
1. Read `src/buffer.h` and `src/buffer.c`
2. Create `crates/tidesdb/src/txn/mod.rs` and `buffer.rs`
3. Implement `TxnBuffer` with atomic slots (packed epoch + data)
4. Implement `acquire()` - find free slot, set epoch
5. Implement `release()` - increment epoch, clear slot
6. Implement `is_active()` check
7. Add unit tests matching `test/buffer__tests.c`

**Reference files to read:**
- `src/buffer.h` (242 lines)
- `src/buffer.c` (349 lines)
- `test/buffer__tests.c` (827 lines)

**Deliverables:**
- `txn/buffer.rs` with ABA protection
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 7.2a: Transaction Structure
- [ ] **PENDING** | Est. ~30K tokens

**Task:** Implement basic transaction struct and operations.

**Actions:**
1. Grep `src/tidesdb.h` for `txn\|transaction` structs
2. Grep `src/tidesdb.c` for `txn.*begin\|txn.*new` (~200 relevant lines)
3. Create `crates/tidesdb/src/txn/transaction.rs`
4. Define `IsolationLevel` enum
5. Define `Transaction` struct with id, snapshot_seq, read_set, write_set
6. Implement `begin()` - capture snapshot, allocate buffer slot
7. Implement buffered `get()`, `put()`, `delete()`
8. Add basic unit tests

**Reference files to read:**
- `src/tidesdb.h` (transaction structs - ~100 lines)
- `src/tidesdb.c` (txn begin/new - ~200 lines)

**Deliverables:**
- `Transaction` struct with buffered operations
- Basic tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 7.2b: Isolation Levels
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement all isolation levels.

**Actions:**
1. Grep `src/tidesdb.c` for `isolation\|snapshot\|serializable\|SSI` (~400 lines)
2. Create `crates/tidesdb/src/txn/isolation.rs`
3. Implement read visibility rules for each level:
   - Read Uncommitted: see all
   - Read Committed: see committed at read time
   - Repeatable Read: see committed at txn start
   - Snapshot Isolation: see snapshot + own writes
   - Serializable (SSI): SI + conflict detection
4. Implement conflict detection for SSI
5. Add isolation level tests

**Reference files to read:**
- `src/tidesdb.c` (isolation/snapshot/SSI code - ~400 lines)

**Deliverables:**
- All isolation levels implemented
- Isolation tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 7.2c: Transaction Commit and Multi-CF
- [ ] **PENDING** | Est. ~30K tokens

**Task:** Implement commit/rollback and multi-CF transactions.

**Actions:**
1. Grep `src/tidesdb.c` for `txn.*commit\|txn.*rollback\|multi.*cf` (~300 lines)
2. Implement `commit()`:
   - Acquire commit ticket (spinning)
   - Validate conflicts (SSI)
   - Write to WAL (global seq if multi-CF)
   - Apply to memtables
   - Release commit serving
3. Implement `rollback()` - release buffer slot, clear sets
4. Implement multi-CF transaction coordination
5. Add commit/rollback and multi-CF tests

**Reference files to read:**
- `src/tidesdb.c` (commit/rollback/multi-cf - ~300 lines)

**Deliverables:**
- Complete transaction commit/rollback
- Multi-CF tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 8: COMPACTION

### Step 8.1: Merge Heap
- [ ] **PENDING** | Est. ~30K tokens

**Task:** Implement merge heap for multi-way merge.

**Actions:**
1. Grep `src/tidesdb.c` for `merge.*heap\|heap.*merge` (~200 lines)
2. Create `crates/tidesdb/src/compaction/mod.rs` and `merge.rs`
3. Define `MergeSource` enum (Memtable, SSTable)
4. Define `MergeEntry` struct with key, value, seq, source
5. Implement `MergeHeap` using `BinaryHeap` with custom ordering
6. Implement `push()`, `pop()`, `peek()` operations
7. Add unit tests with multiple sources

**Reference files to read:**
- `src/tidesdb.c` (merge heap code - ~200 lines)

**Deliverables:**
- `compaction/merge.rs` with multi-way merge
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 8.2a: Compaction L0 to L1
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement full preemptive merge (L0→L1).

**Actions:**
1. Grep `src/tidesdb.c` for `compact.*l0\|preemptive\|level.*0` (~300 lines)
2. Create `crates/tidesdb/src/compaction/strategy.rs`
3. Define `CompactionJob` struct
4. Implement `select_l0_compaction()` - check if L0 has 4+ SSTables
5. Implement `execute_full_preemptive_merge()`:
   - Merge all L0 SSTables into L1
   - Build new SSTable(s)
   - Atomic level update
6. Add L0 compaction tests

**Reference files to read:**
- `src/tidesdb.c` (L0 compaction - ~300 lines)

**Deliverables:**
- L0→L1 compaction working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 8.2b: Compaction Dividing and Partitioned
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement dividing and partitioned merge strategies.

**Actions:**
1. Grep `src/tidesdb.c` for `dividing\|partitioned\|level.*capacity` (~400 lines)
2. Implement level capacity calculation: `C_i = N_L / T^(L-i)`
3. Implement `select_level_compaction()` - find levels over capacity
4. Implement `execute_dividing_merge()`:
   - Sample keys for partition boundaries
   - Merge within partitions
5. Implement `execute_partitioned_merge()` for deep levels
6. Implement dynamic level add/remove
7. Add compaction strategy tests

**Reference files to read:**
- `src/tidesdb.c` (dividing/partitioned merge - ~400 lines)

**Deliverables:**
- All compaction strategies working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 9: COLUMN FAMILY

### Step 9.1a: Column Family Structure
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Define column family struct and basic setup.

**Actions:**
1. Grep `src/tidesdb.h` for `column_family\|cf_` structs (~200 lines)
2. Grep `src/tidesdb.c` for `cf.*create\|cf.*new\|cf.*open` (~300 lines)
3. Create `crates/tidesdb/src/column_family.rs`
4. Define `ColumnFamilyConfig` struct
5. Define `ColumnFamily` struct with:
   - Name, config
   - Memtable (Arc<SkipList>), immutable queue
   - Levels vector
   - WAL
   - Atomic sequences (next_seq, commit_seq)
   - Locks (RwLock for levels, Mutex for flush/compaction)
6. Implement `new()` and `open()`
7. Add basic tests

**Reference files to read:**
- `src/tidesdb.h` (CF structs - ~200 lines)
- `src/tidesdb.c` (CF create/open - ~300 lines)

**Deliverables:**
- `ColumnFamily` struct defined
- Basic create/open tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 9.1b: Column Family Memtable Operations
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement CF read/write through memtable.

**Actions:**
1. Grep `src/tidesdb.c` for `cf.*get\|cf.*put\|cf.*delete` (~300 lines)
2. Implement `ColumnFamily::get()`:
   - Search active memtable
   - Search immutable memtables
   - Search levels (L0 to Ln)
3. Implement `ColumnFamily::put()`:
   - Append to WAL
   - Insert into active memtable
   - Check flush trigger
4. Implement `ColumnFamily::delete()` (tombstone)
5. Add read/write tests

**Reference files to read:**
- `src/tidesdb.c` (CF get/put/delete - ~300 lines)

**Deliverables:**
- CF CRUD operations working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 9.1c: Column Family Flush
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement memtable flush to SSTable.

**Actions:**
1. Grep `src/tidesdb.c` for `flush\|immutable` (~400 lines)
2. Implement flush trigger check (memtable size > threshold)
3. Implement `ColumnFamily::flush()`:
   - Swap active memtable to immutable queue
   - Create new active memtable
   - Build SSTable from immutable memtable
   - Add SSTable to L0
   - Rotate WAL
   - Remove flushed immutable memtable
4. Add flush tests

**Reference files to read:**
- `src/tidesdb.c` (flush code - ~400 lines)

**Deliverables:**
- Flush operation working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 9.1d: Column Family Config Persistence
- [ ] **PENDING** | Est. ~25K tokens

**Task:** Implement config save/load to INI file.

**Actions:**
1. Grep `src/tidesdb.c` for `ini\|config.*save\|config.*load` (~200 lines)
2. Implement `ColumnFamilyConfig::save_to_ini()`
3. Implement `ColumnFamilyConfig::load_from_ini()`
4. Use `configparser` crate for INI parsing
5. Persist: compression, bloom FPR, block sizes, sync mode, etc.
6. Add config persistence tests

**Reference files to read:**
- `src/tidesdb.c` (config INI code - ~200 lines)

**Deliverables:**
- Config persistence working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 10: DATABASE CORE

### Step 10.1a: Database Structure and Open/Close
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement main database struct with open/close.

**Actions:**
1. Grep `src/tidesdb.h` for `tidesdb_t\|tidesdb_config` structs (~150 lines)
2. Grep `src/tidesdb.c` for `tidesdb_open\|tidesdb_close` (~400 lines)
3. Create `crates/tidesdb/src/db.rs`
4. Define `Config` struct
5. Define `TidesDb` struct with:
   - Path, config
   - Column families (RwLock<HashMap>)
   - Block cache (shared Arc)
   - Comparator registry
   - `is_open` atomic flag
6. Implement `open()` - create dirs, recover CFs, start threads
7. Implement `close()` - stop threads, flush, sync
8. Add open/close tests

**Reference files to read:**
- `src/tidesdb.h` (DB structs - ~150 lines)
- `src/tidesdb.c` (open/close - ~400 lines)

**Deliverables:**
- `TidesDb` with open/close
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 10.1b: Database CRUD Operations
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Implement database-level CRUD and CF management.

**Actions:**
1. Grep `src/tidesdb.c` for `tidesdb_get\|tidesdb_put\|tidesdb_delete` (~200 lines)
2. Grep `src/tidesdb.c` for `create_column_family\|drop_column_family` (~200 lines)
3. Implement `create_column_family()` and `drop_column_family()`
4. Implement `get_column_family()` lookup
5. Implement `get()`, `put()`, `delete()` delegating to CF
6. Implement `begin_transaction()` factory
7. Add CRUD and CF management tests

**Reference files to read:**
- `src/tidesdb.c` (CRUD and CF management - ~400 lines)

**Deliverables:**
- All DB operations working
- Tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 10.2: Background Threads
- [ ] **PENDING** | Est. ~40K tokens

**Task:** Implement flush, compaction, and sync background threads.

**Actions:**
1. Grep `src/tidesdb.c` for `thread.*pool\|flush.*thread\|compact.*thread\|sync.*thread` (~500 lines)
2. Implement flush thread pool:
   - Worker threads consuming from queue
   - Process immutable memtables
3. Implement compaction thread pool:
   - Monitor for compaction triggers
   - Execute compaction jobs
4. Implement sync thread (for SYNC_INTERVAL mode):
   - Periodic fsync across CFs
5. Implement proper shutdown sequence (set is_open=false first)
6. Add concurrent operation and shutdown tests

**Reference files to read:**
- `src/tidesdb.c` (thread pool code - ~500 lines)

**Deliverables:**
- Background threads working
- Clean shutdown tests passing

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## PHASE 11: INTEGRATION & POLISH

### Step 11.1a: Integration Tests - CRUD
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Port basic CRUD integration tests.

**Actions:**
1. Read `test/tidesdb__tests.c` lines 1-2000 (basic tests)
2. Create `tests/integration.rs`
3. Port tests for:
   - Basic put/get/delete
   - Multiple column families
   - Key overwrite
   - Range scans
   - TTL expiration
4. Fix any bugs discovered

**Reference files to read:**
- `test/tidesdb__tests.c` (lines 1-2000)

**Deliverables:**
- CRUD integration tests passing
- Bug fixes as needed

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 11.1b: Integration Tests - Transactions
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Port transaction integration tests.

**Actions:**
1. Read `test/tidesdb__tests.c` lines 2000-4500 (transaction tests)
2. Add to `tests/integration.rs`
3. Port tests for:
   - Transaction isolation levels
   - Concurrent transactions
   - Conflict detection (SSI)
   - Multi-CF transactions
   - Commit/rollback
4. Fix any bugs discovered

**Reference files to read:**
- `test/tidesdb__tests.c` (lines 2000-4500)

**Deliverables:**
- Transaction tests passing
- Bug fixes as needed

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 11.1c: Integration Tests - Compaction & Recovery
- [ ] **PENDING** | Est. ~35K tokens

**Task:** Port compaction and recovery integration tests.

**Actions:**
1. Read `test/tidesdb__tests.c` lines 4500-7340 (compaction/recovery tests)
2. Add to `tests/integration.rs`
3. Port tests for:
   - Flush triggers
   - Compaction triggers
   - Level management
   - Crash recovery
   - WAL replay
4. Fix any bugs discovered

**Reference files to read:**
- `test/tidesdb__tests.c` (lines 4500-7340)

**Deliverables:**
- Compaction/recovery tests passing
- Bug fixes as needed

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

### Step 11.2: Benchmarks & Documentation
- [ ] **PENDING** | Est. ~30K tokens

**Task:** Add benchmarks and documentation.

**Actions:**
1. Read `bench/` directory in C code
2. Create `crates/tidesdb-bench/Cargo.toml` and `src/main.rs`
3. Implement benchmarks using `criterion`:
   - Random writes (various sizes)
   - Sequential reads
   - Range scans
   - Mixed read/write workloads
4. Add rustdoc comments to all public types in `lib.rs`
5. Create `crates/tidesdb/README.md` with usage examples
6. Run benchmarks and document results

**Reference files to read:**
- `bench/` directory

**Deliverables:**
- Benchmark suite
- API documentation
- README with examples

**Completion marker:** Edit this step to `[x] **DONE**` when complete.

---

## Session Template

When starting a new session, paste this prompt:

```
Continue TidesDB Rust conversion. Read CONVERSION_STEPS.md, find the next
uncompleted step (marked [ ] PENDING), execute it fully, then mark it
[x] DONE and tell me to clear context.
```

---

## Notes

- **Total steps: 37** (expanded from 18 to manage context limits)
- Each step targets **<50K tokens** to stay safely within limits
- Steps use **selective grep** instead of reading entire large files
- Steps within a phase should be completed in order
- Cross-phase dependencies are minimized
- If a step requires changes to previously completed modules, note them in the step's completion notes
- Keep the C code as reference; don't delete it until Rust version is fully validated
