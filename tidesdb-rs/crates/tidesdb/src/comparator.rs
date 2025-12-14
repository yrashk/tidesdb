//! Key comparator support for TidesDB
//!
//! This module provides customizable key comparison for sorted data structures.
//! Comparators determine the ordering of keys in memtables, SSTables, and indexes.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;

/// Maximum length for comparator names
pub const MAX_COMPARATOR_NAME: usize = 64;

/// Maximum length for comparator context strings
pub const MAX_COMPARATOR_CTX: usize = 256;

/// Comparator function signature.
///
/// Compares two keys and returns an ordering:
/// - `Ordering::Less` if key1 < key2
/// - `Ordering::Equal` if key1 == key2
/// - `Ordering::Greater` if key1 > key2
///
/// The optional context parameter can be used for comparators that need
/// additional state (e.g., locale-aware comparisons).
pub type CompareFn = fn(key1: &[u8], key2: &[u8], ctx: Option<&[u8]>) -> Ordering;

/// A key comparator with an optional context.
#[derive(Clone)]
pub struct Comparator {
    /// Name of the comparator (for registry lookup and config persistence)
    pub name: String,
    /// The comparison function
    pub compare_fn: CompareFn,
    /// Optional context string (persisted to config files)
    pub ctx_str: Option<String>,
    /// Optional runtime context (not persisted)
    ctx: Option<Arc<Vec<u8>>>,
}

impl Comparator {
    /// Creates a new comparator with the given name and function.
    pub fn new(name: impl Into<String>, compare_fn: CompareFn) -> Self {
        Self {
            name: name.into(),
            compare_fn,
            ctx_str: None,
            ctx: None,
        }
    }

    /// Creates a new comparator with context.
    pub fn with_context(
        name: impl Into<String>,
        compare_fn: CompareFn,
        ctx_str: Option<String>,
        ctx: Option<Vec<u8>>,
    ) -> Self {
        Self {
            name: name.into(),
            compare_fn,
            ctx_str,
            ctx: ctx.map(Arc::new),
        }
    }

    /// Compares two keys using this comparator.
    #[inline]
    pub fn compare(&self, key1: &[u8], key2: &[u8]) -> Ordering {
        let ctx_slice = self.ctx.as_ref().map(|c| c.as_slice());
        (self.compare_fn)(key1, key2, ctx_slice)
    }

    /// Returns the context as a byte slice, if any.
    pub fn context(&self) -> Option<&[u8]> {
        self.ctx.as_ref().map(|c| c.as_slice())
    }
}

impl std::fmt::Debug for Comparator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Comparator")
            .field("name", &self.name)
            .field("ctx_str", &self.ctx_str)
            .finish()
    }
}

impl Default for Comparator {
    fn default() -> Self {
        Self::new("memcmp", memcmp)
    }
}

// ============================================================================
// Built-in comparators
// ============================================================================

/// Byte-by-byte comparison (memcmp).
///
/// Compares keys lexicographically byte-by-byte. Shorter keys sort before
/// longer keys when the prefix matches.
pub fn memcmp(key1: &[u8], key2: &[u8], _ctx: Option<&[u8]>) -> Ordering {
    // Handle empty keys
    if key1.is_empty() && key2.is_empty() {
        return Ordering::Equal;
    }
    if key1.is_empty() {
        return Ordering::Less;
    }
    if key2.is_empty() {
        return Ordering::Greater;
    }

    // Compare common prefix
    let min_len = key1.len().min(key2.len());
    match key1[..min_len].cmp(&key2[..min_len]) {
        Ordering::Equal => key1.len().cmp(&key2.len()),
        other => other,
    }
}

/// Lexicographic comparison for C strings.
///
/// Treats keys as null-terminated C strings and uses strcmp semantics.
/// Keys without null terminators are compared up to the shorter length.
pub fn lexicographic(key1: &[u8], key2: &[u8], _ctx: Option<&[u8]>) -> Ordering {
    // Find null terminators or use full length
    let len1 = key1.iter().position(|&b| b == 0).unwrap_or(key1.len());
    let len2 = key2.iter().position(|&b| b == 0).unwrap_or(key2.len());

    key1[..len1].cmp(&key2[..len2])
}

/// Unsigned 64-bit integer comparison (little-endian).
///
/// Compares keys as little-endian u64 values. Falls back to memcmp if
/// the key sizes are not exactly 8 bytes.
pub fn uint64(key1: &[u8], key2: &[u8], ctx: Option<&[u8]>) -> Ordering {
    if key1.len() != 8 || key2.len() != 8 {
        // Fall back to memcmp for invalid sizes
        return memcmp(key1, key2, ctx);
    }

    let val1 = u64::from_le_bytes(key1.try_into().unwrap());
    let val2 = u64::from_le_bytes(key2.try_into().unwrap());

    val1.cmp(&val2)
}

