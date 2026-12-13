// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

pub const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
pub const GPT_REVISION_1_0: u32 = 0x0001_0000;
pub const GPT_HEADER_MIN_SIZE: usize = 92;
pub const GPT_ENTRY_MIN_SIZE: usize = 128;
pub const GPT_MAX_ENTRIES: u32 = 128;
pub const GPT_SECTOR_SIZE: usize = 512;
pub const PROTECTIVE_MBR_SIGNATURE: [u8; 2] = [0x55, 0xaa];

/// Project-assigned UdinFS type GUID, represented in GPT on-disk byte order.
pub const UDINFS_TYPE_GUID: [u8; 16] = [
    0x7d, 0x4d, 0x3a, 0x8e, 0x4b, 0x61, 0x4f, 0x52, 0xa8, 0x91, 0x55, 0x44, 0x49, 0x4e, 0x46, 0x53,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GptError {
    InvalidSectorSize,
    InvalidProtectiveMbr,
    InvalidSignature,
    UnsupportedRevision,
    InvalidHeaderSize,
    InvalidReservedField,
    HeaderCrcMismatch,
    InvalidHeaderLocation,
    InvalidUsableRange,
    InvalidEntryArray,
    EntryArrayCrcMismatch,
    PartitionOutOfBounds,
    PartitionOverlap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GptHeader {
    pub current_lba: u64,
    pub backup_lba: u64,
    pub first_usable_lba: u64,
    pub last_usable_lba: u64,
    pub partition_entries_lba: u64,
    pub partition_count: u32,
    pub partition_entry_size: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GptPartition {
    pub type_guid: [u8; 16],
    pub unique_guid: [u8; 16],
    pub first_lba: u64,
    pub last_lba: u64,
    pub attributes: u64,
}

#[derive(Debug)]
pub struct GptTable<'a> {
    pub header: GptHeader,
    entries: &'a [u8],
}

impl GptTable<'_> {
    pub fn partition(&self, index: u32) -> Option<GptPartition> {
        if index >= self.header.partition_count {
            return None;
        }
        let entry_size = usize::try_from(self.header.partition_entry_size).ok()?;
        let start = usize::try_from(index).ok()?.checked_mul(entry_size)?;
        let entry = self.entries.get(start..start.checked_add(entry_size)?)?;
        let type_guid = read_guid(entry, 0)?;
        if type_guid == [0; 16] {
            return None;
        }
        Some(GptPartition {
            type_guid,
            unique_guid: read_guid(entry, 16)?,
            first_lba: read_u64(entry, 32)?,
            last_lba: read_u64(entry, 40)?,
            attributes: read_u64(entry, 48)?,
        })
    }

    pub fn find_type(&self, type_guid: &[u8; 16]) -> Option<(u32, GptPartition)> {
        (0..self.header.partition_count).find_map(|index| {
            let partition = self.partition(index)?;
            (partition.type_guid == *type_guid).then_some((index, partition))
        })
    }
}

pub fn validate_protective_mbr(mbr: &[u8], disk_sector_count: u64) -> Result<(), GptError> {
    if mbr.len() < GPT_SECTOR_SIZE
        || mbr[510..512] != PROTECTIVE_MBR_SIGNATURE
        || disk_sector_count < 3
    {
        return Err(GptError::InvalidProtectiveMbr);
    }
    let mut protective_entries = 0;
    for entry in mbr[446..510].chunks_exact(16) {
        if entry[4] == 0xee {
            protective_entries += 1;
            let start = u32::from_le_bytes(entry[8..12].try_into().unwrap());
            let count = u32::from_le_bytes(entry[12..16].try_into().unwrap());
            let expected = (disk_sector_count - 1).min(u64::from(u32::MAX)) as u32;
            if start != 1 || count != expected {
                return Err(GptError::InvalidProtectiveMbr);
            }
        }
    }
    if protective_entries != 1 {
        return Err(GptError::InvalidProtectiveMbr);
    }
    Ok(())
}

pub fn validate_gpt<'a>(
    mbr: &[u8],
    header_sector: &[u8],
    entry_array: &'a [u8],
    disk_sector_count: u64,
) -> Result<GptTable<'a>, GptError> {
    validate_protective_mbr(mbr, disk_sector_count)?;
    if header_sector.len() < GPT_SECTOR_SIZE || header_sector.len() % GPT_SECTOR_SIZE != 0 {
        return Err(GptError::InvalidSectorSize);
    }
    if &header_sector[..8] != GPT_SIGNATURE {
        return Err(GptError::InvalidSignature);
    }
    if read_u32(header_sector, 8) != Some(GPT_REVISION_1_0) {
        return Err(GptError::UnsupportedRevision);
    }
    let header_size =
        usize::try_from(read_u32(header_sector, 12).ok_or(GptError::InvalidHeaderSize)?)
            .map_err(|_| GptError::InvalidHeaderSize)?;
    if !(GPT_HEADER_MIN_SIZE..=GPT_SECTOR_SIZE).contains(&header_size) {
        return Err(GptError::InvalidHeaderSize);
    }
    if read_u32(header_sector, 20) != Some(0) {
        return Err(GptError::InvalidReservedField);
    }
    let expected_header_crc = read_u32(header_sector, 16).ok_or(GptError::InvalidHeaderSize)?;
    if crc32_with_zeroed_field(&header_sector[..header_size], 16..20) != expected_header_crc {
        return Err(GptError::HeaderCrcMismatch);
    }

    let header = GptHeader {
        current_lba: read_u64(header_sector, 24).ok_or(GptError::InvalidHeaderLocation)?,
        backup_lba: read_u64(header_sector, 32).ok_or(GptError::InvalidHeaderLocation)?,
        first_usable_lba: read_u64(header_sector, 40).ok_or(GptError::InvalidUsableRange)?,
        last_usable_lba: read_u64(header_sector, 48).ok_or(GptError::InvalidUsableRange)?,
        partition_entries_lba: read_u64(header_sector, 72).ok_or(GptError::InvalidEntryArray)?,
        partition_count: read_u32(header_sector, 80).ok_or(GptError::InvalidEntryArray)?,
        partition_entry_size: read_u32(header_sector, 84).ok_or(GptError::InvalidEntryArray)?,
    };
    if header.current_lba != 1
        || header.backup_lba != disk_sector_count - 1
        || header.backup_lba <= header.current_lba
    {
        return Err(GptError::InvalidHeaderLocation);
    }
    if header.first_usable_lba < 2
        || header.first_usable_lba > header.last_usable_lba
        || header.last_usable_lba >= header.backup_lba
    {
        return Err(GptError::InvalidUsableRange);
    }
    if header.partition_count == 0
        || header.partition_count > GPT_MAX_ENTRIES
        || header.partition_entry_size < GPT_ENTRY_MIN_SIZE as u32
        || header.partition_entry_size % 8 != 0
    {
        return Err(GptError::InvalidEntryArray);
    }
    let array_len = usize::try_from(header.partition_count)
        .ok()
        .and_then(|count| {
            usize::try_from(header.partition_entry_size)
                .ok()
                .and_then(|size| count.checked_mul(size))
        })
        .ok_or(GptError::InvalidEntryArray)?;
    if entry_array.len() != array_len {
        return Err(GptError::InvalidEntryArray);
    }
    let entry_array_sectors = u64::try_from(array_len)
        .ok()
        .and_then(|len| len.checked_add(GPT_SECTOR_SIZE as u64 - 1))
        .map(|len| len / GPT_SECTOR_SIZE as u64)
        .ok_or(GptError::InvalidEntryArray)?;
    let entry_array_end = header
        .partition_entries_lba
        .checked_add(entry_array_sectors)
        .ok_or(GptError::InvalidEntryArray)?;
    if header.partition_entries_lba < 2 || entry_array_end > header.first_usable_lba {
        return Err(GptError::InvalidEntryArray);
    }
    let expected_entries_crc = read_u32(header_sector, 88).ok_or(GptError::InvalidEntryArray)?;
    if crc32(entry_array) != expected_entries_crc {
        return Err(GptError::EntryArrayCrcMismatch);
    }

    let table = GptTable {
        header,
        entries: entry_array,
    };
    for index in 0..header.partition_count {
        let Some(partition) = table.partition(index) else {
            continue;
        };
        if partition.first_lba > partition.last_lba
            || partition.first_lba < header.first_usable_lba
            || partition.last_lba > header.last_usable_lba
        {
            return Err(GptError::PartitionOutOfBounds);
        }
        for other_index in 0..index {
            let Some(other) = table.partition(other_index) else {
                continue;
            };
            if partition.first_lba <= other.last_lba && other.first_lba <= partition.last_lba {
                return Err(GptError::PartitionOverlap);
            }
        }
    }
    Ok(table)
}

