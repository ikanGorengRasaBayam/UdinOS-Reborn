// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use alloc::vec::Vec;

use crate::gpt::crc32_with_zeroed_field;
use crate::{BlockDevice, BlockError, BLOCK_SIZE};

pub const UDINFS_MAGIC: [u8; 8] = *b"UDINFS01";
pub const UDINFS_VERSION: u32 = 1;
pub const INODE_SIZE: usize = 256;
pub const INODES_PER_BLOCK: u64 = (BLOCK_SIZE / INODE_SIZE) as u64;
pub const BITMAP_BITS_PER_BLOCK: u64 = (BLOCK_SIZE * 8) as u64;
pub const INODE_MODE_DIRECTORY: u16 = 0x4000;
pub const INODE_MODE_REGULAR: u16 = 0x8000;
pub const BLOCK_CACHE_SLOTS: usize = 64;

const SUPERBLOCK_CRC_OFFSET: usize = 108;
const INODE_CRC_OFFSET: usize = 252;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UdinFsError {
    Block(BlockError),
    InvalidSectorGeometry,
    InvalidGeometry,
    InvalidSuperblock,
    InvalidInode,
    InvalidExtent,
    InvalidDirectoryEntry,
    ChecksumMismatch,
    BackupMismatch,
    LogicalBlockOutOfRange,
    DuplicateAllocation,
    MissingAllocation,
    UnreferencedAllocation,
    FreeCountMismatch,
    OutOfMemory,
    CacheFull,
    CacheClassConflict,
    InvalidPath,
    NameTooLong,
    NotFound,
    AlreadyExists,
    NotDirectory,
    IsDirectory,
    DirectoryNotEmpty,
    DirectoryFull,
    NoSpace,
    TooManyExtents,
    InvalidOffset,
    Poisoned,
}

