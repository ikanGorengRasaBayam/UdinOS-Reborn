// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::arch::pci::{self, VirtioBlkPciInfo, VirtioPciRegion};
use crate::memory;
use crate::storage::{BlockDevice, BlockError, PartitionSliceDevice};
use crate::sync::InterruptSpinLock;
use core::hint::spin_loop;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, Ordering};
use udin_storage::udinfs::{check_udinfs, format_udinfs, UdinFs};
use udin_storage::virtio::{
    request_descriptors, Descriptor, QueueError, SplitQueueLayout, SplitQueueState,
};

const PAGE_SIZE: usize = 4096;
const SECTOR_SIZE: usize = 512;
const QUEUE_LIMIT: u16 = 8;
const POLL_LIMIT: usize = 20_000_000;
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_F_VERSION_1: u32 = 1;
const VIRTIO_BLK_F_FLUSH: u32 = 1 << 9;
const VIRTIO_BLK_T_IN: u32 = 0;
const VIRTIO_BLK_T_OUT: u32 = 1;
const VIRTIO_BLK_T_FLUSH: u32 = 4;
const HEADER_FRAME: usize = 3;
const DATA_FRAME: usize = 4;

static DEVICE: InterruptSpinLock<Option<VirtioBlk>> = InterruptSpinLock::new(None);

struct VirtioBlk {
    info: VirtioBlkPciInfo,
    frames: [u64; 5],
    queue_layout: SplitQueueLayout,
    queue: SplitQueueState,
    queue_size: u16,
    queue_notify_offset: u16,
    capacity_sectors: u64,
    supports_flush: bool,
    failed: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct VirtioBlockDevice;

impl VirtioBlk {
    fn initialize(info: VirtioBlkPciInfo) -> Result<Self, &'static str> {
        if !matches!(info.device_id, 0x1001 | 0x1042)
            || info.common.length < 56
            || info.device_config.length < 8
        {
            return Err("unsupported Virtio block PCI transport");
        }
        let queue_layout = SplitQueueLayout::new(8, PAGE_SIZE).map_err(queue_error_message)?;
        let queue_frames = allocate_dma_frames()?;
        pci::enable_memory_and_bus_master(info.bdf);
        let mut device = Self {
            info,
            frames: queue_frames,
            queue_layout,
            queue: SplitQueueState::new(queue_layout),
            queue_size: 0,
            queue_notify_offset: 0,
            capacity_sectors: 0,
            supports_flush: false,
            failed: false,
        };
        if let Err(error) = device.configure() {
            if device.reset().is_err() {
                return Err("Virtio device reset failed; DMA frames retained for safety");
            }
            if unsafe { release_dma_frames(device.frames) }.is_err() {
                return Err("Virtio initialization rollback could not free DMA frames");
            }
            return Err(error);
        }
        Ok(device)
    }

    fn configure(&mut self) -> Result<(), &'static str> {
        self.write_common_u8(20, 0);
        let mut reset_polls = 0;
        while self.read_common_u8(20) != 0 && reset_polls < POLL_LIMIT {
            reset_polls += 1;
            spin_loop();
        }
        if reset_polls == POLL_LIMIT {
            return Err("Virtio device did not reset before configuration");
        }
        self.write_common_u8(20, VIRTIO_STATUS_ACKNOWLEDGE);
        self.write_common_u8(20, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);

        self.write_common_u32(0, 0);
        let features_low = self.read_common_u32(4);
        self.write_common_u32(0, 1);
        let features_high = self.read_common_u32(4);
        if features_high & VIRTIO_F_VERSION_1 == 0 {
            return Err("Virtio block device does not offer VERSION_1");
        }
        self.supports_flush = features_low & VIRTIO_BLK_F_FLUSH != 0;
        self.write_common_u32(8, 0);
        self.write_common_u32(
            12,
            if self.supports_flush {
                VIRTIO_BLK_F_FLUSH
            } else {
                0
            },
        );
        self.write_common_u32(8, 1);
        self.write_common_u32(12, VIRTIO_F_VERSION_1);
        self.write_common_u8(
            20,
            VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
        );
        if self.read_common_u8(20) & VIRTIO_STATUS_FEATURES_OK == 0 {
            return Err("Virtio block device rejected negotiated features");
        }