/// Signed 64-bit integer comparison (little-endian).
///
/// Compares keys as little-endian i64 values. Falls back to memcmp if
/// the key sizes are not exactly 8 bytes.
pub fn int64(key1: &[u8], key2: &[u8], ctx: Option<&[u8]>) -> Ordering {
    if key1.len() != 8 || key2.len() != 8 {
        // Fall back to memcmp for invalid sizes
        return memcmp(key1, key2, ctx);
    }

    let val1 = i64::from_le_bytes(key1.try_into().unwrap());
    let val2 = i64::from_le_bytes(key2.try_into().unwrap());

    val1.cmp(&val2)
}

/// Reverse byte-by-byte comparison.
///
/// Returns the opposite ordering of memcmp. Useful for descending order.
pub fn reverse_memcmp(key1: &[u8], key2: &[u8], ctx: Option<&[u8]>) -> Ordering {
    memcmp(key1, key2, ctx).reverse()
}

/// Case-insensitive ASCII comparison.
///
/// Compares keys byte-by-byte, treating ASCII uppercase letters (A-Z) as
/// equivalent to their lowercase counterparts (a-z). Non-ASCII bytes are
/// compared as-is.
pub fn case_insensitive(key1: &[u8], key2: &[u8], _ctx: Option<&[u8]>) -> Ordering {
    let min_len = key1.len().min(key2.len());

    for i in 0..min_len {
        let c1 = key1[i].to_ascii_lowercase();
        let c2 = key2[i].to_ascii_lowercase();

        match c1.cmp(&c2) {
            Ordering::Equal => continue,
            other => return other,
        }
    }

    key1.len().cmp(&key2.len())
}

// ============================================================================
// Comparator Registry
// ============================================================================

/// Registry of named comparators.
///
/// Allows registering custom comparators and looking them up by name.
/// Thread-safe for concurrent access.
pub struct ComparatorRegistry {
    comparators: RwLock<HashMap<String, Comparator>>,
}

impl ComparatorRegistry {
    /// Creates a new registry with built-in comparators.
    pub fn new() -> Self {
        let mut map = HashMap::new();

        // Register default comparators (matching C implementation)
        map.insert("memcmp".to_string(), Comparator::new("memcmp", memcmp));
        map.insert(
            "lexicographic".to_string(),
            Comparator::new("lexicographic", lexicographic),
        );
        map.insert("uint64".to_string(), Comparator::new("uint64", uint64));
        map.insert("int64".to_string(), Comparator::new("int64", int64));
        map.insert(
            "reverse".to_string(),
            Comparator::new("reverse", reverse_memcmp),
        );
        map.insert(
            "case_insensitive".to_string(),
            Comparator::new("case_insensitive", case_insensitive),
        );

        Self {
            comparators: RwLock::new(map),
        }
    }

    /// Registers a custom comparator.
    ///
    /// Returns `true` if the comparator was registered, `false` if a comparator
    /// with the same name already exists.
    pub fn register(&self, comparator: Comparator) -> bool {
        if comparator.name.len() >= MAX_COMPARATOR_NAME {
            return false;
        }

        let mut map = self.comparators.write();
        if map.contains_key(&comparator.name) {
            return false;
        }

        map.insert(comparator.name.clone(), comparator);
        true
    }

    /// Looks up a comparator by name.
    ///
    /// Returns `None` if no comparator with the given name exists.
    pub fn get(&self, name: &str) -> Option<Comparator> {
        self.comparators.read().get(name).cloned()
    }

    /// Resolves a comparator by name, falling back to memcmp if not found.
    pub fn resolve(&self, name: &str) -> Comparator {
        self.get(name).unwrap_or_default()
    }

    /// Returns the number of registered comparators.
    pub fn len(&self) -> usize {
        self.comparators.read().len()
    }

    /// Returns true if the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.comparators.read().is_empty()
    }

    /// Returns a list of all registered comparator names.
    pub fn names(&self) -> Vec<String> {
        self.comparators.read().keys().cloned().collect()
    }
}

