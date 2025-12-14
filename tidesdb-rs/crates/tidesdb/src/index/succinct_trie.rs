//! LOUDS-encoded succinct trie for block indexes
//!
//! This module implements a space-efficient trie using LOUDS (Level-Order Unary Degree Sequence)
//! encoding. It's designed for sparse index lookup in SSTables, supporting:
//! - Exact prefix lookup (`prefix_get`)
//! - Predecessor search (`find_predecessor`) for sparse index block lookup
//!
//! The trie must be built from sorted keys using [`SuccinctTrieBuilder`].

use std::cmp::Ordering;
use std::collections::VecDeque;

use crate::error::{Error, Result};

/// Comparator function type for custom key comparison
pub type CompareFn = fn(&[u8], &[u8]) -> Ordering;

/// Default memcmp-based comparator
pub fn memcmp_comparator(a: &[u8], b: &[u8]) -> Ordering {
    a.cmp(b)
}

/// LOUDS-encoded succinct trie
///
/// A space-efficient trie structure using Level-Order Unary Degree Sequence encoding.
/// Each node requires only ~2 bits plus labels and values.
///
/// # Structure
/// - `louds`: LOUDS bitvector (super-root "10", then for each node: "1"s for children + "0" terminator)
/// - `labels`: Edge labels in BFS order
/// - `edge_child`: Maps edge index to child node ID (in LOUDS numbering)
/// - `term`: Bitvector marking terminal nodes
/// - `vals`: Values for terminal nodes only
#[derive(Debug, Clone)]
pub struct SuccinctTrie {
    /// LOUDS bitvector
    louds: Vec<u8>,
    /// Number of bits in LOUDS bitvector
    louds_bits: u32,
    /// Edge labels in BFS order
    labels: Vec<u8>,
    /// Edge index -> child node ID (LOUDS numbering)
    edge_child: Vec<u32>,
    /// Number of edges
    n_edges: u32,
    /// Terminal nodes bitvector
    term: Vec<u8>,
    /// Number of nodes
    n_nodes: u32,
    /// Values for terminal nodes
    vals: Vec<i64>,
    /// Number of values
    n_vals: u32,
    /// Comparator function (not used in runtime, stored for reference)
    _comparator: Option<CompareFn>,
}

/// Builder for constructing a succinct trie from sorted keys
///
/// Keys must be added in lexicographically sorted order.
/// The builder uses an in-memory approach for simplicity.
#[derive(Debug)]
pub struct SuccinctTrieBuilder {
    /// Edge data: (parent_id, child_id, label, is_terminal, value)
    edges: Vec<EdgeData>,
    /// Previous key for LCP computation and sort validation
    prev_key: Vec<u8>,
    /// Path stack: node IDs at each depth
    path_stack: Vec<u32>,
    /// Next node ID to assign
    next_node_id: u32,
    /// Number of nodes created
    n_nodes: u32,
    /// Number of terminal nodes with values
    n_vals: u32,
    /// Comparator function
    comparator: CompareFn,
}

#[derive(Debug, Clone)]
struct EdgeData {
    parent_id: u32,
    child_id: u32,
    label: u8,
    is_terminal: bool,
    value: Option<i64>,
}

// Bit manipulation helpers
#[inline]
fn bit_set(bm: &mut [u8], i: u32) {
    let byte_idx = (i >> 3) as usize;
    let bit_idx = i & 7;
    if byte_idx < bm.len() {
        bm[byte_idx] |= 1u8 << bit_idx;
    }
}

#[inline]
fn bit_get(bm: &[u8], i: u32) -> bool {
    let byte_idx = (i >> 3) as usize;
    let bit_idx = i & 7;
    if byte_idx < bm.len() {
        (bm[byte_idx] >> bit_idx) & 1 != 0
    } else {
        false
    }
}

/// Count 1-bits up to position i (exclusive)
fn rank1(bm: &[u8], i: u32) -> u32 {
    if i == 0 {
        return 0;
    }

    let mut cnt = 0u32;
    let full_bytes = (i / 8) as usize;
    let remaining_bits = i % 8;

    // Process full 64-bit words
    let full_words = full_bytes / 8;
    for w in 0..full_words {
        let word = u64::from_le_bytes([
            bm.get(w * 8).copied().unwrap_or(0),
            bm.get(w * 8 + 1).copied().unwrap_or(0),
            bm.get(w * 8 + 2).copied().unwrap_or(0),
            bm.get(w * 8 + 3).copied().unwrap_or(0),
            bm.get(w * 8 + 4).copied().unwrap_or(0),
            bm.get(w * 8 + 5).copied().unwrap_or(0),
            bm.get(w * 8 + 6).copied().unwrap_or(0),
            bm.get(w * 8 + 7).copied().unwrap_or(0),
        ]);
        cnt += word.count_ones();
    }

    // Process remaining full bytes
    let byte_offset = full_words * 8;
    for b in byte_offset..full_bytes {
        if let Some(&byte) = bm.get(b) {
            cnt += byte.count_ones();
        }
    }

    // Process remaining bits in last byte
    if remaining_bits > 0 {
        if let Some(&byte) = bm.get(full_bytes) {
            let mask = (1u8 << remaining_bits) - 1;
            cnt += (byte & mask).count_ones();
        }
    }

    cnt
}

