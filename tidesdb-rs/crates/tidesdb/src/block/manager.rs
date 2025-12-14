//! Block manager for reading/writing blocks with checksums and overflow support.
//!
//! This module implements block-based file I/O for TidesDB, matching the
//! C implementation's file format for binary compatibility.
//!
//! # File Format
//!
//! ## Header (12 bytes)
//! - Magic: 3 bytes (0x544442 = "TDB")
//! - Version: 1 byte (5)
//! - Block size: 4 bytes (u32 LE)
//! - Padding: 4 bytes (reserved)
//!
//! ## Block Format
//! - Size: 8 bytes (u64 LE) - total logical size of data
//! - Checksum: 8 bytes (u64 LE) - xxHash64 of complete data
//! - Data: variable size (up to block_size inline)
//! - Overflow offset: 8 bytes (u64 LE) - 0 if no overflow, else offset to next chunk
//!
//! ## Overflow Blocks (for data > block_size)
//! - Chunk size: 8 bytes (u64 LE)
//! - Chunk checksum: 8 bytes (u64 LE)
//! - Chunk data: variable size (up to block_size)
//! - Next overflow offset: 8 bytes (u64 LE)

use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::SystemTime;

use crate::error::{Error, Result};

// File format constants matching C implementation
/// Magic number "TDB" in hex
pub const MAGIC: u32 = 0x544442;
/// 3-byte mask for magic number validation
pub const MAGIC_MASK: u32 = 0xFFFFFF;
/// Current block manager version
pub const VERSION: u8 = 5;

// Header field sizes
/// Magic number size in bytes
pub const MAGIC_SIZE: usize = 3;
/// Version field size in bytes
pub const VERSION_SIZE: usize = 1;
/// Block size field size in bytes
pub const BLOCK_SIZE_SIZE: usize = 4;
/// Padding field size in bytes
pub const PADDING_SIZE: usize = 4;
/// Total header size
pub const HEADER_SIZE: usize = 12;

// Block field sizes
/// Block size field (u64)
pub const SIZE_FIELD_SIZE: usize = 8;
/// xxHash64 checksum length
pub const CHECKSUM_LENGTH: usize = 8;
/// Overflow offset field (u64)
pub const OVERFLOW_OFFSET_SIZE: usize = 8;
/// Total block header size (size + checksum + overflow_offset)
pub const BLOCK_HEADER_SIZE: usize = SIZE_FIELD_SIZE + CHECKSUM_LENGTH + OVERFLOW_OFFSET_SIZE;

/// Default/max inline block size (32KB)
pub const MAX_INLINE_BLOCK_SIZE: u32 = 32 * 1024;

/// Default file permissions (rw-r--r--)
pub const FILE_MODE: u32 = 0o644;

/// Sync mode for block manager operations
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum SyncMode {
    /// No sync - OS decides when to flush (TDB_SYNC_NONE)
    #[default]
    None = 0,
    /// Full sync - fsync after each write (TDB_SYNC_FULL)
    Full = 1,
}

impl SyncMode {
    /// Convert from integer value
    pub fn from_i32(value: i32) -> Self {
        match value {
            1 => SyncMode::Full,
            _ => SyncMode::None,
        }
    }
}

/// A block of data with reference counting for safe concurrent access.
///
/// Blocks start with ref_count=1 when created. Use `acquire()` to increment
/// and `release()` or `Drop` to decrement. Block data is freed when count reaches 0.
#[derive(Debug)]
pub struct Block {
    /// The data contained in this block
    data: Vec<u8>,
    /// Atomic reference count for safe concurrent access
    ref_count: AtomicU32,
}

impl Block {
    /// Create a new block with the given data.
    ///
    /// The block starts with a reference count of 1.
    pub fn new(data: Vec<u8>) -> Self {
        Block {
            data,
            ref_count: AtomicU32::new(1),
        }
    }

    /// Create a new block by copying data from a slice.
    pub fn from_slice(data: &[u8]) -> Self {
        Block::new(data.to_vec())
    }

    /// Get the size of the block data.
    #[inline]
    pub fn size(&self) -> u64 {
        self.data.len() as u64
    }

    /// Get a reference to the block data.
    #[inline]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Get a mutable reference to the block data.
    #[inline]
    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    /// Consume the block and return the underlying data.
    pub fn into_data(self) -> Vec<u8> {
        self.data
    }

    /// Increment the reference count.
    ///
    /// Returns true if successful, false if the block is being freed (ref_count was 0).
    pub fn acquire(&self) -> bool {
        let mut old_ref = self.ref_count.load(Ordering::Relaxed);
        loop {
            if old_ref == 0 {
                return false; // Block is being freed
            }
            match self.ref_count.compare_exchange_weak(
                old_ref,
                old_ref + 1,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(x) => old_ref = x,
            }
        }
    }

    /// Decrement the reference count.
    ///
    /// Returns true if this was the last reference (block should be freed).
    pub fn release(&self) -> bool {
        let old_ref = self.ref_count.fetch_sub(1, Ordering::Release);
        if old_ref == 1 {
            // We were the last reference
            std::sync::atomic::fence(Ordering::Acquire);
            true
        } else {
            false
        }
    }

    /// Get the current reference count.
    pub fn ref_count(&self) -> u32 {
        self.ref_count.load(Ordering::Relaxed)
    }
}

impl Clone for Block {
    fn clone(&self) -> Self {
        Block::new(self.data.clone())
    }
}

/// Compute xxHash64 checksum of data.
#[inline]
fn compute_checksum(data: &[u8]) -> u64 {
    xxhash_rust::xxh64::xxh64(data, 0)
}

/// Verify xxHash64 checksum.
#[inline]
fn verify_checksum(data: &[u8], expected: u64) -> bool {
    compute_checksum(data) == expected
}