pub fn crc32(bytes: &[u8]) -> u32 {
    crc32_with_zeroed_field(bytes, 0..0)
}

pub fn crc32_with_zeroed_field(bytes: &[u8], zeroed: core::ops::Range<usize>) -> u32 {
    let mut crc = !0u32;
    for (index, byte) in bytes.iter().enumerate() {
        let byte = if zeroed.contains(&index) { 0 } else { *byte };
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

fn read_guid(bytes: &[u8], offset: usize) -> Option<[u8; 16]> {
    bytes.get(offset..offset.checked_add(16)?)?.try_into().ok()
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset.checked_add(8)?)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    fn valid_fixture() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut mbr = vec![0; 512];
        mbr[446 + 4] = 0xee;
        mbr[446 + 8..446 + 12].copy_from_slice(&1u32.to_le_bytes());
        mbr[446 + 12..446 + 16].copy_from_slice(&999u32.to_le_bytes());
        mbr[510..512].copy_from_slice(&PROTECTIVE_MBR_SIGNATURE);

        let mut entries = vec![0; 128 * 128];
        entries[..16].copy_from_slice(&UDINFS_TYPE_GUID);
        entries[16..32].copy_from_slice(&[0x11; 16]);
        entries[32..40].copy_from_slice(&40u64.to_le_bytes());
        entries[40..48].copy_from_slice(&80u64.to_le_bytes());

        let mut header = vec![0; 512];
        header[..8].copy_from_slice(GPT_SIGNATURE);
        header[8..12].copy_from_slice(&GPT_REVISION_1_0.to_le_bytes());
        header[12..16].copy_from_slice(&(GPT_HEADER_MIN_SIZE as u32).to_le_bytes());
        header[24..32].copy_from_slice(&1u64.to_le_bytes());
        header[32..40].copy_from_slice(&999u64.to_le_bytes());
        header[40..48].copy_from_slice(&34u64.to_le_bytes());
        header[48..56].copy_from_slice(&966u64.to_le_bytes());
        header[72..80].copy_from_slice(&2u64.to_le_bytes());
        header[80..84].copy_from_slice(&128u32.to_le_bytes());
        header[84..88].copy_from_slice(&128u32.to_le_bytes());
        header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
        let crc = crc32_with_zeroed_field(&header[..GPT_HEADER_MIN_SIZE], 16..20);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
        (mbr, header, entries)
    }

    #[test]
    fn validates_synthetic_gpt_and_finds_udinsys_type() {
        let (mbr, header, entries) = valid_fixture();
        let table = validate_gpt(&mbr, &header, &entries, 1000).unwrap();
        let (index, partition) = table.find_type(&UDINFS_TYPE_GUID).unwrap();
        assert_eq!(index, 0);
        assert_eq!(partition.first_lba, 40);
        assert_eq!(partition.last_lba, 80);
    }

    #[test]
    fn rejects_corrupt_header_and_entry_array_crc() {
        let (mbr, mut header, entries) = valid_fixture();
        header[16] ^= 1;
        assert_eq!(
            validate_gpt(&mbr, &header, &entries, 1000).unwrap_err(),
            GptError::HeaderCrcMismatch
        );
        let (mbr, header, mut entries) = valid_fixture();
        entries[100] ^= 1;
        assert_eq!(
            validate_gpt(&mbr, &header, &entries, 1000).unwrap_err(),
            GptError::EntryArrayCrcMismatch
        );
    }

    #[test]
    fn rejects_overlapping_partitions_and_bad_protective_mbr() {
        let (mbr, mut header, mut entries) = valid_fixture();
        let second = 128;
        entries[second..second + 16].copy_from_slice(&[0x22; 16]);
        entries[second + 16..second + 32].copy_from_slice(&[0x33; 16]);
        entries[second + 32..second + 40].copy_from_slice(&70u64.to_le_bytes());
        entries[second + 40..second + 48].copy_from_slice(&90u64.to_le_bytes());
        header[88..92].copy_from_slice(&crc32(&entries).to_le_bytes());
        let crc = crc32_with_zeroed_field(&header[..GPT_HEADER_MIN_SIZE], 16..20);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            validate_gpt(&mbr, &header, &entries, 1000).unwrap_err(),
            GptError::PartitionOverlap
        );
        let mut bad_mbr = mbr;
        bad_mbr[510] = 0;
        assert_eq!(
            validate_gpt(&bad_mbr, &header, &entries, 1000).unwrap_err(),
            GptError::InvalidProtectiveMbr
        );
    }

    #[test]
    fn rejects_header_outside_disk_usable_bounds() {
        let (mbr, mut header, entries) = valid_fixture();
        header[48..56].copy_from_slice(&999u64.to_le_bytes());
        let crc = crc32_with_zeroed_field(&header[..GPT_HEADER_MIN_SIZE], 16..20);
        header[16..20].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            validate_gpt(&mbr, &header, &entries, 1000).unwrap_err(),
            GptError::InvalidUsableRange
        );
    }
}
