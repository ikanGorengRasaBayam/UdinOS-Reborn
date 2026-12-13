// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

extern crate alloc;

pub const ELF64_HEADER_SIZE: usize = 64;
pub const ELF64_PROGRAM_HEADER_SIZE: usize = 56;
pub const ELFCLASS64: u8 = 2;
pub const ELFDATA2LSB: u8 = 1;
pub const ET_EXEC: u16 = 2;
pub const EM_X86_64: u16 = 62;
pub const PT_LOAD: u32 = 1;
pub const PF_X: u32 = 1;
pub const PF_W: u32 = 2;
pub const PF_R: u32 = 4;
pub const USER_SPACE_END: u64 = 0x0000_8000_0000_0000;
pub const MAX_LOAD_SEGMENTS: usize = 16;
pub const PAGE_SIZE: u64 = 4096;
pub const MAX_ARGS: usize = 32;
pub const MAX_ARG_LEN: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InitialStackError {
    TooManyArguments,
    StringTooLong,
    EmbeddedNul,
    InsufficientSpace,
    InvalidBase,
}

pub fn build_initial_stack(
    stack: &mut [u8],
    stack_base: u64,
    argv: &[&str],
    envp: &[&str],
) -> Result<u64, InitialStackError> {
    if argv.len() > MAX_ARGS || envp.len() > MAX_ARGS {
        return Err(InitialStackError::TooManyArguments);
    }
    let stack_end = stack_base
        .checked_add(stack.len() as u64)
        .ok_or(InitialStackError::InvalidBase)?;
    if stack_end >= USER_SPACE_END || stack_base & (PAGE_SIZE - 1) != 0 {
        return Err(InitialStackError::InvalidBase);
    }

    let mut cursor = stack.len();
    let mut argv_addresses = [0u64; MAX_ARGS];
    let mut env_addresses = [0u64; MAX_ARGS];

    for (index, value) in envp.iter().enumerate().rev() {
        env_addresses[index] = push_stack_string(stack, &mut cursor, stack_base, value)?;
    }
    for (index, value) in argv.iter().enumerate().rev() {
        argv_addresses[index] = push_stack_string(stack, &mut cursor, stack_base, value)?;
    }

    cursor &= !0xf;
    let words = argv
        .len()
        .checked_add(envp.len())
        .and_then(|count| count.checked_add(3))
        .ok_or(InitialStackError::InsufficientSpace)?;
    let table_bytes = words
        .checked_mul(core::mem::size_of::<u64>())
        .ok_or(InitialStackError::InsufficientSpace)?;
    let rsp_offset = cursor
        .checked_sub(table_bytes)
        .ok_or(InitialStackError::InsufficientSpace)?;
    let aligned_rsp = rsp_offset & !0xf;
    if aligned_rsp > rsp_offset {
        return Err(InitialStackError::InsufficientSpace);
    }
    let mut write_offset = aligned_rsp;
    write_stack_word(stack, &mut write_offset, argv.len() as u64)?;
    for address in argv_addresses.iter().take(argv.len()) {
        write_stack_word(stack, &mut write_offset, *address)?;
    }
    write_stack_word(stack, &mut write_offset, 0)?;
    for address in env_addresses.iter().take(envp.len()) {
        write_stack_word(stack, &mut write_offset, *address)?;
    }
    write_stack_word(stack, &mut write_offset, 0)?;
    if write_offset > cursor || (stack_base + aligned_rsp as u64) & 0xf != 0 {
        return Err(InitialStackError::InsufficientSpace);
    }
    Ok(stack_base + aligned_rsp as u64)
}

