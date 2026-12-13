// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use super::paging::{self, PageFlags, PagingError, PAGE_SIZE};
use udin_udinsys::{
    UserAddressSpaceMetadata, UserPageMapping, VirtualMemoryArea, VmaError, PROT_EXEC, PROT_WRITE,
};

pub(crate) enum AddressSpace {
    Kernel(u64),
    User(UserAddressSpace),
}

impl AddressSpace {
    pub(crate) const fn kernel(root: u64) -> Self {
        Self::Kernel(root)
    }

    pub(crate) fn root(&self) -> u64 {
        match self {
            Self::Kernel(root) => *root,
            Self::User(user) => user.root(),
        }
    }

    pub(crate) fn destroy(self) -> Result<(), PagingError> {
        match self {
            Self::Kernel(_) => Ok(()),
            Self::User(user) => user.destroy(),
        }
    }

    pub(crate) fn mmap(
        &mut self,
        hint: u64,
        length: u64,
        prot: u32,
        flags: u32,
    ) -> Result<u64, PagingError> {
        match self {
            Self::Kernel(_) => Err(PagingError::InvalidUserMapping),
            Self::User(user) => user.mmap(hint, length, prot, flags),
        }
    }

    pub(crate) fn munmap(&mut self, start: u64, length: u64) -> Result<(), PagingError> {
        match self {
            Self::Kernel(_) => Err(PagingError::InvalidUserMapping),
            Self::User(user) => user.munmap(start, length),
        }
    }
}

pub(crate) struct UserAddressSpace {
    metadata: UserAddressSpaceMetadata,
}

impl UserAddressSpace {
    pub(crate) fn create() -> Result<Self, PagingError> {
        // SAFETY: User roots are allocated on the BSP after VMM/PMM setup and
        // are independently owned until explicit destruction.
        let root = unsafe { paging::create_user_root() }?;
        Ok(Self {
            metadata: UserAddressSpaceMetadata::new(root),
        })
    }

    pub(crate) fn root(&self) -> u64 {
        self.metadata.root_frame()
    }

    pub(crate) fn mmap(
        &mut self,
        hint: u64,
        length: u64,
        prot: u32,
        flags: u32,
    ) -> Result<u64, PagingError> {
        if length == 0 || length & (PAGE_SIZE - 1) != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        let start = if hint == 0 {
            self.find_free_region(length)?
        } else {
            if hint & (PAGE_SIZE - 1) != 0 {
                return Err(PagingError::UnalignedAddress);
            }
            hint
        };
        let vma = VirtualMemoryArea {
            start,
            length,
            prot,
            flags,
        };
        self.metadata
            .reserve_vma(vma)
            .map_err(|error| match error {
                VmaError::Overlap => PagingError::AlreadyMapped,
                VmaError::Capacity => PagingError::OutOfMemory,
                _ => PagingError::InvalidUserMapping,
            })?;
        if self.region_is_mapped(start, length) {
            self.metadata.remove_vma(start, length).ok();
            return Err(PagingError::AlreadyMapped);
        }

        let page_count = length / PAGE_SIZE;
        let mut flags = if prot & PROT_WRITE != 0 {
            PageFlags::USER.union(PageFlags::WRITABLE)
        } else {
            PageFlags::USER
        };
        if prot & PROT_EXEC == 0 && paging::nx_enabled() {
            flags = flags.union(PageFlags::NO_EXECUTE);
        }
        for page in 0..page_count {
            let address = start + page * PAGE_SIZE;
            if let Err(error) = self.map_page(address, flags) {
                for mapped_page in 0..page {
                    self.rollback_mapped_page(start + mapped_page * PAGE_SIZE);
                }
                self.metadata.remove_vma(start, length).ok();
                return Err(error);
            }
        }
        Ok(start)
    }

    pub(crate) fn munmap(&mut self, start: u64, length: u64) -> Result<(), PagingError> {
        if start & (PAGE_SIZE - 1) != 0 || length == 0 || length & (PAGE_SIZE - 1) != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        let vma = self
            .metadata
            .remove_vma(start, length)
            .map_err(|_| PagingError::NotMapped)?;
        for page in 0..vma.length / PAGE_SIZE {
            self.rollback_mapped_page(vma.start + page * PAGE_SIZE);
        }
        Ok(())
    }

    fn find_free_region(&self, length: u64) -> Result<u64, PagingError> {
        let mut start = 0x0000_1000_0000;
        while start < udin_udinsys::USER_ADDRESS_MAX {
            let end = start
                .checked_add(length)
                .ok_or(PagingError::NonCanonicalAddress)?;
            if end > udin_udinsys::USER_ADDRESS_MAX + 1 {
                return Err(PagingError::NonCanonicalAddress);
            }
            let overlaps_mapping = self.metadata.mappings().iter().any(|mapping| {
                mapping.virtual_address < end && start < mapping.virtual_address + PAGE_SIZE
            });
            let overlaps_vma = self.metadata.vmas().iter().any(|vma| {
                let vma_end = vma.start + vma.length;
                start < vma_end && vma.start < end
            });
            if !overlaps_mapping && !overlaps_vma {
                return Ok(start);
            }
            start = start
                .checked_add(PAGE_SIZE)
                .ok_or(PagingError::NonCanonicalAddress)?;
        }
        Err(PagingError::OutOfMemory)
    }

