//! Integration tests for TidesDB Rust bindings.
//!
//! # Rust Concept: Integration Tests
//!
//! Files in the `tests/` directory are separate crates that test the public API.
//! They can only access public items from the library, just like external users.
//!
//! This is different from unit tests (inside `#[cfg(test)]` modules) which can
//! access private items.

use std::sync::Arc;
use std::thread;
use tempfile::tempdir;
use tidesdb::{ColumnFamilyConfig, Compression, Config, Database, IsolationLevel};

/// Helper to create a test database in a temporary directory.
///
/// # Rust Concept: Returning Tuples
///
/// We return both the database and the TempDir because the TempDir
/// will delete the directory when dropped. By returning it, we keep
/// it alive for the duration of the test.
fn test_db() -> (Database, tempfile::TempDir) {
    let dir = tempdir().expect("failed to create temp dir");
    let config = Config::builder()
        .path(dir.path())
        .flush_threads(1)
        .compaction_threads(1)
        .build();
    let db = Database::open(config).expect("failed to open database");
    (db, dir)
}

// =============================================================================
// Basic CRUD Tests
// =============================================================================

#[test]
fn test_open_and_close() {
    let (_db, _dir) = test_db();
    // Database closes automatically via Drop
}

#[test]
fn test_create_column_family() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder()
        .compression(Compression::None)
        .build();
    db.create_column_family("test_cf", &cf_config)
        .expect("failed to create column family");

    let cf = db.column_family("test_cf");
    assert!(cf.is_some(), "column family should exist");
}

#[test]
fn test_put_and_get() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Write in a transaction
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"hello", b"world", None).unwrap();
    txn.commit().unwrap();

    // Read in a new transaction
    let txn = db.begin_transaction().unwrap();
    let value = txn.get(&cf, b"hello").unwrap();
    assert_eq!(value, Some(b"world".to_vec()));
}

#[test]
fn test_get_nonexistent_key() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    let txn = db.begin_transaction().unwrap();
    let value = txn.get(&cf, b"nonexistent").unwrap();
    assert_eq!(value, None);
}

#[test]
fn test_delete() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Insert
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"key", b"value", None).unwrap();
    txn.commit().unwrap();

    // Delete
    let txn = db.begin_transaction().unwrap();
    txn.delete(&cf, b"key").unwrap();
    txn.commit().unwrap();

    // Verify deleted
    let txn = db.begin_transaction().unwrap();
    let value = txn.get(&cf, b"key").unwrap();
    assert_eq!(value, None);
}

// =============================================================================
// Transaction Tests
// =============================================================================

#[test]
fn test_transaction_commit() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"committed", b"yes", None).unwrap();
    txn.commit().unwrap();

    // Data should persist
    let txn = db.begin_transaction().unwrap();
    assert_eq!(txn.get(&cf, b"committed").unwrap(), Some(b"yes".to_vec()));
}

#[test]
fn test_transaction_rollback() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"rolled_back", b"should_not_exist", None)
        .unwrap();
    txn.rollback().unwrap();

    // Data should not persist
    let txn = db.begin_transaction().unwrap();
    assert_eq!(txn.get(&cf, b"rolled_back").unwrap(), None);
}

#[test]
fn test_transaction_auto_rollback_on_drop() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    {
        let txn = db.begin_transaction().unwrap();
        txn.put(&cf, b"auto_rolled", b"should_not_exist", None)
            .unwrap();
        // txn dropped without commit - should auto-rollback
    }

    let txn = db.begin_transaction().unwrap();
    assert_eq!(txn.get(&cf, b"auto_rolled").unwrap(), None);
}

#[test]
fn test_transaction_isolation_levels() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Test different isolation levels can be created
    let txn1 = db
        .begin_transaction_with_isolation(IsolationLevel::ReadCommitted)
        .unwrap();
    txn1.put(&cf, b"iso1", b"value", None).unwrap();
    txn1.commit().unwrap();

    let txn2 = db
        .begin_transaction_with_isolation(IsolationLevel::Serializable)
        .unwrap();
    let value = txn2.get(&cf, b"iso1").unwrap();
    assert_eq!(value, Some(b"value".to_vec()));
}

// =============================================================================
// Iterator Tests
// =============================================================================

#[test]
fn test_iterator_forward() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Insert multiple keys
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"a", b"1", None).unwrap();
    txn.put(&cf, b"b", b"2", None).unwrap();
    txn.put(&cf, b"c", b"3", None).unwrap();
    txn.commit().unwrap();

    // Iterate forward
    let txn = db.begin_transaction().unwrap();
    let mut iter = txn.iter(&cf).unwrap();
    iter.seek_to_first().unwrap();

    let mut keys = Vec::new();
    while iter.valid() {
        keys.push(iter.key().unwrap());
        iter.advance().unwrap();
    }

    assert_eq!(keys, vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
}