/// Find position of k-th 0-bit (1-indexed)
fn select0(bm: &[u8], max_bits: u32, k: u32) -> u32 {
    if k == 0 {
        return max_bits;
    }

    let mut cnt = 0u32;
    let max_bytes = ((max_bits + 7) / 8) as usize;

    for byte_idx in 0..max_bytes {
        let byte_val = bm.get(byte_idx).copied().unwrap_or(0);
        let zeros_in_byte = 8 - byte_val.count_ones();

        if cnt + zeros_in_byte >= k {
            // k-th zero is in this byte
            let bit_offset = (byte_idx * 8) as u32;
            for bit in 0..8 {
                if bit_offset + bit >= max_bits {
                    break;
                }
                if (byte_val & (1u8 << bit)) == 0 {
                    cnt += 1;
                    if cnt == k {
                        return bit_offset + bit;
                    }
                }
            }
        } else {
            cnt += zeros_in_byte;
        }
    }

    max_bits
}

/// Compute longest common prefix length
fn compute_lcp(k1: &[u8], k2: &[u8]) -> usize {
    k1.iter().zip(k2.iter()).take_while(|(a, b)| a == b).count()
}

impl SuccinctTrie {
    /// Get children start position in LOUDS for a node
    #[inline]
    fn get_children_start(&self, node: u32) -> u32 {
        let zero_pos = select0(&self.louds, self.louds_bits, node);
        if zero_pos >= self.louds_bits.saturating_sub(1) {
            self.louds_bits
        } else {
            zero_pos + 1
        }
    }

    /// Get value for a key with exact prefix match
    ///
    /// Returns the value associated with the first terminal node found
    /// when traversing the trie with the given prefix.
    pub fn prefix_get(&self, prefix: &[u8]) -> Option<i64> {
        if self.n_nodes == 0 {
            return None;
        }

        let mut node = 1u32; // Start at root (LOUDS node 1)

        // Navigate to prefix
        for &c in prefix {
            let pos = self.get_children_start(node);
            if pos >= self.louds_bits {
                return None;
            }

            let mut found = false;
            let mut current_pos = pos;

            while current_pos < self.louds_bits && bit_get(&self.louds, current_pos) {
                // edge_idx: rank1 counts all 1s including super-root, so subtract 2
                let edge_idx = rank1(&self.louds, current_pos + 1).saturating_sub(2);
                if (edge_idx as usize) < self.labels.len()
                    && self.labels[edge_idx as usize] == c
                {
                    node = self.edge_child[edge_idx as usize];
                    found = true;
                    break;
                }
                current_pos += 1;
            }

            if !found {
                return None;
            }
        }

        // Find first terminal in subtree
        self.find_first_terminal(node)
    }

    /// Find the largest key <= target key (for sparse index lookup)
    ///
    /// Returns the value associated with the predecessor key, or None if no predecessor exists.
    pub fn find_predecessor(&self, key: &[u8]) -> Option<i64> {
        if key.is_empty() || self.n_nodes == 0 {
            return None;
        }

        let mut node = 1u32;
        let mut last_value: Option<i64> = None;
        let mut backtrack_edge_idx: Option<u32> = None;

        for &c in key {
            // Check if current node is terminal
            let node_idx = node - 1;
            if bit_get(&self.term, node_idx) {
                let val_idx = rank1(&self.term, node_idx + 1).saturating_sub(1);
                if (val_idx as usize) < self.vals.len() {
                    last_value = Some(self.vals[val_idx as usize]);
                }
            }

            let pos = self.get_children_start(node);
            if pos >= self.louds_bits {
                break;
            }

            let mut found_edge = false;
            let mut best_smaller_edge_idx: Option<u32> = None;
            let mut current_pos = pos;

            while current_pos < self.louds_bits && bit_get(&self.louds, current_pos) {
                let edge_idx = rank1(&self.louds, current_pos + 1).saturating_sub(2);
                if (edge_idx as usize) < self.labels.len() {
                    let label = self.labels[edge_idx as usize];
                    if label == c {
                        node = self.edge_child[edge_idx as usize];
                        found_edge = true;
                        break;
                    } else if label < c {
                        // Track the best (largest) smaller alternative
                        match best_smaller_edge_idx {
                            None => best_smaller_edge_idx = Some(edge_idx),
                            Some(prev_idx) => {
                                if label > self.labels[prev_idx as usize] {
                                    best_smaller_edge_idx = Some(edge_idx);
                                }
                            }
                        }
                    }
                }
                current_pos += 1;
            }

            // Update backtrack point if we found a smaller alternative
            if best_smaller_edge_idx.is_some() {
                backtrack_edge_idx = best_smaller_edge_idx;
            }

            if !found_edge {
                // Can't continue, use backtrack point if available
                if let Some(edge_idx) = backtrack_edge_idx {
                    let pred_node = self.edge_child[edge_idx as usize];
                    if let Some(v) = self.find_last_terminal(pred_node) {
                        last_value = Some(v);
                    }
                }
                break;
            }
        }

        // Check final node
        if node > 0 && node <= self.n_nodes {
            let node_idx = node - 1;
            if bit_get(&self.term, node_idx) {
                let val_idx = rank1(&self.term, node_idx + 1).saturating_sub(1);
                if (val_idx as usize) < self.vals.len() {
                    last_value = Some(self.vals[val_idx as usize]);
                }
            }
        }

        last_value
    }

