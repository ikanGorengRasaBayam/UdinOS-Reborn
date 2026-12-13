// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
#![deny(unsafe_op_in_unsafe_fn)]

mod paging;
mod uefi;

use uefi::{BootServices, EfiHandle, EfiStatus, EfiSystemTable, MemoryType};

const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];
const PT_LOAD: u32 = 1;
const PAGE_SIZE: u64 = 4096;
const EFI_ALLOCATE_ADDRESS: u32 = 2;
const MAX_KERNEL_SEGMENTS: usize = 16;
const KERNEL_FILE_BUFFER_PAGES: usize = 4096;
const KERNEL_FILE_BUFFER_SIZE: usize = KERNEL_FILE_BUFFER_PAGES * PAGE_SIZE as usize;
const PF_R: u32 = 4;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy)]
struct Elf64Header {
    ident: [u8; 16],
    typ: u16,
    machine: u16,
    version: u32,
    entry: u64,
    phoff: u64,
    shoff: u64,
    flags: u32,
    ehsize: u16,
    phentsize: u16,
    phnum: u16,
    shentsize: u16,
    shnum: u16,
    shstrndx: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Elf64ProgramHeader {
    typ: u32,
    flags: u32,
    offset: u64,
    vaddr: u64,
    paddr: u64,
    filesz: u64,
    memsz: u64,
    align: u64,
}

unsafe fn read<T: Copy>(base: *const u8, offset: usize) -> T {
    // SAFETY: The ELF and UEFI buffers remain mapped and offset bounds are checked by callers.
    unsafe { core::ptr::read_unaligned(base.add(offset).cast::<T>()) }
}

fn align_up(value: u64, alignment: u64) -> Option<u64> {
    let rem = value % alignment;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(alignment - rem)
    }
}

enum FramebufferDiscovery {
    Available(udin_ubp::FramebufferInfo),
    Unsupported,
}

fn discover_framebuffer(bs: &BootServices) -> FramebufferDiscovery {
    let mut protocol: *mut uefi::GraphicsOutputProtocol = core::ptr::null_mut();
    let status = bs.locate_protocol(&uefi::EFI_GRAPHICS_OUTPUT_PROTOCOL_GUID, &mut protocol);
    if status != uefi::EFI_SUCCESS || protocol.is_null() {
        return FramebufferDiscovery::Unsupported;
    }

    // SAFETY: LocateProtocol returned a live GOP interface during boot services.
    let gop = unsafe { &*protocol };
    if gop.mode.is_null() {
        return FramebufferDiscovery::Unsupported;
    }
    // SAFETY: UEFI GOP owns the mode object and information for the lifetime
    // of boot services; the fields are copied before ExitBootServices.
    let mode = unsafe { &*gop.mode };
    if mode.info.is_null()
        || mode.size_of_info < core::mem::size_of::<uefi::GraphicsOutputModeInformation>()
    {
        return FramebufferDiscovery::Unsupported;
    }
    // SAFETY: The reported info size covers this C-layout structure.
    let mode_info = unsafe { &*mode.info };
    if mode_info.version != 0 {
        return FramebufferDiscovery::Unsupported;
    }
    let (pixel_format, red_mask, green_mask, blue_mask) = match mode_info.pixel_format {
        uefi::EFI_GRAPHICS_OUTPUT_PIXEL_RGB_RESERVED_8BIT => (
            udin_ubp::FRAMEBUFFER_PIXEL_FORMAT_RGB_RESERVED_8BIT,
            0x0000_00ff,
            0x0000_ff00,
            0x00ff_0000,
        ),
        uefi::EFI_GRAPHICS_OUTPUT_PIXEL_BGR_RESERVED_8BIT => (
            udin_ubp::FRAMEBUFFER_PIXEL_FORMAT_BGR_RESERVED_8BIT,
            0x00ff_0000,
            0x0000_ff00,
            0x0000_00ff,
        ),
        uefi::EFI_GRAPHICS_OUTPUT_PIXEL_BIT_MASK => {
            let pixel_information = mode_info.pixel_information;
            if pixel_information.reserved
                & (pixel_information.red | pixel_information.green | pixel_information.blue)
                != 0
            {
                return FramebufferDiscovery::Unsupported;
            }
            (
                udin_ubp::FRAMEBUFFER_PIXEL_FORMAT_BIT_MASK,
                pixel_information.red,
                pixel_information.green,
                pixel_information.blue,
            )
        }
        uefi::EFI_GRAPHICS_OUTPUT_PIXEL_BLT_ONLY => return FramebufferDiscovery::Unsupported,
        _ => return FramebufferDiscovery::Unsupported,
    };
    let Ok(size) = u64::try_from(mode.framebuffer_size) else {
        return FramebufferDiscovery::Unsupported;
    };
    let framebuffer = udin_ubp::FramebufferInfo {
        base: mode.framebuffer_base,
        size,
        width: mode_info.horizontal_resolution,
        height: mode_info.vertical_resolution,
        pixels_per_scan_line: mode_info.pixels_per_scan_line,
        pixel_format,
        red_mask,
        green_mask,
        blue_mask,
    };
    if framebuffer.is_valid() {
        FramebufferDiscovery::Available(framebuffer)
    } else {
        FramebufferDiscovery::Unsupported
    }
}