        let queue_count = self.read_common_u16(18);
        if queue_count == 0 {
            return Err("Virtio block device exposes no request queue");
        }
        self.write_common_u16(22, 0);
        let max_queue_size = self.read_common_u16(24);
        self.queue_size = max_queue_size.min(QUEUE_LIMIT);
        if self.queue_size < 4 || !self.queue_size.is_power_of_two() {
            return Err("Virtio block request queue is too small or malformed");
        }
        self.queue_layout =
            SplitQueueLayout::new(self.queue_size, PAGE_SIZE).map_err(queue_error_message)?;
        self.queue = SplitQueueState::new(self.queue_layout);
        self.write_common_u16(24, self.queue_size);
        self.queue_notify_offset = self.read_common_u16(30);
        let notify_offset = u64::from(self.queue_notify_offset)
            .checked_mul(u64::from(self.info.notify_multiplier))
            .ok_or("Virtio queue notify offset overflows")?;
        if notify_offset
            .checked_add(2)
            .is_none_or(|end| end > u64::from(self.info.notify.length))
        {
            return Err("Virtio queue notify register exceeds its capability region");
        }

        self.zero_dma_frames();
        self.write_common_u64(32, self.frames[0]);
        self.write_common_u64(40, self.frames[1]);
        self.write_common_u64(48, self.frames[2]);
        self.write_common_u16(28, 1);
        let capacity = self.read_device_config_u64(0);
        if capacity == 0 {
            return Err("Virtio block capacity is zero");
        }
        self.capacity_sectors = capacity;
        self.write_common_u8(
            20,
            VIRTIO_STATUS_ACKNOWLEDGE
                | VIRTIO_STATUS_DRIVER
                | VIRTIO_STATUS_FEATURES_OK
                | VIRTIO_STATUS_DRIVER_OK,
        );
        Ok(())
    }

    fn read_or_write(
        &mut self,
        write: bool,
        lba: u64,
        count: usize,
        buffer: &mut [u8],
    ) -> Result<(), BlockError> {
        let expected_len = count
            .checked_mul(SECTOR_SIZE)
            .ok_or(BlockError::InvalidBuffer)?;
        let end = lba
            .checked_add(u64::try_from(count).map_err(|_| BlockError::OutOfBounds)?)
            .ok_or(BlockError::OutOfBounds)?;
        if buffer.len() != expected_len {
            return Err(BlockError::InvalidBuffer);
        }
        if end > self.capacity_sectors {
            return Err(BlockError::OutOfBounds);
        }
        let mut completed = 0;
        while completed < count {
            let sectors = (count - completed).min(PAGE_SIZE / SECTOR_SIZE);
            let bytes = sectors * SECTOR_SIZE;
            let dma = self.dma_virtual(DATA_FRAME)?;
            // SAFETY: The private DMA frame is writable and no request is outstanding.
            unsafe {
                if write {
                    core::ptr::copy_nonoverlapping(
                        buffer.as_ptr().add(completed * SECTOR_SIZE),
                        dma,
                        bytes,
                    );
                }
            }
            self.submit(
                if write {
                    VIRTIO_BLK_T_OUT
                } else {
                    VIRTIO_BLK_T_IN
                },
                lba + completed as u64,
                Some(bytes),
            )?;
            if !write {
                // SAFETY: Completion has been observed and the device has stopped writing the
                // bounce buffer for this request.
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        dma,
                        buffer.as_mut_ptr().add(completed * SECTOR_SIZE),
                        bytes,
                    );
                }
            }
            completed += sectors;
        }
        Ok(())
    }

    fn submit(
        &mut self,
        request_type: u32,
        sector: u64,
        data_len: Option<usize>,
    ) -> Result<(), BlockError> {
        if self.failed {
            return Err(BlockError::Io);
        }
        let header = self.dma_virtual(HEADER_FRAME)?;
        let header_ptr = header.cast::<u32>();
        // SAFETY: Header and status are in an exclusively owned, page-aligned DMA frame.
        unsafe {
            write_volatile(header_ptr, request_type);
            write_volatile(header_ptr.add(1), 0);
            write_volatile(header_ptr.add(2).cast::<u64>(), sector);
            write_volatile(header.add(16), 0xff);
        }

        let chain = request_descriptors(
            self.frames[HEADER_FRAME],
            data_len.map(|_| self.frames[DATA_FRAME]),
            data_len.unwrap_or(0),
            self.frames[HEADER_FRAME] + 16,
            request_type == VIRTIO_BLK_T_IN,
        )
        .map_err(queue_error)?;
        let descriptors = self.dma_virtual(0)?.cast::<Descriptor>();
        // SAFETY: Descriptor IDs 0..2 are reserved for this serialized queue.
        unsafe {
            for index in 0..chain.count {
                write_volatile(descriptors.add(index), chain.descriptors[index]);
            }
        }

        let available = self.dma_virtual(1)?;
        let used = self.dma_virtual(2)?;
        let publication = self.queue.publish(0).map_err(|error| {
            self.failed = true;
            queue_error(error)
        })?;
        // SAFETY: The available ring page is exclusively owned by this device driver.
        unsafe {
            let ring_slot = available
                .add(4)
                .cast::<u16>()
                .add(usize::from(publication.slot));
            write_volatile(ring_slot, 0);
            write_volatile(available.cast::<u16>(), 1);
            fence(Ordering::Release);
            write_volatile(available.add(2).cast::<u16>(), publication.index);
        }
        fence(Ordering::SeqCst);
        if let Err(error) = self.notify_queue() {
            self.failed = true;
            return Err(error);
        }

        let mut polls = 0;
        loop {
            fence(Ordering::Acquire);
            // SAFETY: The device owns the used index and updates it with virtio ordering rules.
            let used_index = unsafe { read_volatile(used.add(2).cast::<u16>()) };
            if used_index != self.queue.last_used_index() {
                // SAFETY: The used entry is published before its index by the device.
                let used_id = unsafe {
                    read_volatile(used.add(4).cast::<u32>().add(
                        usize::from(self.queue.last_used_index()) % usize::from(self.queue_size)
                            * 2,
                    ))
                };
                if used_index.wrapping_sub(self.queue.last_used_index()) != 1 {
                    self.failed = true;
                    return Err(BlockError::Io);
                }
                let completed = match self.queue.complete(used_index, used_id) {
                    Ok(completed) => completed,
                    Err(error) => {
                        self.failed = true;
                        return Err(queue_error(error));
                    }
                };
                if !completed || used_id != 0 {
                    self.failed = true;
                    return Err(BlockError::Io);
                }
                // SAFETY: The device has completed the request before publishing its used entry.
                let status = unsafe { read_volatile(header.add(16)) };
                return if status == 0 {
                    Ok(())
                } else {
                    Err(BlockError::Io)
                };
            }
            polls += 1;
            if polls >= POLL_LIMIT {
                self.failed = true;
                return Err(BlockError::Timeout);
            }
            spin_loop();
        }
    }

    fn flush_device(&mut self) -> Result<(), BlockError> {
        if !self.supports_flush {
            return Err(BlockError::Unsupported);
        }
        self.submit(VIRTIO_BLK_T_FLUSH, 0, None)
    }

    fn notify_queue(&self) -> Result<(), BlockError> {
        let offset = u64::from(self.queue_notify_offset)
            .checked_mul(u64::from(self.info.notify_multiplier))
            .ok_or(BlockError::Io)?;
        let virtual_address = region_virtual(self.info.notify, offset, 2)?;
        // SAFETY: The capability range and queue notify offset were validated during setup.
        unsafe {
            write_volatile(virtual_address.cast::<u16>(), 0);
        }
        Ok(())
    }

    fn zero_dma_frames(&self) {
        for frame in self.frames {
            if let Some(address) = memory::paging::physical_to_virtual(frame) {
                // SAFETY: Every frame is exclusively owned and page-mapped through the HHDM.
                unsafe {
                    core::ptr::write_bytes(address as *mut u8, 0, PAGE_SIZE);
                }
            }
        }
    }

    fn dma_virtual(&self, index: usize) -> Result<*mut u8, BlockError> {
        let frame = *self.frames.get(index).ok_or(BlockError::Io)?;
        memory::paging::physical_to_virtual(frame)
            .map(|address| address as *mut u8)
            .ok_or(BlockError::Io)
    }

    fn read_common_u8(&self, offset: u64) -> u8 {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe { read_volatile(region_virtual(self.info.common, offset, 1).unwrap()) }
    }

    fn read_common_u16(&self, offset: u64) -> u16 {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe { read_volatile(region_virtual(self.info.common, offset, 2).unwrap().cast()) }
    }

    fn read_common_u32(&self, offset: u64) -> u32 {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe { read_volatile(region_virtual(self.info.common, offset, 4).unwrap().cast()) }
    }

    fn write_common_u8(&self, offset: u64, value: u8) {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe { write_volatile(region_virtual(self.info.common, offset, 1).unwrap(), value) }
    }

    fn write_common_u16(&self, offset: u64, value: u16) {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe {
            write_volatile(
                region_virtual(self.info.common, offset, 2).unwrap().cast(),
                value,
            )
        }
    }

    fn write_common_u32(&self, offset: u64, value: u32) {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe {
            write_volatile(
                region_virtual(self.info.common, offset, 4).unwrap().cast(),
                value,
            )
        }
    }

    fn write_common_u64(&self, offset: u64, value: u64) {
        // SAFETY: The common configuration register is within the validated BAR capability.
        unsafe {
            write_volatile(
                region_virtual(self.info.common, offset, 8).unwrap().cast(),
                value,
            )
        }
    }

    fn read_device_config_u64(&self, offset: u64) -> u64 {
        let address = region_virtual(self.info.device_config, offset, 8).unwrap();
        // SAFETY: The device config range has been validated and the value is read with volatile access.
        unsafe { read_volatile(address.cast()) }
    }

    fn reset(&self) -> Result<(), &'static str> {
        self.write_common_u8(20, 0);
        let mut polls = 0;
        while self.read_common_u8(20) != 0 && polls < POLL_LIMIT {
            polls += 1;
            spin_loop();
        }
        if self.read_common_u8(20) != 0 {
            return Err("Virtio device did not acknowledge reset");
        }
        Ok(())
    }
}