fn push_stack_string(
    stack: &mut [u8],
    cursor: &mut usize,
    stack_base: u64,
    value: &str,
) -> Result<u64, InitialStackError> {
    if value.len() > MAX_ARG_LEN {
        return Err(InitialStackError::StringTooLong);
    }
    if value.as_bytes().contains(&0) {
        return Err(InitialStackError::EmbeddedNul);
    }
    let bytes = value
        .len()
        .checked_add(1)
        .ok_or(InitialStackError::InsufficientSpace)?;
    *cursor = cursor
        .checked_sub(bytes)
        .ok_or(InitialStackError::InsufficientSpace)?;
    let end = cursor
        .checked_add(bytes)
        .ok_or(InitialStackError::InsufficientSpace)?;
    let destination = stack
        .get_mut(*cursor..end)
        .ok_or(InitialStackError::InsufficientSpace)?;
    destination[..value.len()].copy_from_slice(value.as_bytes());
    destination[value.len()] = 0;
    stack_base
        .checked_add(*cursor as u64)
        .ok_or(InitialStackError::InvalidBase)
}

fn write_stack_word(
    stack: &mut [u8],
    cursor: &mut usize,
    value: u64,
) -> Result<(), InitialStackError> {
    let end = cursor
        .checked_add(core::mem::size_of::<u64>())
        .ok_or(InitialStackError::InsufficientSpace)?;
    let destination = stack
        .get_mut(*cursor..end)
        .ok_or(InitialStackError::InsufficientSpace)?;
    destination.copy_from_slice(&value.to_le_bytes());
    *cursor = end;
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    FileTooShort,
    InvalidHeader,
    InvalidProgramHeaderTable,
    InvalidSegmentFileRange,
    InvalidSegmentSize,
    InvalidSegmentFlags,
    InvalidSegmentAlignment,
    InvalidSegmentAddress,
    SegmentOutsideUserSpace,
    SegmentOverlap,
    WritableExecutableSegment,
    EntryNotExecutable,
    TooManySegments,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadSegment {
    pub file_offset: u64,
    pub virtual_address: u64,
    pub file_size: u64,
    pub memory_size: u64,
    pub flags: u32,
    pub align: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElfImage {
    pub entry: u64,
    pub segments: [Option<LoadSegment>; MAX_LOAD_SEGMENTS],
    pub segment_count: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfPageFlags {
    ReadOnly,
    ReadExecute,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ElfPage {
    pub address: u64,
    pub flags: ElfPageFlags,
}

pub trait ElfLoadTarget {
    type Error;

    fn map_page(&mut self, page: ElfPage) -> Result<(), Self::Error>;
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Self::Error>;
    fn rollback(&mut self) -> Result<(), Self::Error>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfLoadFailure<E> {
    InvalidElf(ElfError),
    InvalidSegmentAlignment,
    Operation(E),
    Rollback(E, E),
}

impl ElfImage {
    pub fn parse(bytes: &[u8]) -> Result<Self, ElfError> {
        if bytes.len() < ELF64_HEADER_SIZE {
            return Err(ElfError::FileTooShort);
        }

        let ident = &bytes[..16];
        if ident[..4] != [0x7f, b'E', b'L', b'F']
            || ident[4] != ELFCLASS64
            || ident[5] != ELFDATA2LSB
            || ident[6] != 1
        {
            return Err(ElfError::InvalidHeader);
        }
        let typ = read_u16(bytes, 16)?;
        let machine = read_u16(bytes, 18)?;
        let version = read_u32(bytes, 20)?;
        let entry = read_u64(bytes, 24)?;
        let program_header_offset = read_u64(bytes, 32)?;
        let program_header_entry_size = read_u16(bytes, 54)?;
        let program_header_count = read_u16(bytes, 56)?;
        if typ != ET_EXEC
            || machine != EM_X86_64
            || version != 1
            || program_header_entry_size as usize != ELF64_PROGRAM_HEADER_SIZE
            || program_header_count == 0
        {
            return Err(ElfError::InvalidHeader);
        }

        let table_size = (program_header_count as usize)
            .checked_mul(ELF64_PROGRAM_HEADER_SIZE)
            .ok_or(ElfError::InvalidProgramHeaderTable)?;
        let table_end = (program_header_offset as usize)
            .checked_add(table_size)
            .ok_or(ElfError::InvalidProgramHeaderTable)?;
        if table_end > bytes.len() {
            return Err(ElfError::InvalidProgramHeaderTable);
        }

        let mut segments: [Option<LoadSegment>; MAX_LOAD_SEGMENTS] = [None; MAX_LOAD_SEGMENTS];
        let mut segment_count = 0usize;
        let mut entry_is_executable = false;
        for index in 0..program_header_count as usize {
            let offset = (program_header_offset as usize)
                .checked_add(index * ELF64_PROGRAM_HEADER_SIZE)
                .ok_or(ElfError::InvalidProgramHeaderTable)?;
            let segment_type = read_u32(bytes, offset)?;
            if segment_type != PT_LOAD {
                continue;
            }
            if segment_count == MAX_LOAD_SEGMENTS {
                return Err(ElfError::TooManySegments);
            }
            let flags = read_u32(bytes, offset + 4)?;
            let file_offset = read_u64(bytes, offset + 8)?;
            let virtual_address = read_u64(bytes, offset + 16)?;
            let file_size = read_u64(bytes, offset + 32)?;
            let memory_size = read_u64(bytes, offset + 40)?;
            let align = read_u64(bytes, offset + 48)?;
            let file_end = file_offset
                .checked_add(file_size)
                .ok_or(ElfError::InvalidSegmentFileRange)?;
            let memory_end = virtual_address
                .checked_add(memory_size)
                .ok_or(ElfError::InvalidSegmentAddress)?;
            if file_end > bytes.len() as u64 {
                return Err(ElfError::InvalidSegmentFileRange);
            }
            if file_size > memory_size || memory_size == 0 {
                return Err(ElfError::InvalidSegmentSize);
            }
            if flags & PF_R == 0 || flags & !(PF_R | PF_W | PF_X) != 0 {
                return Err(ElfError::InvalidSegmentFlags);
            }
            if align > 1
                && (!align.is_power_of_two() || virtual_address % align != file_offset % align)
            {
                return Err(ElfError::InvalidSegmentAlignment);
            }
            if virtual_address >= USER_SPACE_END || memory_end > USER_SPACE_END {
                return Err(ElfError::SegmentOutsideUserSpace);
            }
            if flags & PF_W != 0 && flags & PF_X != 0 {
                return Err(ElfError::WritableExecutableSegment);
            }
            for previous in segments.iter().flatten().take(segment_count) {
                let previous_end = previous
                    .virtual_address
                    .checked_add(previous.memory_size)
                    .ok_or(ElfError::InvalidSegmentAddress)?;
                if virtual_address < previous_end && previous.virtual_address < memory_end {
                    return Err(ElfError::SegmentOverlap);
                }
            }
            let segment = LoadSegment {
                file_offset,
                virtual_address,
                file_size,
                memory_size,
                flags,
                align,
            };
            segments[segment_count] = Some(segment);
            segment_count += 1;
            if flags & PF_X != 0 && entry >= virtual_address && entry < memory_end {
                entry_is_executable = true;
            }
        }
        if segment_count == 0 || !entry_is_executable {
            return Err(ElfError::EntryNotExecutable);
        }
        Ok(Self {
            entry,
            segments,
            segment_count,
        })
    }

    pub fn load_segments(&self) -> impl Iterator<Item = LoadSegment> + '_ {
        self.segments
            .iter()
            .flatten()
            .take(self.segment_count)
            .copied()
    }
}

pub fn load_with<T: ElfLoadTarget>(
    bytes: &[u8],
    target: &mut T,
) -> Result<ElfImage, ElfLoadFailure<T::Error>> {
    let image = ElfImage::parse(bytes).map_err(ElfLoadFailure::InvalidElf)?;
    let result = (|| {
        for segment in image.load_segments() {
            if segment.virtual_address & (PAGE_SIZE - 1) != 0
                || segment.file_offset & (PAGE_SIZE - 1) != 0
            {
                return Err(ElfLoadFailure::InvalidSegmentAlignment);
            }
            let flags = if segment.flags & PF_W != 0 {
                ElfPageFlags::ReadWrite
            } else if segment.flags & PF_X != 0 {
                ElfPageFlags::ReadExecute
            } else {
                ElfPageFlags::ReadOnly
            };
            let page_count = segment
                .memory_size
                .checked_add(PAGE_SIZE - 1)
                .ok_or(ElfLoadFailure::InvalidElf(ElfError::InvalidSegmentAddress))?
                / PAGE_SIZE;
            for page in 0..page_count {
                target
                    .map_page(ElfPage {
                        address: segment.virtual_address + page * PAGE_SIZE,
                        flags,
                    })
                    .map_err(ElfLoadFailure::Operation)?;
            }
            let file_offset = segment.file_offset as usize;
            let file_end = file_offset.checked_add(segment.file_size as usize).ok_or(
                ElfLoadFailure::InvalidElf(ElfError::InvalidSegmentFileRange),
            )?;
            target
                .write(
                    segment.virtual_address,
                    bytes
                        .get(file_offset..file_end)
                        .ok_or(ElfLoadFailure::InvalidElf(
                            ElfError::InvalidSegmentFileRange,
                        ))?,
                )
                .map_err(ElfLoadFailure::Operation)?;
            let zero_size = segment.memory_size - segment.file_size;
            let mut zeroed = 0u64;
            let zero_chunk = [0u8; 256];
            while zeroed < zero_size {
                let chunk = usize::try_from((zero_size - zeroed).min(zero_chunk.len() as u64))
                    .map_err(|_| ElfLoadFailure::InvalidElf(ElfError::InvalidSegmentSize))?;
                target
                    .write(
                        segment.virtual_address + segment.file_size + zeroed,
                        &zero_chunk[..chunk],
                    )
                    .map_err(ElfLoadFailure::Operation)?;
                zeroed += chunk as u64;
            }
        }
        Ok(image)
    })();
    match result {
        Ok(image) => Ok(image),
        Err(operation_error) => match target.rollback() {
            Ok(()) => Err(operation_error),
            Err(rollback_error) => {
                let ElfLoadFailure::Operation(operation_error) = operation_error else {
                    return Err(operation_error);
                };
                Err(ElfLoadFailure::Rollback(operation_error, rollback_error))
            }
        },
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, ElfError> {
    let bytes = bytes
        .get(offset..offset + 2)
        .ok_or(ElfError::InvalidHeader)?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, ElfError> {
    let bytes = bytes
        .get(offset..offset + 4)
        .ok_or(ElfError::InvalidHeader)?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn read_u64(bytes: &[u8], offset: usize) -> Result<u64, ElfError> {
    let bytes = bytes
        .get(offset..offset + 8)
        .ok_or(ElfError::InvalidHeader)?;
    Ok(u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]))
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use super::*;

    fn header(phoff: u64, phnum: u16) -> [u8; ELF64_HEADER_SIZE] {
        let mut bytes = [0u8; ELF64_HEADER_SIZE];
        bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        bytes[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
        bytes[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
        bytes[24..32].copy_from_slice(&0x400000u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&phoff.to_le_bytes());
        bytes[52..54].copy_from_slice(&(ELF64_PROGRAM_HEADER_SIZE as u16).to_le_bytes());
        bytes[52..54].copy_from_slice(&0u16.to_le_bytes());
        bytes[54..56].copy_from_slice(&(ELF64_PROGRAM_HEADER_SIZE as u16).to_le_bytes());
        bytes[56..58].copy_from_slice(&phnum.to_le_bytes());
        bytes
    }

    fn program_header(
        bytes: &mut [u8],
        offset: usize,
        vaddr: u64,
        file_size: u64,
        memory_size: u64,
        flags: u32,
        align: u64,
    ) {
        bytes[offset..offset + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        bytes[offset + 4..offset + 8].copy_from_slice(&flags.to_le_bytes());
        bytes[offset + 8..offset + 16].copy_from_slice(&0u64.to_le_bytes());
        bytes[offset + 16..offset + 24].copy_from_slice(&vaddr.to_le_bytes());
        bytes[offset + 32..offset + 40].copy_from_slice(&file_size.to_le_bytes());
        bytes[offset + 40..offset + 48].copy_from_slice(&memory_size.to_le_bytes());
        bytes[offset + 48..offset + 56].copy_from_slice(&align.to_le_bytes());
    }

    fn valid_image() -> Vec<u8> {
        let mut bytes = vec![0u8; ELF64_HEADER_SIZE + ELF64_PROGRAM_HEADER_SIZE];
        bytes[..ELF64_HEADER_SIZE].copy_from_slice(&header(64, 1));
        program_header(&mut bytes, 64, 0x400000, 1, 1, PF_R | PF_X, 1);
        bytes
    }

    #[test]
    fn accepts_valid_x86_64_executable() {
        let bytes = valid_image();
        let image = ElfImage::parse(&bytes).unwrap();
        assert_eq!(image.entry, 0x400000);
        assert_eq!(image.segment_count, 1);
    }

    #[test]
    fn accepts_page_aligned_code_rodata_and_bss_segments() {
        let mut bytes = vec![0u8; 0x4000];
        bytes[..64].copy_from_slice(&header(64, 3));
        program_header(&mut bytes, 64, 0x400000, 47, 4096, PF_R | PF_X, 4096);
        program_header(&mut bytes, 120, 0x401000, 12, 4096, PF_R, 4096);
        program_header(&mut bytes, 176, 0x402000, 0, 4096, PF_R | PF_W, 4096);
        bytes[64 + 8..64 + 16].copy_from_slice(&0x1000u64.to_le_bytes());
        bytes[120 + 8..120 + 16].copy_from_slice(&0x2000u64.to_le_bytes());
        bytes[176 + 8..176 + 16].copy_from_slice(&0x3000u64.to_le_bytes());
        let image = ElfImage::parse(&bytes).unwrap();
        assert_eq!(image.segment_count, 3);
    }

    #[test]
    fn rejects_invalid_headers_and_truncated_tables() {
        let mut bytes = valid_image();
        bytes[0] = 0;
        assert_eq!(ElfImage::parse(&bytes), Err(ElfError::InvalidHeader));
        bytes = valid_image();
        bytes[56..58].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(
            ElfImage::parse(&bytes),
            Err(ElfError::InvalidProgramHeaderTable)
        );
    }

    #[test]
    fn rejects_kernel_range_overlap_and_writable_executable_segments() {
        let mut bytes = vec![0u8; 64 + 2 * 56];
        bytes[..64].copy_from_slice(&header(64, 2));
        program_header(&mut bytes, 64, USER_SPACE_END, 1, 1, PF_R | PF_X, 1);
        program_header(&mut bytes, 120, 0x500000, 1, 1, PF_R | PF_X, 1);
        assert_eq!(
            ElfImage::parse(&bytes),
            Err(ElfError::SegmentOutsideUserSpace)
        );

        bytes = vec![0u8; 64 + 2 * 56];
        bytes[..64].copy_from_slice(&header(64, 2));
        program_header(&mut bytes, 64, 0x400000, 1, 4, PF_R | PF_X, 1);
        program_header(&mut bytes, 120, 0x400002, 1, 1, PF_R | PF_W, 1);
        assert_eq!(ElfImage::parse(&bytes), Err(ElfError::SegmentOverlap));

        bytes = vec![0u8; 64 + 56];
        bytes[..64].copy_from_slice(&header(64, 1));
        program_header(&mut bytes, 64, 0x400000, 1, 1, PF_R | PF_W | PF_X, 1);
        assert_eq!(
            ElfImage::parse(&bytes),
            Err(ElfError::WritableExecutableSegment)
        );
    }

    #[test]
    fn rejects_file_size_exceeding_memory_size_and_bad_alignment() {
        let mut bytes = valid_image();
        bytes[64 + 32..64 + 40].copy_from_slice(&2u64.to_le_bytes());
        bytes[64 + 40..64 + 48].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(ElfImage::parse(&bytes), Err(ElfError::InvalidSegmentSize));

        bytes = valid_image();
        bytes[24..32].copy_from_slice(&0x400002u64.to_le_bytes());
        bytes[64 + 16..64 + 24].copy_from_slice(&0x400002u64.to_le_bytes());
        bytes[64 + 48..64 + 56].copy_from_slice(&4u64.to_le_bytes());
        assert_eq!(
            ElfImage::parse(&bytes),
            Err(ElfError::InvalidSegmentAlignment)
        );
    }

    struct TestTarget {
        mapped: Vec<ElfPage>,
        writes: Vec<(u64, usize)>,
        fail_at: Option<usize>,
        operations: usize,
        rolled_back: bool,
    }

    impl ElfLoadTarget for TestTarget {
        type Error = ();

        fn map_page(&mut self, page: ElfPage) -> Result<(), Self::Error> {
            self.operations += 1;
            if self.fail_at == Some(self.operations) {
                return Err(());
            }
            self.mapped.push(page);
            Ok(())
        }

        fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Self::Error> {
            self.operations += 1;
            if self.fail_at == Some(self.operations) {
                return Err(());
            }
            self.writes.push((address, bytes.len()));
            Ok(())
        }

        fn rollback(&mut self) -> Result<(), Self::Error> {
            self.rolled_back = true;
            Ok(())
        }
    }

    #[test]
    fn load_rolls_back_after_mid_segment_oom() {
        let mut target = TestTarget {
            mapped: Vec::new(),
            writes: Vec::new(),
            fail_at: Some(2),
            operations: 0,
            rolled_back: false,
        };
        let result = load_with(&valid_image(), &mut target);
        assert_eq!(result, Err(ElfLoadFailure::Operation(())));
        assert!(target.rolled_back);
        assert_eq!(target.mapped.len(), 1);
    }

    #[test]
    fn initial_stack_serializes_argv_envp_and_preserves_alignment() {
        let mut stack = [0; 1024];
        let base = 0x7000_0000;
        let rsp =
            build_initial_stack(&mut stack, base, &["/sbin/init", "worker"], &["A=B"]).unwrap();
        assert_eq!(rsp & 0xf, 0);
        let offset = (rsp - base) as usize;
        let word = |index: usize| {
            u64::from_le_bytes(
                stack[offset + index * 8..offset + (index + 1) * 8]
                    .try_into()
                    .unwrap(),
            )
        };
        assert_eq!(word(0), 2);
        let argv0 = word(1);
        let argv1 = word(2);
        assert_eq!(word(3), 0);
        let envp0 = word(4);
        assert_eq!(word(5), 0);
        for (address, value) in [
            (argv0, b"/sbin/init\0".as_slice()),
            (argv1, b"worker\0"),
            (envp0, b"A=B\0"),
        ] {
            let string_offset = (address - base) as usize;
            assert_eq!(&stack[string_offset..string_offset + value.len()], value);
        }
    }

    #[test]
    fn initial_stack_rejects_argument_limits_nul_and_stack_overflow() {
        let mut stack = [0; 128];
        let too_many = alloc::vec!["x"; MAX_ARGS + 1];
        assert_eq!(
            build_initial_stack(&mut stack, 0x7000_0000, &too_many, &[]),
            Err(InitialStackError::TooManyArguments)
        );
        let too_long = "x".repeat(MAX_ARG_LEN + 1);
        assert_eq!(
            build_initial_stack(&mut stack, 0x7000_0000, &[too_long.as_str()], &[]),
            Err(InitialStackError::StringTooLong)
        );
        assert_eq!(
            build_initial_stack(&mut stack, 0x7000_0000, &["bad\0arg"], &[]),
            Err(InitialStackError::EmbeddedNul)
        );
        assert_eq!(
            build_initial_stack(
                &mut stack[..16],
                0x7000_0000,
                &["argument longer than stack"],
                &[]
            ),
            Err(InitialStackError::InsufficientSpace)
        );
    }
}