fn load_kernel(
    bs: &BootServices,
    file: *const u8,
    file_size: usize,
) -> Result<
    (
        u64,
        u64,
        [paging::KernelSegment; MAX_KERNEL_SEGMENTS],
        usize,
    ),
    EfiStatus,
> {
    if file_size < core::mem::size_of::<Elf64Header>() {
        return Err(uefi::EFI_LOAD_ERROR);
    }
    let elf = unsafe { read::<Elf64Header>(file, 0) };
    if elf.ident[..4] != ELF_MAGIC
        || elf.ident[4] != 2
        || elf.ident[5] != 1
        || elf.typ != 2
        || elf.machine != 62
    {
        return Err(uefi::EFI_LOAD_ERROR);
    }
    if elf.phentsize as usize != core::mem::size_of::<Elf64ProgramHeader>() || elf.phnum == 0 {
        return Err(uefi::EFI_LOAD_ERROR);
    }

    let mut lowest = u64::MAX;
    let mut highest = 0u64;
    let mut entry_is_loaded = false;
    let mut segments = [paging::KernelSegment::EMPTY; MAX_KERNEL_SEGMENTS];
    let mut segment_count = 0usize;
    for index in 0..elf.phnum as usize {
        let offset = (elf.phoff as usize)
            .checked_add(
                index
                    .checked_mul(elf.phentsize as usize)
                    .ok_or(uefi::EFI_LOAD_ERROR)?,
            )
            .ok_or(uefi::EFI_LOAD_ERROR)?;
        let header_end = offset
            .checked_add(core::mem::size_of::<Elf64ProgramHeader>())
            .ok_or(uefi::EFI_LOAD_ERROR)?;
        if header_end > file_size {
            return Err(uefi::EFI_LOAD_ERROR);
        }
        let ph = unsafe { read::<Elf64ProgramHeader>(file, offset) };
        if ph.typ != PT_LOAD {
            continue;
        }
        let file_end = ph
            .offset
            .checked_add(ph.filesz)
            .ok_or(uefi::EFI_LOAD_ERROR)?;
        let file_end = usize::try_from(file_end).map_err(|_| uefi::EFI_LOAD_ERROR)?;
        let memory_end = ph.paddr.checked_add(ph.memsz).ok_or(uefi::EFI_LOAD_ERROR)?;
        let virtual_end = ph.vaddr.checked_add(ph.memsz).ok_or(uefi::EFI_LOAD_ERROR)?;
        if file_end > file_size
            || ph.filesz > ph.memsz
            || ph.memsz == 0
            || ph.flags & PF_R == 0
            || ph.flags & !(PF_R | PF_W | PF_X) != 0
            || ph.flags & PF_W != 0 && ph.flags & PF_X != 0
            || ph.paddr % PAGE_SIZE != 0
            || ph.vaddr % PAGE_SIZE != 0
            || ph.vaddr < udin_ubp::KERNEL_BASE
            || ph.paddr >= (1 << 39)
            || memory_end > (1 << 39)
            || !is_canonical(ph.vaddr)
            || !is_canonical(virtual_end.saturating_sub(1))
            || (ph.align > 1
                && (!ph.align.is_power_of_two() || ph.vaddr % ph.align != ph.offset % ph.align))
            || segment_count == MAX_KERNEL_SEGMENTS
        {
            return Err(uefi::EFI_LOAD_ERROR);
        }
        for previous in &segments[..segment_count] {
            let previous_physical_end = previous
                .physical_start
                .checked_add(previous.memory_size)
                .ok_or(uefi::EFI_LOAD_ERROR)?;
            let previous_virtual_end = previous
                .virtual_start
                .checked_add(previous.memory_size)
                .ok_or(uefi::EFI_LOAD_ERROR)?;
            if ph.paddr < previous_physical_end && previous.physical_start < memory_end
                || ph.vaddr < previous_virtual_end && previous.virtual_start < virtual_end
            {
                return Err(uefi::EFI_LOAD_ERROR);
            }
        }
        segments[segment_count] = paging::KernelSegment {
            virtual_start: ph.vaddr,
            physical_start: ph.paddr,
            memory_size: ph.memsz,
            flags: ph.flags,
        };
        segment_count += 1;
        lowest = lowest.min(ph.paddr);
        highest = highest.max(memory_end);
        if ph.flags & PF_X != 0 && elf.entry >= ph.vaddr && elf.entry < virtual_end {
            entry_is_loaded = true;
        }
    }

    if lowest == u64::MAX || highest <= lowest || !entry_is_loaded {
        return Err(uefi::EFI_LOAD_ERROR);
    }
    let allocation_base = lowest & !(PAGE_SIZE - 1);
    let allocation_end = align_up(highest, PAGE_SIZE).ok_or(uefi::EFI_LOAD_ERROR)?;
    let pages = usize::try_from((allocation_end - allocation_base) / PAGE_SIZE)
        .map_err(|_| uefi::EFI_LOAD_ERROR)?;
    let mut physical = allocation_base;
    bs.allocate_pages(
        EFI_ALLOCATE_ADDRESS,
        MemoryType::LoaderData,
        pages,
        &mut physical,
    )?;
    if physical != allocation_base {
        return Err(uefi::EFI_LOAD_ERROR);
    }

    for index in 0..elf.phnum as usize {
        let offset = (elf.phoff as usize)
            .checked_add(
                index
                    .checked_mul(elf.phentsize as usize)
                    .ok_or(uefi::EFI_LOAD_ERROR)?,
            )
            .ok_or(uefi::EFI_LOAD_ERROR)?;
        let ph = unsafe { read::<Elf64ProgramHeader>(file, offset) };
        if ph.typ != PT_LOAD {
            continue;
        }
        let destination_offset = ph
            .paddr
            .checked_sub(allocation_base)
            .ok_or(uefi::EFI_LOAD_ERROR)?;
        let destination_address = physical
            .checked_add(destination_offset)
            .ok_or(uefi::EFI_LOAD_ERROR)?;
        let destination = destination_address as *mut u8;
        let file_offset = usize::try_from(ph.offset).map_err(|_| uefi::EFI_LOAD_ERROR)?;
        unsafe {
            core::ptr::copy_nonoverlapping(file.add(file_offset), destination, ph.filesz as usize);
            core::ptr::write_bytes(
                destination.add(ph.filesz as usize),
                0,
                (ph.memsz - ph.filesz) as usize,
            );
        }
    }
    Ok((physical, elf.entry, segments, segment_count))
}

