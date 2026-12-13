// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

pub const ABI_VERSION: u32 = 1;

pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_YIELD: u64 = 2;
pub const SYS_SLEEP_MS: u64 = 3;
pub const SYS_GETPID: u64 = 4;
pub const SYS_MMAP: u64 = 5;
pub const SYS_MUNMAP: u64 = 6;
pub const SYS_PIPE: u64 = 7;
pub const SYS_READ: u64 = 8;
pub const SYS_CLOSE: u64 = 9;
pub const SYS_WAITPID: u64 = 10;
pub const SYS_OPEN: u64 = 11;
pub const SYS_LSEEK: u64 = 12;
pub const SYS_MKDIR: u64 = 13;
pub const SYS_UNLINK: u64 = 14;
pub const SYS_STAT: u64 = 15;
pub const SYS_SPAWN: u64 = 16;
pub const SYS_GETPPID: u64 = 17;
pub const SYS_RMDIR: u64 = 18;
pub const SYS_READDIR: u64 = 19;
pub const SYS_UPTIME_MS: u64 = 20;
pub const SYS_SPAWN_STDIO: u64 = 21;
pub const SYS_SYNC: u64 = 22;
pub const SYS_NET_INFO: u64 = 23;
pub const SYS_NET_CONFIG: u64 = 24;
pub const SYS_ICMP_PING: u64 = 25;
pub const SYS_SOCKET: u64 = 26;
pub const SYS_BIND: u64 = 27;
pub const SYS_LISTEN: u64 = 28;
pub const SYS_ACCEPT: u64 = 29;
pub const SYS_CONNECT: u64 = 30;
pub const SYS_SENDTO: u64 = 31;
pub const SYS_RECVFROM: u64 = 32;
pub const SYS_SETSOCKOPT: u64 = 33;
pub const SYS_DNS_RESOLVE: u64 = 34;
pub const SYS_SHUTDOWN: u64 = 35;
pub const SYS_CLOCK_GETTIME: u64 = 36;
pub const SYS_CLOCK_SETTIME: u64 = 37;
pub const SYS_GETRANDOM: u64 = 38;
pub const SHUT_WR: u64 = 1;
pub const CLOCK_REALTIME: u64 = 0;
pub const CLOCK_MONOTONIC: u64 = 1;
pub const GETRANDOM_MAX_BYTES: usize = 256;
pub const AF_INET: u64 = 2;
pub const SOCK_STREAM: u64 = 1;
pub const SOCK_DGRAM: u64 = 2;
pub const SPAWN_STDIO_INHERIT: i64 = -1;

pub const EINVAL: i64 = 22;
pub const EFAULT: i64 = 14;
pub const ENOMEM: i64 = 12;
pub const ENOSYS: i64 = 38;
pub const EDOM: i64 = 33;
pub const EBADF: i64 = 9;
pub const EPIPE: i64 = 32;
pub const ENFILE: i64 = 23;
pub const ENOENT: i64 = 2;
pub const ECHILD: i64 = 10;
pub const EEXIST: i64 = 17;
pub const EISDIR: i64 = 21;
pub const ENOTDIR: i64 = 20;
pub const ENOSPC: i64 = 28;
pub const EROFS: i64 = 30;
pub const EACCES: i64 = 13;
pub const EBUSY: i64 = 16;
pub const EAGAIN: i64 = 11;
pub const ENODEV: i64 = 19;
pub const EIO: i64 = 5;
pub const ENETUNREACH: i64 = 101;
pub const ETIMEDOUT: i64 = 110;
pub const EPROTONOSUPPORT: i64 = 93;
pub const EAFNOSUPPORT: i64 = 97;
pub const EADDRINUSE: i64 = 98;
pub const ENOTCONN: i64 = 107;
pub const ECONNREFUSED: i64 = 111;

pub const USER_PAGE_FAULT_EXIT_CODE: i32 = -(EFAULT as i32);
pub const USER_ILLEGAL_EXIT_CODE: i32 = -(EINVAL as i32);
pub const USER_DIVIDE_EXIT_CODE: i32 = -(EDOM as i32);

