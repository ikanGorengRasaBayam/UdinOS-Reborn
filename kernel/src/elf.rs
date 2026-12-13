// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::memory::{
    address_space::UserAddressSpace,
    paging::{PageFlags, PagingError},
};
use alloc::string::String;
use alloc::vec;
use udin_elf::{
    ElfLoadFailure, ElfLoadTarget, ElfPage, ElfPageFlags, ElfPageFlags as PagePermission, PAGE_SIZE,
};

pub(crate) mod test_images;

const USER_STACK_LOW: u64 = 0x0000_7fff_fffc_0000;
const USER_STACK_PAGE_COUNT: u64 = 3;

#[derive(Debug)]
pub(crate) enum ElfLoadError {
    InvalidElf(udin_elf::ElfError),
    InvalidSegmentAlignment,
    Paging(PagingError),
    Rollback(PagingError, PagingError),
    InitialStack(udin_elf::InitialStackError),
    Vfs(udin_vfs::VfsError),
}

impl ElfLoadError {
    pub(crate) fn description(&self) -> &'static str {
        match self {
            Self::InvalidElf(udin_elf::ElfError::FileTooShort) => "ELF file is truncated",
            Self::InvalidElf(udin_elf::ElfError::InvalidHeader) => "ELF header is invalid",
            Self::InvalidElf(udin_elf::ElfError::InvalidProgramHeaderTable) => {
                "ELF program-header table is invalid"
            }
            Self::InvalidElf(udin_elf::ElfError::InvalidSegmentFileRange) => {
                "ELF segment file range is invalid"
            }
            Self::InvalidElf(udin_elf::ElfError::InvalidSegmentSize) => {
                "ELF segment size is invalid"
            }
            Self::InvalidElf(udin_elf::ElfError::InvalidSegmentFlags) => {
                "ELF segment flags are invalid"
            }
            Self::InvalidElf(udin_elf::ElfError::InvalidSegmentAlignment) => {
                "ELF segment alignment is invalid"
            }
            Self::InvalidElf(udin_elf::ElfError::InvalidSegmentAddress) => {
                "ELF segment address overflows"
            }
            Self::InvalidElf(udin_elf::ElfError::SegmentOutsideUserSpace) => {
                "ELF segment is outside user space"
            }
            Self::InvalidElf(udin_elf::ElfError::SegmentOverlap) => "ELF segments overlap",
            Self::InvalidElf(udin_elf::ElfError::WritableExecutableSegment) => {
                "ELF segment is writable and executable"
            }
            Self::InvalidElf(udin_elf::ElfError::EntryNotExecutable) => {
                "ELF entry is not executable"
            }
            Self::InvalidElf(udin_elf::ElfError::TooManySegments) => "ELF has too many segments",
            Self::InvalidSegmentAlignment => "ELF segment is not page-aligned",
            Self::Paging(PagingError::OutOfMemory) => "ELF mapping ran out of PMM frames",
            Self::Paging(_) => "ELF mapping failed",
            Self::Rollback(PagingError::OutOfMemory, _) => {
                "ELF mapping ran out of frames and rollback failed"
            }
            Self::Rollback(_, PagingError::OutOfMemory) => {
                "ELF mapping failed and rollback ran out of frames"
            }
            Self::Rollback(_, _) => "ELF mapping and rollback failed",
            Self::InitialStack(error) => match error {
                udin_elf::InitialStackError::TooManyArguments => {
                    "ELF initial stack has too many arguments or environment entries"
                }
                udin_elf::InitialStackError::StringTooLong => {
                    "ELF initial stack argument or environment string is too long"
                }
                udin_elf::InitialStackError::EmbeddedNul => {
                    "ELF initial stack string contains an embedded NUL"
                }
                udin_elf::InitialStackError::InsufficientSpace => {
                    "ELF initial argument/environment stack is too large"
                }
                udin_elf::InitialStackError::InvalidBase => "ELF initial stack address is invalid",
            },
            Self::Vfs(_) => "could not read executable from VFS",
        }
    }
}

pub(crate) struct LoadedUserImage {
    pub(crate) address_space: UserAddressSpace,
    pub(crate) entry: u64,
    pub(crate) stack_top: u64,
}

struct KernelElfTarget {
    address_space: Option<UserAddressSpace>,
}

impl KernelElfTarget {
    fn new(address_space: UserAddressSpace) -> Self {
        Self {
            address_space: Some(address_space),
        }
    }

    fn take_address_space(&mut self) -> Option<UserAddressSpace> {
        self.address_space.take()
    }
}

impl ElfLoadTarget for KernelElfTarget {
    type Error = PagingError;