impl From<BlockError> for UdinFsError {
    fn from(error: BlockError) -> Self {
        Self::Block(error)
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extent {
    pub logical_block: u64,
    pub physical_block: u64,
    pub block_count: u32,
    pub flags: u32,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct Inode {
    pub mode: u16,
    pub links_count: u16,
    pub uid: u32,
    pub gid: u32,
    pub size_bytes: u64,
    pub created_ns: u64,
    pub modified_ns: u64,
    pub extent_count: u16,
    pub flags: u16,
    pub extents: [Extent; 7],
    pub reserved: [u8; 32],
    pub reserved_tail: [u8; 12],
    pub crc32: u32,
}

impl Default for Inode {
    fn default() -> Self {
        Self {
            mode: 0,
            links_count: 0,
            uid: 0,
            gid: 0,
            size_bytes: 0,
            created_ns: 0,
            modified_ns: 0,
            extent_count: 0,
            flags: 0,
            extents: [Extent::default(); 7],
            reserved: [0; 32],
            reserved_tail: [0; 12],
            crc32: 0,
        }
    }
}

impl Inode {
    pub fn to_bytes(self) -> [u8; INODE_SIZE] {
        let mut bytes = [0; INODE_SIZE];
        put_u16(&mut bytes, 0, self.mode);
        put_u16(&mut bytes, 2, self.links_count);
        put_u32(&mut bytes, 4, self.uid);
        put_u32(&mut bytes, 8, self.gid);
        put_u64(&mut bytes, 12, self.size_bytes);
        put_u64(&mut bytes, 20, self.created_ns);
        put_u64(&mut bytes, 28, self.modified_ns);
        put_u16(&mut bytes, 36, self.extent_count);
        put_u16(&mut bytes, 38, self.flags);
        let extents = self.extents;
        for (index, extent) in extents.into_iter().enumerate() {
            encode_extent(&mut bytes, 40 + index * 24, extent);
        }
        let reserved = self.reserved;
        let reserved_tail = self.reserved_tail;
        bytes[208..240].copy_from_slice(&reserved);
        bytes[240..252].copy_from_slice(&reserved_tail);
        let checksum = crc32_with_zeroed_field(&bytes, INODE_CRC_OFFSET..INODE_CRC_OFFSET + 4);
        put_u32(&mut bytes, INODE_CRC_OFFSET, checksum);
        bytes
    }

    pub fn from_bytes(bytes: &[u8; INODE_SIZE]) -> Result<Self, UdinFsError> {
        if read_u32(bytes, INODE_CRC_OFFSET)
            != Some(crc32_with_zeroed_field(
                bytes,
                INODE_CRC_OFFSET..INODE_CRC_OFFSET + 4,
            ))
        {
            return Err(UdinFsError::ChecksumMismatch);
        }
        let mut extents = [Extent::default(); 7];
        for (index, extent) in extents.iter_mut().enumerate() {
            *extent = decode_extent(bytes, 40 + index * 24)?;
        }
        Ok(Self {
            mode: get_u16(bytes, 0)?,
            links_count: get_u16(bytes, 2)?,
            uid: get_u32(bytes, 4)?,
            gid: get_u32(bytes, 8)?,
            size_bytes: get_u64(bytes, 12)?,
            created_ns: get_u64(bytes, 20)?,
            modified_ns: get_u64(bytes, 28)?,
            extent_count: get_u16(bytes, 36)?,
            flags: get_u16(bytes, 38)?,
            extents,
            reserved: bytes[208..240]
                .try_into()
                .map_err(|_| UdinFsError::InvalidInode)?,
            reserved_tail: bytes[240..252]
                .try_into()
                .map_err(|_| UdinFsError::InvalidInode)?,
            crc32: get_u32(bytes, INODE_CRC_OFFSET)?,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Superblock {
    pub magic: [u8; 8],
    pub version: u32,
    pub block_size: u32,
    pub total_blocks: u64,
    pub bitmap_start: u64,
    pub bitmap_blocks: u64,
    pub inode_table_start: u64,
    pub inode_table_blocks: u64,
    pub inode_count: u32,
    pub data_start: u64,
    pub data_blocks: u64,
    pub free_blocks: u64,
    pub free_inodes: u32,
    pub root_inode: u32,
    pub uuid: [u8; 16],
    pub crc32: u32,
}

impl Superblock {
    pub fn to_block(self) -> [u8; BLOCK_SIZE] {
        let mut bytes = [0; BLOCK_SIZE];
        bytes[..8].copy_from_slice(&self.magic);
        put_u32(&mut bytes, 8, self.version);
        put_u32(&mut bytes, 12, self.block_size);
        put_u64(&mut bytes, 16, self.total_blocks);
        put_u64(&mut bytes, 24, self.bitmap_start);
        put_u64(&mut bytes, 32, self.bitmap_blocks);
        put_u64(&mut bytes, 40, self.inode_table_start);
        put_u64(&mut bytes, 48, self.inode_table_blocks);
        put_u32(&mut bytes, 56, self.inode_count);
        put_u64(&mut bytes, 60, self.data_start);
        put_u64(&mut bytes, 68, self.data_blocks);
        put_u64(&mut bytes, 76, self.free_blocks);
        put_u32(&mut bytes, 84, self.free_inodes);
        put_u32(&mut bytes, 88, self.root_inode);
        bytes[92..108].copy_from_slice(&self.uuid);
        let checksum =
            crc32_with_zeroed_field(&bytes, SUPERBLOCK_CRC_OFFSET..SUPERBLOCK_CRC_OFFSET + 4);
        put_u32(&mut bytes, SUPERBLOCK_CRC_OFFSET, checksum);
        bytes
    }

    pub fn from_block(bytes: &[u8; BLOCK_SIZE]) -> Result<Self, UdinFsError> {
        if bytes[..8] != UDINFS_MAGIC {
            return Err(UdinFsError::InvalidSuperblock);
        }
        if read_u32(bytes, 8) != Some(UDINFS_VERSION)
            || read_u32(bytes, 12) != Some(BLOCK_SIZE as u32)
        {
            return Err(UdinFsError::InvalidSuperblock);
        }
        if read_u32(bytes, SUPERBLOCK_CRC_OFFSET)
            != Some(crc32_with_zeroed_field(
                bytes,
                SUPERBLOCK_CRC_OFFSET..SUPERBLOCK_CRC_OFFSET + 4,
            ))
        {
            return Err(UdinFsError::ChecksumMismatch);
        }
        if bytes[112..].iter().any(|byte| *byte != 0) {
            return Err(UdinFsError::InvalidSuperblock);
        }
        Ok(Self {
            magic: UDINFS_MAGIC,
            version: UDINFS_VERSION,
            block_size: BLOCK_SIZE as u32,
            total_blocks: get_u64(bytes, 16)?,
            bitmap_start: get_u64(bytes, 24)?,
            bitmap_blocks: get_u64(bytes, 32)?,
            inode_table_start: get_u64(bytes, 40)?,
            inode_table_blocks: get_u64(bytes, 48)?,
            inode_count: get_u32(bytes, 56)?,
            data_start: get_u64(bytes, 60)?,
            data_blocks: get_u64(bytes, 68)?,
            free_blocks: get_u64(bytes, 76)?,
            free_inodes: get_u32(bytes, 84)?,
            root_inode: get_u32(bytes, 88)?,
            uuid: bytes[92..108]
                .try_into()
                .map_err(|_| UdinFsError::InvalidSuperblock)?,
            crc32: get_u32(bytes, SUPERBLOCK_CRC_OFFSET)?,
        })
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub inode: u32,
    pub file_type: u8,
    pub name_len: u8,
    pub name: [u8; 58],
}

impl Default for DirEntry {
    fn default() -> Self {
        Self {
            inode: 0,
            file_type: 0,
            name_len: 0,
            name: [0; 58],
        }
    }
}

impl DirEntry {
    pub fn to_bytes(self) -> Result<[u8; 64], UdinFsError> {
        if self.inode == 0 || self.name_len == 0 || self.name_len > 58 {
            return Err(UdinFsError::InvalidDirectoryEntry);
        }
        if self.name[usize::from(self.name_len)..]
            .iter()
            .any(|byte| *byte != 0)
        {
            return Err(UdinFsError::InvalidDirectoryEntry);
        }
        let mut bytes = [0; 64];
        put_u32(&mut bytes, 0, self.inode);
        bytes[4] = self.file_type;
        bytes[5] = self.name_len;
        bytes[6..].copy_from_slice(&self.name);
        Ok(bytes)
    }

    pub fn from_bytes(bytes: &[u8; 64]) -> Result<Self, UdinFsError> {
        let name_len = bytes[5];
        if get_u32(bytes, 0)? == 0 || name_len == 0 || name_len > 58 {
            return Err(UdinFsError::InvalidDirectoryEntry);
        }
        let name: [u8; 58] = bytes[6..]
            .try_into()
            .map_err(|_| UdinFsError::InvalidDirectoryEntry)?;
        if name[usize::from(name_len)..].iter().any(|byte| *byte != 0) {
            return Err(UdinFsError::InvalidDirectoryEntry);
        }
        Ok(Self {
            inode: get_u32(bytes, 0)?,
            file_type: bytes[4],
            name_len,
            name,
        })
    }
}

pub fn resolve_logical_block(inode: &Inode, logical_block: u64) -> Result<u64, UdinFsError> {
    let count = usize::from(inode.extent_count);
    let extents = inode.extents;
    if count > extents.len() {
        return Err(UdinFsError::InvalidInode);
    }
    for extent in extents[..count].iter() {
        if extent.block_count == 0 {
            return Err(UdinFsError::InvalidExtent);
        }
        let logical_end = extent
            .logical_block
            .checked_add(u64::from(extent.block_count))
            .ok_or(UdinFsError::InvalidExtent)?;
        if (extent.logical_block..logical_end).contains(&logical_block) {
            return extent
                .physical_block
                .checked_add(logical_block - extent.logical_block)
                .ok_or(UdinFsError::InvalidExtent);
        }
    }
    Err(UdinFsError::LogicalBlockOutOfRange)
}

fn block_geometry<D: BlockDevice>(device: &D) -> Result<u64, UdinFsError> {
    if device.sector_size() != 512 || device.sector_count() % 8 != 0 {
        return Err(UdinFsError::InvalidSectorGeometry);
    }
    Ok(device.sector_count() / 8)
}

fn calculate_geometry(
    total_blocks: u64,
    inode_count: u32,
) -> Result<(u64, u64, u64, u64), UdinFsError> {
    if total_blocks < 4 || inode_count < 2 {
        return Err(UdinFsError::InvalidGeometry);
    }
    let bitmap_blocks = total_blocks
        .checked_add(BITMAP_BITS_PER_BLOCK - 1)
        .ok_or(UdinFsError::InvalidGeometry)?
        / BITMAP_BITS_PER_BLOCK;
    let inode_table_blocks = u64::from(inode_count)
        .checked_add(INODES_PER_BLOCK - 1)
        .ok_or(UdinFsError::InvalidGeometry)?
        / INODES_PER_BLOCK;
    let inode_table_start = 1u64
        .checked_add(bitmap_blocks)
        .ok_or(UdinFsError::InvalidGeometry)?;
    let data_start = inode_table_start
        .checked_add(inode_table_blocks)
        .ok_or(UdinFsError::InvalidGeometry)?;
    let backup = total_blocks - 1;
    if data_start >= backup {
        return Err(UdinFsError::InvalidGeometry);
    }
    Ok((
        bitmap_blocks,
        inode_table_blocks,
        inode_table_start,
        data_start,
    ))
}

pub fn validate_superblock<D: BlockDevice>(
    primary: &Superblock,
    backup: &Superblock,
    device: &D,
) -> Result<(), UdinFsError> {
    let primary_bytes = primary.to_block();
    let backup_bytes = backup.to_block();
    if get_u32(&primary_bytes, SUPERBLOCK_CRC_OFFSET)? != primary.crc32
        || get_u32(&backup_bytes, SUPERBLOCK_CRC_OFFSET)? != backup.crc32
    {
        return Err(UdinFsError::ChecksumMismatch);
    }
    if primary != backup {
        return Err(UdinFsError::BackupMismatch);
    }
    let total_blocks = block_geometry(device)?;
    if primary.magic != UDINFS_MAGIC
        || primary.version != UDINFS_VERSION
        || primary.block_size != BLOCK_SIZE as u32
        || primary.total_blocks != total_blocks
        || primary.root_inode != 1
    {
        return Err(UdinFsError::InvalidSuperblock);
    }
    let (bitmap_blocks, inode_blocks, inode_start, data_start) =
        calculate_geometry(total_blocks, primary.inode_count)?;
    let data_blocks = total_blocks
        .checked_sub(1)
        .and_then(|end| end.checked_sub(data_start))
        .ok_or(UdinFsError::InvalidGeometry)?;
    if primary.bitmap_start != 1
        || primary.bitmap_blocks != bitmap_blocks
        || primary.inode_table_start != inode_start
        || primary.inode_table_blocks != inode_blocks
        || primary.data_start != data_start
        || primary.data_blocks != data_blocks
        || u64::from(primary.free_inodes) > u64::from(primary.inode_count - 1)
    {
        return Err(UdinFsError::InvalidGeometry);
    }
    Ok(())
}

pub fn format_udinfs<D: BlockDevice>(
    device: &D,
    inode_count: u32,
    uuid: [u8; 16],
) -> Result<Superblock, UdinFsError> {
    let total_blocks = block_geometry(device)?;
    let (bitmap_blocks, inode_table_blocks, inode_table_start, data_start) =
        calculate_geometry(total_blocks, inode_count)?;
    let data_blocks = total_blocks - 1 - data_start;

    let superblock = Superblock {
        magic: UDINFS_MAGIC,
        version: UDINFS_VERSION,
        block_size: BLOCK_SIZE as u32,
        total_blocks,
        bitmap_start: 1,
        bitmap_blocks,
        inode_table_start,
        inode_table_blocks,
        inode_count,
        data_start,
        data_blocks,
        free_blocks: data_blocks,
        free_inodes: inode_count - 2,
        root_inode: 1,
        uuid,
        crc32: 0,
    };

    for bitmap_index in 0..bitmap_blocks {
        let mut bitmap = [0; BLOCK_SIZE];
        let first = bitmap_index * BITMAP_BITS_PER_BLOCK;
        let end = (first + BITMAP_BITS_PER_BLOCK).min(total_blocks);
        for block in first..end {
            if block < data_start || block == total_blocks - 1 {
                let bit = block - first;
                bitmap[(bit / 8) as usize] |= 1 << (bit % 8);
            }
        }
        device.write_block(superblock.bitmap_start + bitmap_index, &bitmap)?;
    }

    let root = Inode {
        mode: INODE_MODE_DIRECTORY,
        links_count: 2,
        ..Inode::default()
    };
    let root_bytes = root.to_bytes();
    for table_index in 0..inode_table_blocks {
        let mut table_block = [0; BLOCK_SIZE];
        if table_index == 0 {
            let offset = INODE_SIZE;
            table_block[offset..offset + INODE_SIZE].copy_from_slice(&root_bytes);
        }
        device.write_block(inode_table_start + table_index, &table_block)?;
    }
    device.flush()?;

    let superblock_bytes = superblock.to_block();
    let sealed_superblock = Superblock::from_block(&superblock_bytes)?;
    device.write_block(total_blocks - 1, &superblock_bytes)?;
    device.write_block(0, &superblock_bytes)?;
    device.flush()?;
    Ok(sealed_superblock)
}

pub fn check_udinfs<D: BlockDevice>(device: &D) -> Result<Superblock, UdinFsError> {
    let total_blocks = block_geometry(device)?;
    if total_blocks < 2 {
        return Err(UdinFsError::InvalidGeometry);
    }
    let mut primary_block = [0; BLOCK_SIZE];
    let mut backup_block = [0; BLOCK_SIZE];
    device.read_block(0, &mut primary_block)?;
    device.read_block(total_blocks - 1, &mut backup_block)?;
    let superblock = Superblock::from_block(&primary_block)?;
    let backup = Superblock::from_block(&backup_block)?;
    if superblock != backup {
        return Err(UdinFsError::BackupMismatch);
    }
    validate_superblock(&superblock, &backup, device)?;

    let bitmap_len = usize::try_from(superblock.bitmap_blocks)
        .ok()
        .and_then(|blocks| blocks.checked_mul(BLOCK_SIZE))
        .ok_or(UdinFsError::OutOfMemory)?;
    let inode_table_len = usize::try_from(superblock.inode_table_blocks)
        .ok()
        .and_then(|blocks| blocks.checked_mul(BLOCK_SIZE))
        .ok_or(UdinFsError::OutOfMemory)?;
    let mut bitmap = Vec::new();
    bitmap
        .try_reserve_exact(bitmap_len)
        .map_err(|_| UdinFsError::OutOfMemory)?;
    bitmap.resize(bitmap_len, 0);
    for index in 0..superblock.bitmap_blocks {
        let start = usize::try_from(index)
            .ok()
            .and_then(|value| value.checked_mul(BLOCK_SIZE))
            .ok_or(UdinFsError::OutOfMemory)?;
        let block: &mut [u8; BLOCK_SIZE] = (&mut bitmap[start..start + BLOCK_SIZE])
            .try_into()
            .map_err(|_| UdinFsError::InvalidGeometry)?;
        device.read_block(superblock.bitmap_start + index, block)?;
    }

    let mut inode_table = Vec::new();
    inode_table
        .try_reserve_exact(inode_table_len)
        .map_err(|_| UdinFsError::OutOfMemory)?;
    inode_table.resize(inode_table_len, 0);
    for index in 0..superblock.inode_table_blocks {
        let start = usize::try_from(index)
            .ok()
            .and_then(|value| value.checked_mul(BLOCK_SIZE))
            .ok_or(UdinFsError::OutOfMemory)?;
        let block: &mut [u8; BLOCK_SIZE] = (&mut inode_table[start..start + BLOCK_SIZE])
            .try_into()
            .map_err(|_| UdinFsError::InvalidGeometry)?;
        device.read_block(superblock.inode_table_start + index, block)?;
    }

    let mut expected = Vec::new();
    expected
        .try_reserve_exact(bitmap_len)
        .map_err(|_| UdinFsError::OutOfMemory)?;
    expected.resize(bitmap_len, 0);
    for block in 0..superblock.data_start {
        set_bit(&mut expected, block)?;
    }
    set_bit(&mut expected, total_blocks - 1)?;

    let mut active_inodes = 0u32;
    let mut root_valid = false;
    for inode_number in 0..superblock.inode_count {
        let offset = usize::try_from(inode_number)
            .ok()
            .and_then(|number| number.checked_mul(INODE_SIZE))
            .ok_or(UdinFsError::InvalidGeometry)?;
        let raw: &[u8; INODE_SIZE] = inode_table
            .get(offset..offset + INODE_SIZE)
            .ok_or(UdinFsError::InvalidGeometry)?
            .try_into()
            .map_err(|_| UdinFsError::InvalidInode)?;
        let mode = get_u16(raw, 0)?;
        if inode_number == 0 {
            if raw.iter().any(|byte| *byte != 0) {
                return Err(UdinFsError::InvalidInode);
            }
            continue;
        }
        if mode == 0 {
            if raw.iter().any(|byte| *byte != 0) {
                return Err(UdinFsError::InvalidInode);
            }
            continue;
        }
        let inode = Inode::from_bytes(raw)?;
        if inode.extent_count > 7
            || !matches!(
                inode.mode & 0xf000,
                INODE_MODE_DIRECTORY | INODE_MODE_REGULAR
            )
        {
            return Err(UdinFsError::InvalidInode);
        }
        if inode_number == superblock.root_inode {
            root_valid = inode.mode & 0xf000 == INODE_MODE_DIRECTORY;
        }
        active_inodes = active_inodes
            .checked_add(1)
            .ok_or(UdinFsError::InvalidInode)?;

        let extents = inode.extents;
        for extent_index in 0..usize::from(inode.extent_count) {
            let extent = extents[extent_index];
            if extent.block_count == 0 {
                return Err(UdinFsError::InvalidExtent);
            }
            let logical_end = extent
                .logical_block
                .checked_add(u64::from(extent.block_count))
                .ok_or(UdinFsError::InvalidExtent)?;
            for previous in &extents[..extent_index] {
                let previous_end = previous
                    .logical_block
                    .checked_add(u64::from(previous.block_count))
                    .ok_or(UdinFsError::InvalidExtent)?;
                if extent.logical_block < previous_end && previous.logical_block < logical_end {
                    return Err(UdinFsError::InvalidExtent);
                }
            }
            let physical_end = extent
                .physical_block
                .checked_add(u64::from(extent.block_count))
                .ok_or(UdinFsError::InvalidExtent)?;
            if extent.physical_block < superblock.data_start || physical_end > total_blocks - 1 {
                return Err(UdinFsError::InvalidExtent);
            }
            for block in extent.physical_block..physical_end {
                if test_bit(&expected, block)? {
                    return Err(UdinFsError::DuplicateAllocation);
                }
                set_bit(&mut expected, block)?;
            }
        }
    }
    if !root_valid {
        return Err(UdinFsError::InvalidInode);
    }
    compare_allocation_maps(&bitmap, &expected, total_blocks)?;
    let allocated = count_allocated(&bitmap, total_blocks)?;
    let free_blocks = total_blocks - allocated;
    let free_inodes = superblock.inode_count - 1 - active_inodes;
    if superblock.free_blocks != free_blocks || superblock.free_inodes != free_inodes {
        return Err(UdinFsError::FreeCountMismatch);
    }
    Ok(superblock)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    Clean,
    Dirty,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteClass {
    Data,
    Metadata,
    Superblock,
}

struct CacheSlot {
    block: u64,
    status: CacheStatus,
    class: Option<WriteClass>,
    age: u64,
    bytes: [u8; BLOCK_SIZE],
}

impl CacheSlot {
    fn invalid() -> Self {
        Self {
            block: 0,
            status: CacheStatus::Invalid,
            class: None,
            age: 0,
            bytes: [0; BLOCK_SIZE],
        }
    }
}

pub struct BlockCache<'a, D: BlockDevice> {
    device: &'a D,
    slots: Vec<CacheSlot>,
    clock: u64,
}

impl<'a, D: BlockDevice> BlockCache<'a, D> {
    pub fn new(device: &'a D) -> Result<Self, UdinFsError> {
        let mut slots = Vec::new();
        slots
            .try_reserve_exact(BLOCK_CACHE_SLOTS)
            .map_err(|_| UdinFsError::OutOfMemory)?;
        for _ in 0..BLOCK_CACHE_SLOTS {
            slots.push(CacheSlot::invalid());
        }
        Ok(Self {
            device,
            slots,
            clock: 0,
        })
    }

    pub fn read_block(&mut self, block: u64) -> Result<&[u8; BLOCK_SIZE], UdinFsError> {
        let index = match self.find(block) {
            Some(index) => index,
            None => {
                let index = self.victim()?;
                let slot = &mut self.slots[index];
                slot.status = CacheStatus::Invalid;
                slot.class = None;
                self.device.read_block(block, &mut slot.bytes)?;
                slot.block = block;
                slot.status = CacheStatus::Clean;
                index
            }
        };
        self.touch(index);
        Ok(&self.slots[index].bytes)
    }

    pub fn write_block(
        &mut self,
        block: u64,
        bytes: &[u8; BLOCK_SIZE],
        class: WriteClass,
    ) -> Result<(), UdinFsError> {
        let index = match self.find(block) {
            Some(index) => {
                let slot = &self.slots[index];
                if slot.status == CacheStatus::Dirty && slot.class != Some(class) {
                    return Err(UdinFsError::CacheClassConflict);
                }
                index
            }
            None => self.victim()?,
        };
        let slot = &mut self.slots[index];
        slot.block = block;
        slot.bytes.copy_from_slice(bytes);
        slot.status = CacheStatus::Dirty;
        slot.class = Some(class);
        self.touch(index);
        Ok(())
    }

    pub fn flush_ordered(&mut self) -> Result<(), UdinFsError> {
        for class in [
            WriteClass::Data,
            WriteClass::Metadata,
            WriteClass::Superblock,
        ] {
            self.flush_class(class)?;
        }
        Ok(())
    }

    fn flush_data(&mut self) -> Result<(), UdinFsError> {
        self.flush_class(WriteClass::Data)
    }

    fn flush_class(&mut self, class: WriteClass) -> Result<(), UdinFsError> {
        let mut dirty = false;
        for slot in &self.slots {
            if slot.status == CacheStatus::Dirty && slot.class == Some(class) {
                self.device.write_block(slot.block, &slot.bytes)?;
                dirty = true;
            }
        }
        if dirty {
            self.device.flush()?;
            for slot in &mut self.slots {
                if slot.status == CacheStatus::Dirty && slot.class == Some(class) {
                    slot.status = CacheStatus::Clean;
                    slot.class = None;
                }
            }
        }
        Ok(())
    }

    pub fn status(&self, block: u64) -> Option<CacheStatus> {
        self.find(block).map(|index| self.slots[index].status)
    }

    fn find(&self, block: u64) -> Option<usize> {
        self.slots
            .iter()
            .position(|slot| slot.status != CacheStatus::Invalid && slot.block == block)
    }

    fn victim(&self) -> Result<usize, UdinFsError> {
        if let Some(index) = self
            .slots
            .iter()
            .position(|slot| slot.status == CacheStatus::Invalid)
        {
            return Ok(index);
        }
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.status == CacheStatus::Clean)
            .min_by_key(|(_, slot)| slot.age)
            .map(|(index, _)| index)
            .ok_or(UdinFsError::CacheFull)
    }

    fn touch(&mut self, index: usize) {
        self.clock = self.clock.saturating_add(1);
        self.slots[index].age = self.clock;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileInfo {
    pub inode: u32,
    pub mode: u16,
    pub links_count: u16,
    pub size_bytes: u64,
}

#[derive(Clone, Copy)]
struct FsName {
    bytes: [u8; 58],
    len: u8,
}

pub struct UdinFs<'a, D: BlockDevice> {
    cache: BlockCache<'a, D>,
    superblock: Superblock,
    poisoned: bool,
}

impl<'a, D: BlockDevice> UdinFs<'a, D> {
    pub fn mount(device: &'a D) -> Result<Self, UdinFsError> {
        let superblock = check_udinfs(device)?;
        let mut cache = BlockCache::new(device)?;
        cache.read_block(0)?;
        Ok(Self {
            cache,
            superblock,
            poisoned: false,
        })
    }

    pub fn superblock(&self) -> Superblock {
        self.superblock
    }

    pub fn sync(&mut self) -> Result<(), UdinFsError> {
        self.ensure_healthy()?;
        if let Err(error) = self.cache.flush_ordered() {
            self.poisoned = true;
            return Err(error);
        }
        Ok(())
    }

    pub fn unmount(mut self) -> Result<(), UdinFsError> {
        self.sync()
    }

    pub fn stat(&mut self, path: &str) -> Result<FileInfo, UdinFsError> {
        let inode_number = self.resolve_path(path)?;
        let inode = self.read_inode(inode_number)?;
        Ok(file_info(inode_number, &inode))
    }

    pub fn open(&mut self, path: &str) -> Result<FileInfo, UdinFsError> {
        self.stat(path)
    }

    pub fn readdir(&mut self, path: &str) -> Result<Vec<DirEntry>, UdinFsError> {
        let inode_number = self.resolve_path(path)?;
        self.read_directory(inode_number)
    }

    pub fn mkdir(&mut self, path: &str) -> Result<(), UdinFsError> {
        self.ensure_healthy()?;
        let (parent_number, mut parent, name) = self.resolve_parent(path)?;
        if self.lookup_entry(&parent, &name)?.is_some() {
            return Err(UdinFsError::AlreadyExists);
        }
        let child_number = self.find_free_inode()?;
        let mut reserved = Vec::new();
        let child_block = self.plan_blocks(1, &reserved)?;
        reserved.push(child_block[0]);

        let mut child = Inode {
            mode: INODE_MODE_DIRECTORY,
            links_count: 2,
            ..Inode::default()
        };
        extend_inode_blocks(&mut child, &child_block)?;
        let mut contents = [0; BLOCK_SIZE];
        let dot = make_dir_entry(child_number, b".", 2)?;
        let dotdot = make_dir_entry(parent_number, b"..", 2)?;
        contents[..64].copy_from_slice(&dot.to_bytes()?);
        contents[64..128].copy_from_slice(&dotdot.to_bytes()?);
        child.size_bytes = 128;
        self.stage_data_block(child_block[0], &contents)?;

        let parent_links = parent
            .links_count
            .checked_add(1)
            .ok_or(UdinFsError::InvalidInode)?;
        parent.links_count = parent_links;
        self.stage_dir_insert(
            &mut parent,
            make_dir_entry(child_number, &name.bytes[..usize::from(name.len)], 2)?,
            &mut reserved,
        )?;
        self.flush_data()?;

        self.set_allocations(&reserved, true)?;
        self.write_inode(child_number, &child)?;
        self.write_inode(parent_number, &parent)?;
        let mut next = self.superblock;
        next.free_blocks = next
            .free_blocks
            .checked_sub(u64::try_from(reserved.len()).map_err(|_| UdinFsError::NoSpace)?)
            .ok_or(UdinFsError::InvalidGeometry)?;
        next.free_inodes = next
            .free_inodes
            .checked_sub(1)
            .ok_or(UdinFsError::InvalidGeometry)?;
        self.commit(next)
    }

    pub fn create_file(&mut self, path: &str) -> Result<FileInfo, UdinFsError> {
        self.ensure_healthy()?;
        let (parent_number, mut parent, name) = self.resolve_parent(path)?;
        if self.lookup_entry(&parent, &name)?.is_some() {
            return Err(UdinFsError::AlreadyExists);
        }
        let inode_number = self.find_free_inode()?;
        let inode = Inode {
            mode: INODE_MODE_REGULAR,
            links_count: 1,
            ..Inode::default()
        };
        let mut reserved = Vec::new();
        self.stage_dir_insert(
            &mut parent,
            make_dir_entry(inode_number, &name.bytes[..usize::from(name.len)], 1)?,
            &mut reserved,
        )?;
        self.flush_data()?;
        self.set_allocations(&reserved, true)?;
        self.write_inode(inode_number, &inode)?;
        self.write_inode(parent_number, &parent)?;
        let mut next = self.superblock;
        next.free_blocks = next
            .free_blocks
            .checked_sub(u64::try_from(reserved.len()).map_err(|_| UdinFsError::NoSpace)?)
            .ok_or(UdinFsError::InvalidGeometry)?;
        next.free_inodes = next
            .free_inodes
            .checked_sub(1)
            .ok_or(UdinFsError::InvalidGeometry)?;
        self.commit(next)?;
        Ok(file_info(inode_number, &inode))
    }

    pub fn read_at(
        &mut self,
        path: &str,
        offset: u64,
        output: &mut [u8],
    ) -> Result<usize, UdinFsError> {
        self.ensure_healthy()?;
        let inode_number = self.resolve_path(path)?;
        let inode = self.read_inode(inode_number)?;
        ensure_regular(&inode)?;
        if offset >= inode.size_bytes || output.is_empty() {
            return Ok(0);
        }
        let requested = u64::try_from(output.len()).map_err(|_| UdinFsError::InvalidOffset)?;
        let bytes_to_read = requested.min(inode.size_bytes - offset);
        let count = usize::try_from(bytes_to_read).map_err(|_| UdinFsError::InvalidOffset)?;
        let end = offset
            .checked_add(bytes_to_read)
            .ok_or(UdinFsError::InvalidOffset)?;
        let first = offset / BLOCK_SIZE as u64;
        let last = (end - 1) / BLOCK_SIZE as u64;
        let mut copied = 0usize;
        for logical in first..=last {
            let physical = resolve_logical_block(&inode, logical)?;
            let block = *self.cache.read_block(physical)?;
            let block_start = logical
                .checked_mul(BLOCK_SIZE as u64)
                .ok_or(UdinFsError::InvalidOffset)?;
            let begin = usize::try_from(offset.saturating_sub(block_start))
                .map_err(|_| UdinFsError::InvalidOffset)?;
            let finish = usize::try_from((end - block_start).min(BLOCK_SIZE as u64))
                .map_err(|_| UdinFsError::InvalidOffset)?;
            let length = finish
                .checked_sub(begin)
                .ok_or(UdinFsError::InvalidOffset)?;
            output[copied..copied + length].copy_from_slice(&block[begin..finish]);
            copied += length;
        }
        debug_assert_eq!(copied, count);
        Ok(copied)
    }

    pub fn write_at(
        &mut self,
        path: &str,
        offset: u64,
        input: &[u8],
    ) -> Result<usize, UdinFsError> {
        self.ensure_healthy()?;
        if input.is_empty() {
            return Ok(0);
        }
        let inode_number = self.resolve_path(path)?;
        let mut inode = self.read_inode(inode_number)?;
        ensure_regular(&inode)?;
        let input_len = u64::try_from(input.len()).map_err(|_| UdinFsError::InvalidOffset)?;
        let end = offset
            .checked_add(input_len)
            .ok_or(UdinFsError::InvalidOffset)?;
        let old_size = inode.size_bytes;
        let new_size = inode.size_bytes.max(end);
        let required_blocks = block_count_for_bytes(new_size)?;
        let existing_blocks = inode_block_count(&inode)?;
        let additional = required_blocks
            .checked_sub(existing_blocks)
            .ok_or(UdinFsError::InvalidInode)?;
        let additional = usize::try_from(additional).map_err(|_| UdinFsError::NoSpace)?;
        let allocated = self.plan_blocks(additional, &[])?;
        extend_inode_blocks(&mut inode, &allocated)?;
        inode.size_bytes = new_size;
        inode.modified_ns = inode
            .modified_ns
            .checked_add(1)
            .ok_or(UdinFsError::InvalidInode)?;

        let start = offset.min(old_size);
        self.stage_write_range(&inode, existing_blocks, start, end, offset, input)?;
        self.set_allocations(&allocated, true)?;
        let mut next = self.superblock;
        next.free_blocks = next
            .free_blocks
            .checked_sub(u64::try_from(allocated.len()).map_err(|_| UdinFsError::NoSpace)?)
            .ok_or(UdinFsError::InvalidGeometry)?;
        self.write_inode(inode_number, &inode)?;
        self.commit(next)?;
        Ok(input.len())
    }

    pub fn append(&mut self, path: &str, input: &[u8]) -> Result<usize, UdinFsError> {
        let offset = self.stat(path)?.size_bytes;
        self.write_at(path, offset, input)
    }

    pub fn truncate(&mut self, path: &str, new_size: u64) -> Result<(), UdinFsError> {
        self.ensure_healthy()?;
        let inode_number = self.resolve_path(path)?;
        let mut inode = self.read_inode(inode_number)?;
        ensure_regular(&inode)?;
        if new_size == inode.size_bytes {
            return Ok(());
        }
        if new_size > inode.size_bytes {
            let required = block_count_for_bytes(new_size)?;
            let existing = inode_block_count(&inode)?;
            let extra = usize::try_from(required - existing).map_err(|_| UdinFsError::NoSpace)?;
            let allocated = self.plan_blocks(extra, &[])?;
            extend_inode_blocks(&mut inode, &allocated)?;
            if inode.size_bytes % BLOCK_SIZE as u64 != 0 && existing != 0 {
                let logical = existing - 1;
                let physical = resolve_logical_block(&inode, logical)?;
                let mut last = *self.cache.read_block(physical)?;
                last[(inode.size_bytes % BLOCK_SIZE as u64) as usize..].fill(0);
                self.stage_data_block(physical, &last)?;
            }
            for block in &allocated {
                self.stage_data_block(*block, &[0; BLOCK_SIZE])?;
            }
            self.flush_data()?;
            self.set_allocations(&allocated, true)?;
            inode.size_bytes = new_size;
            inode.modified_ns = inode
                .modified_ns
                .checked_add(1)
                .ok_or(UdinFsError::InvalidInode)?;
            let mut next = self.superblock;
            next.free_blocks = next
                .free_blocks
                .checked_sub(u64::try_from(allocated.len()).map_err(|_| UdinFsError::NoSpace)?)
                .ok_or(UdinFsError::InvalidGeometry)?;
            self.write_inode(inode_number, &inode)?;
            return self.commit(next);
        }

        let retained_blocks = block_count_for_bytes(new_size)?;
        let (kept, released) = trim_inode_extents(&inode, retained_blocks)?;
        if new_size % BLOCK_SIZE as u64 != 0 && retained_blocks != 0 {
            let physical = resolve_logical_block(&inode, retained_blocks - 1)?;
            let mut last = *self.cache.read_block(physical)?;
            last[(new_size % BLOCK_SIZE as u64) as usize..].fill(0);
            self.stage_data_block(physical, &last)?;
        }
        self.flush_data()?;
        self.set_allocations(&released, false)?;
        inode.extents = kept;
        inode.extent_count = kept
            .iter()
            .take_while(|extent| extent.block_count != 0)
            .count() as u16;
        inode.size_bytes = new_size;
        inode.modified_ns = inode
            .modified_ns
            .checked_add(1)
            .ok_or(UdinFsError::InvalidInode)?;
        let mut next = self.superblock;
        next.free_blocks = next
            .free_blocks
            .checked_add(u64::try_from(released.len()).map_err(|_| UdinFsError::NoSpace)?)
            .ok_or(UdinFsError::InvalidGeometry)?;
        self.write_inode(inode_number, &inode)?;
        self.commit(next)
    }

    pub fn unlink(&mut self, path: &str) -> Result<(), UdinFsError> {
        self.ensure_healthy()?;
        let (parent_number, parent, name) = self.resolve_parent(path)?;
        let (slot, entry) = self
            .find_entry_slot(&parent, &name)?
            .ok_or(UdinFsError::NotFound)?;
        let mut inode = self.read_inode(entry.inode)?;
        ensure_regular(&inode)?;
        self.clear_dir_slot(&parent, slot)?;
        self.flush_data()?;

        let mut next = self.superblock;
        if inode.links_count > 1 {
            inode.links_count -= 1;
            self.write_inode(entry.inode, &inode)?;
        } else {
            let released = inode_physical_blocks(&inode)?;
            self.set_allocations(&released, false)?;
            next.free_blocks = next
                .free_blocks
                .checked_add(u64::try_from(released.len()).map_err(|_| UdinFsError::NoSpace)?)
                .ok_or(UdinFsError::InvalidGeometry)?;
            next.free_inodes = next
                .free_inodes
                .checked_add(1)
                .ok_or(UdinFsError::InvalidGeometry)?;
            self.clear_inode(entry.inode)?;
        }
        self.write_inode(parent_number, &parent)?;
        self.commit(next)
    }

    pub fn rmdir(&mut self, path: &str) -> Result<(), UdinFsError> {
        self.ensure_healthy()?;
        let (parent_number, mut parent, name) = self.resolve_parent(path)?;
        let (slot, entry) = self
            .find_entry_slot(&parent, &name)?
            .ok_or(UdinFsError::NotFound)?;
        if entry.inode == self.superblock.root_inode {
            return Err(UdinFsError::InvalidPath);
        }
        let child = self.read_inode(entry.inode)?;
        ensure_directory(&child)?;
        let entries = self.read_directory(entry.inode)?;
        if entries
            .iter()
            .any(|item| !entry_name_is(item, b".") && !entry_name_is(item, b".."))
        {
            return Err(UdinFsError::DirectoryNotEmpty);
        }
        if child.links_count != 2 || parent.links_count <= 2 {
            return Err(UdinFsError::InvalidInode);
        }

        self.clear_dir_slot(&parent, slot)?;
        self.flush_data()?;
        let released = inode_physical_blocks(&child)?;
        self.set_allocations(&released, false)?;
        parent.links_count -= 1;
        self.write_inode(parent_number, &parent)?;
        self.clear_inode(entry.inode)?;
        let mut next = self.superblock;
        next.free_blocks = next
            .free_blocks
            .checked_add(u64::try_from(released.len()).map_err(|_| UdinFsError::NoSpace)?)
            .ok_or(UdinFsError::InvalidGeometry)?;
        next.free_inodes = next
            .free_inodes
            .checked_add(1)
            .ok_or(UdinFsError::InvalidGeometry)?;
        self.commit(next)
    }

    fn stage_write_range(
        &mut self,
        inode: &Inode,
        existing_blocks: u64,
        start: u64,
        end: u64,
        write_offset: u64,
        input: &[u8],
    ) -> Result<(), UdinFsError> {
        if start >= end {
            return Ok(());
        }
        let first = start / BLOCK_SIZE as u64;
        let last = (end - 1) / BLOCK_SIZE as u64;
        for logical in first..=last {
            let physical = resolve_logical_block(inode, logical)?;
            let mut block = if logical < existing_blocks {
                *self.cache.read_block(physical)?
            } else {
                [0; BLOCK_SIZE]
            };
            let block_start = logical
                .checked_mul(BLOCK_SIZE as u64)
                .ok_or(UdinFsError::InvalidOffset)?;
            let range_start = start.max(block_start);
            let range_end = end.min(
                block_start
                    .checked_add(BLOCK_SIZE as u64)
                    .ok_or(UdinFsError::InvalidOffset)?,
            );
            let mut position = range_start;
            while position < range_end {
                let block_offset = usize::try_from(position - block_start)
                    .map_err(|_| UdinFsError::InvalidOffset)?;
                let length = usize::try_from((range_end - position).min(BLOCK_SIZE as u64))
                    .map_err(|_| UdinFsError::InvalidOffset)?;
                if position < write_offset {
                    let zero_end = range_end.min(write_offset);
                    let zero_len = usize::try_from(zero_end - position)
                        .map_err(|_| UdinFsError::InvalidOffset)?;
                    block[block_offset..block_offset + zero_len].fill(0);
                    position = zero_end;
                } else {
                    let source_offset = usize::try_from(position - write_offset)
                        .map_err(|_| UdinFsError::InvalidOffset)?;
                    let remaining = input
                        .get(source_offset..source_offset + length)
                        .ok_or(UdinFsError::InvalidOffset)?;
                    block[block_offset..block_offset + length].copy_from_slice(remaining);
                    position = range_end;
                }
            }
            self.stage_data_block(physical, &block)?;
        }
        Ok(())
    }

    fn stage_data_block(
        &mut self,
        block: u64,
        bytes: &[u8; BLOCK_SIZE],
    ) -> Result<(), UdinFsError> {
        match self.cache.write_block(block, bytes, WriteClass::Data) {
            Ok(()) => Ok(()),
            Err(UdinFsError::CacheFull) => {
                self.flush_data()?;
                self.cache.write_block(block, bytes, WriteClass::Data)
            }
            Err(error) => Err(error),
        }
    }

    fn resolve_path(&mut self, path: &str) -> Result<u32, UdinFsError> {
        let components = path_components(path)?;
        self.resolve_components(&components)
    }

    fn resolve_components(&mut self, components: &[&str]) -> Result<u32, UdinFsError> {
        let mut current = self.superblock.root_inode;
        for component in components {
            if *component == "." {
                continue;
            }
            if *component == ".." && current == self.superblock.root_inode {
                continue;
            }
            let directory = self.read_inode(current)?;
            ensure_directory(&directory)?;
            let name = fs_name(component)?;
            let entry = self
                .lookup_entry(&directory, &name)?
                .ok_or(UdinFsError::NotFound)?;
            current = entry.inode;
        }
        Ok(current)
    }

    fn resolve_parent(&mut self, path: &str) -> Result<(u32, Inode, FsName), UdinFsError> {
        let components = path_components(path)?;
        let (name, parent_components) = components.split_last().ok_or(UdinFsError::InvalidPath)?;
        if *name == "." || *name == ".." {
            return Err(UdinFsError::InvalidPath);
        }
        let name = fs_name(name)?;
        let parent_number = self.resolve_components(parent_components)?;
        let parent = self.read_inode(parent_number)?;
        ensure_directory(&parent)?;
        Ok((parent_number, parent, name))
    }

    fn lookup_entry(
        &mut self,
        directory: &Inode,
        name: &FsName,
    ) -> Result<Option<DirEntry>, UdinFsError> {
        Ok(self
            .find_entry_slot(directory, name)?
            .map(|(_, entry)| entry))
    }

    fn find_entry_slot(
        &mut self,
        directory: &Inode,
        name: &FsName,
    ) -> Result<Option<(u64, DirEntry)>, UdinFsError> {
        ensure_directory(directory)?;
        let slots = directory_slots(directory)?;
        for slot in 0..slots {
            let raw = self.read_dir_slot(directory, slot)?;
            if get_u32(&raw, 0)? == 0 {
                continue;
            }
            let entry = DirEntry::from_bytes(&raw)?;
            if entry.name_len == name.len
                && entry.name[..usize::from(entry.name_len)] == name.bytes[..usize::from(name.len)]
            {
                return Ok(Some((slot, entry)));
            }
        }
        Ok(None)
    }

    fn read_directory(&mut self, inode_number: u32) -> Result<Vec<DirEntry>, UdinFsError> {
        let inode = self.read_inode(inode_number)?;
        ensure_directory(&inode)?;
        let slots = directory_slots(&inode)?;
        let capacity = usize::try_from(slots).map_err(|_| UdinFsError::OutOfMemory)?;
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(capacity)
            .map_err(|_| UdinFsError::OutOfMemory)?;
        for slot in 0..slots {
            let raw = self.read_dir_slot(&inode, slot)?;
            if get_u32(&raw, 0)? != 0 {
                entries.push(DirEntry::from_bytes(&raw)?);
            }
        }
        Ok(entries)
    }

    fn read_dir_slot(&mut self, directory: &Inode, slot: u64) -> Result<[u8; 64], UdinFsError> {
        let logical = slot / 64;
        let physical = resolve_logical_block(directory, logical)?;
        let block = *self.cache.read_block(physical)?;
        let offset = usize::try_from(slot % 64)
            .map_err(|_| UdinFsError::InvalidDirectoryEntry)?
            .checked_mul(64)
            .ok_or(UdinFsError::InvalidDirectoryEntry)?;
        block[offset..offset + 64]
            .try_into()
            .map_err(|_| UdinFsError::InvalidDirectoryEntry)
    }

    fn stage_dir_insert(
        &mut self,
        directory: &mut Inode,
        entry: DirEntry,
        reserved: &mut Vec<u64>,
    ) -> Result<(), UdinFsError> {
        let slots = directory_slots(directory)?;
        let mut target_slot = None;
        for slot in 0..slots {
            if get_u32(&self.read_dir_slot(directory, slot)?, 0)? == 0 {
                target_slot = Some(slot);
                break;
            }
        }
        let slot = target_slot.unwrap_or(slots);
        let logical = slot / 64;
        let allocated = inode_block_count(directory)?;
        let needs_block = logical >= allocated;
        if needs_block {
            if logical != allocated {
                return Err(UdinFsError::InvalidInode);
            }
            let block = self.plan_blocks(1, reserved)?;
            let physical = block[0];
            reserved.push(physical);
            extend_inode_blocks(directory, &block)?;
            let mut bytes = [0; BLOCK_SIZE];
            let offset =
                usize::try_from(slot % 64).map_err(|_| UdinFsError::InvalidDirectoryEntry)? * 64;
            bytes[offset..offset + 64].copy_from_slice(&entry.to_bytes()?);
            self.stage_data_block(physical, &bytes)?;
        } else {
            let physical = resolve_logical_block(directory, logical)?;
            let mut bytes = *self.cache.read_block(physical)?;
            let offset =
                usize::try_from(slot % 64).map_err(|_| UdinFsError::InvalidDirectoryEntry)? * 64;
            bytes[offset..offset + 64].copy_from_slice(&entry.to_bytes()?);
            self.stage_metadata_block(physical, &bytes)?;
        }
        if target_slot.is_none() {
            directory.size_bytes = slot
                .checked_add(1)
                .and_then(|count| count.checked_mul(64))
                .ok_or(UdinFsError::InvalidDirectoryEntry)?;
        }
        Ok(())
    }

    fn clear_dir_slot(&mut self, directory: &Inode, slot: u64) -> Result<(), UdinFsError> {
        let physical = resolve_logical_block(directory, slot / 64)?;
        let mut block = *self.cache.read_block(physical)?;
        let offset =
            usize::try_from(slot % 64).map_err(|_| UdinFsError::InvalidDirectoryEntry)? * 64;
        block[offset..offset + 64].fill(0);
        self.stage_metadata_block(physical, &block)
    }

    fn stage_metadata_block(
        &mut self,
        block: u64,
        bytes: &[u8; BLOCK_SIZE],
    ) -> Result<(), UdinFsError> {
        match self.cache.write_block(block, bytes, WriteClass::Metadata) {
            Ok(()) => Ok(()),
            Err(UdinFsError::CacheFull) => {
                self.flush_data()?;
                self.cache.write_block(block, bytes, WriteClass::Metadata)
            }
            Err(error) => Err(error),
        }
    }

    fn read_inode(&mut self, inode_number: u32) -> Result<Inode, UdinFsError> {
        if inode_number >= self.superblock.inode_count {
            return Err(UdinFsError::InvalidInode);
        }
        let block_number =
            self.superblock.inode_table_start + u64::from(inode_number) / INODES_PER_BLOCK;
        let offset = usize::try_from(u64::from(inode_number) % INODES_PER_BLOCK)
            .map_err(|_| UdinFsError::InvalidInode)?
            * INODE_SIZE;
        let block = *self.cache.read_block(block_number)?;
        let bytes: &[u8; INODE_SIZE] = block[offset..offset + INODE_SIZE]
            .try_into()
            .map_err(|_| UdinFsError::InvalidInode)?;
        if get_u16(bytes, 0)? == 0 {
            if bytes.iter().any(|byte| *byte != 0) {
                return Err(UdinFsError::InvalidInode);
            }
            return Ok(Inode::default());
        }
        Inode::from_bytes(bytes)
    }

    fn write_inode(&mut self, inode_number: u32, inode: &Inode) -> Result<(), UdinFsError> {
        let block_number =
            self.superblock.inode_table_start + u64::from(inode_number) / INODES_PER_BLOCK;
        let offset = usize::try_from(u64::from(inode_number) % INODES_PER_BLOCK)
            .map_err(|_| UdinFsError::InvalidInode)?
            * INODE_SIZE;
        let mut block = *self.cache.read_block(block_number)?;
        block[offset..offset + INODE_SIZE].copy_from_slice(&inode.to_bytes());
        self.cache
            .write_block(block_number, &block, WriteClass::Metadata)
    }

    fn clear_inode(&mut self, inode_number: u32) -> Result<(), UdinFsError> {
        let block_number =
            self.superblock.inode_table_start + u64::from(inode_number) / INODES_PER_BLOCK;
        let offset = usize::try_from(u64::from(inode_number) % INODES_PER_BLOCK)
            .map_err(|_| UdinFsError::InvalidInode)?
            * INODE_SIZE;
        let mut block = *self.cache.read_block(block_number)?;
        block[offset..offset + INODE_SIZE].fill(0);
        self.cache
            .write_block(block_number, &block, WriteClass::Metadata)
    }

    fn block_allocated(&mut self, block: u64) -> Result<bool, UdinFsError> {
        let bitmap_block = self.superblock.bitmap_start + block / BITMAP_BITS_PER_BLOCK;
        let bytes = *self.cache.read_block(bitmap_block)?;
        let bit = block % BITMAP_BITS_PER_BLOCK;
        Ok(bytes[(bit / 8) as usize] & (1 << (bit % 8)) != 0)
    }

    fn plan_blocks(&mut self, count: usize, reserved: &[u64]) -> Result<Vec<u64>, UdinFsError> {
        let mut blocks = Vec::new();
        blocks
            .try_reserve_exact(count)
            .map_err(|_| UdinFsError::OutOfMemory)?;
        if count == 0 {
            return Ok(blocks);
        }
        for block in self.superblock.data_start..self.superblock.total_blocks - 1 {
            if !reserved.contains(&block) && !self.block_allocated(block)? {
                blocks.push(block);
                if blocks.len() == count {
                    return Ok(blocks);
                }
            }
        }
        Err(UdinFsError::NoSpace)
    }

    fn set_allocations(&mut self, blocks: &[u64], allocated: bool) -> Result<(), UdinFsError> {
        for block in blocks {
            if (*block < self.superblock.data_start || *block >= self.superblock.total_blocks - 1)
                || self.block_allocated(*block)? == allocated
            {
                return Err(if allocated {
                    UdinFsError::DuplicateAllocation
                } else {
                    UdinFsError::MissingAllocation
                });
            }
            let bitmap_block = self.superblock.bitmap_start + *block / BITMAP_BITS_PER_BLOCK;
            let mut bytes = *self.cache.read_block(bitmap_block)?;
            let bit = *block % BITMAP_BITS_PER_BLOCK;
            let byte = &mut bytes[(bit / 8) as usize];
            if allocated {
                *byte |= 1 << (bit % 8);
            } else {
                *byte &= !(1 << (bit % 8));
            }
            self.cache
                .write_block(bitmap_block, &bytes, WriteClass::Metadata)?;
        }
        Ok(())
    }

    fn find_free_inode(&mut self) -> Result<u32, UdinFsError> {
        if self.superblock.free_inodes == 0 {
            return Err(UdinFsError::NoSpace);
        }
        for inode in 2..self.superblock.inode_count {
            if self.read_inode(inode)?.mode == 0 {
                return Ok(inode);
            }
        }
        Err(UdinFsError::FreeCountMismatch)
    }

    fn commit(&mut self, next: Superblock) -> Result<(), UdinFsError> {
        self.ensure_healthy()?;
        let bytes = next.to_block();
        if let Err(error) =
            self.cache
                .write_block(next.total_blocks - 1, &bytes, WriteClass::Superblock)
        {
            self.poisoned = true;
            return Err(error);
        }
        if let Err(error) = self.cache.write_block(0, &bytes, WriteClass::Superblock) {
            self.poisoned = true;
            return Err(error);
        }
        if let Err(error) = self.cache.flush_ordered() {
            self.poisoned = true;
            return Err(error);
        }
        self.superblock = Superblock::from_block(&bytes)?;
        Ok(())
    }

    fn ensure_healthy(&self) -> Result<(), UdinFsError> {
        if self.poisoned {
            Err(UdinFsError::Poisoned)
        } else {
            Ok(())
        }
    }

    fn flush_data(&mut self) -> Result<(), UdinFsError> {
        if let Err(error) = self.cache.flush_data() {
            self.poisoned = true;
            return Err(error);
        }
        Ok(())
    }
}

fn file_info(inode_number: u32, inode: &Inode) -> FileInfo {
    FileInfo {
        inode: inode_number,
        mode: inode.mode,
        links_count: inode.links_count,
        size_bytes: inode.size_bytes,
    }
}

fn ensure_regular(inode: &Inode) -> Result<(), UdinFsError> {
    match inode.mode & 0xf000 {
        INODE_MODE_REGULAR => Ok(()),
        INODE_MODE_DIRECTORY => Err(UdinFsError::IsDirectory),
        _ => Err(UdinFsError::InvalidInode),
    }
}

fn ensure_directory(inode: &Inode) -> Result<(), UdinFsError> {
    if inode.mode & 0xf000 == INODE_MODE_DIRECTORY {
        Ok(())
    } else {
        Err(UdinFsError::NotDirectory)
    }
}

fn path_components(path: &str) -> Result<Vec<&str>, UdinFsError> {
    if !path.starts_with('/') || path.as_bytes().contains(&0) {
        return Err(UdinFsError::InvalidPath);
    }
    if path == "/" {
        return Ok(Vec::new());
    }
    if path.ends_with('/') || path.contains("//") {
        return Err(UdinFsError::InvalidPath);
    }
    let mut components = Vec::new();
    components
        .try_reserve(path.len() / 2)
        .map_err(|_| UdinFsError::OutOfMemory)?;
    for component in path[1..].split('/') {
        fs_name(component)?;
        components.push(component);
    }
    Ok(components)
}

fn fs_name(component: &str) -> Result<FsName, UdinFsError> {
    let bytes = component.as_bytes();
    if bytes.is_empty() || bytes.contains(&0) || bytes.contains(&b'/') {
        return Err(UdinFsError::InvalidPath);
    }
    if bytes.len() > 58 {
        return Err(UdinFsError::NameTooLong);
    }
    let mut name = [0; 58];
    name[..bytes.len()].copy_from_slice(bytes);
    Ok(FsName {
        bytes: name,
        len: u8::try_from(bytes.len()).map_err(|_| UdinFsError::NameTooLong)?,
    })
}

fn make_dir_entry(inode: u32, name: &[u8], file_type: u8) -> Result<DirEntry, UdinFsError> {
    if inode == 0 || name.is_empty() || name.len() > 58 || name.contains(&0) || name.contains(&b'/')
    {
        return Err(UdinFsError::InvalidDirectoryEntry);
    }
    let mut entry_name = [0; 58];
    entry_name[..name.len()].copy_from_slice(name);
    Ok(DirEntry {
        inode,
        file_type,
        name_len: u8::try_from(name.len()).map_err(|_| UdinFsError::InvalidDirectoryEntry)?,
        name: entry_name,
    })
}

fn entry_name_is(entry: &DirEntry, name: &[u8]) -> bool {
    entry.name_len as usize == name.len() && entry.name[..name.len()] == *name
}

fn directory_slots(inode: &Inode) -> Result<u64, UdinFsError> {
    ensure_directory(inode)?;
    if inode.size_bytes % 64 != 0 {
        return Err(UdinFsError::InvalidInode);
    }
    Ok(inode.size_bytes / 64)
}

fn block_count_for_bytes(size: u64) -> Result<u64, UdinFsError> {
    if size == 0 {
        return Ok(0);
    }
    size.checked_add(BLOCK_SIZE as u64 - 1)
        .map(|rounded| rounded / BLOCK_SIZE as u64)
        .ok_or(UdinFsError::InvalidExtent)
}

fn inode_block_count(inode: &Inode) -> Result<u64, UdinFsError> {
    let count = usize::from(inode.extent_count);
    let extents = inode.extents;
    if count > extents.len() {
        return Err(UdinFsError::InvalidInode);
    }
    extents[..count].iter().try_fold(0u64, |total, extent| {
        total
            .checked_add(u64::from(extent.block_count))
            .ok_or(UdinFsError::InvalidExtent)
    })
}

fn extend_inode_blocks(inode: &mut Inode, blocks: &[u64]) -> Result<(), UdinFsError> {
    if blocks.is_empty() {
        return Ok(());
    }
    let mut extents = inode.extents;
    let mut extent_count = usize::from(inode.extent_count);
    if extent_count > extents.len() {
        return Err(UdinFsError::InvalidInode);
    }
    let mut logical = inode_block_count(inode)?;
    for physical in blocks {
        if let Some(last) = extent_count.checked_sub(1).map(|index| &mut extents[index]) {
            let logical_end = last
                .logical_block
                .checked_add(u64::from(last.block_count))
                .ok_or(UdinFsError::InvalidExtent)?;
            let physical_end = last
                .physical_block
                .checked_add(u64::from(last.block_count))
                .ok_or(UdinFsError::InvalidExtent)?;
            if logical_end == logical && physical_end == *physical && last.block_count < u32::MAX {
                last.block_count += 1;
                logical += 1;
                continue;
            }
        }
        if extent_count == extents.len() {
            return Err(UdinFsError::TooManyExtents);
        }
        extents[extent_count] = Extent {
            logical_block: logical,
            physical_block: *physical,
            block_count: 1,
            flags: 0,
        };
        extent_count += 1;
        logical = logical.checked_add(1).ok_or(UdinFsError::InvalidExtent)?;
    }
    inode.extents = extents;
    inode.extent_count = u16::try_from(extent_count).map_err(|_| UdinFsError::InvalidInode)?;
    Ok(())
}

fn inode_physical_blocks(inode: &Inode) -> Result<Vec<u64>, UdinFsError> {
    let mut blocks = Vec::new();
    let count = usize::from(inode.extent_count);
    let extents = inode.extents;
    if count > extents.len() {
        return Err(UdinFsError::InvalidInode);
    }
    let total = inode_block_count(inode)?;
    blocks
        .try_reserve_exact(usize::try_from(total).map_err(|_| UdinFsError::OutOfMemory)?)
        .map_err(|_| UdinFsError::OutOfMemory)?;
    for extent in &extents[..count] {
        let end = extent
            .physical_block
            .checked_add(u64::from(extent.block_count))
            .ok_or(UdinFsError::InvalidExtent)?;
        blocks.extend(extent.physical_block..end);
    }
    Ok(blocks)
}

fn trim_inode_extents(
    inode: &Inode,
    retained: u64,
) -> Result<([Extent; 7], Vec<u64>), UdinFsError> {
    let extents = inode.extents;
    let count = usize::from(inode.extent_count);
    if count > extents.len() {
        return Err(UdinFsError::InvalidInode);
    }
    let mut kept = [Extent::default(); 7];
    let mut kept_count = 0usize;
    let mut released = Vec::new();
    let released_count = inode_block_count(inode)?
        .checked_sub(retained)
        .ok_or(UdinFsError::InvalidInode)?;
    released
        .try_reserve_exact(usize::try_from(released_count).map_err(|_| UdinFsError::OutOfMemory)?)
        .map_err(|_| UdinFsError::OutOfMemory)?;
    for extent in &extents[..count] {
        let logical_end = extent
            .logical_block
            .checked_add(u64::from(extent.block_count))
            .ok_or(UdinFsError::InvalidExtent)?;
        let retained_count = if extent.logical_block >= retained {
            0
        } else {
            (retained.min(logical_end) - extent.logical_block).min(u64::from(extent.block_count))
        };
        if retained_count != 0 {
            let mut kept_extent = *extent;
            kept_extent.block_count =
                u32::try_from(retained_count).map_err(|_| UdinFsError::InvalidExtent)?;
            kept[kept_count] = kept_extent;
            kept_count += 1;
        }
        let free_start = extent
            .physical_block
            .checked_add(retained_count)
            .ok_or(UdinFsError::InvalidExtent)?;
        let physical_end = extent
            .physical_block
            .checked_add(u64::from(extent.block_count))
            .ok_or(UdinFsError::InvalidExtent)?;
        released.extend(free_start..physical_end);
    }
    Ok((kept, released))
}

fn compare_allocation_maps(
    actual: &[u8],
    expected: &[u8],
    total_blocks: u64,
) -> Result<(), UdinFsError> {
    for block in 0..total_blocks {
        if test_bit(actual, block)? != test_bit(expected, block)? {
            return if test_bit(actual, block)? {
                Err(UdinFsError::UnreferencedAllocation)
            } else {
                Err(UdinFsError::MissingAllocation)
            };
        }
    }
    let bitmap_blocks = u64::try_from(actual.len() / BLOCK_SIZE)
        .map_err(|_| UdinFsError::InvalidGeometry)?
        .checked_mul(BITMAP_BITS_PER_BLOCK)
        .ok_or(UdinFsError::InvalidGeometry)?;
    for block in total_blocks..bitmap_blocks {
        if test_bit(actual, block)? {
            return Err(UdinFsError::UnreferencedAllocation);
        }
    }
    Ok(())
}

fn count_allocated(bitmap: &[u8], total_blocks: u64) -> Result<u64, UdinFsError> {
    let mut allocated = 0u64;
    for block in 0..total_blocks {
        if test_bit(bitmap, block)? {
            allocated = allocated
                .checked_add(1)
                .ok_or(UdinFsError::InvalidGeometry)?;
        }
    }
    Ok(allocated)
}

fn set_bit(bitmap: &mut [u8], block: u64) -> Result<(), UdinFsError> {
    let byte_index = usize::try_from(block / 8).map_err(|_| UdinFsError::InvalidGeometry)?;
    let byte = bitmap
        .get_mut(byte_index)
        .ok_or(UdinFsError::InvalidGeometry)?;
    *byte |= 1 << (block % 8);
    Ok(())
}

fn test_bit(bitmap: &[u8], block: u64) -> Result<bool, UdinFsError> {
    let byte_index = usize::try_from(block / 8).map_err(|_| UdinFsError::InvalidGeometry)?;
    let byte = bitmap.get(byte_index).ok_or(UdinFsError::InvalidGeometry)?;
    Ok(byte & (1 << (block % 8)) != 0)
}

fn encode_extent(bytes: &mut [u8], offset: usize, extent: Extent) {
    put_u64(bytes, offset, extent.logical_block);
    put_u64(bytes, offset + 8, extent.physical_block);
    put_u32(bytes, offset + 16, extent.block_count);
    put_u32(bytes, offset + 20, extent.flags);
}

fn decode_extent(bytes: &[u8], offset: usize) -> Result<Extent, UdinFsError> {
    Ok(Extent {
        logical_block: get_u64(bytes, offset)?,
        physical_block: get_u64(bytes, offset + 8)?,
        block_count: get_u32(bytes, offset + 16)?,
        flags: get_u32(bytes, offset + 20)?,
    })
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(bytes: &[u8], offset: usize) -> Result<u16, UdinFsError> {
    Ok(u16::from_le_bytes(
        bytes
            .get(offset..offset + 2)
            .ok_or(UdinFsError::InvalidInode)?
            .try_into()
            .map_err(|_| UdinFsError::InvalidInode)?,
    ))
}

fn get_u32(bytes: &[u8], offset: usize) -> Result<u32, UdinFsError> {
    Ok(u32::from_le_bytes(
        bytes
            .get(offset..offset + 4)
            .ok_or(UdinFsError::InvalidInode)?
            .try_into()
            .map_err(|_| UdinFsError::InvalidInode)?,
    ))
}

fn get_u64(bytes: &[u8], offset: usize) -> Result<u64, UdinFsError> {
    Ok(u64::from_le_bytes(
        bytes
            .get(offset..offset + 8)
            .ok_or(UdinFsError::InvalidInode)?
            .try_into()
            .map_err(|_| UdinFsError::InvalidInode)?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    bytes
        .get(offset..offset.checked_add(4)?)?
        .try_into()
        .ok()
        .map(u32::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;
    use std::format;
    use std::sync::Mutex;
    use std::vec;
    use std::vec::Vec;
    use std::{string::String, sync::atomic::AtomicUsize};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Operation {
        Write(u64),
        Flush,
    }

    struct MemoryDisk {
        bytes: Mutex<Vec<u8>>,
        sectors: u64,
        operations: Mutex<Vec<Operation>>,
    }

    impl MemoryDisk {
        fn new(blocks: usize) -> Self {
            Self {
                bytes: Mutex::new(vec![0; blocks * BLOCK_SIZE]),
                sectors: (blocks * 8) as u64,
                operations: Mutex::new(Vec::new()),
            }
        }

        fn overwrite_block(&self, block: usize, value: &[u8; BLOCK_SIZE]) {
            let start = block * BLOCK_SIZE;
            self.bytes.lock().unwrap()[start..start + BLOCK_SIZE].copy_from_slice(value);
        }

        fn block(&self, block: usize) -> [u8; BLOCK_SIZE] {
            let start = block * BLOCK_SIZE;
            self.bytes.lock().unwrap()[start..start + BLOCK_SIZE]
                .try_into()
                .unwrap()
        }
    }

    impl BlockDevice for MemoryDisk {
        fn sector_size(&self) -> u32 {
            512
        }

        fn sector_count(&self) -> u64 {
            self.sectors
        }

        fn read_sectors(&self, lba: u64, count: usize, buf: &mut [u8]) -> Result<(), BlockError> {
            let start = usize::try_from(lba)
                .ok()
                .and_then(|value| value.checked_mul(512))
                .ok_or(BlockError::OutOfBounds)?;
            let len = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
            let end = start.checked_add(len).ok_or(BlockError::OutOfBounds)?;
            let bytes = self.bytes.lock().unwrap();
            if len != buf.len() || end > bytes.len() {
                return Err(BlockError::OutOfBounds);
            }
            buf.copy_from_slice(&bytes[start..end]);
            Ok(())
        }

        fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
            let start = usize::try_from(lba)
                .ok()
                .and_then(|value| value.checked_mul(512))
                .ok_or(BlockError::OutOfBounds)?;
            let len = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
            let end = start.checked_add(len).ok_or(BlockError::OutOfBounds)?;
            let mut bytes = self.bytes.lock().unwrap();
            if len != buf.len() || end > bytes.len() {
                return Err(BlockError::OutOfBounds);
            }
            bytes[start..end].copy_from_slice(buf);
            if count == 8 {
                self.operations
                    .lock()
                    .unwrap()
                    .push(Operation::Write(lba / 8));
            }
            Ok(())
        }

        fn flush(&self) -> Result<(), BlockError> {
            self.operations.lock().unwrap().push(Operation::Flush);
            Ok(())
        }
    }

    struct FaultDisk {
        stable: Mutex<Vec<u8>>,
        pending: Mutex<Vec<(usize, Vec<u8>)>>,
        sectors: u64,
        flush_count: AtomicUsize,
        fail_on_flush: AtomicUsize,
    }

    impl FaultDisk {
        fn new(blocks: usize) -> Self {
            Self {
                stable: Mutex::new(vec![0; blocks * BLOCK_SIZE]),
                pending: Mutex::new(Vec::new()),
                sectors: (blocks * 8) as u64,
                flush_count: AtomicUsize::new(0),
                fail_on_flush: AtomicUsize::new(0),
            }
        }

        fn fail_flush(&self, ordinal: usize) {
            self.flush_count
                .store(0, core::sync::atomic::Ordering::SeqCst);
            self.fail_on_flush
                .store(ordinal, core::sync::atomic::Ordering::SeqCst);
        }
    }

    impl BlockDevice for FaultDisk {
        fn sector_size(&self) -> u32 {
            512
        }

        fn sector_count(&self) -> u64 {
            self.sectors
        }

        fn read_sectors(&self, lba: u64, count: usize, buf: &mut [u8]) -> Result<(), BlockError> {
            let start = usize::try_from(lba)
                .ok()
                .and_then(|sector| sector.checked_mul(512))
                .ok_or(BlockError::OutOfBounds)?;
            let len = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
            let end = start.checked_add(len).ok_or(BlockError::OutOfBounds)?;
            if len != buf.len() || end > self.stable.lock().unwrap().len() {
                return Err(BlockError::OutOfBounds);
            }
            buf.copy_from_slice(&self.stable.lock().unwrap()[start..end]);
            for (write_start, write_bytes) in self.pending.lock().unwrap().iter() {
                let write_end = write_start
                    .checked_add(write_bytes.len())
                    .ok_or(BlockError::OutOfBounds)?;
                let overlap_start = start.max(*write_start);
                let overlap_end = end.min(write_end);
                if overlap_start < overlap_end {
                    let target = overlap_start - start;
                    let source = overlap_start - write_start;
                    let length = overlap_end - overlap_start;
                    buf[target..target + length]
                        .copy_from_slice(&write_bytes[source..source + length]);
                }
            }
            Ok(())
        }

        fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
            let start = usize::try_from(lba)
                .ok()
                .and_then(|sector| sector.checked_mul(512))
                .ok_or(BlockError::OutOfBounds)?;
            let len = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
            let end = start.checked_add(len).ok_or(BlockError::OutOfBounds)?;
            if len != buf.len() || end > self.stable.lock().unwrap().len() {
                return Err(BlockError::OutOfBounds);
            }
            self.pending.lock().unwrap().push((start, buf.to_vec()));
            Ok(())
        }

        fn flush(&self) -> Result<(), BlockError> {
            let ordinal = self
                .flush_count
                .fetch_add(1, core::sync::atomic::Ordering::SeqCst)
                + 1;
            if self
                .fail_on_flush
                .load(core::sync::atomic::Ordering::SeqCst)
                == ordinal
            {
                self.pending.lock().unwrap().clear();
                return Err(BlockError::Io);
            }
            let mut stable = self.stable.lock().unwrap();
            for (start, bytes) in self.pending.lock().unwrap().drain(..) {
                stable[start..start + bytes.len()].copy_from_slice(&bytes);
            }
            Ok(())
        }
    }

    #[test]
    fn on_disk_records_have_required_sizes_and_little_endian_layout() {
        assert_eq!(size_of::<Superblock>(), 120);
        assert_eq!(size_of::<Extent>(), 24);
        assert_eq!(size_of::<Inode>(), 256);
        assert_eq!(size_of::<DirEntry>(), 64);
        let superblock = Superblock {
            magic: UDINFS_MAGIC,
            version: UDINFS_VERSION,
            block_size: BLOCK_SIZE as u32,
            total_blocks: 0x0102_0304_0506_0708,
            bitmap_start: 1,
            bitmap_blocks: 2,
            inode_table_start: 3,
            inode_table_blocks: 4,
            inode_count: 5,
            data_start: 6,
            data_blocks: 7,
            free_blocks: 8,
            free_inodes: 9,
            root_inode: 1,
            uuid: [0x5a; 16],
            crc32: 0,
        };
        let superblock_bytes = superblock.to_block();
        assert_eq!(superblock_bytes.len(), BLOCK_SIZE);
        assert_eq!(
            &superblock_bytes[16..24],
            &superblock.total_blocks.to_le_bytes()
        );
        assert_eq!(&superblock_bytes[92..108], &[0x5a; 16]);
        assert_eq!(
            Superblock::from_block(&superblock_bytes).unwrap(),
            Superblock {
                crc32: get_u32(&superblock_bytes, SUPERBLOCK_CRC_OFFSET).unwrap(),
                ..superblock
            }
        );

        let extent = Extent {
            logical_block: 0x0102_0304_0506_0708,
            physical_block: 9,
            block_count: 2,
            flags: 3,
        };
        let inode = Inode {
            mode: INODE_MODE_REGULAR,
            extent_count: 1,
            extents: [extent; 7],
            ..Inode::default()
        };
        let bytes = inode.to_bytes();
        assert_eq!(&bytes[40..48], &extent.logical_block.to_le_bytes());
        assert_eq!(&bytes[48..56], &extent.physical_block.to_le_bytes());
        assert_eq!(Inode::from_bytes(&bytes).unwrap().to_bytes(), bytes);

        let entry = DirEntry {
            inode: 7,
            file_type: 2,
            name_len: 3,
            name: {
                let mut name = [0; 58];
                name[..3].copy_from_slice(b"foo");
                name
            },
        };
        let entry_bytes = entry.to_bytes().unwrap();
        assert_eq!(&entry_bytes[..6], &[7, 0, 0, 0, 2, 3]);
        assert_eq!(&entry_bytes[6..9], b"foo");
        assert_eq!(DirEntry::from_bytes(&entry_bytes).unwrap(), entry);
    }

    #[test]
    fn logical_blocks_resolve_across_fragmented_extents() {
        let inode = Inode {
            extent_count: 2,
            extents: [
                Extent {
                    logical_block: 0,
                    physical_block: 100,
                    block_count: 2,
                    flags: 0,
                },
                Extent {
                    logical_block: 2,
                    physical_block: 250,
                    block_count: 3,
                    flags: 0,
                },
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
            ],
            ..Inode::default()
        };
        assert_eq!(resolve_logical_block(&inode, 0), Ok(100));
        assert_eq!(resolve_logical_block(&inode, 1), Ok(101));
        assert_eq!(resolve_logical_block(&inode, 2), Ok(250));
        assert_eq!(resolve_logical_block(&inode, 4), Ok(252));
        assert_eq!(
            resolve_logical_block(&inode, 5),
            Err(UdinFsError::LogicalBlockOutOfRange)
        );
    }

    #[test]
    fn formatter_creates_valid_root_and_consistency_checker_accepts_it() {
        let disk = MemoryDisk::new(256);
        let formatted = format_udinfs(&disk, 33, [0x5a; 16]).unwrap();
        let checked = check_udinfs(&disk).unwrap();
        assert_eq!(checked, formatted);
        assert_eq!(checked.root_inode, 1);
        assert_eq!(checked.free_inodes, 31);

        let bitmap = disk.block(1);
        assert_ne!(bitmap[0] & 1, 0);
        assert_ne!(bitmap[31] & (1 << 7), 0);
        let root = disk.block(checked.inode_table_start as usize);
        let root_inode =
            Inode::from_bytes(root[INODE_SIZE..2 * INODE_SIZE].try_into().unwrap()).unwrap();
        let mode = root_inode.mode;
        let links_count = root_inode.links_count;
        assert_eq!(mode, INODE_MODE_DIRECTORY);
        assert_eq!(links_count, 2);
    }

    #[test]
    fn checker_rejects_bad_primary_backup_and_geometry() {
        let disk = MemoryDisk::new(256);
        let valid = format_udinfs(&disk, 32, [1; 16]).unwrap();
        let mut bad_crc = valid;
        bad_crc.crc32 ^= 1;
        assert_eq!(
            validate_superblock(&bad_crc, &valid, &disk),
            Err(UdinFsError::ChecksumMismatch)
        );

        let mut bad_primary = disk.block(0);
        bad_primary[0] ^= 1;
        disk.overwrite_block(0, &bad_primary);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::InvalidSuperblock));

        let disk = MemoryDisk::new(256);
        format_udinfs(&disk, 32, [1; 16]).unwrap();
        let mut bad_primary = disk.block(0);
        bad_primary[108] ^= 1;
        disk.overwrite_block(0, &bad_primary);
        disk.overwrite_block(255, &bad_primary);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::ChecksumMismatch));

        let disk = MemoryDisk::new(256);
        format_udinfs(&disk, 32, [1; 16]).unwrap();
        let mut mismatched = disk.block(0);
        put_u32(&mut mismatched, 84, 29);
        let crc = crc32_with_zeroed_field(&mismatched, 108..112);
        put_u32(&mut mismatched, 108, crc);
        disk.overwrite_block(0, &mismatched);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::BackupMismatch));

        let disk = MemoryDisk::new(256);
        format_udinfs(&disk, 32, [1; 16]).unwrap();
        let mut overlap = disk.block(0);
        put_u64(&mut overlap, 40, 3);
        let crc = crc32_with_zeroed_field(&overlap, 108..112);
        put_u32(&mut overlap, 108, crc);
        disk.overwrite_block(0, &overlap);
        disk.overwrite_block(255, &overlap);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::InvalidGeometry));
    }

    #[test]
    fn checker_rejects_corrupt_inode_crc() {
        let disk = MemoryDisk::new(256);
        let superblock = format_udinfs(&disk, 32, [2; 16]).unwrap();
        let mut table = disk.block(superblock.inode_table_start as usize);
        table[INODE_SIZE + INODE_CRC_OFFSET] ^= 1;
        disk.overwrite_block(superblock.inode_table_start as usize, &table);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::ChecksumMismatch));
    }