/// Block manager for reading and writing blocks to a file.
///
/// Provides lock-free concurrent reads via pread/pwrite and atomic
/// offset allocation for writes.
pub struct BlockManager {
    /// The underlying file
    file: File,
    /// Path to the file
    file_path: PathBuf,
    /// Sync mode for this block manager
    sync_mode: SyncMode,
    /// Default block size for inline data
    block_size: u32,
    /// Current file size (tracked atomically to avoid syscalls)
    current_file_size: AtomicU64,
}

impl BlockManager {
    /// Open or create a block manager file.
    ///
    /// If the file exists, reads and validates the header.
    /// If the file doesn't exist, creates it with a new header.
    pub fn open<P: AsRef<Path>>(file_path: P, sync_mode: SyncMode) -> Result<Self> {
        let file_path = file_path.as_ref().to_path_buf();
        let file_exists = file_path.exists();

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&file_path)?;

        let mut bm = BlockManager {
            file,
            file_path,
            sync_mode,
            block_size: MAX_INLINE_BLOCK_SIZE,
            current_file_size: AtomicU64::new(0),
        };

        if file_exists {
            // Read and validate header
            bm.block_size = bm.read_header()?;

            // Validate last block (and truncate if corrupted)
            bm.validate_last_block()?;
        } else {
            // Write new header
            bm.write_header()?;

            if bm.sync_mode == SyncMode::Full {
                bm.file.sync_data()?;
            }
        }

        // Get file size
        let file_size = bm.file.metadata()?.len();
        bm.current_file_size.store(file_size, Ordering::SeqCst);