impl BlockDevice for VirtioBlockDevice {
    fn sector_size(&self) -> u32 {
        SECTOR_SIZE as u32
    }

    fn sector_count(&self) -> u64 {
        DEVICE
            .lock()
            .as_ref()
            .map_or(0, |device| device.capacity_sectors)
    }

    fn read_sectors(&self, lba: u64, count: usize, buf: &mut [u8]) -> Result<(), BlockError> {
        DEVICE
            .lock()
            .as_mut()
            .ok_or(BlockError::DeviceNotFound)?
            .read_or_write(false, lba, count, buf)
    }

    fn write_sectors(&self, lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
        let mut buffer = [0u8; PAGE_SIZE];
        if buf.len() > buffer.len() {
            return write_chunks_from_input(lba, count, buf);
        }
        buffer[..buf.len()].copy_from_slice(buf);
        DEVICE
            .lock()
            .as_mut()
            .ok_or(BlockError::DeviceNotFound)?
            .read_or_write(true, lba, count, &mut buffer[..buf.len()])
    }

    fn flush(&self) -> Result<(), BlockError> {
        DEVICE
            .lock()
            .as_mut()
            .ok_or(BlockError::DeviceNotFound)?
            .flush_device()
    }
}

fn write_chunks_from_input(lba: u64, count: usize, buf: &[u8]) -> Result<(), BlockError> {
    let expected_len = count
        .checked_mul(SECTOR_SIZE)
        .ok_or(BlockError::InvalidBuffer)?;
    if buf.len() != expected_len {
        return Err(BlockError::InvalidBuffer);
    }
    let mut device = DEVICE.lock();
    let device = device.as_mut().ok_or(BlockError::DeviceNotFound)?;
    let end = lba
        .checked_add(u64::try_from(count).map_err(|_| BlockError::OutOfBounds)?)
        .ok_or(BlockError::OutOfBounds)?;
    if end > device.capacity_sectors {
        return Err(BlockError::OutOfBounds);
    }
    for (index, chunk) in buf.chunks(PAGE_SIZE).enumerate() {
        let start = index * PAGE_SIZE;
        let sectors = chunk.len() / SECTOR_SIZE;
        let mut temporary = [0u8; PAGE_SIZE];
        temporary[..chunk.len()].copy_from_slice(chunk);
        device.read_or_write(
            true,
            lba + start as u64 / SECTOR_SIZE as u64,
            sectors,
            &mut temporary[..chunk.len()],
        )?;
    }
    Ok(())
}

