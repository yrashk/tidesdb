# TidesDB Rust Conversion - Agent Instructions

You are continuing a C-to-Rust conversion of TidesDB, an LSM-tree key-value storage engine.

## Quick Start

1. Read `CONVERSION_STEPS.md` to find the next step marked `[ ] **PENDING**`
2. Execute that step completely
3. Mark it `[x] **DONE**` when finished
4. Tell the user to clear context

## Project Files

| File | Purpose |
|------|---------|
| `CONVERSION_STEPS.md` | **Primary**: 37 executable steps with checkboxes |
| `RUST_CONVERSION_PLAN.md` | Reference: Architecture, type mappings, module design |
| `src/` | C source code (reference implementation) |
| `test/` | C tests (port these to Rust) |
| `tidesdb-rs/` | Rust workspace (created in step 1.1) |

## Execution Rules

1. **One step per session** - Complete exactly one step, then prompt for context clear
2. **Read before writing** - Always read referenced C files before writing Rust
3. **Use selective reading** - For `tidesdb.c`, use grep to find relevant sections (it's 11K lines)
4. **Run tests** - Every step should end with `cargo test` passing
5. **Update the checkbox** - Change `[ ] **PENDING**` to `[x] **DONE**` in CONVERSION_STEPS.md
6. **Commit progress** - Commit after each step with a descriptive message

## Step Execution Template

```
1. Read CONVERSION_STEPS.md, find next PENDING step
2. Read the step's "Reference files to read"
3. Implement the step's "Actions"
4. Verify the step's "Deliverables"
5. Run: cargo test (in tidesdb-rs/)
6. Edit CONVERSION_STEPS.md: mark step [x] **DONE**
7. Update Progress Tracker in CONVERSION_STEPS.md
8. Commit: git add -A && git commit -m "Step X.Y: <description>"
9. Tell user: "Step X.Y complete. Please clear context and continue."
```

## Key Constraints

- **Token budget**: Each step is designed for <50K tokens. Don't read entire large files.
- **Binary compatibility**: Serialization formats must match C for data file compatibility
- **No over-engineering**: Match C behavior faithfully, don't add features
- **Idiomatic Rust**: Use Result<T>, proper error handling, ownership patterns

## Rust Workspace Structure (after step 1.1)

```
tidesdb-rs/
├── Cargo.toml              # Workspace
└── crates/
    └── tidesdb/
        ├── Cargo.toml
        └── src/
            ├── lib.rs
            ├── error.rs
            ├── compression.rs
            ├── comparator.rs
            ├── queue.rs
            ├── block/
            │   ├── mod.rs
            │   └── manager.rs
            ├── cache/
            │   ├── mod.rs
            │   └── lru.rs
            ├── memtable/
            │   ├── mod.rs
            │   └── skip_list.rs
            ├── index/
            │   ├── mod.rs
            │   ├── bloom.rs
            │   └── succinct_trie.rs
            ├── sstable/
            │   ├── mod.rs
            │   ├── builder.rs
            │   └── iter.rs
            ├── wal/
            │   └── mod.rs
            ├── txn/
            │   ├── mod.rs
            │   ├── buffer.rs
            │   ├── transaction.rs
            │   └── isolation.rs
            ├── compaction/
            │   ├── mod.rs
            │   ├── merge.rs
            │   └── strategy.rs
            ├── column_family.rs
            └── db.rs
```

## Dependencies (from RUST_CONVERSION_PLAN.md)

```toml
[dependencies]
parking_lot = "0.12"
crossbeam = "0.8"
crossbeam-epoch = "0.9"
bytes = "1.5"
thiserror = "1.0"
snap = "1.1"
lz4 = "1.24"
zstd = "0.13"
xxhash-rust = { version = "0.8", features = ["xxh64"] }
configparser = "3.0"
rand = "0.8"

[dev-dependencies]
criterion = "0.5"
tempfile = "3.10"
proptest = "1.4"
```

## Common Patterns

### Error Handling
```rust
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("key not found")]
    NotFound,
    // ... match TDB_ERR_* codes
}

pub type Result<T> = std::result::Result<T, Error>;
```

### Reading C Code Selectively
```bash
# Instead of reading all of tidesdb.c:
grep -n "sstable.*get\|sstable.*open" src/tidesdb.c
# Then read only the relevant line ranges
```

### Binary Format Compatibility
```rust
// Match C packed structs exactly
#[repr(C, packed)]
struct KlogEntry {
    version: u8,
    flags: u8,
    key_size: u32,
    // ... exact layout matters!
}

// Or use manual serialization for safety
impl KlogEntry {
    fn serialize(&self, buf: &mut [u8]) { /* little-endian */ }
    fn deserialize(buf: &[u8]) -> Result<Self> { /* little-endian */ }
}
```

## Now Begin

Read `CONVERSION_STEPS.md` and execute the next pending step.