        Ok(bm)
    }

    /// Write the file header.
    fn write_header(&mut self) -> Result<()> {
        let mut header = [0u8; HEADER_SIZE];

        // Magic (3 bytes LE)
        header[0..3].copy_from_slice(&MAGIC.to_le_bytes()[0..3]);

        // Version (1 byte)
        header[MAGIC_SIZE] = VERSION;

        // Block size (4 bytes LE)
        header[MAGIC_SIZE + VERSION_SIZE..MAGIC_SIZE + VERSION_SIZE + BLOCK_SIZE_SIZE]
            .copy_from_slice(&self.block_size.to_le_bytes());

        // Padding (4 bytes, zeros)
        // Already zero-initialized

        self.file.write_all_at(&header, 0)?;

        Ok(())
    }

    /// Read and validate the file header.
    fn read_header(&self) -> Result<u32> {
        let mut header = [0u8; HEADER_SIZE];
        let nread = self.file.read_at(&mut header, 0)?;

        if nread != HEADER_SIZE {
            return Err(Error::Corruption("header too short".to_string()));
        }

        // Validate magic
        let mut magic_bytes = [0u8; 4];
        magic_bytes[0..3].copy_from_slice(&header[0..3]);
        let magic = u32::from_le_bytes(magic_bytes) & MAGIC_MASK;

        if magic != MAGIC {
            return Err(Error::Corruption(format!(
                "invalid magic: expected 0x{:06X}, got 0x{:06X}",
                MAGIC, magic
            )));
        }

        // Validate version
        let version = header[MAGIC_SIZE];
        if version != VERSION {
            return Err(Error::Corruption(format!(
                "unsupported version: expected {}, got {}",
                VERSION, version
            )));
        }

        // Read block size
        let block_size = u32::from_le_bytes(
            header[MAGIC_SIZE + VERSION_SIZE..MAGIC_SIZE + VERSION_SIZE + BLOCK_SIZE_SIZE]
                .try_into()
                .unwrap(),
        );

        Ok(block_size)
    }

    /// Write a block to the file.
    ///
    /// Returns the offset where the block was written.
    pub fn write_block(&self, block: &Block) -> Result<i64> {
        let data = block.data();
        let block_size = self.block_size as u64;

        let inline_size = if data.len() as u64 <= block_size {
            data.len() as u64
        } else {
            block_size
        };

        let remaining = if data.len() as u64 > block_size {
            data.len() as u64 - block_size
        } else {
            0
        };

        // Calculate total bytes needed for this write
        let main_block_total_size =
            SIZE_FIELD_SIZE + CHECKSUM_LENGTH + inline_size as usize + OVERFLOW_OFFSET_SIZE;

        let mut total_bytes_needed = main_block_total_size as u64;
        let mut temp_remaining = remaining;
        while temp_remaining > 0 {
            let chunk = std::cmp::min(temp_remaining, block_size);
            total_bytes_needed +=
                (SIZE_FIELD_SIZE + CHECKSUM_LENGTH + chunk as usize + OVERFLOW_OFFSET_SIZE) as u64;
            temp_remaining -= chunk;
        }

        // Atomically allocate space
        let offset = self
            .current_file_size
            .fetch_add(total_bytes_needed, Ordering::SeqCst);

        // Compute checksum of entire data
        let checksum = compute_checksum(data);

        // Build main block buffer
        let mut main_buffer = vec![0u8; main_block_total_size];
        let mut buf_offset = 0;

        // Size (8 bytes LE)
        main_buffer[buf_offset..buf_offset + SIZE_FIELD_SIZE]
            .copy_from_slice(&(data.len() as u64).to_le_bytes());
        buf_offset += SIZE_FIELD_SIZE;

        // Checksum (8 bytes LE)
        main_buffer[buf_offset..buf_offset + CHECKSUM_LENGTH]
            .copy_from_slice(&checksum.to_le_bytes());
        buf_offset += CHECKSUM_LENGTH;

        // Inline data
        main_buffer[buf_offset..buf_offset + inline_size as usize]
            .copy_from_slice(&data[..inline_size as usize]);
        buf_offset += inline_size as usize;

        // Overflow offset (0 for now, will be updated if we have overflow)
        main_buffer[buf_offset..buf_offset + OVERFLOW_OFFSET_SIZE]
            .copy_from_slice(&0u64.to_le_bytes());

        // Write main block
        self.file.write_all_at(&main_buffer, offset)?;

        // Handle overflow blocks
        if remaining > 0 {
            let mut overflow_link_pos =
                offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + inline_size;
            let mut data_offset = inline_size as usize;
            let mut current_write_pos = offset + main_block_total_size as u64;
            let mut remaining = remaining;

            while remaining > 0 {
                let chunk_size = std::cmp::min(remaining, block_size);

                let chunk_checksum =
                    compute_checksum(&data[data_offset..data_offset + chunk_size as usize]);

                let overflow_block_size =
                    SIZE_FIELD_SIZE + CHECKSUM_LENGTH + chunk_size as usize + OVERFLOW_OFFSET_SIZE;

                let mut overflow_buffer = vec![0u8; overflow_block_size];
                let mut obuf_offset = 0;

                // Chunk size
                overflow_buffer[obuf_offset..obuf_offset + SIZE_FIELD_SIZE]
                    .copy_from_slice(&chunk_size.to_le_bytes());
                obuf_offset += SIZE_FIELD_SIZE;

                // Chunk checksum
                overflow_buffer[obuf_offset..obuf_offset + CHECKSUM_LENGTH]
                    .copy_from_slice(&chunk_checksum.to_le_bytes());
                obuf_offset += CHECKSUM_LENGTH;

                // Chunk data
                overflow_buffer[obuf_offset..obuf_offset + chunk_size as usize]
                    .copy_from_slice(&data[data_offset..data_offset + chunk_size as usize]);
                obuf_offset += chunk_size as usize;

                // Next overflow offset
                let next_overflow = if remaining - chunk_size > 0 {
                    current_write_pos + overflow_block_size as u64
                } else {
                    0
                };
                overflow_buffer[obuf_offset..obuf_offset + OVERFLOW_OFFSET_SIZE]
                    .copy_from_slice(&next_overflow.to_le_bytes());

                // Write overflow link pointer
                self.file
                    .write_all_at(&current_write_pos.to_le_bytes(), overflow_link_pos)?;

                // Write overflow block
                self.file
                    .write_all_at(&overflow_buffer, current_write_pos)?;

                // Update for next iteration
                overflow_link_pos =
                    current_write_pos + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + chunk_size;
                data_offset += chunk_size as usize;
                remaining -= chunk_size;
                current_write_pos += overflow_block_size as u64;
            }
        }

        if self.sync_mode == SyncMode::Full {
            self.file.sync_data()?;
        }

        Ok(offset as i64)
    }

    /// Read a block at the given offset.
    pub fn read_block_at(&self, offset: u64) -> Result<Block> {
        // Read size
        let mut size_buf = [0u8; SIZE_FIELD_SIZE];
        let nread = self.file.read_at(&mut size_buf, offset)?;
        if nread != SIZE_FIELD_SIZE {
            return Err(Error::Corruption("failed to read block size".to_string()));
        }
        let block_size = u64::from_le_bytes(size_buf);

        if block_size == 0 {
            return Err(Error::Corruption("block size is zero".to_string()));
        }

        // Read checksum
        let mut checksum_buf = [0u8; CHECKSUM_LENGTH];
        let checksum_pos = offset + SIZE_FIELD_SIZE as u64;
        self.file.read_at(&mut checksum_buf, checksum_pos)?;
        let checksum = u64::from_le_bytes(checksum_buf);

        // Allocate data buffer
        let mut data = vec![0u8; block_size as usize];

        let inline_size = std::cmp::min(block_size, self.block_size as u64);
        let data_pos = checksum_pos + CHECKSUM_LENGTH as u64;

        // Read inline data
        self.file.read_at(&mut data[..inline_size as usize], data_pos)?;

        // Read overflow offset
        let overflow_offset_pos = data_pos + inline_size;
        let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
        self.file.read_at(&mut overflow_buf, overflow_offset_pos)?;
        let mut overflow_offset = u64::from_le_bytes(overflow_buf);

        // Read overflow chain
        let mut data_offset = inline_size as usize;
        while overflow_offset != 0 {
            // Read chunk size
            let mut chunk_size_buf = [0u8; SIZE_FIELD_SIZE];
            self.file.read_at(&mut chunk_size_buf, overflow_offset)?;
            let chunk_size = u64::from_le_bytes(chunk_size_buf);

            if chunk_size == 0 {
                return Err(Error::Corruption("overflow chunk size is zero".to_string()));
            }

            // Read chunk checksum
            let chunk_checksum_pos = overflow_offset + SIZE_FIELD_SIZE as u64;
            let mut chunk_checksum_buf = [0u8; CHECKSUM_LENGTH];
            self.file.read_at(&mut chunk_checksum_buf, chunk_checksum_pos)?;
            let chunk_checksum = u64::from_le_bytes(chunk_checksum_buf);

            // Read chunk data
            let chunk_data_pos = chunk_checksum_pos + CHECKSUM_LENGTH as u64;
            self.file.read_at(
                &mut data[data_offset..data_offset + chunk_size as usize],
                chunk_data_pos,
            )?;

            // Verify chunk checksum
            if !verify_checksum(&data[data_offset..data_offset + chunk_size as usize], chunk_checksum) {
                return Err(Error::Corruption("overflow chunk checksum mismatch".to_string()));
            }

            // Read next overflow offset
            let next_overflow_pos = chunk_data_pos + chunk_size;
            let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            self.file.read_at(&mut next_overflow_buf, next_overflow_pos)?;
            overflow_offset = u64::from_le_bytes(next_overflow_buf);

            data_offset += chunk_size as usize;
        }

        // Verify main block checksum
        if !verify_checksum(&data, checksum) {
            return Err(Error::Corruption("block checksum mismatch".to_string()));
        }

        Ok(Block::new(data))
    }

    /// Read a partial block (first max_bytes only) at the given offset.
    ///
    /// Useful for reading header+key without reading large values.
    /// Does not verify checksum since we don't have the full data.
    pub fn read_block_partial(&self, offset: u64, max_bytes: usize) -> Result<Block> {
        if max_bytes == 0 {
            return self.read_block_at(offset);
        }

        // Read size
        let mut size_buf = [0u8; SIZE_FIELD_SIZE];
        self.file.read_at(&mut size_buf, offset)?;
        let block_size = u64::from_le_bytes(size_buf);

        if block_size == 0 {
            return Err(Error::Corruption("block size is zero".to_string()));
        }

        // If block is smaller than max_bytes, read the full block
        if block_size <= max_bytes as u64 {
            return self.read_block_at(offset);
        }

        // Allocate partial data buffer
        let mut data = vec![0u8; max_bytes];

        let data_pos = offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64;
        let bytes_to_read = std::cmp::min(max_bytes, self.block_size as usize);

        // Read inline data (up to max_bytes or block_size, whichever is smaller)
        self.file.read_at(&mut data[..bytes_to_read], data_pos)?;

        // If we need more bytes from overflow, read them
        if max_bytes > self.block_size as usize {
            let overflow_offset_pos = data_pos + self.block_size as u64;
            let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            self.file.read_at(&mut overflow_buf, overflow_offset_pos)?;
            let mut overflow_offset = u64::from_le_bytes(overflow_buf);

            let mut data_offset = self.block_size as usize;
            while overflow_offset != 0 && data_offset < max_bytes {
                let chunk_data_pos =
                    overflow_offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64;
                let remaining = max_bytes - data_offset;
                let chunk_read = std::cmp::min(remaining, self.block_size as usize);

                self.file
                    .read_at(&mut data[data_offset..data_offset + chunk_read], chunk_data_pos)?;

                data_offset += chunk_read;
                if data_offset >= max_bytes {
                    break;
                }

                // Read next overflow offset
                let next_overflow_pos = chunk_data_pos + self.block_size as u64;
                let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
                self.file.read_at(&mut next_overflow_buf, next_overflow_pos)?;
                overflow_offset = u64::from_le_bytes(next_overflow_buf);
            }
        }

        Ok(Block::new(data))
    }

    /// Truncate the file to header-only, removing all blocks.
    pub fn truncate(&mut self) -> Result<()> {
        self.file.set_len(0)?;
        self.write_header()?;
        self.file.sync_data()?;
        self.current_file_size
            .store(HEADER_SIZE as u64, Ordering::SeqCst);
        Ok(())
    }

    /// Get the total file size.
    pub fn size(&self) -> u64 {
        self.current_file_size.load(Ordering::SeqCst)
    }

    /// Get the block size.
    pub fn block_size(&self) -> u32 {
        self.block_size
    }

    /// Get the file path.
    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    /// Get the sync mode.
    pub fn sync_mode(&self) -> SyncMode {
        self.sync_mode
    }

    /// Force fsync on the file.
    pub fn fsync(&self) -> Result<()> {
        self.file.sync_data()?;
        Ok(())
    }

    /// Get the last modified time of the file.
    pub fn last_modified(&self) -> Result<SystemTime> {
        Ok(self.file.metadata()?.modified()?)
    }

    /// Count the number of blocks in the file.
    pub fn count_blocks(&self) -> Result<i32> {
        let mut cursor = BlockCursor::new(self)?;
        cursor.goto_first()?;

        let mut count = 0;
        if cursor.has_next()? {
            cursor.next()?;
            count += 1;
            while cursor.next().is_ok() {
                count += 1;
            }
        }
        Ok(count)
    }

    /// Validate the last block in the file and truncate if corrupted.
    fn validate_last_block(&mut self) -> Result<()> {
        let file_size = self.file.metadata()?.len();

        // Empty file - write header
        if file_size == 0 {
            self.write_header()?;
            self.file.sync_data()?;
            return Ok(());
        }

        // Just header - valid empty file
        if file_size == HEADER_SIZE as u64 {
            return Ok(());
        }

        // Ensure we have at least header + minimum block
        let min_block_size =
            HEADER_SIZE + SIZE_FIELD_SIZE + CHECKSUM_LENGTH + OVERFLOW_OFFSET_SIZE;
        if file_size < min_block_size as u64 {
            // Truncate to header only
            self.file.set_len(HEADER_SIZE as u64)?;
            return Ok(());
        }

        // Scan through blocks to find valid extent
        let mut valid_size = HEADER_SIZE as u64;
        let mut scan_pos = HEADER_SIZE as u64;

        while scan_pos < file_size {
            // Read block size
            let mut size_buf = [0u8; SIZE_FIELD_SIZE];
            if self.file.read_at(&mut size_buf, scan_pos)? != SIZE_FIELD_SIZE {
                break;
            }
            let block_size = u64::from_le_bytes(size_buf);

            let inline_size = std::cmp::min(block_size, self.block_size as u64);

            // Check if we have enough bytes for this block
            let block_end = scan_pos
                + SIZE_FIELD_SIZE as u64
                + CHECKSUM_LENGTH as u64
                + inline_size
                + OVERFLOW_OFFSET_SIZE as u64;
            if block_end > file_size {
                valid_size = scan_pos;
                break;
            }

            // Read overflow offset
            let overflow_offset_pos = scan_pos
                + SIZE_FIELD_SIZE as u64
                + CHECKSUM_LENGTH as u64
                + inline_size;
            let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            if self.file.read_at(&mut overflow_buf, overflow_offset_pos)? != OVERFLOW_OFFSET_SIZE {
                valid_size = scan_pos;
                break;
            }
            let mut overflow_offset = u64::from_le_bytes(overflow_buf);

            let mut next_pos = overflow_offset_pos + OVERFLOW_OFFSET_SIZE as u64;

            // Follow overflow chain
            let mut is_corrupted = false;
            while overflow_offset != 0 {
                if overflow_offset >= file_size {
                    is_corrupted = true;
                    break;
                }

                // Read overflow chunk size
                let mut chunk_size_buf = [0u8; SIZE_FIELD_SIZE];
                if self.file.read_at(&mut chunk_size_buf, overflow_offset)? != SIZE_FIELD_SIZE {
                    is_corrupted = true;
                    break;
                }
                let chunk_size = u64::from_le_bytes(chunk_size_buf);

                let chunk_end = overflow_offset
                    + SIZE_FIELD_SIZE as u64
                    + CHECKSUM_LENGTH as u64
                    + chunk_size
                    + OVERFLOW_OFFSET_SIZE as u64;
                if chunk_end > file_size {
                    is_corrupted = true;
                    break;
                }

                // Read next overflow offset
                let next_overflow_pos = overflow_offset
                    + SIZE_FIELD_SIZE as u64
                    + CHECKSUM_LENGTH as u64
                    + chunk_size;
                let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
                if self.file.read_at(&mut next_overflow_buf, next_overflow_pos)?
                    != OVERFLOW_OFFSET_SIZE
                {
                    is_corrupted = true;
                    break;
                }
                overflow_offset = u64::from_le_bytes(next_overflow_buf);

                next_pos = next_overflow_pos + OVERFLOW_OFFSET_SIZE as u64;
            }

            if is_corrupted {
                valid_size = scan_pos;
                break;
            }

            valid_size = next_pos;
            scan_pos = next_pos;
        }

        // Truncate if needed
        if valid_size != file_size {
            self.file.set_len(valid_size)?;
        }

        Ok(())
    }
}

