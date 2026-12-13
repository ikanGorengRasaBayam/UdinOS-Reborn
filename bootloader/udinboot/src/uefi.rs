// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![allow(non_camel_case_types)]
#![allow(dead_code)]

pub type EfiStatus = usize;
pub type EfiHandle = *mut core::ffi::c_void;
pub const EFI_SUCCESS: EfiStatus = 0;
const EFI_ERROR_BIT: EfiStatus = 1usize << (usize::BITS - 1);
pub const EFI_LOAD_ERROR: EfiStatus = EFI_ERROR_BIT | 1;
pub const EFI_INVALID_PARAMETER: EfiStatus = EFI_ERROR_BIT | 2;
pub const EFI_BUFFER_TOO_SMALL: EfiStatus = EFI_ERROR_BIT | 5;
pub const EFI_OUT_OF_RESOURCES: EfiStatus = EFI_ERROR_BIT | 9;
pub const EFI_MEMORY_DESCRIPTOR_VERSION: u32 = 1;
const EXIT_BOOT_SERVICES_ATTEMPTS: usize = 8;
const MEMORY_MAP_DESCRIPTOR_SLACK: usize = 32;
const MAX_MEMORY_MAP_BUFFER_SIZE: usize = 1024 * 1024;
const MEMORY_MAP_ALLOCATION_ATTEMPTS: usize = 4;
const FILE_PATH_UTF16_CAPACITY: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

pub const ACPI_20_TABLE_GUID: Guid = Guid {
    data1: 0x8868_e871,
    data2: 0xe4f1,
    data3: 0x11d3,
    data4: [0xbc, 0x22, 0x00, 0x80, 0xc7, 0x3c, 0x88, 0x81],
};

pub const EFI_GRAPHICS_OUTPUT_PROTOCOL_GUID: Guid = Guid {
    data1: 0x9042_a9de,
    data2: 0x23dc,
    data3: 0x4a38,
    data4: [0x96, 0xfb, 0x7a, 0xde, 0xd0, 0x80, 0x51, 0x6a],
};
pub const EFI_GRAPHICS_OUTPUT_PIXEL_RGB_RESERVED_8BIT: u32 = 0;
pub const EFI_GRAPHICS_OUTPUT_PIXEL_BGR_RESERVED_8BIT: u32 = 1;
pub const EFI_GRAPHICS_OUTPUT_PIXEL_BIT_MASK: u32 = 2;
pub const EFI_GRAPHICS_OUTPUT_PIXEL_BLT_ONLY: u32 = 3;