const fn is_canonical(address: u64) -> bool {
    let upper = address >> 48;
    if address & (1 << 47) == 0 {
        upper == 0
    } else {
        upper == 0xffff
    }
}

fn build_boot_info(
    rsdp: u64,
    framebuffer: udin_ubp::FramebufferInfo,
    flags: u64,
) -> udin_ubp::UdinBootInfo {
    udin_ubp::UdinBootInfo {
        magic: udin_ubp::UBP_MAGIC,
        version: udin_ubp::UBP_VERSION,
        header_size: udin_ubp::UdinBootInfo::SIZE as u32,
        flags,
        checksum: 0,
        memory_map: udin_ubp::MemoryMapEntry {
            typ: 0,
            reserved: 0,
            physical_start: 0,
            virtual_start: 0,
            page_count: 0,
            attributes: 0,
        },
        memory_map_offset: 0,
        memory_map_entry_count: 0,
        memory_map_entry_size: udin_ubp::MemoryMapEntry::SIZE as u64,
        framebuffer,
        rsdp_address: rsdp,
        hhdm_base: udin_ubp::HHDM_BASE,
        kernel_base: udin_ubp::KERNEL_BASE,
        kernel_physical_base: 0,
        kernel_virtual_entry: 0,
        acpi_revision: 0,
        cpu_count_hint: 1,
    }
}