    /// Find first terminal node in subtree (DFS, leftmost path)
    fn find_first_terminal(&self, node: u32) -> Option<i64> {
        if node == 0 || node > self.n_nodes {
            return None;
        }

        // Check if this node is terminal
        let node_idx = node - 1;
        if bit_get(&self.term, node_idx) {
            let val_idx = rank1(&self.term, node_idx + 1).saturating_sub(1);
            if (val_idx as usize) < self.vals.len() {
                return Some(self.vals[val_idx as usize]);
            }
        }

        // Traverse children to find first terminal
        let pos = self.get_children_start(node);
        if pos >= self.louds_bits {
            return None;
        }

        let mut current_pos = pos;
        while current_pos < self.louds_bits && bit_get(&self.louds, current_pos) {
            let edge_idx = rank1(&self.louds, current_pos + 1).saturating_sub(2);
            if (edge_idx as usize) < self.edge_child.len() {
                let child_node = self.edge_child[edge_idx as usize];
                if let Some(v) = self.find_first_terminal(child_node) {
                    return Some(v);
                }
            }
            current_pos += 1;
        }

        None
    }

    /// Find last terminal node in subtree (rightmost path)
    fn find_last_terminal(&self, node: u32) -> Option<i64> {
        if node == 0 || node > self.n_nodes {
            return None;
        }

        // Find all children and traverse in reverse order
        let start_pos = self.get_children_start(node);
        if start_pos < self.louds_bits {
            // Collect child positions
            let mut child_positions = Vec::new();
            let mut pos = start_pos;
            while pos < self.louds_bits && bit_get(&self.louds, pos) && child_positions.len() < 256
            {
                child_positions.push(pos);
                pos += 1;
            }

            // Traverse children in reverse order (largest label first)
            for &child_pos in child_positions.iter().rev() {
                let edge_idx = rank1(&self.louds, child_pos + 1).saturating_sub(2);
                if (edge_idx as usize) < self.edge_child.len() {
                    let child_node = self.edge_child[edge_idx as usize];
                    if let Some(v) = self.find_last_terminal(child_node) {
                        return Some(v);
                    }
                }
            }
        }

        // Check if this node itself is terminal (after checking children)
        let node_idx = node - 1;
        if bit_get(&self.term, node_idx) {
            let val_idx = rank1(&self.term, node_idx + 1).saturating_sub(1);
            if (val_idx as usize) < self.vals.len() {
                return Some(self.vals[val_idx as usize]);
            }
        }

        None
    }

    /// Get the number of nodes in the trie
    pub fn num_nodes(&self) -> u32 {
        self.n_nodes
    }

    /// Get the number of edges in the trie
    pub fn num_edges(&self) -> u32 {
        self.n_edges
    }

    /// Get the number of values in the trie
    pub fn num_values(&self) -> u32 {
        self.n_vals
    }

    /// Get approximate size in bytes
    pub fn size_bytes(&self) -> usize {
        let louds_bytes = (self.louds_bits as usize + 7) / 8;
        let term_bytes = (self.n_nodes as usize + 7) / 8;

        std::mem::size_of::<u32>() * 4  // header fields
            + louds_bytes
            + self.labels.len()
            + self.edge_child.len() * std::mem::size_of::<u32>()
            + term_bytes
            + self.vals.len() * std::mem::size_of::<i64>()
    }