#[test]
fn test_iterator_backward() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"a", b"1", None).unwrap();
    txn.put(&cf, b"b", b"2", None).unwrap();
    txn.put(&cf, b"c", b"3", None).unwrap();
    txn.commit().unwrap();

    // Iterate backward
    let txn = db.begin_transaction().unwrap();
    let mut iter = txn.iter(&cf).unwrap();
    iter.seek_to_last().unwrap();

    let mut keys = Vec::new();
    while iter.valid() {
        keys.push(iter.key().unwrap());
        iter.prev().unwrap();
    }

    assert_eq!(keys, vec![b"c".to_vec(), b"b".to_vec(), b"a".to_vec()]);
}

#[test]
fn test_iterator_seek() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"apple", b"1", None).unwrap();
    txn.put(&cf, b"banana", b"2", None).unwrap();
    txn.put(&cf, b"cherry", b"3", None).unwrap();
    txn.commit().unwrap();

    let txn = db.begin_transaction().unwrap();
    let mut iter = txn.iter(&cf).unwrap();

    // Seek to exact key
    iter.seek(b"banana").unwrap();
    assert!(iter.valid());
    assert_eq!(iter.key().unwrap(), b"banana".to_vec());
}

#[test]
fn test_iterator_for_loop() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"x", b"1", None).unwrap();
    txn.put(&cf, b"y", b"2", None).unwrap();
    txn.put(&cf, b"z", b"3", None).unwrap();
    txn.commit().unwrap();

    // Use Rust's for-loop syntax via Iterator trait
    let txn = db.begin_transaction().unwrap();
    let iter = txn.iter(&cf).unwrap();

    let pairs: Vec<_> = iter.map(|r| r.unwrap()).collect();

    assert_eq!(pairs.len(), 3);
    assert_eq!(pairs[0], (b"x".to_vec(), b"1".to_vec()));
}

// =============================================================================
// Thread Safety Tests
// =============================================================================

#[test]
fn test_database_shared_across_threads() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();

    let db = Arc::new(db);
    let mut handles = vec![];

    // Spawn multiple threads, each doing its own transactions
    for i in 0..4 {
        let db = Arc::clone(&db);
        handles.push(thread::spawn(move || {
            let cf = db.column_family("data").unwrap();
            let txn = db.begin_transaction().unwrap();
            let key = format!("thread-{}", i);
            let value = format!("value-{}", i);
            txn.put(&cf, key.as_bytes(), value.as_bytes(), None)
                .unwrap();
            txn.commit().unwrap();
        }));
    }

    for h in handles {
        h.join().expect("thread panicked");
    }

    // Verify all writes succeeded
    let cf = db.column_family("data").unwrap();
    let txn = db.begin_transaction().unwrap();
    for i in 0..4 {
        let key = format!("thread-{}", i);
        let value = txn.get(&cf, key.as_bytes()).unwrap();
        assert!(value.is_some(), "missing key from thread {}", i);
    }
}

// =============================================================================
// Multiple Column Families Tests
// =============================================================================

#[test]
fn test_multiple_column_families_isolation() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();

    // Create multiple column families
    db.create_column_family("users", &cf_config).unwrap();
    db.create_column_family("orders", &cf_config).unwrap();
    db.create_column_family("products", &cf_config).unwrap();

    let cf_users = db.column_family("users").unwrap();
    let cf_orders = db.column_family("orders").unwrap();
    let cf_products = db.column_family("products").unwrap();

    // Write same key to different column families - they should be independent
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf_users, b"id:1", b"user_data", None).unwrap();
    txn.put(&cf_orders, b"id:1", b"order_data", None).unwrap();
    txn.put(&cf_products, b"id:1", b"product_data", None)
        .unwrap();
    txn.commit().unwrap();

    // Verify each column family has its own data
    let txn = db.begin_transaction().unwrap();
    assert_eq!(
        txn.get(&cf_users, b"id:1").unwrap(),
        Some(b"user_data".to_vec())
    );
    assert_eq!(
        txn.get(&cf_orders, b"id:1").unwrap(),
        Some(b"order_data".to_vec())
    );
    assert_eq!(
        txn.get(&cf_products, b"id:1").unwrap(),
        Some(b"product_data".to_vec())
    );
}