fn close_file_handles(
    root: &mut uefi::FileProtocol,
    file: Option<&mut uefi::FileProtocol>,
) -> Result<(), EfiStatus> {
    let file_result = file.map(|file| file.close()).unwrap_or(Ok(()));
    let root_result = root.close();
    file_result.and(root_result)
}

fn read_kernel_file_and_close_handles(
    root: &mut uefi::FileProtocol,
    file: &mut uefi::FileProtocol,
    buffer: &mut [u8],
) -> Result<usize, EfiStatus> {
    let read_result = file.read(buffer);
    close_file_handles(root, Some(file))?;
    read_result
}

#[no_mangle]
pub extern "efiapi" fn efi_main(_image: EfiHandle, system_table: *mut EfiSystemTable) -> EfiStatus {
    if system_table.is_null() {
        return uefi::EFI_INVALID_PARAMETER;
    }
    let st = unsafe { &*system_table };
    let bs = unsafe { &*st.boot_services };

    let mut rsdp = 0u64;
    for entry in st.config_table_entries() {
        if entry.vendor_guid == uefi::ACPI_20_TABLE_GUID {
            rsdp = entry.vendor_table;
        }
    }

    let mut fs_protocol: *mut uefi::SimpleFileSystemProtocol = core::ptr::null_mut();
    let fs_status = bs.locate_protocol(
        &uefi::EFI_SIMPLE_FILE_SYSTEM_PROTOCOL_GUID,
        &mut fs_protocol,
    );
    if fs_status != uefi::EFI_SUCCESS {
        return fs_status;
    }

    let mut root: *mut uefi::FileProtocol = core::ptr::null_mut();
    let status = unsafe { (&mut *fs_protocol).open_volume(&mut root) };
    if status != uefi::EFI_SUCCESS {
        return status;
    }

    let mut kernel_file: *mut uefi::FileProtocol = core::ptr::null_mut();
    let status = unsafe { (*root).open(&mut kernel_file, "\\udin-kernel.elf") };
    if status != uefi::EFI_SUCCESS {
        // SAFETY: OpenVolume succeeded and returned a live root file handle.
        return match unsafe { close_file_handles(&mut *root, None) } {
            Ok(()) => status,
            Err(close_status) => close_status,
        };
    }

    let mut file_address = 0u64;
    if let Err(status) = bs.allocate_pages(
        0,
        MemoryType::LoaderData,
        KERNEL_FILE_BUFFER_PAGES,
        &mut file_address,
    ) {
        // SAFETY: OpenVolume and Open both succeeded and returned live handles.
        return match unsafe { close_file_handles(&mut *root, Some(&mut *kernel_file)) } {
            Ok(()) => status,
            Err(close_status) => close_status,
        };
    }
    // SAFETY: AllocatePages reserved KERNEL_FILE_BUFFER_SIZE bytes of identity-mapped
    // LoaderData, and both file handles remain valid while the helper reads and closes them.
    let file_result = unsafe {
        let file_buffer =
            core::slice::from_raw_parts_mut(file_address as *mut u8, KERNEL_FILE_BUFFER_SIZE);
        read_kernel_file_and_close_handles(&mut *root, &mut *kernel_file, file_buffer)
    };
    let kernel_result = match file_result {
        Ok(file_size) => load_kernel(bs, file_address as *const u8, file_size),
        Err(status) => Err(status),
    };
    let buffer_release_result = bs.free_pages(file_address, KERNEL_FILE_BUFFER_PAGES);
    let (physical_base, entry, segments, segment_count) =
        match (kernel_result, buffer_release_result) {
            (Ok(kernel), Ok(())) => kernel,
            (Err(status), Ok(())) => return status,
            (_, Err(status)) => return status,
        };
    let (framebuffer, framebuffer_flags) = match discover_framebuffer(bs) {
        FramebufferDiscovery::Available(framebuffer) => {
            (framebuffer, udin_ubp::UBP_FLAG_FRAMEBUFFER_PRESENT)
        }
        FramebufferDiscovery::Unsupported => (
            udin_ubp::FramebufferInfo::EMPTY,
            udin_ubp::UBP_FLAG_FRAMEBUFFER_UNSUPPORTED,
        ),
    };
    let mut info = build_boot_info(rsdp, framebuffer, framebuffer_flags);
    info.kernel_physical_base = physical_base;
    info.kernel_virtual_entry = entry;
    let cr3_address = match paging::build_identity_cr3(bs, &segments[..segment_count]) {
        Some(address) => address,
        None => return uefi::EFI_OUT_OF_RESOURCES,
    };
    let gdt_address = match paging::prepare_boot_gdt(bs) {
        Some(address) => address,
        None => return uefi::EFI_OUT_OF_RESOURCES,
    };

    let allocation = match bs.allocate_final_memory_map(_image, info) {
        Ok(allocation) => allocation,
        Err(status) => return status,
    };
    let snapshot = allocation.snapshot;
    let info_address = allocation.info_address;
    let map_buffer_address = info_address + PAGE_SIZE;
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack));
    }
    // Enable NX semantics only after boot services have ended.
    let _ = paging::enable_nx();

    let map_entries = map_buffer_address as *mut udin_ubp::MemoryMapEntry;
    let raw_descriptors = map_buffer_address as *const u8;
    for index in 0..snapshot.entry_count as usize {
        let descriptor_address = raw_descriptors.wrapping_add(index * snapshot.descriptor_size);
        // SAFETY: The successful UEFI memory map call filled every descriptor in this buffer.
        let descriptor = unsafe {
            core::ptr::read_unaligned(descriptor_address.cast::<uefi::MemoryDescriptor>())
        };
        let entry = udin_ubp::MemoryMapEntry {
            typ: descriptor.typ,
            reserved: 0,
            physical_start: descriptor.physical_start,
            virtual_start: descriptor.virtual_start,
            page_count: descriptor.number_of_pages,
            attributes: descriptor.attribute,
        };
        // SAFETY: The destination lies in the same allocated map buffer; output entries
        // are no larger than their source descriptors, so forward conversion cannot
        // overwrite a descriptor that has not yet been read.
        unsafe { core::ptr::write_unaligned(map_entries.add(index), entry) };
    }

    let mut final_info = unsafe { (info_address as *mut udin_ubp::UdinBootInfo).read() };
    final_info.memory_map = unsafe { map_entries.read() };
    final_info.memory_map_offset = PAGE_SIZE;
    final_info.memory_map_entry_count = snapshot.entry_count;
    final_info.memory_map_entry_size = udin_ubp::MemoryMapEntry::SIZE as u64;
    final_info.finish_checksum();
    unsafe { core::ptr::write(info_address as *mut udin_ubp::UdinBootInfo, final_info) };

    paging::install_boot_gdt(gdt_address);
    paging::install_cr3(cr3_address);

    // SAFETY: ExitBootServices has completed and CR3 identity-maps the kernel addresses.
    unsafe {
        core::arch::asm!(
            "jmp rax",
            in("rdi") info_address,
            in("rax") entry,
            options(noreturn),
        );
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        unsafe {
            core::arch::asm!("cli", "hlt", options(nomem, nostack));
        }
    }
}