impl Drop for BlockManager {
    fn drop(&mut self) {
        if self.sync_mode == SyncMode::Full {
            let _ = self.file.sync_data();
        }
    }
}

/// A cursor for iterating through blocks in a block manager.
pub struct BlockCursor<'a> {
    /// Reference to the block manager
    bm: &'a BlockManager,
    /// Current position in the file
    current_pos: u64,
    /// Size of the current block (0 if not yet read)
    current_block_size: u64,
    /// Position cache for fast backward navigation
    position_cache: Option<Vec<u64>>,
    /// Size cache corresponding to position_cache
    size_cache: Option<Vec<u64>>,
    /// Current index in cache (-1 if not using cache)
    cache_index: i32,
}

impl<'a> BlockCursor<'a> {
    /// Create a new cursor for the given block manager.
    pub fn new(bm: &'a BlockManager) -> Result<Self> {
        Ok(BlockCursor {
            bm,
            current_pos: HEADER_SIZE as u64,
            current_block_size: 0,
            position_cache: None,
            size_cache: None,
            cache_index: -1,
        })
    }

    /// Get the current position.
    pub fn position(&self) -> u64 {
        self.current_pos
    }

    /// Move to the first block position (after header).
    pub fn goto_first(&mut self) -> Result<()> {
        self.current_pos = HEADER_SIZE as u64;
        self.current_block_size = 0;
        Ok(())
    }