#[test]
fn test_multi_cf_transaction() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();

    db.create_column_family("accounts", &cf_config).unwrap();
    db.create_column_family("transactions", &cf_config).unwrap();

    let cf_accounts = db.column_family("accounts").unwrap();
    let cf_transactions = db.column_family("transactions").unwrap();

    // Single transaction writing to multiple column families (atomic)
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf_accounts, b"acc:100", b"balance:1000", None)
        .unwrap();
    txn.put(&cf_accounts, b"acc:200", b"balance:500", None)
        .unwrap();
    txn.put(&cf_transactions, b"txn:1", b"acc:100->acc:200:$100", None)
        .unwrap();
    txn.commit().unwrap();

    // Verify all writes are visible
    let txn = db.begin_transaction().unwrap();
    assert!(txn.get(&cf_accounts, b"acc:100").unwrap().is_some());
    assert!(txn.get(&cf_accounts, b"acc:200").unwrap().is_some());
    assert!(txn.get(&cf_transactions, b"txn:1").unwrap().is_some());
}

#[test]
fn test_multi_cf_rollback() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();

    db.create_column_family("cf_a", &cf_config).unwrap();
    db.create_column_family("cf_b", &cf_config).unwrap();

    let cf_a = db.column_family("cf_a").unwrap();
    let cf_b = db.column_family("cf_b").unwrap();

    // Transaction writing to multiple CFs, then rollback
    {
        let txn = db.begin_transaction().unwrap();
        txn.put(&cf_a, b"key", b"value_a", None).unwrap();
        txn.put(&cf_b, b"key", b"value_b", None).unwrap();
        txn.rollback().unwrap();
    }

    // Both should be rolled back
    let txn = db.begin_transaction().unwrap();
    assert_eq!(txn.get(&cf_a, b"key").unwrap(), None);
    assert_eq!(txn.get(&cf_b, b"key").unwrap(), None);
}

#[test]
fn test_iterate_multiple_column_families() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();

    db.create_column_family("cf1", &cf_config).unwrap();
    db.create_column_family("cf2", &cf_config).unwrap();

    let cf1 = db.column_family("cf1").unwrap();
    let cf2 = db.column_family("cf2").unwrap();

    // Populate both
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf1, b"a", b"1", None).unwrap();
    txn.put(&cf1, b"b", b"2", None).unwrap();
    txn.put(&cf2, b"x", b"10", None).unwrap();
    txn.put(&cf2, b"y", b"20", None).unwrap();
    txn.commit().unwrap();

    // Iterate cf1
    let txn = db.begin_transaction().unwrap();
    let iter1 = txn.iter(&cf1).unwrap();
    let cf1_keys: Vec<_> = iter1.map(|r| r.unwrap().0).collect();
    assert_eq!(cf1_keys, vec![b"a".to_vec(), b"b".to_vec()]);

    // Iterate cf2 (in same transaction)
    let iter2 = txn.iter(&cf2).unwrap();
    let cf2_keys: Vec<_> = iter2.map(|r| r.unwrap().0).collect();
    assert_eq!(cf2_keys, vec![b"x".to_vec(), b"y".to_vec()]);
}

#[test]
fn test_list_column_families() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();

    db.create_column_family("cf1", &cf_config).unwrap();
    db.create_column_family("cf2", &cf_config).unwrap();

    let names = db.list_column_families().unwrap();
    assert!(names.contains(&"cf1".to_string()));
    assert!(names.contains(&"cf2".to_string()));
}

// =============================================================================
// Isolation Level Tests
// =============================================================================

#[test]
fn test_isolation_read_uncommitted() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Read uncommitted can see dirty reads (uncommitted data)
    let txn = db
        .begin_transaction_with_isolation(IsolationLevel::ReadUncommitted)
        .unwrap();
    txn.put(&cf, b"key", b"value", None).unwrap();

    // Can read our own uncommitted write
    let value = txn.get(&cf, b"key").unwrap();
    assert_eq!(value, Some(b"value".to_vec()));

    txn.commit().unwrap();
}

#[test]
fn test_isolation_read_committed() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Setup: commit some initial data
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"existing", b"initial", None).unwrap();
    txn.commit().unwrap();

    // Read committed is the default, only sees committed data
    let txn = db
        .begin_transaction_with_isolation(IsolationLevel::ReadCommitted)
        .unwrap();
    let value = txn.get(&cf, b"existing").unwrap();
    assert_eq!(value, Some(b"initial".to_vec()));

    // Nonexistent key returns None
    let value = txn.get(&cf, b"nonexistent").unwrap();
    assert_eq!(value, None);
}

#[test]
fn test_isolation_repeatable_read() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Setup
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"counter", b"100", None).unwrap();
    txn.commit().unwrap();

    // Repeatable read takes snapshot at transaction start
    let txn = db
        .begin_transaction_with_isolation(IsolationLevel::RepeatableRead)
        .unwrap();

    // First read
    let value1 = txn.get(&cf, b"counter").unwrap();
    assert_eq!(value1, Some(b"100".to_vec()));

    // Read same key again - should get same value (repeatable)
    let value2 = txn.get(&cf, b"counter").unwrap();
    assert_eq!(value1, value2);
}