    /// Serialize trie to compact binary format
    ///
    /// Uses varint encoding for integers and delta+zigzag encoding for values.
    /// Format is compatible with the C implementation.
    pub fn serialize(&self) -> Vec<u8> {
        let louds_bytes = ((self.louds_bits + 7) / 8) as usize;
        let term_bytes = ((self.n_nodes + 7) / 8) as usize;

        // Allocate worst-case size
        let max_size = 5 * 4  // header: 4 varint32s
            + louds_bytes
            + self.n_edges as usize  // labels
            + self.n_edges as usize * 5  // edge_child (varint32)
            + term_bytes
            + if self.n_vals > 0 { 10 } else { 0 }  // first val
            + if self.n_vals > 1 { (self.n_vals as usize - 1) * 10 } else { 0 };  // delta vals

        let mut buffer = Vec::with_capacity(max_size);

        // Write header with varint encoding
        encode_varint32(&mut buffer, self.louds_bits);
        encode_varint32(&mut buffer, self.n_edges);
        encode_varint32(&mut buffer, self.n_nodes);
        encode_varint32(&mut buffer, self.n_vals);

        // Write louds bitvector
        buffer.extend_from_slice(&self.louds[..louds_bytes.min(self.louds.len())]);
        // Pad if needed
        for _ in self.louds.len()..louds_bytes {
            buffer.push(0);
        }

        if self.n_edges > 0 {
            // Write labels
            buffer.extend_from_slice(&self.labels);

            // Write edge_child with varint encoding
            for &child in &self.edge_child {
                encode_varint32(&mut buffer, child);
            }
        }

        // Write term bitvector
        buffer.extend_from_slice(&self.term[..term_bytes.min(self.term.len())]);
        // Pad if needed
        for _ in self.term.len()..term_bytes {
            buffer.push(0);
        }

        if self.n_vals > 0 {
            // Write first value
            encode_varint64(&mut buffer, self.vals[0] as u64);

            // Write deltas with zigzag encoding
            for i in 1..self.vals.len() {
                let delta = self.vals[i] - self.vals[i - 1];
                // Zigzag encode
                let zigzag = ((delta << 1) ^ (delta >> 63)) as u64;
                encode_varint64(&mut buffer, zigzag);
            }
        }

        buffer
    }

    /// Deserialize trie from binary format
    pub fn deserialize(data: &[u8]) -> Result<Self> {
        if data.is_empty() {
            return Err(Error::Corruption("empty data".into()));
        }

        let mut pos = 0;

        // Read header
        let (louds_bits, bytes_read) = decode_varint32(&data[pos..])?;
        pos += bytes_read;
        let (n_edges, bytes_read) = decode_varint32(&data[pos..])?;
        pos += bytes_read;
        let (n_nodes, bytes_read) = decode_varint32(&data[pos..])?;
        pos += bytes_read;
        let (n_vals, bytes_read) = decode_varint32(&data[pos..])?;
        pos += bytes_read;

        let louds_bytes = ((louds_bits + 7) / 8) as usize;
        let term_bytes = ((n_nodes + 7) / 8) as usize;

        // Read louds bitvector
        if pos + louds_bytes > data.len() {
            return Err(Error::Corruption("truncated louds".into()));
        }
        let louds = data[pos..pos + louds_bytes].to_vec();
        pos += louds_bytes;

        let mut labels = Vec::new();
        let mut edge_child = Vec::new();

        if n_edges > 0 {
            // Read labels
            if pos + n_edges as usize > data.len() {
                return Err(Error::Corruption("truncated labels".into()));
            }
            labels = data[pos..pos + n_edges as usize].to_vec();
            pos += n_edges as usize;

            // Read edge_child with varint decoding
            edge_child = Vec::with_capacity(n_edges as usize);
            for _ in 0..n_edges {
                let (child, bytes_read) = decode_varint32(&data[pos..])?;
                pos += bytes_read;
                edge_child.push(child);
            }
        }

        // Read term bitvector
        if pos + term_bytes > data.len() {
            return Err(Error::Corruption("truncated term".into()));
        }
        let term = data[pos..pos + term_bytes].to_vec();
        pos += term_bytes;

        let mut vals = Vec::new();
        if n_vals > 0 {
            vals = Vec::with_capacity(n_vals as usize);

            // Read first value
            let (first_val, bytes_read) = decode_varint64(&data[pos..])?;
            pos += bytes_read;
            vals.push(first_val as i64);

            // Read deltas and reconstruct values
            for _ in 1..n_vals {
                let (zigzag, bytes_read) = decode_varint64(&data[pos..])?;
                pos += bytes_read;
                // Decode zigzag
                let delta = ((zigzag >> 1) as i64) ^ (-((zigzag & 1) as i64));
                vals.push(vals.last().unwrap() + delta);
            }
        }

        Ok(SuccinctTrie {
            louds,
            louds_bits,
            labels,
            edge_child,
            n_edges,
            term,
            n_nodes,
            vals,
            n_vals,
            _comparator: None,
        })
    }
}