pub const USER_ADDRESS_MAX: u64 = 0x0000_7fff_ffff_ffff;
pub const USER_PAGE_PRESENT: u64 = 1 << 0;
pub const USER_PAGE_WRITABLE: u64 = 1 << 1;
pub const USER_PAGE_USER: u64 = 1 << 2;
pub const PAGE_SIZE: u64 = 4096;
pub const PROT_READ: u32 = 1;
pub const PROT_WRITE: u32 = 2;
pub const PROT_EXEC: u32 = 4;
pub const MAP_PRIVATE: u32 = 1;
pub const MAP_ANONYMOUS: u32 = 2;
pub const MAX_VMAS: usize = 32;
pub const MAX_DESCRIPTORS: usize = 16;
pub const PIPE_BUFFER_SIZE: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserRangeError {
    NullPointer,
    Overflow,
    OutsideUserSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub enum SyscallNumber {
    Exit = SYS_EXIT,
    Write = SYS_WRITE,
    Yield = SYS_YIELD,
    SleepMs = SYS_SLEEP_MS,
    GetPid = SYS_GETPID,
    Mmap = SYS_MMAP,
    Munmap = SYS_MUNMAP,
    Pipe = SYS_PIPE,
    Read = SYS_READ,
    Close = SYS_CLOSE,
    WaitPid = SYS_WAITPID,
    Open = SYS_OPEN,
    Lseek = SYS_LSEEK,
    Mkdir = SYS_MKDIR,
    Unlink = SYS_UNLINK,
    Stat = SYS_STAT,
    Spawn = SYS_SPAWN,
    GetPpid = SYS_GETPPID,
    Rmdir = SYS_RMDIR,
    Readdir = SYS_READDIR,
    UptimeMs = SYS_UPTIME_MS,
    SpawnStdio = SYS_SPAWN_STDIO,
    Sync = SYS_SYNC,
    NetInfo = SYS_NET_INFO,
    NetConfig = SYS_NET_CONFIG,
    IcmpPing = SYS_ICMP_PING,
    Socket = SYS_SOCKET,
    Bind = SYS_BIND,
    Listen = SYS_LISTEN,
    Accept = SYS_ACCEPT,
    Connect = SYS_CONNECT,
    SendTo = SYS_SENDTO,
    RecvFrom = SYS_RECVFROM,
    SetSockOpt = SYS_SETSOCKOPT,
    DnsResolve = SYS_DNS_RESOLVE,
    Shutdown = SYS_SHUTDOWN,
    ClockGettime = SYS_CLOCK_GETTIME,
    ClockSettime = SYS_CLOCK_SETTIME,
    Getrandom = SYS_GETRANDOM,
}

impl SyscallNumber {
    pub const fn from_raw(number: u64) -> Option<Self> {
        match number {
            SYS_EXIT => Some(Self::Exit),
            SYS_WRITE => Some(Self::Write),
            SYS_YIELD => Some(Self::Yield),
            SYS_SLEEP_MS => Some(Self::SleepMs),
            SYS_GETPID => Some(Self::GetPid),
            SYS_MMAP => Some(Self::Mmap),
            SYS_MUNMAP => Some(Self::Munmap),
            SYS_PIPE => Some(Self::Pipe),
            SYS_READ => Some(Self::Read),
            SYS_CLOSE => Some(Self::Close),
            SYS_WAITPID => Some(Self::WaitPid),
            SYS_OPEN => Some(Self::Open),
            SYS_LSEEK => Some(Self::Lseek),
            SYS_MKDIR => Some(Self::Mkdir),
            SYS_UNLINK => Some(Self::Unlink),
            SYS_STAT => Some(Self::Stat),
            SYS_SPAWN => Some(Self::Spawn),
            SYS_GETPPID => Some(Self::GetPpid),
            SYS_RMDIR => Some(Self::Rmdir),
            SYS_READDIR => Some(Self::Readdir),
            SYS_UPTIME_MS => Some(Self::UptimeMs),
            SYS_SPAWN_STDIO => Some(Self::SpawnStdio),
            SYS_SYNC => Some(Self::Sync),
            SYS_NET_INFO => Some(Self::NetInfo),
            SYS_NET_CONFIG => Some(Self::NetConfig),
            SYS_ICMP_PING => Some(Self::IcmpPing),
            SYS_SOCKET => Some(Self::Socket),
            SYS_BIND => Some(Self::Bind),
            SYS_LISTEN => Some(Self::Listen),
            SYS_ACCEPT => Some(Self::Accept),
            SYS_CONNECT => Some(Self::Connect),
            SYS_SENDTO => Some(Self::SendTo),
            SYS_RECVFROM => Some(Self::RecvFrom),
            SYS_SETSOCKOPT => Some(Self::SetSockOpt),
            SYS_DNS_RESOLVE => Some(Self::DnsResolve),
            SYS_SHUTDOWN => Some(Self::Shutdown),
            SYS_CLOCK_GETTIME => Some(Self::ClockGettime),
            SYS_CLOCK_SETTIME => Some(Self::ClockSettime),
            SYS_GETRANDOM => Some(Self::Getrandom),
            _ => None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnStdioOptions {
    pub path_ptr: u64,
    pub path_len: u64,
    pub argv_ptr: u64,
    pub argc: u64,
    pub envp_ptr: u64,
    pub envc: u64,
    pub stdio_fds: [i64; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetInfo {
    pub link_up: u32,
    pub mac: [u8; 6],
    pub arp_entries: u16,
    pub ipv4: u32,
    pub netmask: u32,
    pub gateway: u32,
    pub dns_server: [u8; 4],
    pub tx_packets: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub rx_bytes: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetConfig {
    pub ipv4: u32,
    pub netmask: u32,
    pub gateway: u32,
    pub dns_server: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SockAddrIn {
    pub family: u16,
    pub port_be: u16,
    pub address: [u8; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

pub const fn error(errno: i64) -> i64 {
    -errno
}

pub const fn is_user_canonical(address: u64) -> bool {
    address <= USER_ADDRESS_MAX
}

pub const fn is_user_range(address: u64, length: u64) -> bool {
    if length == 0 {
        return is_user_canonical(address);
    }
    match address.checked_add(length - 1) {
        Some(end) => is_user_canonical(address) && is_user_canonical(end),
        None => false,
    }
}

pub const fn validate_user_range(address: u64, length: u64) -> Result<(), UserRangeError> {
    if length != 0 && address == 0 {
        return Err(UserRangeError::NullPointer);
    }
    if length == 0 {
        return if is_user_canonical(address) {
            Ok(())
        } else {
            Err(UserRangeError::OutsideUserSpace)
        };
    }
    match address.checked_add(length - 1) {
        Some(end) if is_user_canonical(address) && is_user_canonical(end) => Ok(()),
        Some(_) => Err(UserRangeError::OutsideUserSpace),
        None => Err(UserRangeError::Overflow),
    }
}

pub const fn user_page_flags_allow(flags: u64, writable: bool) -> bool {
    flags & (USER_PAGE_PRESENT | USER_PAGE_USER) == USER_PAGE_PRESENT | USER_PAGE_USER
        && (!writable || flags & USER_PAGE_WRITABLE != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserPageMapping {
    pub virtual_address: u64,
    pub physical_address: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VirtualMemoryArea {
    pub start: u64,
    pub length: u64,
    pub prot: u32,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmaError {
    InvalidAddress,
    InvalidLength,
    InvalidProtection,
    InvalidFlags,
    Overlap,
    Capacity,
    NotFound,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Descriptor {
    Null,
    Console,
    Stdout,
    Stderr,
    PipeReader(u16),
    PipeWriter(u16),
    VfsFile(u64),
    Socket(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DescriptorError {
    InvalidDescriptor,
    Capacity,
}

pub struct DescriptorTable {
    entries: [Option<Descriptor>; MAX_DESCRIPTORS],
}

impl DescriptorTable {
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_DESCRIPTORS],
        }
    }

    pub fn initialize_standard(&mut self) {
        self.entries[0] = Some(Descriptor::Console);
        self.entries[1] = Some(Descriptor::Stdout);
        self.entries[2] = Some(Descriptor::Stderr);
    }

    pub fn set_standard(&mut self, descriptors: [Descriptor; 3]) {
        for (slot, descriptor) in self.entries[..3].iter_mut().zip(descriptors) {
            *slot = Some(descriptor);
        }
    }

    pub fn inherit_standard(&self) -> Self {
        let mut child = Self::new();
        child.entries[..3].copy_from_slice(&self.entries[..3]);
        child
    }

    pub fn get(&self, descriptor: u64) -> Result<Descriptor, DescriptorError> {
        let index = usize::try_from(descriptor).map_err(|_| DescriptorError::InvalidDescriptor)?;
        self.entries
            .get(index)
            .and_then(Option::as_ref)
            .copied()
            .ok_or(DescriptorError::InvalidDescriptor)
    }

    pub fn allocate(&mut self, descriptor: Descriptor) -> Result<u64, DescriptorError> {
        let index = self
            .entries
            .iter()
            .position(Option::is_none)
            .ok_or(DescriptorError::Capacity)?;
        self.entries[index] = Some(descriptor);
        Ok(index as u64)
    }

    pub fn replace(
        &mut self,
        descriptor: u64,
        value: Descriptor,
    ) -> Result<Descriptor, DescriptorError> {
        let index = usize::try_from(descriptor).map_err(|_| DescriptorError::InvalidDescriptor)?;
        let entry = self
            .entries
            .get_mut(index)
            .ok_or(DescriptorError::InvalidDescriptor)?;
        let previous = entry
            .replace(value)
            .ok_or(DescriptorError::InvalidDescriptor)?;
        Ok(previous)
    }

    pub fn allocate_pair(
        &mut self,
        first: Descriptor,
        second: Descriptor,
    ) -> Result<[u64; 2], DescriptorError> {
        let first_index = self
            .entries
            .iter()
            .position(Option::is_none)
            .ok_or(DescriptorError::Capacity)?;
        let second_index = self
            .entries
            .iter()
            .enumerate()
            .skip(first_index + 1)
            .find_map(|(index, entry)| entry.is_none().then_some(index))
            .ok_or(DescriptorError::Capacity)?;
        self.entries[first_index] = Some(first);
        self.entries[second_index] = Some(second);
        Ok([first_index as u64, second_index as u64])
    }

    pub fn close(&mut self, descriptor: u64) -> Result<Descriptor, DescriptorError> {
        let index = usize::try_from(descriptor).map_err(|_| DescriptorError::InvalidDescriptor)?;
        let entry = self
            .entries
            .get_mut(index)
            .ok_or(DescriptorError::InvalidDescriptor)?;
        entry.take().ok_or(DescriptorError::InvalidDescriptor)
    }

    pub fn take_all(&mut self) -> [Option<Descriptor>; MAX_DESCRIPTORS] {
        core::mem::replace(&mut self.entries, [None; MAX_DESCRIPTORS])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct UdinStat {
    pub inode: u64,
    pub size: u64,
    pub mode: u32,
    pub file_type: u32,
}

impl UdinStat {
    pub const BYTE_SIZE: usize = 24;

    pub fn to_bytes(self) -> [u8; Self::BYTE_SIZE] {
        let mut bytes = [0; Self::BYTE_SIZE];
        bytes[..8].copy_from_slice(&self.inode.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.size.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.mode.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.file_type.to_le_bytes());
        bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipeError {
    WouldBlock,
    BrokenPipe,
    EndOfFile,
}

pub struct PipeState {
    buffer: [u8; PIPE_BUFFER_SIZE],
    read_position: usize,
    write_position: usize,
    length: usize,
    readers: u16,
    writers: u16,
}

impl PipeState {
    pub const fn new() -> Self {
        Self {
            buffer: [0; PIPE_BUFFER_SIZE],
            read_position: 0,
            write_position: 0,
            length: 0,
            readers: 1,
            writers: 1,
        }
    }

    pub fn read(&mut self, destination: &mut [u8]) -> Result<usize, PipeError> {
        if self.length == 0 {
            return if self.writers == 0 {
                Ok(0)
            } else {
                Err(PipeError::WouldBlock)
            };
        }
        let count = destination.len().min(self.length);
        for byte in destination.iter_mut().take(count) {
            *byte = self.buffer[self.read_position];
            self.read_position = (self.read_position + 1) % PIPE_BUFFER_SIZE;
        }
        self.length -= count;
        Ok(count)
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<usize, PipeError> {
        if self.readers == 0 {
            return Err(PipeError::BrokenPipe);
        }
        if self.length == PIPE_BUFFER_SIZE {
            return Err(PipeError::WouldBlock);
        }
        let count = bytes.len().min(PIPE_BUFFER_SIZE - self.length);
        for byte in bytes.iter().take(count) {
            self.buffer[self.write_position] = *byte;
            self.write_position = (self.write_position + 1) % PIPE_BUFFER_SIZE;
        }
        self.length += count;
        Ok(count)
    }

    pub fn close_reader(&mut self) {
        self.readers = self.readers.saturating_sub(1);
    }

    pub fn open_reader(&mut self) {
        self.readers = self.readers.saturating_add(1);
    }

    pub fn open_writer(&mut self) {
        self.writers = self.writers.saturating_add(1);
    }

    pub fn close_writer(&mut self) {
        self.writers = self.writers.saturating_sub(1);
    }

    pub const fn has_readers(&self) -> bool {
        self.readers != 0
    }

    pub const fn has_writers(&self) -> bool {
        self.writers != 0
    }

    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub const fn is_full(&self) -> bool {
        self.length == PIPE_BUFFER_SIZE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddressSpaceError {
    DuplicateVirtualAddress,
    MappingCapacity,
}

pub struct UserAddressSpaceMetadata {
    root_frame: u64,
    mappings: Vec<UserPageMapping>,
    vmas: Vec<VirtualMemoryArea>,
}

impl UserAddressSpaceMetadata {
    pub const fn new(root_frame: u64) -> Self {
        Self {
            root_frame,
            mappings: Vec::new(),
            vmas: Vec::new(),
        }
    }

    pub const fn root_frame(&self) -> u64 {
        self.root_frame
    }

    pub fn try_reserve_mapping(&mut self) -> Result<(), AddressSpaceError> {
        self.mappings
            .try_reserve(1)
            .map_err(|_| AddressSpaceError::MappingCapacity)
    }

    pub fn record_mapping(&mut self, mapping: UserPageMapping) -> Result<(), AddressSpaceError> {
        if self
            .mappings
            .iter()
            .any(|existing| existing.virtual_address == mapping.virtual_address)
        {
            return Err(AddressSpaceError::DuplicateVirtualAddress);
        }
        if self.mappings.len() == self.mappings.capacity() {
            return Err(AddressSpaceError::MappingCapacity);
        }
        self.mappings.push(mapping);
        Ok(())
    }

    pub fn remove_mapping(&mut self, virtual_address: u64) -> Option<UserPageMapping> {
        let index = self
            .mappings
            .iter()
            .position(|mapping| mapping.virtual_address == virtual_address)?;
        Some(self.mappings.swap_remove(index))
    }

    pub fn mappings(&self) -> &[UserPageMapping] {
        &self.mappings
    }

    pub fn vmas(&self) -> &[VirtualMemoryArea] {
        &self.vmas
    }

    pub fn reserve_vma(&mut self, vma: VirtualMemoryArea) -> Result<(), VmaError> {
        if vma.start & (PAGE_SIZE - 1) != 0 || vma.length == 0 {
            return Err(VmaError::InvalidAddress);
        }
        let end = vma
            .start
            .checked_add(vma.length)
            .filter(|end| *end <= USER_ADDRESS_MAX + 1)
            .ok_or(VmaError::InvalidLength)?;
        if vma.prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0
            || vma.prot & PROT_READ == 0
            || vma.prot & PROT_WRITE != 0 && vma.prot & PROT_EXEC != 0
        {
            return Err(VmaError::InvalidProtection);
        }
        if vma.flags != MAP_PRIVATE | MAP_ANONYMOUS {
            return Err(VmaError::InvalidFlags);
        }
        if self.vmas.iter().any(|existing| {
            let existing_end = existing.start + existing.length;
            vma.start < existing_end && existing.start < end
        }) {
            return Err(VmaError::Overlap);
        }
        if self.vmas.len() == MAX_VMAS {
            return Err(VmaError::Capacity);
        }
        self.vmas.try_reserve(1).map_err(|_| VmaError::Capacity)?;
        self.vmas.push(vma);
        Ok(())
    }

    pub fn remove_vma(&mut self, start: u64, length: u64) -> Result<VirtualMemoryArea, VmaError> {
        let index = self
            .vmas
            .iter()
            .position(|vma| vma.start == start && vma.length == length)
            .ok_or(VmaError::NotFound)?;
        Ok(self.vmas.swap_remove(index))
    }

    pub fn destroy_with<E>(
        self,
        mut destroy_mapping: impl FnMut(UserPageMapping) -> Result<(), E>,
        destroy_root: impl FnOnce(u64) -> Result<(), E>,
    ) -> Result<(), E> {
        let Self {
            root_frame,
            mappings,
            vmas: _,
        } = self;
        for mapping in mappings {
            destroy_mapping(mapping)?;
        }
        destroy_root(root_frame)
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;

    use super::*;

    #[test]
    fn syscall_table_and_error_values_match_v1() {
        assert_eq!(SyscallNumber::from_raw(SYS_EXIT), Some(SyscallNumber::Exit));
        assert_eq!(
            SyscallNumber::from_raw(SYS_WRITE),
            Some(SyscallNumber::Write)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_YIELD),
            Some(SyscallNumber::Yield)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_SLEEP_MS),
            Some(SyscallNumber::SleepMs)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_GETPID),
            Some(SyscallNumber::GetPid)
        );
        assert_eq!(SyscallNumber::from_raw(SYS_MMAP), Some(SyscallNumber::Mmap));
        assert_eq!(
            SyscallNumber::from_raw(SYS_MUNMAP),
            Some(SyscallNumber::Munmap)
        );
        assert_eq!(SyscallNumber::from_raw(SYS_PIPE), Some(SyscallNumber::Pipe));
        assert_eq!(SyscallNumber::from_raw(SYS_READ), Some(SyscallNumber::Read));
        assert_eq!(
            SyscallNumber::from_raw(SYS_CLOSE),
            Some(SyscallNumber::Close)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_WAITPID),
            Some(SyscallNumber::WaitPid)
        );
        assert_eq!(SyscallNumber::from_raw(SYS_OPEN), Some(SyscallNumber::Open));
        assert_eq!(
            SyscallNumber::from_raw(SYS_LSEEK),
            Some(SyscallNumber::Lseek)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_MKDIR),
            Some(SyscallNumber::Mkdir)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_UNLINK),
            Some(SyscallNumber::Unlink)
        );
        assert_eq!(SyscallNumber::from_raw(SYS_STAT), Some(SyscallNumber::Stat));
        assert_eq!(
            SyscallNumber::from_raw(SYS_SPAWN),
            Some(SyscallNumber::Spawn)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_GETPPID),
            Some(SyscallNumber::GetPpid)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_RMDIR),
            Some(SyscallNumber::Rmdir)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_READDIR),
            Some(SyscallNumber::Readdir)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_UPTIME_MS),
            Some(SyscallNumber::UptimeMs)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_SPAWN_STDIO),
            Some(SyscallNumber::SpawnStdio)
        );
        assert_eq!(SyscallNumber::from_raw(SYS_SYNC), Some(SyscallNumber::Sync));
        assert_eq!(
            SyscallNumber::from_raw(SYS_NET_INFO),
            Some(SyscallNumber::NetInfo)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_NET_CONFIG),
            Some(SyscallNumber::NetConfig)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_ICMP_PING),
            Some(SyscallNumber::IcmpPing)
        );
        assert_eq!(core::mem::size_of::<SpawnStdioOptions>(), 72);
        assert_eq!(core::mem::size_of::<NetInfo>(), 64);
        assert_eq!(core::mem::size_of::<NetConfig>(), 16);
        assert_eq!(core::mem::size_of::<SockAddrIn>(), 8);
        assert_eq!(
            SyscallNumber::from_raw(SYS_SOCKET),
            Some(SyscallNumber::Socket)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_RECVFROM),
            Some(SyscallNumber::RecvFrom)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_SETSOCKOPT),
            Some(SyscallNumber::SetSockOpt)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_DNS_RESOLVE),
            Some(SyscallNumber::DnsResolve)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_CLOCK_GETTIME),
            Some(SyscallNumber::ClockGettime)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_CLOCK_SETTIME),
            Some(SyscallNumber::ClockSettime)
        );
        assert_eq!(
            SyscallNumber::from_raw(SYS_GETRANDOM),
            Some(SyscallNumber::Getrandom)
        );
        assert_eq!(core::mem::size_of::<Timespec>(), 16);
        assert_eq!(error(EINVAL), -22);
        assert_eq!(error(EFAULT), -14);
        assert_eq!(error(ENOMEM), -12);
        assert_eq!(error(ENOSYS), -38);
        assert_eq!(error(ECHILD), -10);
        assert_eq!(USER_PAGE_FAULT_EXIT_CODE, -14);
        assert_eq!(USER_ILLEGAL_EXIT_CODE, -22);
        assert_eq!(USER_DIVIDE_EXIT_CODE, -33);
    }

    #[test]
    fn user_address_range_checks_lower_half_edges_and_overflow() {
        assert!(is_user_canonical(0));
        assert!(is_user_canonical(USER_ADDRESS_MAX));
        assert!(!is_user_canonical(USER_ADDRESS_MAX + 1));
        assert!(is_user_range(USER_ADDRESS_MAX - 15, 16));
        assert!(!is_user_range(USER_ADDRESS_MAX - 15, 17));
        assert!(!is_user_range(u64::MAX - 2, 8));
        assert!(is_user_range(USER_ADDRESS_MAX + 1, 0) == false);
    }

    #[test]
    fn user_range_rejects_null_higher_half_and_overflow() {
        assert_eq!(validate_user_range(0, 1), Err(UserRangeError::NullPointer));
        assert_eq!(
            validate_user_range(USER_ADDRESS_MAX + 1, 1),
            Err(UserRangeError::OutsideUserSpace)
        );
        assert_eq!(
            validate_user_range(u64::MAX - 1, 4),
            Err(UserRangeError::Overflow)
        );
        assert_eq!(validate_user_range(USER_ADDRESS_MAX, 1), Ok(()));
    }

    #[test]
    fn user_page_flags_require_present_user_and_optional_writable() {
        let readable = USER_PAGE_PRESENT | USER_PAGE_USER;
        assert!(user_page_flags_allow(readable, false));
        assert!(!user_page_flags_allow(readable, true));
        assert!(user_page_flags_allow(readable | USER_PAGE_WRITABLE, true));
        assert!(!user_page_flags_allow(USER_PAGE_PRESENT, false));
        assert!(!user_page_flags_allow(USER_PAGE_USER, false));
    }

    #[test]
    fn vma_rejects_overlap_writable_executable_and_capacity() {
        let mut metadata = UserAddressSpaceMetadata::new(0x1000);
        metadata
            .reserve_vma(VirtualMemoryArea {
                start: 0x1000,
                length: 0x3000,
                prot: PROT_READ | PROT_WRITE,
                flags: MAP_PRIVATE | MAP_ANONYMOUS,
            })
            .unwrap();
        assert_eq!(
            metadata.reserve_vma(VirtualMemoryArea {
                start: 0x3000,
                length: 0x1000,
                prot: PROT_READ,
                flags: MAP_PRIVATE | MAP_ANONYMOUS,
            }),
            Err(VmaError::Overlap)
        );
        assert_eq!(
            metadata.reserve_vma(VirtualMemoryArea {
                start: 0x5000,
                length: 0x1000,
                prot: PROT_READ | PROT_WRITE | PROT_EXEC,
                flags: MAP_PRIVATE | MAP_ANONYMOUS,
            }),
            Err(VmaError::InvalidProtection)
        );
        assert_eq!(
            metadata.remove_vma(0x1000, 0x3000),
            Ok(VirtualMemoryArea {
                start: 0x1000,
                length: 0x3000,
                prot: PROT_READ | PROT_WRITE,
                flags: MAP_PRIVATE | MAP_ANONYMOUS,
            })
        );
        assert!(metadata.vmas().is_empty());
    }

    #[test]
    fn pipe_ring_supports_partial_read_eof_and_broken_pipe() {
        let mut pipe = PipeState::new();
        let mut data = [0u8; 3];
        assert_eq!(pipe.write(b"abcdef"), Ok(6));
        assert_eq!(pipe.read(&mut data), Ok(3));
        assert_eq!(&data, b"abc");
        let mut remainder = [0u8; 3];
        assert_eq!(pipe.read(&mut remainder), Ok(3));
        assert_eq!(&remainder, b"def");
        assert_eq!(pipe.write(b"xy"), Ok(2));
        pipe.close_writer();
        assert_eq!(pipe.read(&mut data), Ok(2));
        assert_eq!(pipe.read(&mut data), Ok(0));
        pipe.close_reader();
        assert_eq!(pipe.write(b"z"), Err(PipeError::BrokenPipe));
    }

    #[test]
    fn pipe_ring_reports_full_and_empty_backpressure() {
        let mut pipe = PipeState::new();
        let data = [0u8; PIPE_BUFFER_SIZE];
        assert_eq!(pipe.write(&data), Ok(PIPE_BUFFER_SIZE));
        assert_eq!(pipe.write(b"x"), Err(PipeError::WouldBlock));
        let mut read = [0u8; 1];
        assert_eq!(pipe.read(&mut read), Ok(1));
        assert_eq!(pipe.write(b"x"), Ok(1));
    }

    #[test]
    fn descriptor_table_allocates_standard_and_pipe_pair() {
        let mut table = DescriptorTable::new();
        table.initialize_standard();
        assert_eq!(table.get(0), Ok(Descriptor::Console));
        assert_eq!(table.get(1), Ok(Descriptor::Stdout));
        assert_eq!(table.get(2), Ok(Descriptor::Stderr));
        let inherited = table.inherit_standard();
        assert_eq!(inherited.get(0), Ok(Descriptor::Console));
        assert_eq!(inherited.get(1), Ok(Descriptor::Stdout));
        assert_eq!(inherited.get(2), Ok(Descriptor::Stderr));
        assert_eq!(inherited.get(3), Err(DescriptorError::InvalidDescriptor));
        assert_eq!(
            table.allocate_pair(Descriptor::PipeReader(7), Descriptor::PipeWriter(7)),
            Ok([3, 4])
        );
        assert_eq!(table.close(3), Ok(Descriptor::PipeReader(7)));
        assert_eq!(table.close(4), Ok(Descriptor::PipeWriter(7)));
        assert_eq!(table.close(3), Err(DescriptorError::InvalidDescriptor));
        let reserved = table.allocate(Descriptor::Null).unwrap();
        assert_eq!(
            table.replace(reserved, Descriptor::VfsFile(0x1_0000)),
            Ok(Descriptor::Null)
        );
        assert_eq!(table.get(reserved), Ok(Descriptor::VfsFile(0x1_0000)));
    }

    #[test]
    fn descriptor_table_enforces_capacity_and_reuses_closed_slots() {
        let mut table = DescriptorTable::new();
        table.initialize_standard();
        let descriptors: Vec<_> = (3..MAX_DESCRIPTORS)
            .map(|_| table.allocate(Descriptor::Null).unwrap())
            .collect();
        assert_eq!(descriptors.len(), MAX_DESCRIPTORS - 3);
        assert_eq!(
            table.allocate(Descriptor::Null),
            Err(DescriptorError::Capacity)
        );
        assert_eq!(table.close(7), Ok(Descriptor::Null));
        assert_eq!(table.allocate(Descriptor::VfsFile(42)), Ok(7));
    }

    #[test]
    fn address_space_metadata_tracks_and_releases_each_mapping_once() {
        let allocated: [Cell<bool>; 7] = core::array::from_fn(|_| Cell::new(false));
        let root_frame = allocate_fake_frame(&allocated).unwrap();
        let first_tables = [
            allocate_fake_frame(&allocated).unwrap(),
            allocate_fake_frame(&allocated).unwrap(),
        ];
        let second_tables = [
            allocate_fake_frame(&allocated).unwrap(),
            allocate_fake_frame(&allocated).unwrap(),
        ];
        let first = allocate_fake_frame(&allocated).unwrap();
        let second = allocate_fake_frame(&allocated).unwrap();
        let mut address_space = UserAddressSpaceMetadata::new(root_frame);

        address_space.try_reserve_mapping().unwrap();
        address_space
            .record_mapping(UserPageMapping {
                virtual_address: 0x400000,
                physical_address: first,
            })
            .unwrap();
        address_space.try_reserve_mapping().unwrap();
        address_space
            .record_mapping(UserPageMapping {
                virtual_address: 0x7fff_ffff_e000,
                physical_address: second,
            })
            .unwrap();
        assert_eq!(
            address_space.record_mapping(UserPageMapping {
                virtual_address: 0x400000,
                physical_address: second,
            }),
            Err(AddressSpaceError::DuplicateVirtualAddress)
        );

        address_space
            .destroy_with(
                |mapping| {
                    let tables = if mapping.virtual_address == 0x400000 {
                        first_tables
                    } else {
                        second_tables
                    };
                    for table in tables {
                        free_fake_frame(&allocated, table);
                    }
                    free_fake_frame(&allocated, mapping.physical_address);
                    Ok::<(), ()>(())
                },
                |root| {
                    free_fake_frame(&allocated, root);
                    Ok(())
                },
            )
            .unwrap();
        assert!(allocated.iter().all(|used| !used.get()));
    }

    #[test]
    fn address_space_destroy_stops_on_mapping_teardown_error() {
        let mut address_space = UserAddressSpaceMetadata::new(0x1000);
        address_space.try_reserve_mapping().unwrap();
        address_space
            .record_mapping(UserPageMapping {
                virtual_address: 0x400000,
                physical_address: 0x2000,
            })
            .unwrap();
        let mut root_released = false;
        let result = address_space.destroy_with(
            |_| Err::<(), _>(AddressSpaceError::MappingCapacity),
            |_| {
                root_released = true;
                Ok(())
            },
        );
        assert_eq!(result, Err(AddressSpaceError::MappingCapacity));
        assert!(!root_released);
    }

    fn allocate_fake_frame(allocated: &[Cell<bool>]) -> Option<u64> {
        let index = allocated.iter().position(|used| !used.get())?;
        allocated[index].set(true);
        Some((index as u64 + 1) * 4096)
    }

    fn free_fake_frame(allocated: &[Cell<bool>], frame: u64) {
        let index = (frame / 4096 - 1) as usize;
        assert!(allocated[index].replace(false));
    }
}