    fn region_is_mapped(&self, start: u64, length: u64) -> bool {
        let end = start + length;
        self.metadata.mappings().iter().any(|mapping| {
            mapping.virtual_address < end && start < mapping.virtual_address + PAGE_SIZE
        })
    }

    fn rollback_mapped_page(&mut self, address: u64) {
        let mapping = unsafe { paging::unmap_user_page(self.root(), address) }
            .unwrap_or_else(|_| crate::scheduler::scheduler_fatal("mmap rollback unmap failed"));
        let metadata = self
            .metadata
            .remove_mapping(address)
            .unwrap_or_else(|| crate::scheduler::scheduler_fatal("mmap rollback metadata missing"));
        if metadata.physical_address != mapping.physical_address {
            crate::scheduler::scheduler_fatal("mmap rollback frame mismatch");
        }
        unsafe { crate::memory::free_frame(mapping.physical_address) }.unwrap_or_else(|_| {
            crate::scheduler::scheduler_fatal("mmap rollback frame release failed")
        });
    }

    pub(crate) fn map_page(
        &mut self,
        virtual_address: u64,
        flags: PageFlags,
    ) -> Result<u64, PagingError> {
        if virtual_address & (PAGE_SIZE - 1) != 0 {
            return Err(PagingError::UnalignedAddress);
        }
        self.metadata
            .try_reserve_mapping()
            .map_err(|_| PagingError::OutOfMemory)?;
        // SAFETY: The caller owns the returned frame until the mapping has
        // been installed in this address space.
        let frame = unsafe { crate::memory::allocate_frame() }.ok_or(PagingError::OutOfMemory)?;
        let Some(frame_address) = paging::physical_to_virtual(frame) else {
            // SAFETY: The unreferenced frame is still owned by this operation.
            unsafe { crate::memory::free_frame(frame) }
                .map_err(|_| PagingError::AllocatorFailure)?;
            return Err(PagingError::PhysicalAddressOutOfRange);
        };
        // SAFETY: The PMM frame is exclusively owned and reached through the
        // HHDM; clearing prevents exposure of data from its previous owner.
        unsafe {
            core::ptr::write_bytes(frame_address as *mut u8, 0, PAGE_SIZE as usize);
        }
        // SAFETY: This address space owns its root and the allocated frame.
        if let Err(error) =
            unsafe { paging::map_user_page(self.root(), virtual_address, frame, flags) }
        {
            // SAFETY: The mapping failed, so the frame remains detached.
            unsafe { crate::memory::free_frame(frame) }
                .map_err(|_| PagingError::AllocatorFailure)?;
            return Err(error);
        }
        if self
            .metadata
            .record_mapping(UserPageMapping {
                virtual_address,
                physical_address: frame,
            })
            .is_err()
        {
            // Capacity was reserved before mapping; this branch is a defensive
            // rollback for a violated metadata invariant.
            // SAFETY: The page is owned by this address space and not active.
            let mapping = unsafe { paging::unmap_user_page(self.root(), virtual_address) }?;
            if mapping.physical_address != frame {
                return Err(PagingError::VerificationFailed);
            }
            // SAFETY: The mapping is detached and the frame is no longer used.
            unsafe { crate::memory::free_frame(frame) }
                .map_err(|_| PagingError::AllocatorFailure)?;
            return Err(PagingError::VerificationFailed);
        }
        Ok(frame)
    }

    pub(crate) fn write(&self, virtual_address: u64, bytes: &[u8]) -> Result<(), PagingError> {
        if !udin_udinsys::is_user_range(virtual_address, bytes.len() as u64) {
            return Err(PagingError::NonCanonicalAddress);
        }
        let mut copied = 0usize;
        while copied < bytes.len() {
            let address = virtual_address + copied as u64;
            let page = address & !(PAGE_SIZE - 1);
            let mapping = self
                .metadata
                .mappings()
                .iter()
                .find(|mapping| mapping.virtual_address == page)
                .ok_or(PagingError::NotMapped)?;
            let offset = (address - page) as usize;
            let chunk = (PAGE_SIZE as usize - offset).min(bytes.len() - copied);
            let physical = mapping.physical_address + offset as u64;
            let destination = paging::physical_to_virtual(physical)
                .ok_or(PagingError::PhysicalAddressOutOfRange)?
                as *mut u8;
            // SAFETY: The tracked frame remains allocated and is addressable
            // through the active HHDM; the source/destination chunks do not overlap.
            unsafe {
                core::ptr::copy_nonoverlapping(bytes.as_ptr().add(copied), destination, chunk);
            }
            copied += chunk;
        }
        Ok(())
    }

    pub(crate) fn destroy(self) -> Result<(), PagingError> {
        let root = self.root();
        self.metadata.destroy_with(
            |mapping| {
                // SAFETY: The scheduler has switched to a different root and
                // this user process has no remaining threads.
                let unmapped = unsafe { paging::unmap_user_page(root, mapping.virtual_address) }?;
                if unmapped.physical_address != mapping.physical_address {
                    return Err(PagingError::VerificationFailed);
                }
                // SAFETY: The mapping has been detached and its owned frame is idle.
                unsafe { crate::memory::free_frame(unmapped.physical_address) }
                    .map_err(|_| PagingError::AllocatorFailure)
            },
            |root| {
                // SAFETY: All tracked user leaves are gone and the root is inactive.
                unsafe { paging::destroy_user_root(root) }
            },
        )
    }
}
