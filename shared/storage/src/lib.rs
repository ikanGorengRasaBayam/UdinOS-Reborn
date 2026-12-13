// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod gpt;
pub mod udinfs;
pub mod virtio;

pub const BLOCK_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockError {
    OutOfBounds,
    InvalidBuffer,
    InvalidSectorSize,
    Unsupported,
    Io,
    Timeout,
    DeviceNotFound,
}

pub trait BlockDevice: Send + Sync {
    fn sector_size(&self) -> u32;
    fn sector_count(&self) -> u64;
    fn read_sectors(&self, lba: u64, count: usize, buf: &mut [u8]) -> Result<(), BlockError>;
    fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError>;
    fn flush(&self) -> Result<(), BlockError>;

    fn read_block(&self, lba: u64, buf: &mut [u8; BLOCK_SIZE]) -> Result<(), BlockError> {
        let sectors = sectors_per_block(self.sector_size())?;
        let sector_lba = lba
            .checked_mul(u64::try_from(sectors).map_err(|_| BlockError::OutOfBounds)?)
            .ok_or(BlockError::OutOfBounds)?;
        self.read_sectors(sector_lba, sectors, buf)
    }

    fn write_block(&self, lba: u64, buf: &[u8; BLOCK_SIZE]) -> Result<(), BlockError> {
        let sectors = sectors_per_block(self.sector_size())?;
        let sector_lba = lba
            .checked_mul(u64::try_from(sectors).map_err(|_| BlockError::OutOfBounds)?)
            .ok_or(BlockError::OutOfBounds)?;
        self.write_sectors(sector_lba, sectors, buf)
    }
}

fn sectors_per_block(sector_size: u32) -> Result<usize, BlockError> {
    let sector_size = usize::try_from(sector_size).map_err(|_| BlockError::InvalidSectorSize)?;
    if sector_size == 0 || BLOCK_SIZE % sector_size != 0 {
        return Err(BlockError::InvalidSectorSize);
    }
    Ok(BLOCK_SIZE / sector_size)
}

pub struct PartitionSliceDevice<D> {
    device: D,
    start_lba: u64,
    end_lba: u64,
}

impl<D: BlockDevice> PartitionSliceDevice<D> {
    pub fn new(device: D, start_lba: u64, end_lba: u64) -> Result<Self, BlockError> {
        if start_lba >= end_lba || end_lba > device.sector_count() {
            return Err(BlockError::OutOfBounds);
        }
        Ok(Self {
            device,
            start_lba,
            end_lba,
        })
    }

    pub fn range(&self) -> (u64, u64) {
        (self.start_lba, self.end_lba)
    }

    pub fn into_inner(self) -> D {
        self.device
    }

    fn translate(&self, lba: u64, count: usize, buf_len: usize) -> Result<u64, BlockError> {
        let sector_size = usize::try_from(self.device.sector_size())
            .map_err(|_| BlockError::InvalidSectorSize)?;
        let expected_len = count
            .checked_mul(sector_size)
            .ok_or(BlockError::InvalidBuffer)?;
        if sector_size == 0 || expected_len != buf_len {
            return Err(BlockError::InvalidBuffer);
        }
        let count = u64::try_from(count).map_err(|_| BlockError::OutOfBounds)?;
        let end = lba.checked_add(count).ok_or(BlockError::OutOfBounds)?;
        if end > self.end_lba - self.start_lba {
            return Err(BlockError::OutOfBounds);
        }
        self.start_lba
            .checked_add(lba)
            .ok_or(BlockError::OutOfBounds)
    }
}

impl<D: BlockDevice> BlockDevice for PartitionSliceDevice<D> {
    fn sector_size(&self) -> u32 {
        self.device.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.end_lba - self.start_lba
    }

    fn read_sectors(&self, lba: u64, count: usize, buf: &mut [u8]) -> Result<(), BlockError> {
        let translated = self.translate(lba, count, buf.len())?;
        self.device.read_sectors(translated, count, buf)
    }

    fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
        let translated = self.translate(lba, count, buf.len())?;
        self.device.write_sectors(translated, count, buf)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.device.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::vec;
    use std::vec::Vec;

    struct MemoryDisk {
        bytes: Mutex<Vec<u8>>,
        sectors: u64,
    }

    impl MemoryDisk {
        fn new(sectors: usize) -> Self {
            Self {
                bytes: Mutex::new(vec![0; sectors * 512]),
                sectors: sectors as u64,
            }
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
                .and_then(|lba| lba.checked_mul(512))
                .ok_or(BlockError::OutOfBounds)?;
            let len = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
            let end = start.checked_add(len).ok_or(BlockError::OutOfBounds)?;
            let bytes = self.bytes.lock().unwrap();
            if buf.len() != len || end > bytes.len() {
                return Err(BlockError::OutOfBounds);
            }
            buf.copy_from_slice(&bytes[start..end]);
            Ok(())
        }

        fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
            let start = usize::try_from(lba)
                .ok()
                .and_then(|lba| lba.checked_mul(512))
                .ok_or(BlockError::OutOfBounds)?;
            let len = count.checked_mul(512).ok_or(BlockError::InvalidBuffer)?;
            let end = start.checked_add(len).ok_or(BlockError::OutOfBounds)?;
            let mut bytes = self.bytes.lock().unwrap();
            if buf.len() != len || end > bytes.len() {
                return Err(BlockError::OutOfBounds);
            }
            bytes[start..end].copy_from_slice(buf);
            Ok(())
        }

        fn flush(&self) -> Result<(), BlockError> {
            Ok(())
        }
    }

    #[test]
    fn partition_slice_translates_and_enforces_exact_bounds() {
        let disk = MemoryDisk::new(32);
        let partition = PartitionSliceDevice::new(disk, 4, 12).unwrap();
        let source = [0x5a; 512];
        partition.write_sectors(0, 1, &source).unwrap();
        let mut readback = [0; 512];
        partition.read_sectors(0, 1, &mut readback).unwrap();
        assert_eq!(readback, source);
        assert_eq!(
            partition.read_sectors(8, 1, &mut readback),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(
            partition.write_sectors(8, 1, &source),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(
            partition.write_sectors(u64::MAX, 1, &source),
            Err(BlockError::OutOfBounds)
        );
        assert_eq!(
            partition.read_sectors(0, 1, &mut readback[..511]),
            Err(BlockError::InvalidBuffer)
        );
        assert_eq!(partition.sector_count(), 8);
    }

    #[test]
    fn partition_constructor_rejects_empty_or_outside_range() {
        let disk = MemoryDisk::new(32);
        assert!(matches!(
            PartitionSliceDevice::new(disk, 2, 2),
            Err(BlockError::OutOfBounds)
        ));
        let disk = MemoryDisk::new(32);
        assert!(matches!(
            PartitionSliceDevice::new(disk, 2, 33),
            Err(BlockError::OutOfBounds)
        ));
    }

    #[test]
    fn four_kibibyte_helpers_translate_to_logical_sectors() {
        let disk = MemoryDisk::new(32);
        let block = [0x39; BLOCK_SIZE];
        disk.write_block(3, &block).unwrap();
        let mut readback = [0; BLOCK_SIZE];
        disk.read_sectors(24, 8, &mut readback).unwrap();
        assert_eq!(readback, block);
        disk.read_block(3, &mut readback).unwrap();
        assert_eq!(readback, block);

        let mut sector_zero = [0; BLOCK_SIZE];
        disk.read_sectors(3, 8, &mut sector_zero).unwrap();
        assert_ne!(sector_zero, block);
    }
}