    #[test]
    fn checker_detects_allocated_unowned_and_missing_bitmap_blocks() {
        let disk = MemoryDisk::new(256);
        format_udinfs(&disk, 32, [3; 16]).unwrap();
        let mut bitmap = disk.block(1);
        bitmap[200 / 8] |= 1 << (200 % 8);
        disk.overwrite_block(1, &bitmap);
        assert_eq!(
            check_udinfs(&disk),
            Err(UdinFsError::UnreferencedAllocation)
        );

        let disk = MemoryDisk::new(256);
        let superblock = format_udinfs(&disk, 32, [3; 16]).unwrap();
        let mut table = disk.block(superblock.inode_table_start as usize);
        let mut root =
            Inode::from_bytes(table[INODE_SIZE..2 * INODE_SIZE].try_into().unwrap()).unwrap();
        root.extent_count = 1;
        root.extents[0] = Extent {
            logical_block: 0,
            physical_block: superblock.data_start,
            block_count: 1,
            flags: 0,
        };
        let root_bytes = root.to_bytes();
        table[INODE_SIZE..2 * INODE_SIZE].copy_from_slice(&root_bytes);
        disk.overwrite_block(superblock.inode_table_start as usize, &table);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::MissingAllocation));
    }

    #[test]
    fn checker_detects_extent_overlap_with_valid_inode_checksums() {
        let disk = MemoryDisk::new(256);
        let superblock = format_udinfs(&disk, 32, [4; 16]).unwrap();
        let mut table = disk.block(superblock.inode_table_start as usize);
        let file = Inode {
            mode: INODE_MODE_REGULAR,
            extent_count: 2,
            extents: [
                Extent {
                    logical_block: 0,
                    physical_block: superblock.data_start,
                    block_count: 1,
                    flags: 0,
                },
                Extent {
                    logical_block: 0,
                    physical_block: superblock.data_start + 1,
                    block_count: 1,
                    flags: 0,
                },
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
            ],
            ..Inode::default()
        };
        table[2 * INODE_SIZE..3 * INODE_SIZE].copy_from_slice(&file.to_bytes());
        disk.overwrite_block(superblock.inode_table_start as usize, &table);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::InvalidExtent));
    }

    #[test]
    fn checker_rejects_duplicate_physical_allocation_and_out_of_region_extent() {
        let disk = MemoryDisk::new(256);
        let superblock = format_udinfs(&disk, 32, [5; 16]).unwrap();
        let mut table = disk.block(superblock.inode_table_start as usize);
        let shared_extent = Extent {
            logical_block: 0,
            physical_block: superblock.data_start,
            block_count: 1,
            flags: 0,
        };
        let make_file = || Inode {
            mode: INODE_MODE_REGULAR,
            extent_count: 1,
            extents: [
                shared_extent,
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
            ],
            ..Inode::default()
        };
        table[2 * INODE_SIZE..3 * INODE_SIZE].copy_from_slice(&make_file().to_bytes());
        table[3 * INODE_SIZE..4 * INODE_SIZE].copy_from_slice(&make_file().to_bytes());
        disk.overwrite_block(superblock.inode_table_start as usize, &table);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::DuplicateAllocation));

        let disk = MemoryDisk::new(256);
        let superblock = format_udinfs(&disk, 32, [5; 16]).unwrap();
        let mut table = disk.block(superblock.inode_table_start as usize);
        let outside = Inode {
            mode: INODE_MODE_REGULAR,
            extent_count: 1,
            extents: [
                Extent {
                    logical_block: 0,
                    physical_block: superblock.total_blocks - 1,
                    block_count: 1,
                    flags: 0,
                },
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
                Extent::default(),
            ],
            ..Inode::default()
        };
        table[2 * INODE_SIZE..3 * INODE_SIZE].copy_from_slice(&outside.to_bytes());
        disk.overwrite_block(superblock.inode_table_start as usize, &table);
        assert_eq!(check_udinfs(&disk), Err(UdinFsError::InvalidExtent));
    }

    #[test]
    fn cache_is_fixed_capacity_and_flushes_in_durability_order() {
        let disk = MemoryDisk::new(128);
        let mut cache = BlockCache::new(&disk).unwrap();
        let data = [1; BLOCK_SIZE];
        let metadata = [2; BLOCK_SIZE];
        let superblock = [3; BLOCK_SIZE];
        cache.write_block(100, &data, WriteClass::Data).unwrap();
        cache
            .write_block(101, &metadata, WriteClass::Metadata)
            .unwrap();
        cache
            .write_block(102, &superblock, WriteClass::Superblock)
            .unwrap();
        assert_eq!(cache.status(100), Some(CacheStatus::Dirty));
        cache.flush_ordered().unwrap();
        assert_eq!(cache.status(100), Some(CacheStatus::Clean));
        assert_eq!(
            *disk.operations.lock().unwrap(),
            [
                Operation::Write(100),
                Operation::Flush,
                Operation::Write(101),
                Operation::Flush,
                Operation::Write(102),
                Operation::Flush,
            ]
        );

        let mut full = BlockCache::new(&disk).unwrap();
        for block in 0..BLOCK_CACHE_SLOTS as u64 {
            full.write_block(block, &data, WriteClass::Data).unwrap();
        }
        assert_eq!(
            full.write_block(100, &data, WriteClass::Data),
            Err(UdinFsError::CacheFull)
        );
    }

    #[test]
    fn filesystem_mount_directory_file_persistence_truncate_and_cleanup() {
        let disk = MemoryDisk::new(512);
        format_udinfs(&disk, 64, [0x91; 16]).unwrap();
        let baseline = check_udinfs(&disk).unwrap();
        {
            let mut fs = UdinFs::mount(&disk).unwrap();
            fs.mkdir("/data").unwrap();
            let file = fs.create_file("/data/pattern.bin").unwrap();
            assert_eq!(file.mode, INODE_MODE_REGULAR);

            let payload: Vec<u8> = (0usize..10_321)
                .map(|index| (index.wrapping_mul(37).wrapping_add(11) % 251) as u8)
                .collect();
            assert_eq!(
                fs.write_at("/data/pattern.bin", 0, &payload),
                Ok(payload.len())
            );
            let suffix = b"durable-tail";
            assert_eq!(fs.append("/data/pattern.bin", suffix), Ok(suffix.len()));
            assert_eq!(fs.write_at("/data/pattern.bin", 13_000, b"x"), Ok(1));
            fs.sync().unwrap();
            fs.unmount().unwrap();
        }

        {
            let mut fs = UdinFs::mount(&disk).unwrap();
            let entries = fs.readdir("/data").unwrap();
            assert!(entries.iter().any(|entry| entry_name_is(entry, b".")));
            assert!(entries.iter().any(|entry| entry_name_is(entry, b"..")));
            assert!(entries
                .iter()
                .any(|entry| entry_name_is(entry, b"pattern.bin")));
            let info = fs.open("/data/pattern.bin").unwrap();
            assert_eq!(info.size_bytes, 13_001);

            let mut contents = vec![0; info.size_bytes as usize];
            assert_eq!(
                fs.read_at("/data/pattern.bin", 0, &mut contents),
                Ok(contents.len())
            );
            for (index, byte) in contents[..10_321].iter().enumerate() {
                assert_eq!(*byte, (index.wrapping_mul(37).wrapping_add(11) % 251) as u8);
            }
            assert_eq!(&contents[10_321..10_333], b"durable-tail");
            assert!(contents[10_333..13_000].iter().all(|byte| *byte == 0));
            assert_eq!(contents[13_000], b'x');

            fs.truncate("/data/pattern.bin", 5000).unwrap();
            fs.truncate("/data/pattern.bin", 5003).unwrap();
            let mut truncated = vec![0xff; 5003];
            assert_eq!(
                fs.read_at("/data/pattern.bin", 0, &mut truncated),
                Ok(truncated.len())
            );
            assert!(truncated[5000..].iter().all(|byte| *byte == 0));
            fs.unlink("/data/pattern.bin").unwrap();
            assert_eq!(fs.stat("/data/pattern.bin"), Err(UdinFsError::NotFound));
            fs.rmdir("/data").unwrap();
            fs.unmount().unwrap();
        }

        let checked = check_udinfs(&disk).unwrap();
        assert_eq!(checked.free_blocks + 1, baseline.free_blocks);
        assert_eq!(checked.free_inodes, baseline.free_inodes);
    }

    #[test]
    fn filesystem_rejects_bad_names_nonempty_rmdir_and_duplicate_paths() {
        let disk = MemoryDisk::new(128);
        format_udinfs(&disk, 32, [0x92; 16]).unwrap();
        let mut fs = UdinFs::mount(&disk).unwrap();
        let long_name = String::from_utf8(vec![b'x'; 59]).unwrap();
        assert_eq!(
            fs.create_file(&format!("/{long_name}")),
            Err(UdinFsError::NameTooLong)
        );
        assert_eq!(fs.mkdir("relative"), Err(UdinFsError::InvalidPath));
        assert_eq!(fs.mkdir("/bad//component"), Err(UdinFsError::InvalidPath));
        assert_eq!(fs.mkdir("/nul\0name"), Err(UdinFsError::InvalidPath));
        fs.mkdir("/folder").unwrap();
        fs.create_file("/folder/child").unwrap();
        assert_eq!(fs.mkdir("/folder"), Err(UdinFsError::AlreadyExists));
        assert_eq!(fs.rmdir("/folder"), Err(UdinFsError::DirectoryNotEmpty));
        fs.unlink("/folder/child").unwrap();
        fs.rmdir("/folder").unwrap();
        fs.unmount().unwrap();
        check_udinfs(&disk).unwrap();
    }

    #[test]
    fn fragmented_eighth_extent_and_full_disk_fail_without_metadata_damage() {
        let disk = MemoryDisk::new(256);
        format_udinfs(&disk, 64, [0x93; 16]).unwrap();
        {
            let mut fs = UdinFs::mount(&disk).unwrap();
            for index in 0..16 {
                let path = format!("/f{index}");
                fs.create_file(&path).unwrap();
                fs.write_at(&path, 0, &[index as u8; BLOCK_SIZE]).unwrap();
            }
            for index in (0..16).step_by(2) {
                fs.unlink(&format!("/f{index}")).unwrap();
            }
            fs.create_file("/fragmented").unwrap();
            let two_extent_data = vec![0x4c; 2 * BLOCK_SIZE];
            assert_eq!(
                fs.write_at("/fragmented", 0, &two_extent_data),
                Ok(two_extent_data.len())
            );
            let mut fragmented_readback = vec![0; two_extent_data.len()];
            assert_eq!(
                fs.read_at("/fragmented", 0, &mut fragmented_readback),
                Ok(two_extent_data.len())
            );
            assert_eq!(fragmented_readback, two_extent_data);

            let payload = vec![0xa5; 8 * BLOCK_SIZE];
            assert_eq!(
                fs.write_at("/fragmented", 0, &payload),
                Err(UdinFsError::TooManyExtents)
            );
            assert_eq!(
                fs.stat("/fragmented").unwrap().size_bytes,
                (2 * BLOCK_SIZE) as u64
            );
            fs.unmount().unwrap();
        }
        check_udinfs(&disk).unwrap();

        let disk = MemoryDisk::new(40);
        format_udinfs(&disk, 128, [0x94; 16]).unwrap();
        {
            let mut fs = UdinFs::mount(&disk).unwrap();
            let mut file_path = String::new();
            for index in 0..64 {
                let path = format!("/f{index}");
                if index == 0 {
                    file_path = path.clone();
                }
                fs.create_file(&path).unwrap();
            }
            let free = usize::try_from(fs.superblock().free_blocks).unwrap();
            let full_payload = vec![0x6d; free * BLOCK_SIZE];
            fs.write_at(&file_path, 0, &full_payload).unwrap();
            assert_eq!(fs.append(&file_path, b"x"), Err(UdinFsError::NoSpace));
            assert_eq!(
                fs.create_file("/directory-overflow"),
                Err(UdinFsError::NoSpace)
            );
            fs.unmount().unwrap();
        }
        let checked = check_udinfs(&disk).unwrap();
        assert_eq!(checked.free_blocks, 0);
    }

    #[test]
    fn failed_metadata_flush_keeps_previous_filesystem_state_mountable() {
        let disk = FaultDisk::new(256);
        format_udinfs(&disk, 32, [0x95; 16]).unwrap();
        {
            let mut fs = UdinFs::mount(&disk).unwrap();
            fs.create_file("/existing").unwrap();
            fs.unmount().unwrap();
        }
        let old = check_udinfs(&disk).unwrap();
        disk.fail_flush(1);
        {
            let mut fs = UdinFs::mount(&disk).unwrap();
            fs.create_file("/interrupted").unwrap_err();
        }
        let recovered = check_udinfs(&disk).unwrap();
        assert_eq!(recovered, old);
        let mut fs = UdinFs::mount(&disk).unwrap();
        assert_eq!(fs.stat("/interrupted"), Err(UdinFsError::NotFound));
        fs.stat("/existing").unwrap();
        fs.unmount().unwrap();
    }
}