pub(crate) fn initialize() -> Result<bool, &'static str> {
    let Some(info) = pci::virtio_blk_info() else {
        return Ok(false);
    };
    let device = VirtioBlk::initialize(info)?;
    let capacity = device.capacity_sectors;
    *DEVICE.lock() = Some(device);
    crate::serial::write_raw("Virtio block PCI: modern device configured, capacity ");
    crate::write_decimal(capacity);
    crate::serial::write_raw(" sectors\n");
    Ok(true)
}

pub(crate) fn device() -> VirtioBlockDevice {
    VirtioBlockDevice
}

pub(crate) fn is_initialized() -> bool {
    DEVICE.lock().is_some()
}

pub(crate) fn udinfs_partition() -> Result<PartitionSliceDevice<VirtioBlockDevice>, &'static str> {
    let device = device();
    let capacity = device.sector_count();
    let mut gpt_mbr = [0u8; SECTOR_SIZE];
    let mut gpt_header = [0u8; SECTOR_SIZE];
    device
        .read_sectors(0, 1, &mut gpt_mbr)
        .map_err(|_| "Virtio block could not read the protective MBR")?;
    device
        .read_sectors(1, 1, &mut gpt_header)
        .map_err(|_| "Virtio block could not read the GPT header")?;
    let entry_count = u32::from_le_bytes(
        gpt_header[80..84]
            .try_into()
            .map_err(|_| "GPT entry count field is truncated")?,
    );
    let entry_size = u32::from_le_bytes(
        gpt_header[84..88]
            .try_into()
            .map_err(|_| "GPT entry size field is truncated")?,
    );
    let entry_lba = u64::from_le_bytes(
        gpt_header[72..80]
            .try_into()
            .map_err(|_| "GPT entry LBA field is truncated")?,
    );
    let entry_bytes = usize::try_from(entry_count)
        .ok()
        .and_then(|count| {
            usize::try_from(entry_size)
                .ok()
                .and_then(|size| count.checked_mul(size))
        })
        .filter(|bytes| *bytes != 0 && *bytes <= 16 * 1024)
        .ok_or("GPT entry array exceeds the supported validation buffer")?;
    let entry_sectors = entry_bytes
        .checked_add(SECTOR_SIZE - 1)
        .map(|bytes| bytes / SECTOR_SIZE)
        .ok_or("GPT entry array length overflows")?;
    let read_bytes = entry_sectors
        .checked_mul(SECTOR_SIZE)
        .ok_or("GPT entry array read length overflows")?;
    let mut entries = [0u8; 16 * 1024];
    device
        .read_sectors(entry_lba, entry_sectors, &mut entries[..read_bytes])
        .map_err(|_| "Virtio block could not read the GPT entry array")?;
    let table =
        crate::storage::gpt::validate_gpt(&gpt_mbr, &gpt_header, &entries[..entry_bytes], capacity)
            .map_err(|_| "GPT disk image failed validation")?;
    let (_, partition) = table
        .find_type(&crate::storage::gpt::UDINFS_TYPE_GUID)
        .ok_or("GPT has no UdinFS partition")?;
    let partition_end = partition
        .last_lba
        .checked_add(1)
        .ok_or("UdinFS GPT partition end overflows")?;
    PartitionSliceDevice::new(device, partition.first_lba, partition_end)
        .map_err(|_| "UdinFS GPT partition range is invalid")
}