    /// Move to a specific position.
    pub fn goto(&mut self, pos: u64) -> Result<()> {
        self.current_pos = pos;
        Ok(())
    }

    /// Move to the next block.
    ///
    /// Returns Ok(()) on success, Err if at EOF or error.
    pub fn next(&mut self) -> Result<()> {
        // Read block size at current position
        let mut size_buf = [0u8; SIZE_FIELD_SIZE];
        let nread = self.bm.file.read_at(&mut size_buf, self.current_pos)?;
        if nread != SIZE_FIELD_SIZE {
            if nread == 0 {
                return Err(Error::NotFound); // EOF
            }
            return Err(Error::Corruption("failed to read block size".to_string()));
        }
        let block_size = u64::from_le_bytes(size_buf);

        let inline_size = std::cmp::min(block_size, self.bm.block_size as u64);

        // Read overflow offset
        let overflow_offset_pos = self.current_pos
            + SIZE_FIELD_SIZE as u64
            + CHECKSUM_LENGTH as u64
            + inline_size;
        let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
        self.bm
            .file
            .read_at(&mut overflow_buf, overflow_offset_pos)?;
        let mut overflow_offset = u64::from_le_bytes(overflow_buf);

        // If no overflow, next block is right after this one
        if overflow_offset == 0 {
            self.current_pos = overflow_offset_pos + OVERFLOW_OFFSET_SIZE as u64;
            self.current_block_size = block_size;
            return Ok(());
        }

        // Skip overflow chain
        let mut last_overflow_pos = overflow_offset_pos + OVERFLOW_OFFSET_SIZE as u64;
        while overflow_offset != 0 {
            // Read chunk size
            let mut chunk_size_buf = [0u8; SIZE_FIELD_SIZE];
            self.bm.file.read_at(&mut chunk_size_buf, overflow_offset)?;
            let chunk_size = u64::from_le_bytes(chunk_size_buf);

            // Read next overflow offset
            let next_overflow_pos =
                overflow_offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + chunk_size;
            let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            self.bm
                .file
                .read_at(&mut next_overflow_buf, next_overflow_pos)?;
            overflow_offset = u64::from_le_bytes(next_overflow_buf);

            last_overflow_pos = next_overflow_pos + OVERFLOW_OFFSET_SIZE as u64;
        }

        self.current_pos = last_overflow_pos;
        self.current_block_size = block_size;
        Ok(())
    }