impl SuccinctTrieBuilder {
    /// Create a new succinct trie builder
    ///
    /// Keys must be added in lexicographically sorted order.
    pub fn new() -> Self {
        Self::with_comparator(memcmp_comparator)
    }

    /// Create a new builder with a custom comparator
    pub fn with_comparator(comparator: CompareFn) -> Self {
        Self {
            edges: Vec::new(),
            prev_key: Vec::new(),
            path_stack: vec![1], // Root at depth 0
            next_node_id: 2,     // Node 1 is root
            n_nodes: 1,          // Root exists
            n_vals: 0,
            comparator,
        }
    }

    /// Add a key-value pair to the builder
    ///
    /// Keys must be added in sorted order. Returns error if key is out of order.
    pub fn add(&mut self, key: &[u8], value: i64) -> Result<()> {
        // Validate sorted order
        if !self.prev_key.is_empty() {
            let cmp = (self.comparator)(&self.prev_key, key);
            if cmp != Ordering::Less {
                return Err(Error::InvalidArgs("keys must be in ascending order".into()));
            }
        }

        // Compute LCP with previous key
        let lcp = compute_lcp(&self.prev_key, key);

        // Create new nodes for the suffix after LCP
        for (i, &c) in key.iter().enumerate().skip(lcp) {
            // Ensure path stack has enough capacity
            while i >= self.path_stack.len() {
                self.path_stack.push(0);
            }

            let parent_id = if i == 0 { 1 } else { self.path_stack[i - 1] };
            let child_node_id = self.next_node_id;
            self.next_node_id += 1;
            let is_terminal = i == key.len() - 1;

            // Store this node in path stack
            self.path_stack[i] = child_node_id;

            // Record edge data
            self.edges.push(EdgeData {
                parent_id,
                child_id: child_node_id,
                label: c,
                is_terminal,
                value: if is_terminal { Some(value) } else { None },
            });

            self.n_nodes += 1;
            if is_terminal {
                self.n_vals += 1;
            }
        }

        // Save current key as prev_key
        self.prev_key.clear();
        self.prev_key.extend_from_slice(key);

        Ok(())
    }

    /// Build the immutable succinct trie
    ///
    /// Consumes the builder and returns the trie, or None if building fails.
    pub fn build(self) -> Option<SuccinctTrie> {
        self.build_with_shutdown(None)
    }

    /// Build with optional shutdown flag for cancellation
    pub fn build_with_shutdown(self, shutdown_flag: Option<&std::sync::atomic::AtomicBool>) -> Option<SuccinctTrie> {
        // Check shutdown early
        if let Some(flag) = shutdown_flag {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                return None;
            }
        }

        let n_edges = self.edges.len() as u32;

        // Build adjacency list: children[node_id] = list of (label, child_id)
        let mut children: Vec<Vec<(u8, u32)>> = vec![Vec::new(); self.next_node_id as usize];

        for edge in &self.edges {
            if (edge.parent_id as usize) < children.len() {
                children[edge.parent_id as usize].push((edge.label, edge.child_id));
            }
        }

        // Sort children by label for each node
        for child_list in &mut children {
            child_list.sort_by_key(|(label, _)| *label);
        }

        // Build terminal bits and values in builder node order
        let mut temp_term: Vec<bool> = vec![false; self.next_node_id as usize];
        let mut temp_vals: Vec<i64> = Vec::new();

        for edge in &self.edges {
            if edge.is_terminal {
                if (edge.child_id as usize) < temp_term.len() {
                    temp_term[edge.child_id as usize] = true;
                }
                if let Some(v) = edge.value {
                    temp_vals.push(v);
                }
            }
        }

        // Build LOUDS bitvector via BFS
        // LOUDS: super-root (10) + for each node (children 1s + terminating 0)
        let louds_bits = 2 + self.n_nodes + n_edges;
        let louds_bytes = ((louds_bits + 7) / 8) as usize;
        let mut louds = vec![0u8; louds_bytes];
        let mut labels: Vec<u8> = Vec::with_capacity(n_edges as usize);
        let mut edge_child: Vec<u32> = Vec::with_capacity(n_edges as usize);
        let mut node_id_to_louds: Vec<u32> = vec![0; self.next_node_id as usize];

        let mut louds_pos = 0u32;
        let mut louds_node_num = 1u32; // LOUDS node numbering starts at 1 for root

        // Super-root: "10"
        bit_set(&mut louds, louds_pos);
        louds_pos += 1;
        louds_pos += 1; // 0 bit