pub(crate) fn udinfs_partition_is_blank(
    partition: &impl BlockDevice,
) -> Result<bool, &'static str> {
    let partition_bytes = partition
        .sector_count()
        .checked_mul(u64::from(partition.sector_size()))
        .ok_or("UdinFS partition byte size overflows")?;
    if partition_bytes % udin_storage::BLOCK_SIZE as u64 != 0 {
        return Err("UdinFS partition is not aligned to filesystem blocks");
    }
    let block_count = partition_bytes / udin_storage::BLOCK_SIZE as u64;
    let mut block = [0; udin_storage::BLOCK_SIZE];
    for index in 0..block_count {
        partition
            .read_block(index, &mut block)
            .map_err(|_| "UdinFS blank-partition scan failed")?;
        if block.iter().any(|byte| *byte != 0) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn test_probe() -> Result<(), &'static str> {
    let slice = udinfs_partition()?;
    let original_available = unsafe { memory::available_pages() };

    if check_udinfs(&slice).is_err() {
        if !udinfs_partition_is_blank(&slice)? {
            return Err("UdinFS partition is nonempty but fails consistency checks");
        }
        format_udinfs(&slice, 128, *b"UDINOS-QEMU-TEST").map_err(|_| "UdinFS formatting failed")?;
    }

    {
        let mut fs = UdinFs::mount(&slice).map_err(|_| "UdinFS mount failed")?;
        fs.mkdir("/udinfs_probe")
            .map_err(|_| "UdinFS probe directory creation failed")?;
        fs.create_file("/udinfs_probe/persistence.bin")
            .map_err(|_| "UdinFS probe file creation failed")?;
        let mut pattern = [0u8; 10_321];
        for (index, byte) in pattern.iter_mut().enumerate() {
            *byte = (index.wrapping_mul(37).wrapping_add(11) % 251) as u8;
        }
        if fs
            .write_at("/udinfs_probe/persistence.bin", 0, &pattern)
            .map_err(|_| "UdinFS probe write failed")?
            != pattern.len()
        {
            return Err("UdinFS probe write was incomplete");
        }
        fs.unmount().map_err(|_| "UdinFS sync failed")?;
    }

    {
        let mut fs = UdinFs::mount(&slice).map_err(|_| "UdinFS remount failed")?;
        let mut readback = [0u8; 10_321];
        if fs
            .read_at("/udinfs_probe/persistence.bin", 0, &mut readback)
            .map_err(|_| "UdinFS remount read failed")?
            != readback.len()
        {
            return Err("UdinFS remount read was incomplete");
        }
        for (index, byte) in readback.iter().enumerate() {
            if *byte != (index.wrapping_mul(37).wrapping_add(11) % 251) as u8 {
                return Err("UdinFS persistence data mismatch");
            }
        }
        fs.unlink("/udinfs_probe/persistence.bin")
            .map_err(|_| "UdinFS probe file cleanup failed")?;
        fs.rmdir("/udinfs_probe")
            .map_err(|_| "UdinFS probe directory cleanup failed")?;
        fs.unmount().map_err(|_| "UdinFS cleanup sync failed")?;
    }

    check_udinfs(&slice).map_err(|_| "UdinFS post-probe consistency check failed")?;
    let mut beyond = [0u8; SECTOR_SIZE];
    if slice.read_sectors(slice.sector_count(), 1, &mut beyond) != Err(BlockError::OutOfBounds) {
        return Err("PartitionSliceDevice allowed an out-of-range read");
    }
    if slice.write_sectors(slice.sector_count(), 1, &beyond) != Err(BlockError::OutOfBounds) {
        return Err("PartitionSliceDevice allowed an out-of-range write");
    }
    if unsafe { memory::available_pages() } != original_available {
        return Err("Virtio storage probe leaked PMM frames");
    }
    Ok(())
}

