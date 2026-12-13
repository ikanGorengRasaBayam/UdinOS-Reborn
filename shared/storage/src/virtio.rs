// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitQueueLayout {
    pub queue_size: u16,
    pub descriptor_bytes: usize,
    pub available_bytes: usize,
    pub used_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    InvalidSize,
    InvalidHead,
    InvalidUsedDelta,
    UnexpectedUsedId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueuePublication {
    pub slot: u16,
    pub index: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Descriptor {
    pub address: u64,
    pub length: u32,
    pub flags: u16,
    pub next: u16,
}

pub const DESC_F_NEXT: u16 = 1;
pub const DESC_F_WRITE: u16 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestDescriptors {
    pub descriptors: [Descriptor; 3],
    pub count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SplitQueueState {
    layout: SplitQueueLayout,
    available_index: u16,
    last_used_index: u16,
}

impl SplitQueueLayout {
    pub fn new(queue_size: u16, page_size: usize) -> Result<Self, QueueError> {
        if queue_size == 0 || !queue_size.is_power_of_two() {
            return Err(QueueError::InvalidSize);
        }
        let queue_size = usize::from(queue_size);
        let descriptor_bytes = queue_size.checked_mul(16).ok_or(QueueError::InvalidSize)?;
        let available_bytes = 6usize
            .checked_add(queue_size.checked_mul(2).ok_or(QueueError::InvalidSize)?)
            .ok_or(QueueError::InvalidSize)?;
        let used_bytes = 6usize
            .checked_add(queue_size.checked_mul(8).ok_or(QueueError::InvalidSize)?)
            .ok_or(QueueError::InvalidSize)?;
        if descriptor_bytes > page_size || available_bytes > page_size || used_bytes > page_size {
            return Err(QueueError::InvalidSize);
        }
        Ok(Self {
            queue_size: queue_size as u16,
            descriptor_bytes,
            available_bytes,
            used_bytes,
        })
    }
}

impl SplitQueueState {
    pub fn new(layout: SplitQueueLayout) -> Self {
        Self {
            layout,
            available_index: 0,
            last_used_index: 0,
        }
    }

    pub fn publish(&mut self, head: u16) -> Result<QueuePublication, QueueError> {
        if head >= self.layout.queue_size {
            return Err(QueueError::InvalidHead);
        }
        let publication = QueuePublication {
            slot: self.available_index % self.layout.queue_size,
            index: self.available_index.wrapping_add(1),
        };
        self.available_index = publication.index;
        Ok(publication)
    }

    pub fn complete(&mut self, used_index: u16, used_id: u32) -> Result<bool, QueueError> {
        let completed = used_index.wrapping_sub(self.last_used_index);
        if completed > u16::from(self.layout.queue_size) {
            return Err(QueueError::InvalidUsedDelta);
        }
        if completed == 0 {
            return Ok(false);
        }
        if used_id >= u32::from(self.layout.queue_size) {
            return Err(QueueError::UnexpectedUsedId);
        }
        self.last_used_index = self.last_used_index.wrapping_add(1);
        Ok(true)
    }

    pub fn available_index(&self) -> u16 {
        self.available_index
    }

    pub fn last_used_index(&self) -> u16 {
        self.last_used_index
    }
}

pub fn request_descriptors(
    header_address: u64,
    data_address: Option<u64>,
    data_length: usize,
    status_address: u64,
    device_writes_data: bool,
) -> Result<RequestDescriptors, QueueError> {
    if data_address.is_some() != (data_length != 0) {
        return Err(QueueError::InvalidSize);
    }
    let data_length = u32::try_from(data_length).map_err(|_| QueueError::InvalidSize)?;
    let first = Descriptor {
        address: header_address,
        length: 16,
        flags: DESC_F_NEXT,
        next: 1,
    };
    match data_address {
        Some(data_address) => Ok(RequestDescriptors {
            descriptors: [
                first,
                Descriptor {
                    address: data_address,
                    length: data_length,
                    flags: DESC_F_NEXT | if device_writes_data { DESC_F_WRITE } else { 0 },
                    next: 2,
                },
                Descriptor {
                    address: status_address,
                    length: 1,
                    flags: DESC_F_WRITE,
                    next: 0,
                },
            ],
            count: 3,
        }),
        None => Ok(RequestDescriptors {
            descriptors: [
                first,
                Descriptor {
                    address: status_address,
                    length: 1,
                    flags: DESC_F_WRITE,
                    next: 0,
                },
                Descriptor::default(),
            ],
            count: 2,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_split_queue_regions_and_checks_page_limit() {
        assert_eq!(
            SplitQueueLayout::new(8, 4096),
            Ok(SplitQueueLayout {
                queue_size: 8,
                descriptor_bytes: 128,
                available_bytes: 22,
                used_bytes: 70,
            })
        );
        assert_eq!(
            SplitQueueLayout::new(512, 4096),
            Err(QueueError::InvalidSize)
        );
        assert_eq!(SplitQueueLayout::new(3, 4096), Err(QueueError::InvalidSize));
    }

    #[test]
    fn queue_publication_wraps_indices_and_rejects_bad_completion() {
        let layout = SplitQueueLayout::new(8, 4096).unwrap();
        let mut queue = SplitQueueState::new(layout);
        for expected in 0..=u16::MAX {
            let publication = queue.publish(0).unwrap();
            assert_eq!(publication.index, expected.wrapping_add(1));
            assert_eq!(publication.slot, expected % 8);
        }
        assert_eq!(queue.available_index(), 0);
        assert_eq!(queue.complete(1, 0), Ok(true));
        assert_eq!(queue.complete(1, 0), Ok(false));
        assert_eq!(queue.complete(2, 8), Err(QueueError::UnexpectedUsedId));
        assert_eq!(queue.publish(8), Err(QueueError::InvalidHead));
    }

    #[test]
    fn request_descriptor_chain_sets_dma_directions_and_flush_shape() {
        assert_eq!(core::mem::size_of::<Descriptor>(), 16);
        let read = request_descriptors(0x1000, Some(0x2000), 1024, 0x3000, true).unwrap();
        assert_eq!(read.count, 3);
        assert_eq!(read.descriptors[1].flags, DESC_F_NEXT | DESC_F_WRITE);
        assert_eq!(read.descriptors[2].address, 0x3000);
        let write = request_descriptors(0x1000, Some(0x2000), 512, 0x3000, false).unwrap();
        assert_eq!(write.descriptors[1].flags, DESC_F_NEXT);
        let flush = request_descriptors(0x1000, None, 0, 0x1010, false).unwrap();
        assert_eq!(flush.count, 2);
        assert_eq!(flush.descriptors[1].flags, DESC_F_WRITE);
        assert_eq!(
            request_descriptors(0x1000, None, 512, 0x1010, false),
            Err(QueueError::InvalidSize)
        );
    }
}