    /// Check if there is a next block.
    pub fn has_next(&self) -> Result<bool> {
        // Save current state
        let saved_pos = self.current_pos;
        let saved_size = self.current_block_size;

        // Try to read next
        let mut temp = BlockCursor {
            bm: self.bm,
            current_pos: saved_pos,
            current_block_size: saved_size,
            position_cache: None,
            size_cache: None,
            cache_index: -1,
        };

        match temp.next() {
            Ok(()) => Ok(true),
            Err(Error::NotFound) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Check if there is a previous block.
    pub fn has_prev(&self) -> bool {
        self.current_pos > HEADER_SIZE as u64
    }

    /// Move to the previous block.
    ///
    /// Note: This is O(n) without cache, as we need to scan from the beginning.
    pub fn prev(&mut self) -> Result<()> {
        if self.current_pos <= HEADER_SIZE as u64 {
            return Err(Error::NotFound);
        }

        // If using cache, just decrement index
        if self.cache_index >= 0 {
            if self.cache_index == 0 {
                return Err(Error::NotFound);
            }
            self.cache_index -= 1;
            let pos_cache = self.position_cache.as_ref().unwrap();
            let size_cache = self.size_cache.as_ref().unwrap();
            self.current_pos = pos_cache[self.cache_index as usize];
            self.current_block_size = size_cache[self.cache_index as usize];
            return Ok(());
        }

        // Scan from beginning to find previous block
        let mut scan_pos = HEADER_SIZE as u64;
        #[allow(unused_assignments)]
        let mut prev_pos = scan_pos;
        #[allow(unused_assignments)]
        let mut prev_size = 0u64;

        while scan_pos < self.current_pos {
            prev_pos = scan_pos;

            // Read block size
            let mut size_buf = [0u8; SIZE_FIELD_SIZE];
            self.bm.file.read_at(&mut size_buf, scan_pos)?;
            let block_size = u64::from_le_bytes(size_buf);
            prev_size = block_size;

            let inline_size = std::cmp::min(block_size, self.bm.block_size as u64);

            // Read overflow offset
            let overflow_offset_pos =
                scan_pos + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + inline_size;
            let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            self.bm
                .file
                .read_at(&mut overflow_buf, overflow_offset_pos)?;
            let mut overflow_offset = u64::from_le_bytes(overflow_buf);

            let mut next_pos = overflow_offset_pos + OVERFLOW_OFFSET_SIZE as u64;

            // Skip overflow chain
            while overflow_offset != 0 {
                let mut chunk_size_buf = [0u8; SIZE_FIELD_SIZE];
                self.bm.file.read_at(&mut chunk_size_buf, overflow_offset)?;
                let chunk_size = u64::from_le_bytes(chunk_size_buf);

                let next_overflow_pos =
                    overflow_offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + chunk_size;
                let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
                self.bm
                    .file
                    .read_at(&mut next_overflow_buf, next_overflow_pos)?;
                overflow_offset = u64::from_le_bytes(next_overflow_buf);

                next_pos = next_overflow_pos + OVERFLOW_OFFSET_SIZE as u64;
            }

            if next_pos >= self.current_pos {
                self.current_pos = prev_pos;
                self.current_block_size = prev_size;
                return Ok(());
            }

            scan_pos = next_pos;
        }

        Err(Error::NotFound)
    }

    /// Move to the last block.
    pub fn goto_last(&mut self) -> Result<()> {
        self.goto_first()?;

        // Move forward until EOF
        while self.next().is_ok() {
            // Keep advancing
        }

        // Now move back one block
        self.prev()
    }

    /// Read the block at the current position.
    pub fn read(&self) -> Result<Block> {
        self.bm.read_block_at(self.current_pos)
    }

    /// Read a partial block at the current position.
    pub fn read_partial(&self, max_bytes: usize) -> Result<Block> {
        self.bm.read_block_partial(self.current_pos, max_bytes)
    }

    /// Check if cursor is at the first block.
    pub fn at_first(&self) -> bool {
        self.current_pos == HEADER_SIZE as u64
    }

    /// Check if cursor is at the last block.
    pub fn at_last(&self) -> Result<bool> {
        // Read block size at current position
        let mut size_buf = [0u8; SIZE_FIELD_SIZE];
        if self.bm.file.read_at(&mut size_buf, self.current_pos)? != SIZE_FIELD_SIZE {
            return Err(Error::Corruption("failed to read block size".to_string()));
        }
        let block_size = u64::from_le_bytes(size_buf);

        let inline_size = std::cmp::min(block_size, self.bm.block_size as u64);

        // Read overflow offset
        let overflow_offset_pos = self.current_pos
            + SIZE_FIELD_SIZE as u64
            + CHECKSUM_LENGTH as u64
            + inline_size;
        let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
        self.bm
            .file
            .read_at(&mut overflow_buf, overflow_offset_pos)?;
        let mut overflow_offset = u64::from_le_bytes(overflow_buf);

        // Calculate position after current block
        let mut after_current_pos = overflow_offset_pos + OVERFLOW_OFFSET_SIZE as u64;

        while overflow_offset != 0 {
            let mut chunk_size_buf = [0u8; SIZE_FIELD_SIZE];
            self.bm.file.read_at(&mut chunk_size_buf, overflow_offset)?;
            let chunk_size = u64::from_le_bytes(chunk_size_buf);

            let next_overflow_pos =
                overflow_offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + chunk_size;
            let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            self.bm
                .file
                .read_at(&mut next_overflow_buf, next_overflow_pos)?;
            overflow_offset = u64::from_le_bytes(next_overflow_buf);

            after_current_pos = next_overflow_pos + OVERFLOW_OFFSET_SIZE as u64;
        }

        // Try to read next block size - if we can't, we're at last
        let mut next_size_buf = [0u8; SIZE_FIELD_SIZE];
        match self.bm.file.read_at(&mut next_size_buf, after_current_pos) {
            Ok(n) if n != SIZE_FIELD_SIZE => Ok(true),
            Ok(_) => Ok(false),
            Err(_) => Ok(true),
        }
    }

    /// Check if cursor is at the second block.
    pub fn at_second(&self) -> Result<bool> {
        if self.current_pos == HEADER_SIZE as u64 {
            return Ok(false);
        }

        // Calculate where second block should be
        let mut size_buf = [0u8; SIZE_FIELD_SIZE];
        self.bm
            .file
            .read_at(&mut size_buf, HEADER_SIZE as u64)?;
        let first_block_size = u64::from_le_bytes(size_buf);

        let inline_size = std::cmp::min(first_block_size, self.bm.block_size as u64);

        let overflow_offset_pos =
            HEADER_SIZE as u64 + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + inline_size;
        let mut overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
        self.bm
            .file
            .read_at(&mut overflow_buf, overflow_offset_pos)?;
        let mut overflow_offset = u64::from_le_bytes(overflow_buf);

        let mut second_block_pos = overflow_offset_pos + OVERFLOW_OFFSET_SIZE as u64;

        while overflow_offset != 0 {
            let mut chunk_size_buf = [0u8; SIZE_FIELD_SIZE];
            self.bm.file.read_at(&mut chunk_size_buf, overflow_offset)?;
            let chunk_size = u64::from_le_bytes(chunk_size_buf);

            let next_overflow_pos =
                overflow_offset + SIZE_FIELD_SIZE as u64 + CHECKSUM_LENGTH as u64 + chunk_size;
            let mut next_overflow_buf = [0u8; OVERFLOW_OFFSET_SIZE];
            self.bm
                .file
                .read_at(&mut next_overflow_buf, next_overflow_pos)?;
            overflow_offset = u64::from_le_bytes(next_overflow_buf);

            second_block_pos = next_overflow_pos + OVERFLOW_OFFSET_SIZE as u64;
        }

        Ok(self.current_pos == second_block_pos)
    }

    /// Build a position cache for fast seeks.
    ///
    /// This caches all block positions up to `end_offset` for O(1) backward navigation.
    pub fn build_cache(&mut self, end_offset: u64) -> Result<()> {
        // Free existing cache
        self.position_cache = None;
        self.size_cache = None;

        let mut positions = Vec::new();
        let mut sizes = Vec::new();

        self.goto_first()?;

        loop {
            if end_offset > 0 && self.current_pos >= end_offset {
                break;
            }

            positions.push(self.current_pos);
            sizes.push(self.current_block_size);

            if self.next().is_err() {
                break;
            }
        }

        if !positions.is_empty() {
            self.cache_index = (positions.len() - 1) as i32;
            self.current_pos = positions[self.cache_index as usize];
            self.current_block_size = sizes[self.cache_index as usize];
            self.position_cache = Some(positions);
            self.size_cache = Some(sizes);
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_block_create() {
        let data = b"test data".to_vec();
        let block = Block::new(data.clone());
        assert_eq!(block.size(), 9);
        assert_eq!(block.data(), data.as_slice());
        assert_eq!(block.ref_count(), 1);
    }

    #[test]
    fn test_block_from_slice() {
        let data = b"test data";
        let block = Block::from_slice(data);
        assert_eq!(block.size(), 9);
        assert_eq!(block.data(), data);
    }

    #[test]
    fn test_block_acquire_release() {
        let block = Block::new(b"test".to_vec());
        assert_eq!(block.ref_count(), 1);

        assert!(block.acquire());
        assert_eq!(block.ref_count(), 2);

        assert!(!block.release());
        assert_eq!(block.ref_count(), 1);

        assert!(block.release());
        // After last release, block should be freed
    }

    #[test]
    fn test_block_manager_open_new() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();
        assert_eq!(bm.size(), HEADER_SIZE as u64);
        assert_eq!(bm.block_size(), MAX_INLINE_BLOCK_SIZE);
        assert_eq!(bm.sync_mode(), SyncMode::None);

        // Verify header was written correctly
        drop(bm);
        let bm2 = BlockManager::open(&path, SyncMode::None).unwrap();
        assert_eq!(bm2.block_size(), MAX_INLINE_BLOCK_SIZE);
    }

    #[test]
    fn test_block_manager_write_read() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        let data = b"testdata12";
        let block = Block::from_slice(data);
        let offset = bm.write_block(&block).unwrap();
        assert!(offset >= HEADER_SIZE as i64);

        let read_block = bm.read_block_at(offset as u64).unwrap();
        assert_eq!(read_block.size(), 10);
        assert_eq!(read_block.data(), data);
    }

    #[test]
    fn test_block_manager_write_close_reopen_read() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        {
            let bm = BlockManager::open(&path, SyncMode::Full).unwrap();
            let block = Block::from_slice(b"testdata12");
            bm.write_block(&block).unwrap();
        }

        // Reopen and read
        let bm = BlockManager::open(&path, SyncMode::None).unwrap();
        let cursor = BlockCursor::new(&bm).unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.size(), 10);
        assert_eq!(block.data(), b"testdata12");
    }