fn allocate_dma_frames() -> Result<[u64; 5], &'static str> {
    let mut frames = [0u64; 5];
    let mut allocated = 0;
    while allocated < frames.len() {
        // SAFETY: PMM initialization completed; these frames remain owned by the virtio device.
        let Some(frame) = (unsafe { memory::allocate_frame() }) else {
            // SAFETY: Frames allocated above are not mapped by another owner.
            let mut rollback_failed = false;
            unsafe {
                for frame in frames[..allocated].iter().rev() {
                    if memory::free_frame(*frame).is_err() {
                        rollback_failed = true;
                    }
                }
            }
            if rollback_failed {
                return Err("PMM allocation failed and Virtio DMA rollback was incomplete");
            }
            return Err("PMM could not allocate Virtio DMA frames");
        };
        if memory::paging::physical_to_virtual(frame).is_none() {
            // SAFETY: The just-allocated frame is still exclusively owned here.
            let mut rollback_failed = false;
            unsafe {
                if memory::free_frame(frame).is_err() {
                    rollback_failed = true;
                }
                for frame in frames[..allocated].iter().rev() {
                    if memory::free_frame(*frame).is_err() {
                        rollback_failed = true;
                    }
                }
            }
            if rollback_failed {
                return Err("Virtio HHDM validation failed and DMA rollback was incomplete");
            }
            return Err("Virtio DMA frame is outside the HHDM");
        }
        frames[allocated] = frame;
        allocated += 1;
    }
    Ok(frames)
}