pub const EFI_SIMPLE_FILE_SYSTEM_PROTOCOL_GUID: Guid = Guid {
    data1: 0x964e5b22,
    data2: 0x6459,
    data3: 0x11d2,
    data4: [0x8e, 0x39, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

pub const EFI_LOADED_IMAGE_PROTOCOL_GUID: Guid = Guid {
    data1: 0x5b1b31a1,
    data2: 0x9562,
    data3: 0x11d2,
    data4: [0x8e, 0x3f, 0x00, 0xa0, 0xc9, 0x69, 0x72, 0x3b],
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ConfigurationTable {
    pub vendor_guid: Guid,
    pub vendor_table: u64,
}

#[repr(C)]
pub struct EfiTableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct EfiSystemTable {
    pub hdr: EfiTableHeader,
    pub firmware_vendor: *mut u16,
    pub firmware_revision: u32,
    pub console_in_handle: EfiHandle,
    pub con_in: u64,
    pub console_out_handle: EfiHandle,
    pub con_out: u64,
    pub standard_error_handle: EfiHandle,
    pub std_err: u64,
    pub runtime_services: u64,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *mut ConfigurationTable,
}

impl EfiSystemTable {
    pub fn config_table_entries(&self) -> &[ConfigurationTable] {
        if self.configuration_table.is_null() || self.number_of_table_entries == 0 {
            return &[];
        }
        // SAFETY: UEFI guarantees the configuration table array length and valid pointer.
        unsafe {
            core::slice::from_raw_parts(self.configuration_table, self.number_of_table_entries)
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub typ: u32,
    pub pad: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

#[repr(C)]
pub struct GraphicsOutputProtocol {
    pub query_mode: usize,
    pub set_mode: usize,
    pub blt: usize,
    pub mode: *mut GraphicsOutputProtocolMode,
}

#[repr(C)]
pub struct GraphicsOutputProtocolMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *mut GraphicsOutputModeInformation,
    pub size_of_info: usize,
    pub framebuffer_base: u64,
    pub framebuffer_size: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PixelBitmask {
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    pub reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GraphicsOutputModeInformation {
    pub version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    pub pixel_information: PixelBitmask,
    pub pixels_per_scan_line: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub enum MemoryType {
    Reserved = 0,
    LoaderCode = 1,
    LoaderData = 2,
    BootServicesCode = 3,
    BootServicesData = 4,
    RuntimeServicesCode = 5,
    RuntimeServicesData = 6,
    Conventional = 7,
    Unusable = 8,
    AcpiReclaim = 9,
    AcpiNvs = 10,
    MemoryMappedIo = 11,
    MemoryMappedIoPortSpace = 12,
    PalCode = 13,
    PersistentMemory = 14,
}

type AllocatePagesFn = extern "efiapi" fn(u32, MemoryType, usize, *mut u64) -> EfiStatus;
type FreePagesFn = extern "efiapi" fn(u64, usize) -> EfiStatus;
type GetMemoryMapFn =
    extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> EfiStatus;
type ExitBootServicesFn = extern "efiapi" fn(EfiHandle, usize) -> EfiStatus;
type LocateProtocolFn = extern "efiapi" fn(
    *const Guid,
    *mut core::ffi::c_void,
    *mut *mut core::ffi::c_void,
) -> EfiStatus;
type OpenProtocolFn = extern "efiapi" fn(
    EfiHandle,
    *const Guid,
    *mut *mut core::ffi::c_void,
    EfiHandle,
    EfiHandle,
    u32,
) -> EfiStatus;

#[derive(Clone, Copy)]
pub struct MemoryMapSnapshot {
    pub entry_count: u64,
    pub map_key: usize,
    pub descriptor_size: usize,
    pub byte_len: usize,
}

#[derive(Clone, Copy)]
pub struct MemoryMapRequirements {
    pub entry_count: u64,
    pub descriptor_size: usize,
    pub byte_len: usize,
}

pub struct FinalMemoryMapAllocation {
    pub info_address: u64,
    pub snapshot: MemoryMapSnapshot,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MemoryMapExitError {
    BufferTooSmallBeforeExit,
    Firmware {
        status: EfiStatus,
        exit_attempted: bool,
    },
}

fn memory_map_buffer_size(requirements: MemoryMapRequirements) -> Result<usize, EfiStatus> {
    if requirements.descriptor_size < core::mem::size_of::<MemoryDescriptor>()
        || requirements.byte_len == 0
        || requirements.byte_len % requirements.descriptor_size != 0
        || requirements.byte_len / requirements.descriptor_size
            != usize::try_from(requirements.entry_count).map_err(|_| EFI_LOAD_ERROR)?
    {
        return Err(EFI_LOAD_ERROR);
    }
    let slack = requirements
        .descriptor_size
        .checked_mul(MEMORY_MAP_DESCRIPTOR_SLACK)
        .ok_or(EFI_OUT_OF_RESOURCES)?;
    let size = requirements
        .byte_len
        .checked_add(slack)
        .ok_or(EFI_OUT_OF_RESOURCES)?;
    if size > MAX_MEMORY_MAP_BUFFER_SIZE {
        return Err(EFI_OUT_OF_RESOURCES);
    }
    Ok(size)
}

fn memory_map_allocation_pages(buffer_size: usize) -> Option<usize> {
    let page_size = udin_ubp::PAGE_SIZE as usize;
    let map_pages = buffer_size.checked_add(page_size - 1)? / page_size;
    map_pages.checked_add(1)
}

fn normalized_memory_map_fits(entry_count: u64) -> bool {
    entry_count
        .checked_mul(udin_ubp::MemoryMapEntry::SIZE as u64)
        .is_some_and(|size| size <= udin_ubp::UBP_MEMORY_MAP_CAPACITY)
}

#[repr(C)]
pub struct BootServices {
    pub hdr: EfiTableHeader,
    pub raise_tpl: u64,
    pub restore_tpl: u64,
    pub allocate_pages: AllocatePagesFn,
    pub free_pages: FreePagesFn,
    pub get_memory_map: GetMemoryMapFn,
    pub allocate_pool: u64,
    pub free_pool: u64,
    pub create_event: u64,
    pub set_timer: u64,
    pub wait_for_event: u64,
    pub signal_event: u64,
    pub close_event: u64,
    pub check_event: u64,
    pub install_protocol_interface: u64,
    pub reinstall_protocol_interface: u64,
    pub uninstall_protocol_interface: u64,
    pub handle_protocol: u64,
    pub reserved: u64,
    pub register_protocol_notify: u64,
    pub locate_handle: u64,
    pub locate_device_path: u64,
    pub install_configuration_table: u64,
    pub load_image: u64,
    pub start_image: u64,
    pub exit: u64,
    pub unload_image: u64,
    pub exit_boot_services: ExitBootServicesFn,
    pub get_next_monotonic_count: u64,
    pub stall: u64,
    pub set_watchdog_timer: u64,
    pub connect_controller: u64,
    pub disconnect_controller: u64,
    pub open_protocol: OpenProtocolFn,
    pub close_protocol: u64,
    pub open_protocol_information: u64,
    pub protocols_per_handle: u64,
    pub locate_handle_buffer: u64,
    pub locate_protocol: LocateProtocolFn,
}

type OpenVolumeFn =
    extern "efiapi" fn(*mut SimpleFileSystemProtocol, *mut *mut FileProtocol) -> EfiStatus;

#[repr(C)]
pub struct SimpleFileSystemProtocol {
    pub revision: u64,
    pub open_volume: OpenVolumeFn,
}

impl SimpleFileSystemProtocol {
    pub fn open_volume(&mut self, root: &mut *mut FileProtocol) -> EfiStatus {
        *root = core::ptr::null_mut();
        let status = (self.open_volume)(self, root);
        if status == EFI_SUCCESS && root.is_null() {
            EFI_LOAD_ERROR
        } else {
            if status != EFI_SUCCESS {
                *root = core::ptr::null_mut();
            }
            status
        }
    }
}

type FileOpenFn = extern "efiapi" fn(
    *mut FileProtocol,
    *mut *mut FileProtocol,
    *const u16,
    u64,
    u64,
) -> EfiStatus;
type FileCloseFn = extern "efiapi" fn(*mut FileProtocol) -> EfiStatus;
type FileReadFn = extern "efiapi" fn(*mut FileProtocol, *mut usize, *mut u8) -> EfiStatus;

#[repr(C)]
pub struct FileProtocol {
    pub revision: u64,
    pub open: FileOpenFn,
    pub close: FileCloseFn,
    pub delete: u64,
    pub read: FileReadFn,
    pub write: u64,
    pub get_position: u64,
    pub set_position: u64,
    pub get_info: u64,
    pub set_info: u64,
    pub flush: u64,
}

impl FileProtocol {
    pub fn open(&mut self, result: &mut *mut FileProtocol, path_ascii: &str) -> EfiStatus {
        *result = core::ptr::null_mut();
        if path_ascii.is_empty()
            || !path_ascii.is_ascii()
            || path_ascii.as_bytes().contains(&0)
            || path_ascii.len() >= FILE_PATH_UTF16_CAPACITY
        {
            return EFI_INVALID_PARAMETER;
        }
        let mut path = [0u16; FILE_PATH_UTF16_CAPACITY];
        for (index, byte) in path_ascii.bytes().enumerate() {
            path[index] = u16::from(byte);
        }
        let status = (self.open)(self, result, path.as_ptr(), 0x1, 0);
        if status == EFI_SUCCESS && result.is_null() {
            EFI_LOAD_ERROR
        } else {
            if status != EFI_SUCCESS {
                *result = core::ptr::null_mut();
            }
            status
        }
    }

    pub fn read(&mut self, buffer: &mut [u8]) -> Result<usize, EfiStatus> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let mut size = buffer.len();
        let status = (self.read)(self, &mut size, buffer.as_mut_ptr());
        if status != EFI_SUCCESS {
            return Err(status);
        }
        if size > buffer.len() {
            return Err(EFI_LOAD_ERROR);
        }
        Ok(size)
    }

    pub fn close(&mut self) -> Result<(), EfiStatus> {
        let status = (self.close)(self);
        if status == EFI_SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    }
}

impl BootServices {
    pub fn locate_protocol<T>(&self, guid: *const Guid, interface: &mut *mut T) -> EfiStatus {
        *interface = core::ptr::null_mut();
        let mut interface_void = core::ptr::null_mut();
        let status = (self.locate_protocol)(guid, core::ptr::null_mut(), &mut interface_void);
        if status != EFI_SUCCESS {
            return status;
        }
        if interface_void.is_null() {
            return EFI_LOAD_ERROR;
        }
        *interface = interface_void.cast::<T>();
        EFI_SUCCESS
    }

    pub fn allocate_pages(
        &self,
        allocate_type: u32,
        memory_type: MemoryType,
        pages: usize,
        physical_address: &mut u64,
    ) -> Result<(), EfiStatus> {
        let status = (self.allocate_pages)(allocate_type, memory_type, pages, physical_address);
        if status == EFI_SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn free_pages(&self, physical_address: u64, pages: usize) -> Result<(), EfiStatus> {
        let status = (self.free_pages)(physical_address, pages);
        if status == EFI_SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn memory_map_requirements(&self) -> Result<MemoryMapRequirements, EfiStatus> {
        let mut size = 0usize;
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = (self.get_memory_map)(
            &mut size,
            core::ptr::null_mut(),
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status != EFI_BUFFER_TOO_SMALL {
            return Err(if status == EFI_SUCCESS {
                EFI_LOAD_ERROR
            } else {
                status
            });
        }
        if descriptor_size < core::mem::size_of::<MemoryDescriptor>()
            || descriptor_version != EFI_MEMORY_DESCRIPTOR_VERSION
            || size == 0
            || size % descriptor_size != 0
        {
            return Err(EFI_LOAD_ERROR);
        }
        let entry_count = u64::try_from(size / descriptor_size).map_err(|_| EFI_LOAD_ERROR)?;
        Ok(MemoryMapRequirements {
            entry_count,
            descriptor_size,
            byte_len: size,
        })
    }

    pub fn allocate_final_memory_map(
        &self,
        image: EfiHandle,
        info: udin_ubp::UdinBootInfo,
    ) -> Result<FinalMemoryMapAllocation, EfiStatus> {
        for _ in 0..MEMORY_MAP_ALLOCATION_ATTEMPTS {
            let requirements = self.memory_map_requirements()?;
            if !normalized_memory_map_fits(requirements.entry_count) {
                return Err(EFI_OUT_OF_RESOURCES);
            }
            let map_buffer_size = memory_map_buffer_size(requirements)?;
            let allocation_pages =
                memory_map_allocation_pages(map_buffer_size).ok_or(EFI_OUT_OF_RESOURCES)?;
            let mut info_address = 0u64;
            self.allocate_pages(
                0,
                MemoryType::LoaderData,
                allocation_pages,
                &mut info_address,
            )?;
            let Some(map_buffer_address) = info_address.checked_add(udin_ubp::PAGE_SIZE) else {
                self.free_pages(info_address, allocation_pages)?;
                return Err(EFI_LOAD_ERROR);
            };
            // SAFETY: AllocatePages returned a contiguous LoaderData block. The header uses
            // its first page and the map buffer uses the remaining allocated pages.
            unsafe { core::ptr::write(info_address as *mut udin_ubp::UdinBootInfo, info) };
            let map_buffer = unsafe {
                core::slice::from_raw_parts_mut(map_buffer_address as *mut u8, map_buffer_size)
            };
            match self.get_memory_map_and_exit_boot_services(
                image,
                map_buffer,
                udin_ubp::UBP_MEMORY_MAP_CAPACITY / udin_ubp::MemoryMapEntry::SIZE as u64,
            ) {
                Ok(snapshot) => {
                    return Ok(FinalMemoryMapAllocation {
                        info_address,
                        snapshot,
                    });
                }
                Err(MemoryMapExitError::BufferTooSmallBeforeExit) => {
                    self.free_pages(info_address, allocation_pages)?;
                }
                Err(MemoryMapExitError::Firmware {
                    status,
                    exit_attempted,
                }) => {
                    if !exit_attempted {
                        self.free_pages(info_address, allocation_pages)?;
                    }
                    return Err(status);
                }
            }
        }
        Err(EFI_OUT_OF_RESOURCES)
    }

    pub fn get_memory_map(&self, buffer: &mut [u8]) -> Result<MemoryMapSnapshot, EfiStatus> {
        let mut size = buffer.len();
        let mut map_key = 0usize;
        let mut descriptor_size = 0usize;
        let mut descriptor_version = 0u32;
        let status = (self.get_memory_map)(
            &mut size,
            buffer.as_mut_ptr(),
            &mut map_key,
            &mut descriptor_size,
            &mut descriptor_version,
        );
        if status != EFI_SUCCESS {
            return Err(status);
        }
        if descriptor_size < core::mem::size_of::<MemoryDescriptor>()
            || descriptor_version != EFI_MEMORY_DESCRIPTOR_VERSION
            || size == 0
            || size > buffer.len()
            || size % descriptor_size != 0
        {
            return Err(EFI_LOAD_ERROR);
        }
        let entry_count = u64::try_from(size / descriptor_size).map_err(|_| EFI_LOAD_ERROR)?;
        Ok(MemoryMapSnapshot {
            entry_count,
            map_key,
            descriptor_size,
            byte_len: size,
        })
    }

    pub fn exit_boot_services(&self, image: EfiHandle, map_key: usize) -> Result<(), EfiStatus> {
        let status = (self.exit_boot_services)(image, map_key);
        if status == EFI_SUCCESS {
            Ok(())
        } else {
            Err(status)
        }
    }

    pub fn get_memory_map_and_exit_boot_services(
        &self,
        image: EfiHandle,
        buffer: &mut [u8],
        max_entry_count: u64,
    ) -> Result<MemoryMapSnapshot, MemoryMapExitError> {
        let mut exit_attempted = false;
        for _ in 0..EXIT_BOOT_SERVICES_ATTEMPTS {
            let snapshot = match self.get_memory_map(buffer) {
                Ok(snapshot) => snapshot,
                Err(EFI_BUFFER_TOO_SMALL) if !exit_attempted => {
                    return Err(MemoryMapExitError::BufferTooSmallBeforeExit);
                }
                Err(status) => {
                    return Err(MemoryMapExitError::Firmware {
                        status,
                        exit_attempted,
                    });
                }
            };
            if snapshot.entry_count > max_entry_count {
                return Err(MemoryMapExitError::Firmware {
                    status: EFI_OUT_OF_RESOURCES,
                    exit_attempted,
                });
            }
            match self.exit_boot_services(image, snapshot.map_key) {
                Ok(()) => return Ok(snapshot),
                Err(EFI_INVALID_PARAMETER) => exit_attempted = true,
                Err(status) => {
                    return Err(MemoryMapExitError::Firmware {
                        status,
                        exit_attempted: true,
                    });
                }
            }
        }
        Err(MemoryMapExitError::Firmware {
            status: EFI_INVALID_PARAMETER,
            exit_attempted: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Mutex,
    };

    const TEST_DESCRIPTOR_SIZE: usize = core::mem::size_of::<MemoryDescriptor>() + 8;
    const TEST_DESCRIPTOR_COUNT: usize = 2;
    const RESIZE_DESCRIPTOR_COUNT: usize = 40;
    const TEST_PAGE_SIZE: usize = udin_ubp::PAGE_SIZE as usize;
    const TEST_MEMORY_PAGES: usize = 2;
    static ALLOCATION_QUERY_CALLS: AtomicUsize = AtomicUsize::new(0);
    static ALLOCATION_MAP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static ALLOCATION_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FREE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static ALLOCATION_EXIT_CALLS: AtomicUsize = AtomicUsize::new(0);
    static RETRY_MAP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static RETRY_EXIT_CALLS: AtomicUsize = AtomicUsize::new(0);
    static GROWING_MAP_CALLS: AtomicUsize = AtomicUsize::new(0);
    static GROWING_EXIT_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FATAL_EXIT_CALLS: AtomicUsize = AtomicUsize::new(0);
    static EXHAUSTED_EXIT_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FILE_OPEN_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FILE_READ_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FILE_CLOSE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static ROOT_CLOSE_CALLS: AtomicUsize = AtomicUsize::new(0);
    static FILE_OPEN_CAPTURE: Mutex<[u16; FILE_PATH_UTF16_CAPACITY]> =
        Mutex::new([0; FILE_PATH_UTF16_CAPACITY]);
    static FILE_OPEN_TEST_LOCK: Mutex<()> = Mutex::new(());
    static ALLOCATION_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[repr(align(4096))]
    struct TestMemoryBlock([u8; TEST_PAGE_SIZE * 2]);

    static mut TEST_MEMORY_BLOCK: TestMemoryBlock = TestMemoryBlock([0; TEST_PAGE_SIZE * 2]);

    fn requirements(entry_count: usize, descriptor_size: usize) -> MemoryMapRequirements {
        MemoryMapRequirements {
            entry_count: entry_count as u64,
            descriptor_size,
            byte_len: entry_count * descriptor_size,
        }
    }

    extern "efiapi" fn unused_allocate_pages(
        _: u32,
        _: MemoryType,
        _: usize,
        _: *mut u64,
    ) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn unused_free_pages(_: u64, _: usize) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn unused_exit_boot_services(_: EfiHandle, _: usize) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn successful_exit_boot_services(_: EfiHandle, _: usize) -> EfiStatus {
        EFI_SUCCESS
    }

    extern "efiapi" fn unused_open_protocol(
        _: EfiHandle,
        _: *const Guid,
        _: *mut *mut core::ffi::c_void,
        _: EfiHandle,
        _: EfiHandle,
        _: u32,
    ) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn unused_locate_protocol(
        _: *const Guid,
        _: *mut core::ffi::c_void,
        _: *mut *mut core::ffi::c_void,
    ) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn locate_protocol_success_null(
        _: *const Guid,
        _: *mut core::ffi::c_void,
        interface: *mut *mut core::ffi::c_void,
    ) -> EfiStatus {
        if interface.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        unsafe { *interface = core::ptr::null_mut() };
        EFI_SUCCESS
    }

    extern "efiapi" fn locate_protocol_success_with_interface(
        _: *const Guid,
        _: *mut core::ffi::c_void,
        interface: *mut *mut core::ffi::c_void,
    ) -> EfiStatus {
        if interface.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        unsafe {
            *interface = core::ptr::NonNull::<u8>::dangling()
                .as_ptr()
                .cast::<core::ffi::c_void>();
        }
        EFI_SUCCESS
    }

    extern "efiapi" fn capture_file_open(
        _: *mut FileProtocol,
        result: *mut *mut FileProtocol,
        path: *const u16,
        _: u64,
        _: u64,
    ) -> EfiStatus {
        if result.is_null() || path.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        let mut captured = [0u16; FILE_PATH_UTF16_CAPACITY];
        for (index, code_unit) in captured.iter_mut().enumerate() {
            // SAFETY: FileProtocol::open supplies a terminated path buffer of this capacity.
            *code_unit = unsafe { path.add(index).read() };
            if *code_unit == 0 {
                break;
            }
        }
        *FILE_OPEN_CAPTURE.lock().unwrap() = captured;
        unsafe {
            result.write(core::ptr::NonNull::<FileProtocol>::dangling().as_ptr());
        }
        FILE_OPEN_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_SUCCESS
    }

    extern "efiapi" fn open_file_success_null(
        _: *mut FileProtocol,
        _: *mut *mut FileProtocol,
        _: *const u16,
        _: u64,
        _: u64,
    ) -> EfiStatus {
        EFI_SUCCESS
    }

    extern "efiapi" fn open_volume_success_with_handle(
        _: *mut SimpleFileSystemProtocol,
        root: *mut *mut FileProtocol,
    ) -> EfiStatus {
        if root.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        unsafe {
            *root = core::ptr::NonNull::<FileProtocol>::dangling().as_ptr();
        }
        EFI_SUCCESS
    }

    extern "efiapi" fn open_volume_success_null(
        _: *mut SimpleFileSystemProtocol,
        root: *mut *mut FileProtocol,
    ) -> EfiStatus {
        if root.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        unsafe { *root = core::ptr::null_mut() };
        EFI_SUCCESS
    }

    extern "efiapi" fn close_test_file(_: *mut FileProtocol) -> EfiStatus {
        FILE_CLOSE_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_SUCCESS
    }

    extern "efiapi" fn close_test_file_error(_: *mut FileProtocol) -> EfiStatus {
        FILE_CLOSE_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_LOAD_ERROR
    }

    extern "efiapi" fn close_test_root(_: *mut FileProtocol) -> EfiStatus {
        ROOT_CLOSE_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_SUCCESS
    }

    extern "efiapi" fn unused_file_close(_: *mut FileProtocol) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn read_test_payload(
        _: *mut FileProtocol,
        size: *mut usize,
        buffer: *mut u8,
    ) -> EfiStatus {
        if size.is_null() || buffer.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        let capacity = unsafe { *size };
        let count = capacity.min(3);
        unsafe {
            core::ptr::copy_nonoverlapping(b"ELF".as_ptr(), buffer, count);
            *size = count;
        }
        FILE_READ_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_SUCCESS
    }

    extern "efiapi" fn read_overreported_size(
        _: *mut FileProtocol,
        size: *mut usize,
        buffer: *mut u8,
    ) -> EfiStatus {
        if size.is_null() || buffer.is_null() {
            return EFI_INVALID_PARAMETER;
        }
        unsafe { *size = (*size).saturating_add(1) };
        FILE_READ_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_SUCCESS
    }

    fn test_file_protocol() -> FileProtocol {
        FileProtocol {
            revision: 0,
            open: capture_file_open,
            close: unused_file_close,
            delete: 0,
            read: unused_file_read,
            write: 0,
            get_position: 0,
            set_position: 0,
            get_info: 0,
            set_info: 0,
            flush: 0,
        }
    }

    extern "efiapi" fn unused_file_read(
        _: *mut FileProtocol,
        _: *mut usize,
        _: *mut u8,
    ) -> EfiStatus {
        EFI_INVALID_PARAMETER
    }

    fn boot_services_with_functions(
        get_memory_map: GetMemoryMapFn,
        exit_boot_services: ExitBootServicesFn,
        allocate_pages: AllocatePagesFn,
        free_pages: FreePagesFn,
    ) -> BootServices {
        BootServices {
            hdr: EfiTableHeader {
                signature: 0,
                revision: 0,
                header_size: 0,
                crc32: 0,
                reserved: 0,
            },
            raise_tpl: 0,
            restore_tpl: 0,
            allocate_pages,
            free_pages,
            get_memory_map,
            allocate_pool: 0,
            free_pool: 0,
            create_event: 0,
            set_timer: 0,
            wait_for_event: 0,
            signal_event: 0,
            close_event: 0,
            check_event: 0,
            install_protocol_interface: 0,
            reinstall_protocol_interface: 0,
            uninstall_protocol_interface: 0,
            handle_protocol: 0,
            reserved: 0,
            register_protocol_notify: 0,
            locate_handle: 0,
            locate_device_path: 0,
            install_configuration_table: 0,
            load_image: 0,
            start_image: 0,
            exit: 0,
            unload_image: 0,
            exit_boot_services,
            get_next_monotonic_count: 0,
            stall: 0,
            set_watchdog_timer: 0,
            connect_controller: 0,
            disconnect_controller: 0,
            open_protocol: unused_open_protocol,
            close_protocol: 0,
            open_protocol_information: 0,
            protocols_per_handle: 0,
            locate_handle_buffer: 0,
            locate_protocol: unused_locate_protocol,
        }
    }

    fn boot_services(
        get_memory_map: GetMemoryMapFn,
        exit_boot_services: ExitBootServicesFn,
    ) -> BootServices {
        boot_services_with_functions(
            get_memory_map,
            exit_boot_services,
            unused_allocate_pages,
            unused_free_pages,
        )
    }

    extern "efiapi" fn get_test_memory_map(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        if size.is_null()
            || map_key.is_null()
            || descriptor_size.is_null()
            || descriptor_version.is_null()
        {
            return EFI_INVALID_PARAMETER;
        }
        let capacity = unsafe { *size };
        let required = TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE;
        unsafe {
            *size = required;
            *map_key = 0x1234;
            *descriptor_size = TEST_DESCRIPTOR_SIZE;
            *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION;
        }
        if map.is_null() || capacity < required {
            return EFI_BUFFER_TOO_SMALL;
        }
        unsafe { core::ptr::write_bytes(map, 0, required) };
        EFI_SUCCESS
    }

    extern "efiapi" fn get_test_map_bad_version(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        let status = get_test_memory_map(size, map, map_key, descriptor_size, descriptor_version);
        if !descriptor_version.is_null() {
            unsafe { *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION + 1 };
        }
        status
    }

    extern "efiapi" fn get_test_map_bad_stride(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        if size.is_null()
            || map_key.is_null()
            || descriptor_size.is_null()
            || descriptor_version.is_null()
        {
            return EFI_INVALID_PARAMETER;
        }
        unsafe {
            *size = core::mem::size_of::<MemoryDescriptor>() - 1;
            *map_key = 0;
            *descriptor_size = core::mem::size_of::<MemoryDescriptor>() - 1;
            *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION;
        }
        if map.is_null() {
            EFI_BUFFER_TOO_SMALL
        } else {
            EFI_LOAD_ERROR
        }
    }

    extern "efiapi" fn get_map_for_allocation_resize(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        if size.is_null()
            || map_key.is_null()
            || descriptor_size.is_null()
            || descriptor_version.is_null()
        {
            return EFI_INVALID_PARAMETER;
        }
        let capacity = unsafe { *size };
        let count = if map.is_null() {
            let query = ALLOCATION_QUERY_CALLS.fetch_add(1, Ordering::SeqCst);
            if query == 0 {
                TEST_DESCRIPTOR_COUNT
            } else {
                RESIZE_DESCRIPTOR_COUNT
            }
        } else {
            ALLOCATION_MAP_CALLS.fetch_add(1, Ordering::SeqCst);
            RESIZE_DESCRIPTOR_COUNT
        };
        let required = count * TEST_DESCRIPTOR_SIZE;
        unsafe {
            *size = required;
            *map_key = if map.is_null() { 0 } else { 0x222 };
            *descriptor_size = TEST_DESCRIPTOR_SIZE;
            *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION;
        }
        if map.is_null() || capacity < required {
            return EFI_BUFFER_TOO_SMALL;
        }
        unsafe { core::ptr::write_bytes(map, 0, required) };
        EFI_SUCCESS
    }

    extern "efiapi" fn get_map_always_too_small(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        if size.is_null()
            || map_key.is_null()
            || descriptor_size.is_null()
            || descriptor_version.is_null()
        {
            return EFI_INVALID_PARAMETER;
        }
        let capacity = unsafe { *size };
        let count = if map.is_null() {
            ALLOCATION_QUERY_CALLS.fetch_add(1, Ordering::SeqCst);
            TEST_DESCRIPTOR_COUNT
        } else {
            ALLOCATION_MAP_CALLS.fetch_add(1, Ordering::SeqCst);
            RESIZE_DESCRIPTOR_COUNT
        };
        let required = count * TEST_DESCRIPTOR_SIZE;
        unsafe {
            *size = required;
            *map_key = 0;
            *descriptor_size = TEST_DESCRIPTOR_SIZE;
            *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION;
        }
        if map.is_null() || capacity < required {
            EFI_BUFFER_TOO_SMALL
        } else {
            unsafe { core::ptr::write_bytes(map, 0, required) };
            EFI_SUCCESS
        }
    }

    extern "efiapi" fn allocate_test_pages(
        _: u32,
        _: MemoryType,
        pages: usize,
        physical_address: *mut u64,
    ) -> EfiStatus {
        if physical_address.is_null() || pages > TEST_MEMORY_PAGES {
            return EFI_OUT_OF_RESOURCES;
        }
        ALLOCATION_CALLS.fetch_add(1, Ordering::SeqCst);
        unsafe {
            *physical_address = core::ptr::addr_of_mut!(TEST_MEMORY_BLOCK.0).cast::<u8>() as u64;
        }
        EFI_SUCCESS
    }

    extern "efiapi" fn free_test_pages(_: u64, _: usize) -> EfiStatus {
        FREE_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_SUCCESS
    }

    extern "efiapi" fn exit_after_resize(_: EfiHandle, map_key: usize) -> EfiStatus {
        ALLOCATION_EXIT_CALLS.fetch_add(1, Ordering::SeqCst);
        if map_key == 0x222 {
            EFI_SUCCESS
        } else {
            EFI_INVALID_PARAMETER
        }
    }

    extern "efiapi" fn get_test_map_after_stale_key(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        if size.is_null()
            || map_key.is_null()
            || descriptor_size.is_null()
            || descriptor_version.is_null()
        {
            return EFI_INVALID_PARAMETER;
        }
        let call = RETRY_MAP_CALLS.fetch_add(1, Ordering::SeqCst);
        let capacity = unsafe { *size };
        let required = TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE;
        unsafe {
            *size = required;
            *map_key = 0x1234 + call;
            *descriptor_size = TEST_DESCRIPTOR_SIZE;
            *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION;
        }
        if map.is_null() || capacity < required {
            return EFI_BUFFER_TOO_SMALL;
        }
        unsafe { core::ptr::write_bytes(map, 0, required) };
        EFI_SUCCESS
    }

    extern "efiapi" fn get_test_map_grows_after_exit_attempt(
        size: *mut usize,
        map: *mut u8,
        map_key: *mut usize,
        descriptor_size: *mut usize,
        descriptor_version: *mut u32,
    ) -> EfiStatus {
        let call = GROWING_MAP_CALLS.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            return get_test_memory_map(size, map, map_key, descriptor_size, descriptor_version);
        }
        if size.is_null()
            || map_key.is_null()
            || descriptor_size.is_null()
            || descriptor_version.is_null()
        {
            return EFI_INVALID_PARAMETER;
        }
        let capacity = unsafe { *size };
        unsafe {
            *size = capacity + TEST_DESCRIPTOR_SIZE;
            *map_key = 0x1235;
            *descriptor_size = TEST_DESCRIPTOR_SIZE;
            *descriptor_version = EFI_MEMORY_DESCRIPTOR_VERSION;
        }
        EFI_BUFFER_TOO_SMALL
    }

    extern "efiapi" fn reject_map_key_once(_: EfiHandle, map_key: usize) -> EfiStatus {
        RETRY_EXIT_CALLS.fetch_add(1, Ordering::SeqCst);
        if map_key == 0x1234 {
            EFI_INVALID_PARAMETER
        } else if map_key == 0x1235 {
            EFI_SUCCESS
        } else {
            EFI_LOAD_ERROR
        }
    }

    extern "efiapi" fn always_reject_map_key(_: EfiHandle, _: usize) -> EfiStatus {
        GROWING_EXIT_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_INVALID_PARAMETER
    }

    extern "efiapi" fn fail_exit_without_retry(_: EfiHandle, _: usize) -> EfiStatus {
        FATAL_EXIT_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_LOAD_ERROR
    }

    extern "efiapi" fn always_stale_exit(_: EfiHandle, _: usize) -> EfiStatus {
        EXHAUSTED_EXIT_CALLS.fetch_add(1, Ordering::SeqCst);
        EFI_INVALID_PARAMETER
    }

    #[test]
    fn locate_protocol_rejects_success_without_an_interface() {
        let mut services = boot_services(get_test_memory_map, unused_exit_boot_services);
        let mut interface: *mut u8 = core::ptr::NonNull::<u8>::dangling().as_ptr();
        services.locate_protocol = locate_protocol_success_null;
        assert_eq!(
            services.locate_protocol(&ACPI_20_TABLE_GUID, &mut interface),
            EFI_LOAD_ERROR
        );
        assert!(interface.is_null());

        services.locate_protocol = locate_protocol_success_with_interface;
        assert_eq!(
            services.locate_protocol(&ACPI_20_TABLE_GUID, &mut interface),
            EFI_SUCCESS
        );
        assert!(!interface.is_null());

        services.locate_protocol = unused_locate_protocol;
        interface = core::ptr::null_mut();
        assert_eq!(
            services.locate_protocol(&ACPI_20_TABLE_GUID, &mut interface),
            EFI_INVALID_PARAMETER
        );
        assert!(interface.is_null());
    }

    #[test]
    fn filesystem_protocols_reject_success_without_required_handles() {
        let mut file_system = SimpleFileSystemProtocol {
            revision: 0,
            open_volume: open_volume_success_null,
        };
        let mut root = core::ptr::NonNull::<FileProtocol>::dangling().as_ptr();
        assert_eq!(file_system.open_volume(&mut root), EFI_LOAD_ERROR);
        assert!(root.is_null());

        file_system.open_volume = open_volume_success_with_handle;
        assert_eq!(file_system.open_volume(&mut root), EFI_SUCCESS);
        assert!(!root.is_null());

        let mut protocol = test_file_protocol();
        protocol.open = open_file_success_null;
        let mut file = core::ptr::NonNull::<FileProtocol>::dangling().as_ptr();
        assert_eq!(
            protocol.open(&mut file, "\\udin-kernel.elf"),
            EFI_LOAD_ERROR
        );
        assert!(file.is_null());
    }

    #[test]
    fn file_reads_are_bounded_by_the_supplied_slice() {
        let _guard = FILE_OPEN_TEST_LOCK.lock().unwrap();
        FILE_READ_CALLS.store(0, Ordering::SeqCst);
        let mut protocol = test_file_protocol();
        protocol.read = read_test_payload;
        let mut buffer = [0u8; 8];
        assert_eq!(protocol.read(&mut buffer), Ok(3));
        assert_eq!(&buffer[..3], b"ELF");
        assert_eq!(FILE_READ_CALLS.load(Ordering::SeqCst), 1);

        let mut empty_buffer = [];
        assert_eq!(protocol.read(&mut empty_buffer), Ok(0));
        assert_eq!(FILE_READ_CALLS.load(Ordering::SeqCst), 1);

        protocol.read = read_overreported_size;
        assert_eq!(protocol.read(&mut buffer), Err(EFI_LOAD_ERROR));
        assert_eq!(FILE_READ_CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn file_read_and_close_attempts_close_both_handles_even_on_failure() {
        let _guard = FILE_OPEN_TEST_LOCK.lock().unwrap();
        FILE_READ_CALLS.store(0, Ordering::SeqCst);
        FILE_CLOSE_CALLS.store(0, Ordering::SeqCst);
        ROOT_CLOSE_CALLS.store(0, Ordering::SeqCst);
        let mut root = test_file_protocol();
        root.close = close_test_root;
        let mut file = test_file_protocol();
        file.close = close_test_file;
        file.read = read_test_payload;
        let mut buffer = [0u8; 8];

        assert_eq!(
            crate::read_kernel_file_and_close_handles(&mut root, &mut file, &mut buffer),
            Ok(3)
        );
        assert_eq!(FILE_CLOSE_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(ROOT_CLOSE_CALLS.load(Ordering::SeqCst), 1);

        FILE_CLOSE_CALLS.store(0, Ordering::SeqCst);
        ROOT_CLOSE_CALLS.store(0, Ordering::SeqCst);
        file.read = read_overreported_size;
        assert_eq!(
            crate::read_kernel_file_and_close_handles(&mut root, &mut file, &mut buffer),
            Err(EFI_LOAD_ERROR)
        );
        assert_eq!(FILE_CLOSE_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(ROOT_CLOSE_CALLS.load(Ordering::SeqCst), 1);

        FILE_CLOSE_CALLS.store(0, Ordering::SeqCst);
        ROOT_CLOSE_CALLS.store(0, Ordering::SeqCst);
        file.read = read_test_payload;
        file.close = close_test_file_error;
        assert_eq!(
            crate::read_kernel_file_and_close_handles(&mut root, &mut file, &mut buffer),
            Err(EFI_LOAD_ERROR)
        );
        assert_eq!(FILE_CLOSE_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(ROOT_CLOSE_CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn opens_ascii_paths_as_terminated_utf16_with_boundary_capacity() {
        let _guard = FILE_OPEN_TEST_LOCK.lock().unwrap();
        FILE_OPEN_CALLS.store(0, Ordering::SeqCst);
        let mut protocol = test_file_protocol();
        let mut result = core::ptr::NonNull::<FileProtocol>::dangling().as_ptr();

        assert_eq!(protocol.open(&mut result, "\\udin-kernel.elf"), EFI_SUCCESS);
        assert!(!result.is_null());
        let captured = *FILE_OPEN_CAPTURE.lock().unwrap();
        let path = "\\udin-kernel.elf";
        for (index, byte) in path.bytes().enumerate() {
            assert_eq!(captured[index], u16::from(byte));
        }
        assert_eq!(captured[path.len()], 0);

        let maximum_path = "x".repeat(FILE_PATH_UTF16_CAPACITY - 1);
        assert_eq!(protocol.open(&mut result, &maximum_path), EFI_SUCCESS);
        let captured = *FILE_OPEN_CAPTURE.lock().unwrap();
        assert!(captured[..FILE_PATH_UTF16_CAPACITY - 1]
            .iter()
            .all(|code_unit| *code_unit == u16::from(b'x')));
        assert_eq!(captured[FILE_PATH_UTF16_CAPACITY - 1], 0);
        assert_eq!(FILE_OPEN_CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn rejects_invalid_and_overlong_file_paths_without_calling_firmware() {
        let _guard = FILE_OPEN_TEST_LOCK.lock().unwrap();
        FILE_OPEN_CALLS.store(0, Ordering::SeqCst);
        let mut protocol = test_file_protocol();
        let mut result = core::ptr::NonNull::<FileProtocol>::dangling().as_ptr();

        for path in ["", "kernel\0.elf", "kérnel.elf"] {
            assert_eq!(
                protocol.open(&mut result, path),
                EFI_INVALID_PARAMETER,
                "path {path:?} should be rejected"
            );
            assert!(result.is_null());
            result = core::ptr::NonNull::<FileProtocol>::dangling().as_ptr();
        }
        let overlong_path = "x".repeat(FILE_PATH_UTF16_CAPACITY);
        assert_eq!(
            protocol.open(&mut result, &overlong_path),
            EFI_INVALID_PARAMETER
        );
        assert!(result.is_null());
        assert_eq!(FILE_OPEN_CALLS.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn queries_map_requirements_with_firmware_descriptor_stride() {
        let services = boot_services(get_test_memory_map, unused_exit_boot_services);
        let requirements = services.memory_map_requirements().unwrap();

        assert_eq!(requirements.entry_count, TEST_DESCRIPTOR_COUNT as u64);
        assert_eq!(requirements.descriptor_size, TEST_DESCRIPTOR_SIZE);
        assert_eq!(
            requirements.byte_len,
            TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE
        );
    }

    #[test]
    fn validates_map_requirements_version_and_descriptor_stride() {
        let bad_version = boot_services(get_test_map_bad_version, unused_exit_boot_services);
        assert!(matches!(
            bad_version.memory_map_requirements(),
            Err(EFI_LOAD_ERROR)
        ));

        let bad_stride = boot_services(get_test_map_bad_stride, unused_exit_boot_services);
        assert!(matches!(
            bad_stride.memory_map_requirements(),
            Err(EFI_LOAD_ERROR)
        ));
    }

    #[test]
    fn retrieves_memory_map_and_preserves_buffer_too_small_status() {
        let services = boot_services(get_test_memory_map, unused_exit_boot_services);
        let mut buffer = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE];
        let snapshot = services.get_memory_map(&mut buffer).unwrap();
        assert_eq!(snapshot.entry_count, TEST_DESCRIPTOR_COUNT as u64);
        assert_eq!(snapshot.map_key, 0x1234);
        assert_eq!(snapshot.descriptor_size, TEST_DESCRIPTOR_SIZE);
        assert_eq!(snapshot.byte_len, buffer.len());

        let mut undersized = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE - 1];
        assert!(matches!(
            services.get_memory_map(&mut undersized),
            Err(EFI_BUFFER_TOO_SMALL)
        ));

        let bad_version = boot_services(get_test_map_bad_version, unused_exit_boot_services);
        assert!(matches!(
            bad_version.get_memory_map(&mut buffer),
            Err(EFI_LOAD_ERROR)
        ));
    }

    #[test]
    fn refreshes_the_map_and_retries_after_a_stale_exit_key() {
        RETRY_MAP_CALLS.store(0, Ordering::SeqCst);
        RETRY_EXIT_CALLS.store(0, Ordering::SeqCst);
        let services = boot_services(get_test_map_after_stale_key, reject_map_key_once);
        let mut buffer = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE];

        let snapshot = services
            .get_memory_map_and_exit_boot_services(core::ptr::null_mut(), &mut buffer, 2)
            .unwrap();

        assert_eq!(snapshot.map_key, 0x1235);
        assert_eq!(RETRY_MAP_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(RETRY_EXIT_CALLS.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn distinguishes_resizing_before_exit_from_too_small_after_exit_attempt() {
        let services = boot_services(get_test_memory_map, successful_exit_boot_services);
        let mut undersized = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE - 1];
        assert!(matches!(
            services.get_memory_map_and_exit_boot_services(
                core::ptr::null_mut(),
                &mut undersized,
                TEST_DESCRIPTOR_COUNT as u64
            ),
            Err(MemoryMapExitError::BufferTooSmallBeforeExit)
        ));

        GROWING_MAP_CALLS.store(0, Ordering::SeqCst);
        GROWING_EXIT_CALLS.store(0, Ordering::SeqCst);
        let growing_map =
            boot_services(get_test_map_grows_after_exit_attempt, always_reject_map_key);
        let mut buffer = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE];
        assert!(matches!(
            growing_map.get_memory_map_and_exit_boot_services(
                core::ptr::null_mut(),
                &mut buffer,
                TEST_DESCRIPTOR_COUNT as u64
            ),
            Err(MemoryMapExitError::Firmware {
                status: EFI_BUFFER_TOO_SMALL,
                exit_attempted: true,
            })
        ));
        assert_eq!(GROWING_MAP_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(GROWING_EXIT_CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn rejects_a_normalized_map_over_the_limit_before_exit() {
        let services = boot_services(get_test_memory_map, successful_exit_boot_services);
        let mut buffer = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE];

        assert!(matches!(
            services.get_memory_map_and_exit_boot_services(
                core::ptr::null_mut(),
                &mut buffer,
                (TEST_DESCRIPTOR_COUNT - 1) as u64
            ),
            Err(MemoryMapExitError::Firmware {
                status: EFI_OUT_OF_RESOURCES,
                exit_attempted: false,
            })
        ));
    }

    #[test]
    fn returns_non_stale_exit_errors_without_retrying() {
        FATAL_EXIT_CALLS.store(0, Ordering::SeqCst);
        let services = boot_services(get_test_memory_map, fail_exit_without_retry);
        let mut buffer = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE];

        assert!(matches!(
            services.get_memory_map_and_exit_boot_services(
                core::ptr::null_mut(),
                &mut buffer,
                TEST_DESCRIPTOR_COUNT as u64
            ),
            Err(MemoryMapExitError::Firmware {
                status: EFI_LOAD_ERROR,
                exit_attempted: true,
            })
        ));
        assert_eq!(FATAL_EXIT_CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn bounds_retries_when_every_exit_attempt_has_a_stale_key() {
        EXHAUSTED_EXIT_CALLS.store(0, Ordering::SeqCst);
        let services = boot_services(get_test_memory_map, always_stale_exit);
        let mut buffer = [0u8; TEST_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE];

        assert!(matches!(
            services.get_memory_map_and_exit_boot_services(
                core::ptr::null_mut(),
                &mut buffer,
                TEST_DESCRIPTOR_COUNT as u64
            ),
            Err(MemoryMapExitError::Firmware {
                status: EFI_INVALID_PARAMETER,
                exit_attempted: true,
            })
        ));
        assert_eq!(
            EXHAUSTED_EXIT_CALLS.load(Ordering::SeqCst),
            EXIT_BOOT_SERVICES_ATTEMPTS
        );
    }

    #[test]
    fn sizes_raw_memory_maps_with_slack_and_checked_page_rounding() {
        let requirements = requirements(100, TEST_DESCRIPTOR_SIZE);
        assert_eq!(
            memory_map_buffer_size(requirements),
            Ok((100 + MEMORY_MAP_DESCRIPTOR_SLACK) * TEST_DESCRIPTOR_SIZE)
        );
        assert_eq!(memory_map_allocation_pages(TEST_PAGE_SIZE), Some(2));
        assert_eq!(memory_map_allocation_pages(TEST_PAGE_SIZE + 1), Some(3));
    }

    #[test]
    fn rejects_invalid_overflowing_and_unbounded_map_requirements() {
        let mut malformed = requirements(2, TEST_DESCRIPTOR_SIZE);
        malformed.byte_len += 1;
        assert!(matches!(
            memory_map_buffer_size(malformed),
            Err(EFI_LOAD_ERROR)
        ));
        assert!(matches!(
            memory_map_buffer_size(MemoryMapRequirements {
                entry_count: 2,
                descriptor_size: TEST_DESCRIPTOR_SIZE,
                byte_len: 3 * TEST_DESCRIPTOR_SIZE,
            }),
            Err(EFI_LOAD_ERROR)
        ));
        assert!(matches!(
            memory_map_buffer_size(requirements(
                1,
                core::mem::size_of::<MemoryDescriptor>() - 1
            )),
            Err(EFI_LOAD_ERROR)
        ));
        assert!(matches!(
            memory_map_buffer_size(requirements(1, 0)),
            Err(EFI_LOAD_ERROR)
        ));
        assert!(matches!(
            memory_map_buffer_size(requirements(
                MAX_MEMORY_MAP_BUFFER_SIZE / TEST_DESCRIPTOR_SIZE,
                TEST_DESCRIPTOR_SIZE
            )),
            Err(EFI_OUT_OF_RESOURCES)
        ));
        let overflow = MemoryMapRequirements {
            entry_count: 1,
            descriptor_size: 1usize << (usize::BITS - 1),
            byte_len: 1usize << (usize::BITS - 1),
        };
        assert!(matches!(
            memory_map_buffer_size(overflow),
            Err(EFI_OUT_OF_RESOURCES)
        ));
        assert_eq!(memory_map_allocation_pages(usize::MAX), None);
    }

    #[test]
    fn enforces_the_normalized_ubp_map_capacity() {
        let max_entries = udin_ubp::UBP_MEMORY_MAP_CAPACITY / udin_ubp::MemoryMapEntry::SIZE as u64;
        assert!(normalized_memory_map_fits(max_entries));
        assert!(!normalized_memory_map_fits(max_entries + 1));
    }

    #[test]
    fn frees_requeries_and_reallocates_after_map_growth() {
        let _guard = ALLOCATION_TEST_LOCK.lock().unwrap();
        ALLOCATION_QUERY_CALLS.store(0, Ordering::SeqCst);
        ALLOCATION_MAP_CALLS.store(0, Ordering::SeqCst);
        ALLOCATION_CALLS.store(0, Ordering::SeqCst);
        FREE_CALLS.store(0, Ordering::SeqCst);
        ALLOCATION_EXIT_CALLS.store(0, Ordering::SeqCst);
        let services = boot_services_with_functions(
            get_map_for_allocation_resize,
            exit_after_resize,
            allocate_test_pages,
            free_test_pages,
        );
        let info = crate::build_boot_info(0, udin_ubp::FramebufferInfo::EMPTY, 0);

        let allocation = services
            .allocate_final_memory_map(core::ptr::null_mut(), info)
            .unwrap();

        assert_eq!(
            allocation.snapshot.entry_count,
            RESIZE_DESCRIPTOR_COUNT as u64
        );
        assert_eq!(allocation.snapshot.map_key, 0x222);
        assert_eq!(
            allocation.snapshot.byte_len,
            RESIZE_DESCRIPTOR_COUNT * TEST_DESCRIPTOR_SIZE
        );
        assert_eq!(ALLOCATION_QUERY_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(ALLOCATION_MAP_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(ALLOCATION_CALLS.load(Ordering::SeqCst), 2);
        assert_eq!(FREE_CALLS.load(Ordering::SeqCst), 1);
        assert_eq!(ALLOCATION_EXIT_CALLS.load(Ordering::SeqCst), 1);
        let handed_off_info =
            unsafe { (allocation.info_address as *const udin_ubp::UdinBootInfo).read() };
        assert_eq!(handed_off_info.magic, udin_ubp::UBP_MAGIC);
    }

    #[test]
    fn stops_after_the_configured_number_of_map_buffer_resizes() {
        let _guard = ALLOCATION_TEST_LOCK.lock().unwrap();
        ALLOCATION_QUERY_CALLS.store(0, Ordering::SeqCst);
        ALLOCATION_MAP_CALLS.store(0, Ordering::SeqCst);
        ALLOCATION_CALLS.store(0, Ordering::SeqCst);
        FREE_CALLS.store(0, Ordering::SeqCst);
        ALLOCATION_EXIT_CALLS.store(0, Ordering::SeqCst);
        let services = boot_services_with_functions(
            get_map_always_too_small,
            exit_after_resize,
            allocate_test_pages,
            free_test_pages,
        );
        let info = crate::build_boot_info(0, udin_ubp::FramebufferInfo::EMPTY, 0);

        assert!(matches!(
            services.allocate_final_memory_map(core::ptr::null_mut(), info),
            Err(EFI_OUT_OF_RESOURCES)
        ));
        assert_eq!(
            ALLOCATION_QUERY_CALLS.load(Ordering::SeqCst),
            MEMORY_MAP_ALLOCATION_ATTEMPTS
        );
        assert_eq!(
            ALLOCATION_MAP_CALLS.load(Ordering::SeqCst),
            MEMORY_MAP_ALLOCATION_ATTEMPTS
        );
        assert_eq!(
            ALLOCATION_CALLS.load(Ordering::SeqCst),
            MEMORY_MAP_ALLOCATION_ATTEMPTS
        );
        assert_eq!(
            FREE_CALLS.load(Ordering::SeqCst),
            MEMORY_MAP_ALLOCATION_ATTEMPTS
        );
        assert_eq!(ALLOCATION_EXIT_CALLS.load(Ordering::SeqCst), 0);
    }
}