    #[test]
    fn test_block_manager_truncate() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let mut bm = BlockManager::open(&path, SyncMode::None).unwrap();
        let block = Block::from_slice(b"testdata12");
        bm.write_block(&block).unwrap();

        bm.truncate().unwrap();
        assert_eq!(bm.size(), HEADER_SIZE as u64);

        // Should not be able to read any blocks
        let cursor = BlockCursor::new(&bm).unwrap();
        assert!(cursor.read().is_err());
    }

    #[test]
    fn test_block_manager_cursor_navigation() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        // Write 3 blocks
        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            bm.write_block(&block).unwrap();
        }

        let mut cursor = BlockCursor::new(&bm).unwrap();

        // Read first block
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata0");

        // Move to next
        cursor.next().unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata1");

        // Move to next
        cursor.next().unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata2");

        // Move back
        cursor.prev().unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata1");

        // Move back
        cursor.prev().unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata0");
    }

    #[test]
    fn test_block_manager_cursor_goto_first_last() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            bm.write_block(&block).unwrap();
        }

        let mut cursor = BlockCursor::new(&bm).unwrap();

        // Go to first
        cursor.goto_first().unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata0");

        // Go to last
        cursor.goto_last().unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata2");
    }

    #[test]
    fn test_block_manager_cursor_has_next_prev() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            bm.write_block(&block).unwrap();
        }

        let mut cursor = BlockCursor::new(&bm).unwrap();

        // At first position
        cursor.goto_first().unwrap();
        assert!(cursor.has_next().unwrap());
        assert!(!cursor.has_prev());

        // Move to last
        cursor.goto_last().unwrap();
        assert!(cursor.has_prev());
    }

    #[test]
    fn test_block_manager_cursor_position_checks() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            bm.write_block(&block).unwrap();
        }

        let mut cursor = BlockCursor::new(&bm).unwrap();

        // At first
        cursor.goto_first().unwrap();
        assert!(cursor.at_first());
        assert!(!cursor.at_second().unwrap());
        assert!(!cursor.at_last().unwrap());

        // At second
        cursor.next().unwrap();
        assert!(!cursor.at_first());
        assert!(cursor.at_second().unwrap());
        assert!(!cursor.at_last().unwrap());

        // At last
        cursor.next().unwrap();
        assert!(!cursor.at_first());
        assert!(!cursor.at_second().unwrap());
        assert!(cursor.at_last().unwrap());
    }

    #[test]
    fn test_block_manager_count_blocks() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            bm.write_block(&block).unwrap();
        }

        assert_eq!(bm.count_blocks().unwrap(), 3);
    }

    #[test]
    fn test_block_manager_seek_and_goto() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        let mut offsets = Vec::new();
        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            offsets.push(bm.write_block(&block).unwrap() as u64);
        }

        let mut cursor = BlockCursor::new(&bm).unwrap();

        // Go to second block by offset
        cursor.goto(offsets[1]).unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata1");

        // Go to third block
        cursor.goto(offsets[2]).unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata2");

        // Go to first block
        cursor.goto(offsets[0]).unwrap();
        let block = cursor.read().unwrap();
        assert_eq!(block.data(), b"testdata0");
    }

    #[test]
    fn test_block_manager_get_size() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let mut bm = BlockManager::open(&path, SyncMode::None).unwrap();
        assert_eq!(bm.size(), HEADER_SIZE as u64);

        for i in 0..3 {
            let data = format!("testdata{}", i);
            let block = Block::from_slice(data.as_bytes());
            bm.write_block(&block).unwrap();
        }

        assert!(bm.size() > HEADER_SIZE as u64);

        bm.truncate().unwrap();
        assert_eq!(bm.size(), HEADER_SIZE as u64);
    }

    #[test]
    fn test_block_manager_overflow_blocks() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        // Create a block larger than MAX_INLINE_BLOCK_SIZE (32KB)
        let large_size = 64 * 1024; // 64KB
        let large_data = vec![b'X'; large_size];

        let block = Block::new(large_data.clone());
        let offset = bm.write_block(&block).unwrap();
        assert!(offset >= HEADER_SIZE as i64);

        // Read it back
        let read_block = bm.read_block_at(offset as u64).unwrap();
        assert_eq!(read_block.size(), large_size as u64);
        assert_eq!(read_block.data(), large_data.as_slice());
    }

    #[test]
    fn test_block_manager_sync_modes() {
        let dir = tempdir().unwrap();

        // Test SYNC_NONE
        let path_none = dir.path().join("test_none.db");
        let bm_none = BlockManager::open(&path_none, SyncMode::None).unwrap();
        let block = Block::from_slice(b"test_data");
        bm_none.write_block(&block).unwrap();
        drop(bm_none);

        // Test SYNC_FULL
        let path_full = dir.path().join("test_full.db");
        let bm_full = BlockManager::open(&path_full, SyncMode::Full).unwrap();
        let block = Block::from_slice(b"test_data");
        bm_full.write_block(&block).unwrap();
        drop(bm_full);
    }

    #[test]
    fn test_block_manager_empty_block() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        // Create and write empty block
        let block = Block::new(Vec::new());
        let offset = bm.write_block(&block).unwrap();

        // Reading empty block returns error (size is 0)
        let result = bm.read_block_at(offset as u64);
        assert!(result.is_err());
    }

    #[test]
    fn test_block_manager_concurrent_write() {
        use std::sync::Arc;
        use std::thread;

        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = Arc::new(BlockManager::open(&path, SyncMode::None).unwrap());

        let num_threads = 4;
        let blocks_per_thread = 100;

        let handles: Vec<_> = (0..num_threads)
            .map(|t| {
                let bm = Arc::clone(&bm);
                thread::spawn(move || {
                    for i in 0..blocks_per_thread {
                        let data = format!("thread{}-block{}", t, i);
                        let block = Block::from_slice(data.as_bytes());
                        bm.write_block(&block).unwrap();
                    }
                })
            })
            .collect();

        for h in handles {
            h.join().unwrap();
        }

        // Verify all blocks were written
        let count = bm.count_blocks().unwrap();
        assert_eq!(count, num_threads * blocks_per_thread);
    }

    #[test]
    fn test_checksum_functions() {
        let data = b"test data for checksum";
        let checksum = compute_checksum(data);
        assert!(verify_checksum(data, checksum));
        assert!(!verify_checksum(data, checksum + 1));
    }

    #[test]
    fn test_sync_mode_from_i32() {
        assert_eq!(SyncMode::from_i32(0), SyncMode::None);
        assert_eq!(SyncMode::from_i32(1), SyncMode::Full);
        assert_eq!(SyncMode::from_i32(99), SyncMode::None);
    }

    #[test]
    fn test_block_manager_partial_read() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        let bm = BlockManager::open(&path, SyncMode::None).unwrap();

        // Write a block
        let data = b"0123456789ABCDEF";
        let block = Block::from_slice(data);
        let offset = bm.write_block(&block).unwrap();

        // Read partial
        let partial = bm.read_block_partial(offset as u64, 8).unwrap();
        assert_eq!(partial.size(), 8);
        assert_eq!(partial.data(), b"01234567");
    }

    #[test]
    fn test_block_manager_validation() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.db");

        // Create file with valid blocks
        {
            let bm = BlockManager::open(&path, SyncMode::Full).unwrap();
            for i in 0..3 {
                let data = format!("testdata{}", i);
                let block = Block::from_slice(data.as_bytes());
                bm.write_block(&block).unwrap();
            }
        }

        // Corrupt the file by appending garbage
        {
            use std::fs::OpenOptions;
            use std::io::Write;
            let mut file = OpenOptions::new().append(true).open(&path).unwrap();
            // Append partial block (just size, no data)
            file.write_all(&100u64.to_le_bytes()).unwrap();
        }

        // Reopen should validate and truncate
        let bm = BlockManager::open(&path, SyncMode::None).unwrap();
        let count = bm.count_blocks().unwrap();
        assert_eq!(count, 3);
    }
}