impl Default for ComparatorRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ComparatorRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names = self.names();
        f.debug_struct("ComparatorRegistry")
            .field("comparators", &names)
            .finish()
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_memcmp_equal() {
        assert_eq!(memcmp(b"hello", b"hello", None), Ordering::Equal);
        assert_eq!(memcmp(b"", b"", None), Ordering::Equal);
        assert_eq!(memcmp(b"\x00", b"\x00", None), Ordering::Equal);
    }

    #[test]
    fn test_memcmp_less() {
        assert_eq!(memcmp(b"a", b"b", None), Ordering::Less);
        assert_eq!(memcmp(b"abc", b"abd", None), Ordering::Less);
        assert_eq!(memcmp(b"abc", b"abcd", None), Ordering::Less);
        assert_eq!(memcmp(b"", b"a", None), Ordering::Less);
    }

    #[test]
    fn test_memcmp_greater() {
        assert_eq!(memcmp(b"b", b"a", None), Ordering::Greater);
        assert_eq!(memcmp(b"abd", b"abc", None), Ordering::Greater);
        assert_eq!(memcmp(b"abcd", b"abc", None), Ordering::Greater);
        assert_eq!(memcmp(b"a", b"", None), Ordering::Greater);
    }

    #[test]
    fn test_memcmp_binary_data() {
        assert_eq!(memcmp(b"\x00\x01", b"\x00\x02", None), Ordering::Less);
        assert_eq!(memcmp(b"\xff", b"\x00", None), Ordering::Greater);
        assert_eq!(memcmp(b"\x00\x00", b"\x00\x00", None), Ordering::Equal);
    }

    #[test]
    fn test_lexicographic() {
        assert_eq!(lexicographic(b"hello\0", b"hello\0", None), Ordering::Equal);
        assert_eq!(lexicographic(b"abc", b"abd", None), Ordering::Less);
        // With null terminator, comparison stops at null
        assert_eq!(
            lexicographic(b"hello\0world", b"hello\0foo", None),
            Ordering::Equal
        );
    }

    #[test]
    fn test_uint64() {
        let k1 = 100u64.to_le_bytes();
        let k2 = 200u64.to_le_bytes();
        let k3 = 100u64.to_le_bytes();

        assert_eq!(uint64(&k1, &k2, None), Ordering::Less);
        assert_eq!(uint64(&k2, &k1, None), Ordering::Greater);
        assert_eq!(uint64(&k1, &k3, None), Ordering::Equal);

        // Test max values
        let max = u64::MAX.to_le_bytes();
        let zero = 0u64.to_le_bytes();
        assert_eq!(uint64(&max, &zero, None), Ordering::Greater);
    }

    #[test]
    fn test_uint64_fallback() {
        // Invalid sizes should fall back to memcmp
        assert_eq!(uint64(b"abc", b"abc", None), Ordering::Equal);
        assert_eq!(uint64(b"abc", b"abd", None), Ordering::Less);
    }

    #[test]
    fn test_int64() {
        let pos = 100i64.to_le_bytes();
        let neg = (-100i64).to_le_bytes();
        let zero = 0i64.to_le_bytes();

        assert_eq!(int64(&neg, &pos, None), Ordering::Less);
        assert_eq!(int64(&pos, &neg, None), Ordering::Greater);
        assert_eq!(int64(&neg, &zero, None), Ordering::Less);
        assert_eq!(int64(&pos, &zero, None), Ordering::Greater);

        // Test boundary values
        let min = i64::MIN.to_le_bytes();
        let max = i64::MAX.to_le_bytes();
        assert_eq!(int64(&min, &max, None), Ordering::Less);
    }

    #[test]
    fn test_int64_fallback() {
        // Invalid sizes should fall back to memcmp
        assert_eq!(int64(b"abc", b"abc", None), Ordering::Equal);
    }

    #[test]
    fn test_reverse_memcmp() {
        assert_eq!(reverse_memcmp(b"a", b"b", None), Ordering::Greater);
        assert_eq!(reverse_memcmp(b"b", b"a", None), Ordering::Less);
        assert_eq!(reverse_memcmp(b"abc", b"abc", None), Ordering::Equal);
        assert_eq!(reverse_memcmp(b"abc", b"abcd", None), Ordering::Greater);
    }

    #[test]
    fn test_case_insensitive() {
        assert_eq!(
            case_insensitive(b"Hello", b"hello", None),
            Ordering::Equal
        );
        assert_eq!(case_insensitive(b"HELLO", b"hello", None), Ordering::Equal);
        assert_eq!(case_insensitive(b"ABC", b"abd", None), Ordering::Less);
        assert_eq!(case_insensitive(b"xyz", b"XYZ", None), Ordering::Equal);

        // Non-ASCII bytes compared as-is
        assert_eq!(
            case_insensitive(b"\x80\x81", b"\x80\x81", None),
            Ordering::Equal
        );
    }

    #[test]
    fn test_case_insensitive_length() {
        assert_eq!(case_insensitive(b"ABC", b"abcd", None), Ordering::Less);
        assert_eq!(case_insensitive(b"ABCD", b"abc", None), Ordering::Greater);
    }

    #[test]
    fn test_comparator_struct() {
        let cmp = Comparator::new("test", memcmp);
        assert_eq!(cmp.name, "test");
        assert_eq!(cmp.compare(b"abc", b"abd"), Ordering::Less);
    }

    #[test]
    fn test_comparator_with_context() {
        let cmp = Comparator::with_context(
            "test",
            memcmp,
            Some("ctx_string".to_string()),
            Some(vec![1, 2, 3]),
        );
        assert_eq!(cmp.name, "test");
        assert_eq!(cmp.ctx_str, Some("ctx_string".to_string()));
        assert_eq!(cmp.context(), Some(&[1u8, 2, 3][..]));
    }

    #[test]
    fn test_comparator_default() {
        let cmp = Comparator::default();
        assert_eq!(cmp.name, "memcmp");
        assert_eq!(cmp.compare(b"a", b"b"), Ordering::Less);
    }

    #[test]
    fn test_registry_new() {
        let registry = ComparatorRegistry::new();
        assert_eq!(registry.len(), 6); // 6 built-in comparators

        // Check all built-ins are present
        assert!(registry.get("memcmp").is_some());
        assert!(registry.get("lexicographic").is_some());
        assert!(registry.get("uint64").is_some());
        assert!(registry.get("int64").is_some());
        assert!(registry.get("reverse").is_some());
        assert!(registry.get("case_insensitive").is_some());
    }

    #[test]
    fn test_registry_register() {
        let registry = ComparatorRegistry::new();

        // Custom comparator that reverses case_insensitive
        fn custom(_key1: &[u8], _key2: &[u8], _ctx: Option<&[u8]>) -> Ordering {
            Ordering::Equal
        }

        let cmp = Comparator::new("custom", custom);
        assert!(registry.register(cmp));
        assert_eq!(registry.len(), 7);

        // Can't register duplicate
        let cmp2 = Comparator::new("custom", memcmp);
        assert!(!registry.register(cmp2));
        assert_eq!(registry.len(), 7);
    }

    #[test]
    fn test_registry_register_long_name() {
        let registry = ComparatorRegistry::new();

        let long_name = "a".repeat(MAX_COMPARATOR_NAME);
        let cmp = Comparator::new(long_name, memcmp);
        assert!(!registry.register(cmp)); // Name too long
    }

    #[test]
    fn test_registry_get() {
        let registry = ComparatorRegistry::new();

        let cmp = registry.get("memcmp").unwrap();
        assert_eq!(cmp.name, "memcmp");
        assert_eq!(cmp.compare(b"a", b"b"), Ordering::Less);

        assert!(registry.get("nonexistent").is_none());
    }

    #[test]
    fn test_registry_resolve() {
        let registry = ComparatorRegistry::new();

        // Existing comparator
        let cmp = registry.resolve("reverse");
        assert_eq!(cmp.name, "reverse");

        // Non-existent comparator falls back to memcmp
        let cmp = registry.resolve("nonexistent");
        assert_eq!(cmp.name, "memcmp");
    }

    #[test]
    fn test_registry_names() {
        let registry = ComparatorRegistry::new();
        let names = registry.names();
        assert_eq!(names.len(), 6);
        assert!(names.contains(&"memcmp".to_string()));
        assert!(names.contains(&"reverse".to_string()));
    }

    #[test]
    fn test_registry_concurrent_access() {
        use std::sync::Arc;
        use std::thread;

        let registry = Arc::new(ComparatorRegistry::new());
        let mut handles = vec![];

        // Spawn readers
        for _ in 0..4 {
            let reg = Arc::clone(&registry);
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    let _ = reg.get("memcmp");
                    let _ = reg.resolve("reverse");
                    let _ = reg.names();
                }
            }));
        }

        // Spawn a writer
        {
            let reg = Arc::clone(&registry);
            handles.push(thread::spawn(move || {
                for i in 0..10 {
                    let name = format!("custom_{}", i);
                    let cmp = Comparator::new(name, memcmp);
                    let _ = reg.register(cmp);
                }
            }));
        }

        for handle in handles {
            handle.join().unwrap();
        }

        // Verify some custom comparators were registered
        assert!(registry.len() > 6);
    }

    #[test]
    fn test_comparator_debug() {
        let cmp = Comparator::new("test", memcmp);
        let debug_str = format!("{:?}", cmp);
        assert!(debug_str.contains("test"));
    }

    #[test]
    fn test_registry_debug() {
        let registry = ComparatorRegistry::new();
        let debug_str = format!("{:?}", registry);
        assert!(debug_str.contains("ComparatorRegistry"));
    }
}