        // BFS from root (node 1)
        let mut queue: VecDeque<u32> = VecDeque::new();
        queue.push_back(1);
        node_id_to_louds[1] = louds_node_num;
        louds_node_num += 1;

        while let Some(node) = queue.pop_front() {
            // Check shutdown periodically
            if let Some(flag) = shutdown_flag {
                if flag.load(std::sync::atomic::Ordering::Relaxed) {
                    return None;
                }
            }

            // Write 1-bits for each child, then 0
            let node_children = &children[node as usize];
            for &(label, child_id) in node_children {
                if louds_pos >= louds_bits || labels.len() >= n_edges as usize {
                    break;
                }
                bit_set(&mut louds, louds_pos);
                louds_pos += 1;
                labels.push(label);

                // Assign LOUDS node number to this child
                if (child_id as usize) < node_id_to_louds.len() && node_id_to_louds[child_id as usize] == 0 {
                    node_id_to_louds[child_id as usize] = louds_node_num;
                    louds_node_num += 1;
                }
                edge_child.push(node_id_to_louds[child_id as usize]);
                queue.push_back(child_id);
            }
            if louds_pos < louds_bits {
                louds_pos += 1; // 0 bit to close node
            }
        }

        // Reorder terminal bits from builder node ID order to LOUDS node order
        let term_bytes = ((self.n_nodes + 7) / 8) as usize;
        let mut term = vec![0u8; term_bytes];

        for builder_node_id in 1..self.next_node_id {
            let louds_node = node_id_to_louds[builder_node_id as usize];
            if louds_node > 0 && temp_term.get(builder_node_id as usize).copied().unwrap_or(false) {
                bit_set(&mut term, louds_node - 1);
            }
        }

        // Reorder values from builder node ID order to LOUDS node order
        let mut vals: Vec<i64> = Vec::with_capacity(self.n_vals as usize);
        let mut val_idx_in = 0usize;

        for builder_node_id in 1..self.next_node_id {
            if temp_term.get(builder_node_id as usize).copied().unwrap_or(false) {
                let louds_node = node_id_to_louds[builder_node_id as usize];
                // Find output position for this value using rank on term bitvector
                let louds_val_idx = rank1(&term, louds_node).saturating_sub(1);

                // Ensure vals has enough capacity
                while vals.len() <= louds_val_idx as usize {
                    vals.push(0);
                }
                if val_idx_in < temp_vals.len() {
                    vals[louds_val_idx as usize] = temp_vals[val_idx_in];
                    val_idx_in += 1;
                }
            }
        }

        Some(SuccinctTrie {
            louds,
            louds_bits,
            labels,
            edge_child,
            n_edges,
            term,
            n_nodes: self.n_nodes,
            vals,
            n_vals: self.n_vals,
            _comparator: Some(self.comparator),
        })
    }
}

impl Default for SuccinctTrieBuilder {
    fn default() -> Self {
        Self::new()
    }
}

// Varint encoding helpers (matching C implementation)

fn encode_varint32(buffer: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        buffer.push((value as u8) | 0x80);
        value >>= 7;
    }
    buffer.push(value as u8);
}

fn encode_varint64(buffer: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        buffer.push((value as u8) | 0x80);
        value >>= 7;
    }
    buffer.push(value as u8);
}

fn decode_varint32(data: &[u8]) -> Result<(u32, usize)> {
    let mut result = 0u32;
    let mut shift = 0;
    let mut pos = 0;

    while pos < data.len() {
        let byte = data[pos];
        pos += 1;

        if shift >= 32 {
            return Err(Error::Corruption("varint32 overflow".into()));
        }

        result |= ((byte & 0x7F) as u32) << shift;
        shift += 7;

        if (byte & 0x80) == 0 {
            return Ok((result, pos));
        }
    }

    Err(Error::Corruption("truncated varint32".into()))
}