unsafe fn release_dma_frames(frames: [u64; 5]) -> Result<(), ()> {
    let mut failed = false;
    for frame in frames.into_iter().rev() {
        // SAFETY: Caller guarantees these DMA frames have been detached from the device.
        if unsafe { memory::free_frame(frame) }.is_err() {
            failed = true;
        }
    }
    if failed {
        Err(())
    } else {
        Ok(())
    }
}

fn region_virtual(
    region: VirtioPciRegion,
    offset: u64,
    width: usize,
) -> Result<*mut u8, BlockError> {
    let end = offset
        .checked_add(u64::try_from(width).map_err(|_| BlockError::Io)?)
        .ok_or(BlockError::Io)?;
    if end > u64::from(region.length) {
        return Err(BlockError::Io);
    }
    let virtual_address = region
        .virtual_address
        .checked_add(offset)
        .ok_or(BlockError::Io)?;
    Ok(virtual_address as *mut u8)
}

fn queue_error(error: QueueError) -> BlockError {
    match error {
        QueueError::InvalidSize
        | QueueError::InvalidHead
        | QueueError::InvalidUsedDelta
        | QueueError::UnexpectedUsedId => BlockError::Io,
    }
}

fn queue_error_message(_: QueueError) -> &'static str {
    "Virtio queue layout is invalid"
}