    fn map_page(&mut self, page: ElfPage) -> Result<(), Self::Error> {
        let flags = match page.flags {
            PagePermission::ReadOnly => PageFlags::USER,
            PagePermission::ReadExecute => PageFlags::USER,
            PagePermission::ReadWrite => PageFlags::USER.union(PageFlags::WRITABLE),
        };
        let flags = if matches!(page.flags, ElfPageFlags::ReadExecute) {
            flags
        } else if crate::memory::paging::nx_enabled() {
            flags.union(PageFlags::NO_EXECUTE)
        } else {
            flags
        };
        self.address_space
            .as_mut()
            .ok_or(PagingError::AddressSpaceActive)?
            .map_page(page.address, flags)
            .map(|_| ())
    }

    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Self::Error> {
        self.address_space
            .as_mut()
            .ok_or(PagingError::AddressSpaceActive)?
            .write(address, bytes)
    }

    fn rollback(&mut self) -> Result<(), Self::Error> {
        let address_space = self
            .address_space
            .take()
            .ok_or(PagingError::AddressSpaceActive)?;
        address_space.destroy()
    }
}

pub(crate) fn load(bytes: &[u8]) -> Result<LoadedUserImage, ElfLoadError> {
    load_with_arguments(bytes, &[], &[])
}

pub(crate) fn load_from_vfs(
    path: &str,
    argv: &[String],
    envp: &[String],
) -> Result<LoadedUserImage, ElfLoadError> {
    const MAX_EXECUTABLE_BYTES: usize = 2 * 1024 * 1024;
    let bytes = crate::vfs::read_file(path, MAX_EXECUTABLE_BYTES).map_err(ElfLoadError::Vfs)?;
    let argv: alloc::vec::Vec<&str> = argv.iter().map(String::as_str).collect();
    let envp: alloc::vec::Vec<&str> = envp.iter().map(String::as_str).collect();
    load_with_arguments(&bytes, &argv, &envp)
}

fn load_with_arguments(
    bytes: &[u8],
    argv: &[&str],
    envp: &[&str],
) -> Result<LoadedUserImage, ElfLoadError> {
    let address_space = UserAddressSpace::create().map_err(ElfLoadError::Paging)?;
    let mut target = KernelElfTarget::new(address_space);
    let image = udin_elf::load_with(bytes, &mut target).map_err(|failure| match failure {
        ElfLoadFailure::InvalidElf(error) => ElfLoadError::InvalidElf(error),
        ElfLoadFailure::InvalidSegmentAlignment => ElfLoadError::InvalidSegmentAlignment,
        ElfLoadFailure::Operation(error) => ElfLoadError::Paging(error),
        ElfLoadFailure::Rollback(operation, rollback) => {
            ElfLoadError::Rollback(operation, rollback)
        }
    })?;
    let address_space = target
        .take_address_space()
        .ok_or(ElfLoadError::Paging(PagingError::AddressSpaceActive))?;
    let mut address_space = address_space;
    let mut stack_flags = PageFlags::USER.union(PageFlags::WRITABLE);
    if crate::memory::paging::nx_enabled() {
        stack_flags = stack_flags.union(PageFlags::NO_EXECUTE);
    }
    for page in 0..USER_STACK_PAGE_COUNT {
        if let Err(error) = address_space.map_page(USER_STACK_LOW + page * PAGE_SIZE, stack_flags) {
            return match address_space.destroy() {
                Ok(()) => Err(ElfLoadError::Paging(error)),
                Err(rollback_error) => Err(ElfLoadError::Rollback(error, rollback_error)),
            };
        }
    }
    let mut stack = vec![0; (USER_STACK_PAGE_COUNT * PAGE_SIZE) as usize];
    let initial_stack = match udin_elf::build_initial_stack(&mut stack, USER_STACK_LOW, argv, envp)
    {
        Ok(pointer) => pointer,
        Err(error) => {
            return match address_space.destroy() {
                Ok(()) => Err(ElfLoadError::InitialStack(error)),
                Err(rollback_error) => Err(ElfLoadError::Rollback(
                    PagingError::AddressSpaceActive,
                    rollback_error,
                )),
            };
        }
    };
    if let Err(error) = address_space.write(USER_STACK_LOW, &stack) {
        return match address_space.destroy() {
            Ok(()) => Err(ElfLoadError::Paging(error)),
            Err(rollback_error) => Err(ElfLoadError::Rollback(error, rollback_error)),
        };
    }
    Ok(LoadedUserImage {
        address_space,
        entry: image.entry,
        stack_top: initial_stack,
    })
}