fn decode_varint64(data: &[u8]) -> Result<(u64, usize)> {
    let mut result = 0u64;
    let mut shift = 0;
    let mut pos = 0;

    while pos < data.len() {
        let byte = data[pos];
        pos += 1;

        if shift >= 64 {
            return Err(Error::Corruption("varint64 overflow".into()));
        }

        result |= ((byte & 0x7F) as u64) << shift;
        shift += 7;

        if (byte & 0x80) == 0 {
            return Ok((result, pos));
        }
    }

    Err(Error::Corruption("truncated varint64".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_trie() {
        let mut builder = SuccinctTrieBuilder::new();

        // Add sorted keys
        builder.add(b"apple", 1).unwrap();
        builder.add(b"banana", 2).unwrap();
        builder.add(b"cherry", 3).unwrap();
        builder.add(b"date", 4).unwrap();
        builder.add(b"elderberry", 5).unwrap();

        let trie = builder.build().unwrap();

        // Verify lookups
        assert_eq!(trie.prefix_get(b"apple"), Some(1));
        assert_eq!(trie.prefix_get(b"banana"), Some(2));
        assert_eq!(trie.prefix_get(b"cherry"), Some(3));
        assert_eq!(trie.prefix_get(b"date"), Some(4));
        assert_eq!(trie.prefix_get(b"elderberry"), Some(5));

        // Non-existent key
        assert_eq!(trie.prefix_get(b"fig"), None);
    }

    #[test]
    fn test_prefix_queries() {
        let mut builder = SuccinctTrieBuilder::new();

        // Add keys with common prefixes (must be in sorted order)
        builder.add(b"test", 1).unwrap();
        builder.add(b"tester", 2).unwrap();
        builder.add(b"testing", 3).unwrap();
        builder.add(b"toast", 4).unwrap();

        let trie = builder.build().unwrap();

        // Test exact matches
        assert_eq!(trie.prefix_get(b"test"), Some(1));

        // Test prefix matches - should find first terminal in subtree
        assert_eq!(trie.prefix_get(b"tes"), Some(1)); // finds "test"
        assert_eq!(trie.prefix_get(b"to"), Some(4));  // finds "toast"
    }

    #[test]
    fn test_sorted_order_validation() {
        let mut builder = SuccinctTrieBuilder::new();

        builder.add(b"apple", 1).unwrap();
        builder.add(b"cherry", 3).unwrap();

        // Try to add out-of-order key (should fail)
        assert!(builder.add(b"banana", 2).is_err());
    }

    #[test]
    fn test_single_entry() {
        let mut builder = SuccinctTrieBuilder::new();
        builder.add(b"single", 42).unwrap();

        let trie = builder.build().unwrap();
        assert_eq!(trie.prefix_get(b"single"), Some(42));
    }

    #[test]
    fn test_common_prefix() {
        let mut builder = SuccinctTrieBuilder::new();

        builder.add(b"commonprefix_a", 1).unwrap();
        builder.add(b"commonprefix_b", 2).unwrap();
        builder.add(b"commonprefix_c", 3).unwrap();
        builder.add(b"commonprefix_d", 4).unwrap();

        let trie = builder.build().unwrap();

        assert_eq!(trie.prefix_get(b"commonprefix_a"), Some(1));
        assert_eq!(trie.prefix_get(b"commonprefix_d"), Some(4));

        // Test common prefix - should find first entry
        assert_eq!(trie.prefix_get(b"commonprefix"), Some(1));
    }

    #[test]
    fn test_serialization() {
        let mut builder = SuccinctTrieBuilder::new();

        builder.add(b"alpha", 10).unwrap();
        builder.add(b"beta", 20).unwrap();
        builder.add(b"gamma", 30).unwrap();

        let trie = builder.build().unwrap();
        let serialized = trie.serialize();

        assert!(!serialized.is_empty());

        let trie2 = SuccinctTrie::deserialize(&serialized).unwrap();

        // Verify lookups on deserialized trie
        assert_eq!(trie2.prefix_get(b"alpha"), Some(10));
        assert_eq!(trie2.prefix_get(b"beta"), Some(20));
        assert_eq!(trie2.prefix_get(b"gamma"), Some(30));
    }

    #[test]
    fn test_empty_trie() {
        let builder = SuccinctTrieBuilder::new();
        let trie = builder.build().unwrap();

        assert_eq!(trie.prefix_get(b"nonexistent"), None);

        let serialized = trie.serialize();
        let trie2 = SuccinctTrie::deserialize(&serialized).unwrap();
        assert_eq!(trie2.prefix_get(b"key"), None);
    }

    #[test]
    fn test_binary_keys() {
        let mut builder = SuccinctTrieBuilder::new();

        // Binary keys with null bytes - must be sorted
        let key1 = [0x00, 0xFF, 0x00, 0xAA];
        let key2 = [0x00, 0xFF, 0x01, 0xBB];

        builder.add(&key1, 100).unwrap();
        builder.add(&key2, 200).unwrap();

        let trie = builder.build().unwrap();

        assert_eq!(trie.prefix_get(&key1), Some(100));
        assert_eq!(trie.prefix_get(&key2), Some(200));
    }

    #[test]
    fn test_duplicate_keys_rejected() {
        let mut builder = SuccinctTrieBuilder::new();

        builder.add(b"key", 100).unwrap();
        // Second add of same key should fail (not in sorted order)
        assert!(builder.add(b"key", 200).is_err());
    }

    #[test]
    fn test_long_keys() {
        let mut builder = SuccinctTrieBuilder::new();

        // Very long key (1KB)
        let long_key = vec![b'A'; 1024];
        builder.add(&long_key, 999).unwrap();

        let trie = builder.build().unwrap();
        assert_eq!(trie.prefix_get(&long_key), Some(999));
    }

    #[test]
    fn test_prefix_edge_cases() {
        let mut builder = SuccinctTrieBuilder::new();

        // Keys where one is prefix of another (must be in sorted order)
        builder.add(b"a", 1).unwrap();
        builder.add(b"ab", 2).unwrap();
        builder.add(b"abc", 3).unwrap();

        let trie = builder.build().unwrap();

        assert_eq!(trie.prefix_get(b"a"), Some(1));
        assert_eq!(trie.prefix_get(b"ab"), Some(2));
        assert_eq!(trie.prefix_get(b"abc"), Some(3));
    }

    #[test]
    fn test_find_predecessor_simple() {
        let mut builder = SuccinctTrieBuilder::new();

        builder.add(b"key_00000000", 0).unwrap();
        builder.add(b"key_00000128", 1).unwrap();
        builder.add(b"key_00000256", 2).unwrap();

        let trie = builder.build().unwrap();

        // Key between first two samples
        let result = trie.find_predecessor(b"key_00000100");
        assert_eq!(result, Some(0)); // Should find key_00000000 (block 0)
    }

    #[test]
    fn test_find_predecessor_sequential_keys() {
        let mut builder = SuccinctTrieBuilder::new();

        // Simulate block index: sample every 128th key
        for i in (0..=1024).step_by(128) {
            let key = format!("key_{:08}", i);
            builder.add(key.as_bytes(), (i / 128) as i64).unwrap();
        }

        let trie = builder.build().unwrap();

        // Exact match
        assert_eq!(trie.find_predecessor(b"key_00000000"), Some(0));

        // Key between samples (should find predecessor)
        assert_eq!(trie.find_predecessor(b"key_00000100"), Some(0)); // pred of key_00000128

        // Another key between samples
        assert_eq!(trie.find_predecessor(b"key_00001000"), Some(7)); // pred of key_00001024

        // Key after all samples
        assert_eq!(trie.find_predecessor(b"key_00002000"), Some(8)); // last sample
    }

    #[test]
    fn test_large_dataset() {
        let n = 10000;
        let mut builder = SuccinctTrieBuilder::new();

        // Add keys in sorted order
        for i in 0..n {
            let key = format!("key_{:07}", i);
            builder.add(key.as_bytes(), i).unwrap();
        }

        let trie = builder.build().unwrap();

        // Verify random lookups
        for i in (0..100).map(|x| (x * 97) % n) {
            let key = format!("key_{:07}", i);
            assert_eq!(trie.prefix_get(key.as_bytes()), Some(i));
        }

        println!("Trie size: {:.2} KB", trie.size_bytes() as f64 / 1024.0);
    }

    #[test]
    fn test_invalid_inputs() {
        // Empty data operations
        let err = SuccinctTrie::deserialize(&[]).unwrap_err();
        assert!(matches!(err, Error::Corruption(_)));
    }

    #[test]
    fn test_varint_encoding() {
        // Test varint32
        let mut buf = Vec::new();
        encode_varint32(&mut buf, 0);
        assert_eq!(buf, vec![0]);

        buf.clear();
        encode_varint32(&mut buf, 127);
        assert_eq!(buf, vec![127]);

        buf.clear();
        encode_varint32(&mut buf, 128);
        assert_eq!(buf, vec![0x80, 0x01]);

        buf.clear();
        encode_varint32(&mut buf, 16384);
        assert_eq!(buf, vec![0x80, 0x80, 0x01]);

        // Test decoding
        let (val, len) = decode_varint32(&[0]).unwrap();
        assert_eq!(val, 0);
        assert_eq!(len, 1);

        let (val, len) = decode_varint32(&[127]).unwrap();
        assert_eq!(val, 127);
        assert_eq!(len, 1);

        let (val, len) = decode_varint32(&[0x80, 0x01]).unwrap();
        assert_eq!(val, 128);
        assert_eq!(len, 2);
    }

    #[test]
    fn test_rank_select() {
        // Test rank1
        let bm = vec![0b10101010, 0b11001100];
        assert_eq!(rank1(&bm, 0), 0);
        assert_eq!(rank1(&bm, 1), 0);
        assert_eq!(rank1(&bm, 2), 1);
        assert_eq!(rank1(&bm, 8), 4);

        // Test select0
        assert_eq!(select0(&bm, 16, 1), 0);  // First 0 is at position 0
        assert_eq!(select0(&bm, 16, 2), 2);  // Second 0 is at position 2
    }
}