#[test]
fn test_isolation_snapshot() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Setup
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"balance", b"1000", None).unwrap();
    txn.commit().unwrap();

    // Snapshot isolation - first-committer-wins semantics
    let txn = db
        .begin_transaction_with_isolation(IsolationLevel::Snapshot)
        .unwrap();
    let value = txn.get(&cf, b"balance").unwrap();
    assert_eq!(value, Some(b"1000".to_vec()));

    // Can modify within our transaction
    txn.put(&cf, b"balance", b"900", None).unwrap();
    txn.commit().unwrap();

    // Verify the change persisted
    let txn = db.begin_transaction().unwrap();
    let value = txn.get(&cf, b"balance").unwrap();
    assert_eq!(value, Some(b"900".to_vec()));
}

#[test]
fn test_isolation_serializable() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Setup
    let txn = db.begin_transaction().unwrap();
    txn.put(&cf, b"account", b"active", None).unwrap();
    txn.commit().unwrap();

    // Serializable - full ACID with SSI
    let txn = db
        .begin_transaction_with_isolation(IsolationLevel::Serializable)
        .unwrap();

    // Read
    let value = txn.get(&cf, b"account").unwrap();
    assert_eq!(value, Some(b"active".to_vec()));

    // Write
    txn.put(&cf, b"account", b"suspended", None).unwrap();
    txn.commit().unwrap();

    // Verify
    let txn = db.begin_transaction().unwrap();
    let value = txn.get(&cf, b"account").unwrap();
    assert_eq!(value, Some(b"suspended".to_vec()));
}

#[test]
fn test_all_isolation_levels_can_be_created() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder().build();
    db.create_column_family("data", &cf_config).unwrap();
    let cf = db.column_family("data").unwrap();

    // Test that all isolation levels can be created and used
    let levels = [
        IsolationLevel::ReadUncommitted,
        IsolationLevel::ReadCommitted,
        IsolationLevel::RepeatableRead,
        IsolationLevel::Snapshot,
        IsolationLevel::Serializable,
    ];

    for (i, level) in levels.iter().enumerate() {
        let txn = db.begin_transaction_with_isolation(*level).unwrap();
        let key = format!("key_{}", i);
        let value = format!("value_{}", i);
        txn.put(&cf, key.as_bytes(), value.as_bytes(), None)
            .unwrap();
        txn.commit().unwrap();
    }

    // Verify all writes succeeded
    let txn = db.begin_transaction().unwrap();
    for i in 0..levels.len() {
        let key = format!("key_{}", i);
        let expected = format!("value_{}", i);
        let actual = txn.get(&cf, key.as_bytes()).unwrap();
        assert_eq!(actual, Some(expected.into_bytes()));
    }
}

// =============================================================================
// Error Handling Tests
// =============================================================================

#[test]
fn test_get_nonexistent_column_family() {
    let (db, _dir) = test_db();
    let cf = db.column_family("does_not_exist");
    assert!(cf.is_none());
}

// =============================================================================
// Compression Tests
// =============================================================================

#[test]
fn test_compression_lz4() {
    let (db, _dir) = test_db();
    let cf_config = ColumnFamilyConfig::builder()
        .compression(Compression::Lz4)
        .build();
    db.create_column_family("compressed", &cf_config).unwrap();
    let cf = db.column_family("compressed").unwrap();

    let txn = db.begin_transaction().unwrap();
    let large_value = vec![b'x'; 10000]; // Large enough to benefit from compression
    txn.put(&cf, b"big", &large_value, None).unwrap();
    txn.commit().unwrap();

    let txn = db.begin_transaction().unwrap();
    let retrieved = txn.get(&cf, b"big").unwrap().unwrap();
    assert_eq!(retrieved, large_value);
}

// =============================================================================
// Serde Tests (feature-gated)
// =============================================================================

#[cfg(feature = "serde")]
mod serde_tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    struct User {
        id: u64,
        name: String,
        email: String,
    }

    #[test]
    fn test_typed_put_get() {
        let (db, _dir) = test_db();
        let cf_config = ColumnFamilyConfig::builder().build();
        db.create_column_family("users", &cf_config).unwrap();
        let cf = db.column_family("users").unwrap();

        let user = User {
            id: 42,
            name: "Alice".to_string(),
            email: "alice@example.com".to_string(),
        };

        let txn = db.begin_transaction().unwrap();
        txn.put_typed(&cf, &user.id, &user, None).unwrap();
        txn.commit().unwrap();

        let txn = db.begin_transaction().unwrap();
        let retrieved: Option<User> = txn.get_typed(&cf, &42u64).unwrap();
        assert_eq!(retrieved, Some(user));
    }
}
