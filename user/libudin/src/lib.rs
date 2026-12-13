#![no_std]

extern crate alloc;

use alloc::ffi::CString;
use alloc::string::String;
use alloc::vec::Vec;
use core::alloc::Layout;
use core::ffi::CStr;
use core::fmt;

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
pub const SYS_SPAWN_STDIO: u64 = udin_udinsys::SYS_SPAWN_STDIO;
pub const SYS_SYNC: u64 = udin_udinsys::SYS_SYNC;
pub const SYS_NET_INFO: u64 = udin_udinsys::SYS_NET_INFO;
pub const SYS_NET_CONFIG: u64 = udin_udinsys::SYS_NET_CONFIG;
pub const SYS_ICMP_PING: u64 = udin_udinsys::SYS_ICMP_PING;
pub const SYS_SOCKET: u64 = udin_udinsys::SYS_SOCKET;
pub const SYS_BIND: u64 = udin_udinsys::SYS_BIND;
pub const SYS_LISTEN: u64 = udin_udinsys::SYS_LISTEN;
pub const SYS_ACCEPT: u64 = udin_udinsys::SYS_ACCEPT;
pub const SYS_CONNECT: u64 = udin_udinsys::SYS_CONNECT;
pub const SYS_SENDTO: u64 = udin_udinsys::SYS_SENDTO;
pub const SYS_RECVFROM: u64 = udin_udinsys::SYS_RECVFROM;
pub const SYS_SETSOCKOPT: u64 = udin_udinsys::SYS_SETSOCKOPT;
pub const SYS_DNS_RESOLVE: u64 = udin_udinsys::SYS_DNS_RESOLVE;
pub const SYS_SHUTDOWN: u64 = udin_udinsys::SYS_SHUTDOWN;
pub const SYS_CLOCK_GETTIME: u64 = udin_udinsys::SYS_CLOCK_GETTIME;
pub const SYS_CLOCK_SETTIME: u64 = udin_udinsys::SYS_CLOCK_SETTIME;
pub const SYS_GETRANDOM: u64 = udin_udinsys::SYS_GETRANDOM;
pub const SHUT_WR: u64 = udin_udinsys::SHUT_WR;
pub const GETRANDOM_MAX_BYTES: usize = udin_udinsys::GETRANDOM_MAX_BYTES;

pub use udin_net::Ipv4Addr;
pub use udin_udinsys::{NetConfig, NetInfo, Timespec, CLOCK_MONOTONIC, CLOCK_REALTIME};
pub use udin_udinsys::{SockAddrIn, AF_INET, SOCK_DGRAM, SOCK_STREAM};

pub const SOL_SOCKET: u64 = 1;
pub const SO_RCVTIMEO: u64 = 20;

pub const fn htons(port: u16) -> u16 {
    port.to_be()
}

pub const fn ntohs(port_be: u16) -> u16 {
    u16::from_be(port_be)
}

pub const fn sockaddr_ipv4(address: [u8; 4], port: u16) -> SockAddrIn {
    SockAddrIn {
        family: AF_INET as u16,
        port_be: htons(port),
        address,
    }
}

pub const PROT_READ: u32 = 1;
pub const PROT_WRITE: u32 = 2;
pub const PROT_EXEC: u32 = 4;
pub const MAP_PRIVATE: u32 = 1;
pub const MAP_ANONYMOUS: u32 = 2;
pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0x40;
pub const O_TRUNC: u32 = 0x200;
pub const O_APPEND: u32 = 0x400;
pub const SEEK_SET: u64 = 0;
pub const SEEK_CUR: u64 = 1;
pub const SEEK_END: u64 = 2;
pub const PAGE_SIZE: usize = 4096;
pub const MAX_PATH_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Errno(pub i64);

pub type SysResult<T> = Result<T, Errno>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct UdinStat {
    pub inode: u64,
    pub size: u64,
    pub mode: u32,
    pub file_type: u32,
}

pub const FILE_TYPE_REGULAR: u32 = 1;
pub const FILE_TYPE_DIRECTORY: u32 = 2;
pub const FILE_TYPE_CHARACTER: u32 = 3;

pub mod env {
    use super::{CStr, CString, Errno, String, SysResult, Vec};
    use alloc::string::ToString;

    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    pub struct Environment {
        entries: Vec<(String, String)>,
    }

    impl Environment {
        /// Copies the kernel-provided, null-terminated environment vector.
        ///
        /// # Safety
        /// `envp` must point to a readable null-terminated vector of readable
        /// NUL-terminated strings for the duration of this call.
        pub unsafe fn from_envp(envp: *const *const u8) -> SysResult<Self> {
            if envp.is_null() {
                return Err(Errno(14));
            }
            let mut environment = Self::default();
            for index in 0..=32 {
                // SAFETY: The caller guarantees a null-terminated pointer vector.
                let pointer = unsafe { *envp.add(index) };
                if pointer.is_null() {
                    return Ok(environment);
                }
                // SAFETY: Each non-null vector entry is a valid C string.
                let value = unsafe { CStr::from_ptr(pointer.cast()) };
                let value = core::str::from_utf8(value.to_bytes()).map_err(|_| Errno(22))?;
                let Some((key, value)) = value.split_once('=') else {
                    return Err(Errno(22));
                };
                environment.setenv(key, value, true)?;
            }
            Err(Errno(22))
        }

        pub fn getenv(&self, key: &str) -> Option<&str> {
            self.entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        }

        pub fn setenv(&mut self, key: &str, value: &str, overwrite: bool) -> SysResult<()> {
            if !valid_key(key) || value.contains('\0') {
                return Err(Errno(22));
            }
            if let Some((_, existing)) = self.entries.iter_mut().find(|(name, _)| name == key) {
                if overwrite {
                    existing.clear();
                    existing.push_str(value);
                }
                return Ok(());
            }
            self.entries.push((key.to_string(), value.to_string()));
            Ok(())
        }

        pub fn unsetenv(&mut self, key: &str) -> SysResult<bool> {
            if !valid_key(key) {
                return Err(Errno(22));
            }
            let Some(index) = self.entries.iter().position(|(name, _)| name == key) else {
                return Ok(false);
            };
            self.entries.remove(index);
            Ok(true)
        }

        pub fn environ(&self) -> impl Iterator<Item = (&str, &str)> {
            self.entries
                .iter()
                .map(|(key, value)| (key.as_str(), value.as_str()))
        }

        pub fn to_cstrings(&self) -> SysResult<Vec<CString>> {
            self.entries
                .iter()
                .map(|(key, value)| {
                    CString::new(alloc::format!("{key}={value}")).map_err(|_| Errno(22))
                })
                .collect()
        }
    }

    fn valid_key(key: &str) -> bool {
        let mut bytes = key.bytes();
        bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    }
}

pub mod path {
    use super::{env::Environment, stat, Errno, SysResult, UdinStat, FILE_TYPE_DIRECTORY};
    use alloc::format;
    use alloc::string::{String, ToString};
    use alloc::vec::Vec;

    pub fn cwd(environment: &Environment) -> &str {
        environment
            .getenv("PWD")
            .filter(|path| path.starts_with('/') && !path.contains('\0'))
            .unwrap_or("/")
    }

    pub fn resolve_path(cwd: &str, path: &str) -> SysResult<String> {
        if cwd.is_empty() || !cwd.starts_with('/') || path.is_empty() || path.contains('\0') {
            return Err(Errno(22));
        }
        let combined = if path.starts_with('/') {
            path.to_string()
        } else {
            format!("{}/{}", cwd.trim_end_matches('/'), path)
        };
        let mut components = Vec::new();
        for component in combined.split('/') {
            match component {
                "" | "." => {}
                ".." => {
                    components.pop();
                }
                value => components.push(value),
            }
        }
        let resolved = if components.is_empty() {
            String::from("/")
        } else {
            format!("/{}", components.join("/"))
        };
        if resolved.len() > super::MAX_PATH_BYTES {
            return Err(Errno(22));
        }
        Ok(resolved)
    }

    pub fn chdir(environment: &mut Environment, path: &str) -> SysResult<()> {
        chdir_with(environment, path, |resolved| {
            let mut node = UdinStat::default();
            stat(resolved, &mut node)?;
            Ok(node)
        })
    }

    pub fn chdir_with(
        environment: &mut Environment,
        path: &str,
        mut lookup: impl FnMut(&str) -> SysResult<UdinStat>,
    ) -> SysResult<()> {
        let resolved = resolve_path(cwd(environment), path)?;
        let node = lookup(&resolved)?;
        if node.file_type != FILE_TYPE_DIRECTORY {
            return Err(Errno(20));
        }
        environment.setenv("PWD", &resolved, true)
    }
}

pub mod args {
    use super::{Errno, SysResult};
    use alloc::vec::Vec;

    #[derive(Debug, PartialEq, Eq)]
    pub struct ParsedFlags<'a> {
        pub flags: Vec<char>,
        pub operands: Vec<&'a str>,
    }

    pub fn parse_short_flags<'a>(
        arguments: &'a [&'a str],
        supported: &[char],
    ) -> SysResult<ParsedFlags<'a>> {
        let mut result = ParsedFlags {
            flags: Vec::new(),
            operands: Vec::new(),
        };
        let mut options = true;
        for argument in arguments {
            if options && *argument == "--" {
                options = false;
            } else if options && argument.starts_with('-') && *argument != "-" {
                for flag in argument[1..].chars() {
                    if !supported.contains(&flag) {
                        return Err(Errno(22));
                    }
                    result.flags.push(flag);
                }
            } else {
                options = false;
                result.operands.push(argument);
            }
        }
        Ok(result)
    }
}

fn result(raw: u64) -> SysResult<u64> {
    let signed = raw as i64;
    if signed < 0 {
        Err(Errno(-signed))
    } else {
        Ok(raw)
    }
}

#[cfg(target_arch = "x86_64")]
#[inline(always)]
fn syscall6(number: u64, args: [u64; 6]) -> u64 {
    let result: u64;
    // SAFETY: UdinSys v1 uses the x86-64 SYSCALL register convention.
    unsafe {
        core::arch::asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") args[0],
            in("rsi") args[1],
            in("rdx") args[2],
            in("r10") args[3],
            in("r8") args[4],
            in("r9") args[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result
}

#[cfg(not(target_arch = "x86_64"))]
#[inline(always)]
fn syscall6(_number: u64, _args: [u64; 6]) -> u64 {
    (-(38i64)) as u64
}

fn call(number: u64, args: [u64; 6]) -> SysResult<u64> {
    result(syscall6(number, args))
}

/// Invokes a syscall with raw ABI arguments.
///
/// # Safety
/// Pointer arguments must satisfy the syscall's user-memory contract. Passing
/// deliberately invalid user pointers is permitted for kernel validation tests.
pub unsafe fn syscall_raw(number: u64, args: [u64; 6]) -> SysResult<u64> {
    call(number, args)
}

pub fn write(fd: u64, bytes: &[u8]) -> SysResult<usize> {
    call(
        SYS_WRITE,
        [fd, bytes.as_ptr() as u64, bytes.len() as u64, 0, 0, 0],
    )
    .map(|count| count as usize)
}

pub fn read(fd: u64, bytes: &mut [u8]) -> SysResult<usize> {
    call(
        SYS_READ,
        [fd, bytes.as_mut_ptr() as u64, bytes.len() as u64, 0, 0, 0],
    )
    .map(|count| count as usize)
}

pub fn yield_now() -> SysResult<()> {
    call(SYS_YIELD, [0; 6]).map(|_| ())
}

pub fn sleep_ms(milliseconds: u64) -> SysResult<()> {
    call(SYS_SLEEP_MS, [milliseconds, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn getpid() -> SysResult<u64> {
    call(SYS_GETPID, [0; 6])
}

pub fn mmap(hint: *mut u8, length: usize, prot: u32, flags: u32) -> SysResult<*mut u8> {
    call(
        SYS_MMAP,
        [
            hint as u64,
            length as u64,
            u64::from(prot),
            u64::from(flags),
            0,
            0,
        ],
    )
    .map(|address| address as usize as *mut u8)
}

pub fn munmap(address: *mut u8, length: usize) -> SysResult<()> {
    call(SYS_MUNMAP, [address as u64, length as u64, 0, 0, 0, 0]).map(|_| ())
}

pub fn pipe(fds: &mut [u64; 2]) -> SysResult<()> {
    call(SYS_PIPE, [fds.as_mut_ptr() as u64, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn close(fd: u64) -> SysResult<()> {
    call(SYS_CLOSE, [fd, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn waitpid(pid: u64, status: &mut i32) -> SysResult<u64> {
    call(SYS_WAITPID, [pid, status as *mut i32 as u64, 0, 0, 0, 0])
}

pub fn open(path: &str, flags: u32, mode: u32) -> SysResult<u64> {
    call(
        SYS_OPEN,
        [
            path.as_ptr() as u64,
            path.len() as u64,
            u64::from(flags),
            u64::from(mode),
            0,
            0,
        ],
    )
}

pub fn lseek(fd: u64, offset: i64, whence: u64) -> SysResult<u64> {
    call(SYS_LSEEK, [fd, offset as u64, whence, 0, 0, 0])
}

pub fn mkdir(path: &str) -> SysResult<()> {
    call(
        SYS_MKDIR,
        [path.as_ptr() as u64, path.len() as u64, 0, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn unlink(path: &str) -> SysResult<()> {
    call(
        SYS_UNLINK,
        [path.as_ptr() as u64, path.len() as u64, 0, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn stat(path: &str, output: &mut UdinStat) -> SysResult<()> {
    call(
        SYS_STAT,
        [
            path.as_ptr() as u64,
            path.len() as u64,
            output as *mut UdinStat as u64,
            0,
            0,
            0,
        ],
    )
    .map(|_| ())
}

pub fn getppid() -> SysResult<u64> {
    call(SYS_GETPPID, [0; 6])
}

pub fn rmdir(path: &str) -> SysResult<()> {
    call(
        SYS_RMDIR,
        [path.as_ptr() as u64, path.len() as u64, 0, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn readdir(fd: u64, buffer: &mut [u8]) -> SysResult<usize> {
    call(
        SYS_READDIR,
        [fd, buffer.as_mut_ptr() as u64, buffer.len() as u64, 0, 0, 0],
    )
    .map(|count| count as usize)
}

pub fn uptime_ms() -> SysResult<u64> {
    call(SYS_UPTIME_MS, [0; 6])
}

pub fn clock_gettime(clock_id: u64, output: &mut Timespec) -> SysResult<()> {
    call(
        SYS_CLOCK_GETTIME,
        [clock_id, output as *mut Timespec as u64, 0, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn clock_settime(clock_id: u64, value: &Timespec) -> SysResult<()> {
    call(
        SYS_CLOCK_SETTIME,
        [clock_id, value as *const Timespec as u64, 0, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn getrandom(output: &mut [u8], flags: u64) -> SysResult<usize> {
    call(
        SYS_GETRANDOM,
        [
            output.as_mut_ptr() as u64,
            output.len() as u64,
            flags,
            0,
            0,
            0,
        ],
    )
    .map(|count| count as usize)
}

pub fn sync() -> SysResult<()> {
    call(SYS_SYNC, [0; 6]).map(|_| ())
}

pub fn net_info(info: &mut NetInfo) -> SysResult<()> {
    call(SYS_NET_INFO, [info as *mut NetInfo as u64, 0, 0, 0, 0, 0]).map(|_| ())
}

pub fn net_config(config: &NetConfig) -> SysResult<()> {
    call(
        SYS_NET_CONFIG,
        [config as *const NetConfig as u64, 0, 0, 0, 0, 0],
    )
    .map(|_| ())
}

pub fn icmp_ping(
    destination: u32,
    sequence: u32,
    payload_length: u32,
    timeout_ms: u64,
) -> SysResult<u64> {
    call(
        SYS_ICMP_PING,
        [
            u64::from(destination),
            u64::from(sequence),
            u64::from(payload_length),
            timeout_ms,
            0,
            0,
        ],
    )
}

pub fn socket(domain: u64, sock_type: u64, protocol: u64) -> SysResult<u64> {
    call(SYS_SOCKET, [domain, sock_type, protocol, 0, 0, 0])
}

pub fn bind(fd: u64, address: &SockAddrIn) -> SysResult<()> {
    call(
        SYS_BIND,
        [
            fd,
            address as *const SockAddrIn as u64,
            core::mem::size_of::<SockAddrIn>() as u64,
            0,
            0,
            0,
        ],
    )
    .map(|_| ())
}

pub fn listen(fd: u64, backlog: u64) -> SysResult<()> {
    call(SYS_LISTEN, [fd, backlog, 0, 0, 0, 0]).map(|_| ())
}

pub fn accept(
    fd: u64,
    address: Option<&mut SockAddrIn>,
    address_length: Option<&mut u32>,
) -> SysResult<u64> {
    call(
        SYS_ACCEPT,
        [
            fd,
            address.map_or(0, |value| value as *mut SockAddrIn as u64),
            address_length.map_or(0, |value| value as *mut u32 as u64),
            0,
            0,
            0,
        ],
    )
}

pub fn connect(fd: u64, address: &SockAddrIn) -> SysResult<()> {
    call(
        SYS_CONNECT,
        [
            fd,
            address as *const SockAddrIn as u64,
            core::mem::size_of::<SockAddrIn>() as u64,
            0,
            0,
            0,
        ],
    )
    .map(|_| ())
}

pub fn shutdown(fd: u64, how: u64) -> SysResult<()> {
    call(SYS_SHUTDOWN, [fd, how, 0, 0, 0, 0]).map(|_| ())
}

pub fn sendto(fd: u64, bytes: &[u8], address: &SockAddrIn) -> SysResult<usize> {
    call(
        SYS_SENDTO,
        [
            fd,
            bytes.as_ptr() as u64,
            bytes.len() as u64,
            0,
            address as *const SockAddrIn as u64,
            core::mem::size_of::<SockAddrIn>() as u64,
        ],
    )
    .map(|count| count as usize)
}

pub fn recvfrom(
    fd: u64,
    bytes: &mut [u8],
    address: Option<&mut SockAddrIn>,
    address_length: Option<&mut u32>,
) -> SysResult<usize> {
    call(
        SYS_RECVFROM,
        [
            fd,
            bytes.as_mut_ptr() as u64,
            bytes.len() as u64,
            0,
            address.map_or(0, |value| value as *mut SockAddrIn as u64),
            address_length.map_or(0, |value| value as *mut u32 as u64),
        ],
    )
    .map(|count| count as usize)
}

pub fn setsockopt(fd: u64, level: u64, name: u64, value: &[u8]) -> SysResult<()> {
    call(
        SYS_SETSOCKOPT,
        [
            fd,
            level,
            name,
            value.as_ptr() as u64,
            value.len() as u64,
            0,
        ],
    )
    .map(|_| ())
}

pub fn dns_resolve(hostname: &str, output_ipv4: &mut [u8; 4]) -> SysResult<()> {
    call(
        SYS_DNS_RESOLVE,
        [
            hostname.as_ptr() as u64,
            hostname.len() as u64,
            output_ipv4.as_mut_ptr() as u64,
            0,
            0,
            0,
        ],
    )
    .map(|_| ())
}

pub fn spawn(path: &CStr, argv: &[&CStr], envp: &[&CStr]) -> SysResult<u64> {
    if argv.len() > 32 || envp.len() > 32 {
        return Err(Errno(22));
    }
    let mut argv_pointers: [*const u8; 32] = [core::ptr::null(); 32];
    let mut envp_pointers: [*const u8; 32] = [core::ptr::null(); 32];
    for (slot, value) in argv_pointers.iter_mut().zip(argv) {
        *slot = value.as_ptr().cast();
    }
    for (slot, value) in envp_pointers.iter_mut().zip(envp) {
        *slot = value.as_ptr().cast();
    }
    call(
        SYS_SPAWN,
        [
            path.as_ptr() as u64,
            path.to_bytes().len() as u64,
            argv_pointers.as_ptr() as u64,
            argv.len() as u64,
            envp_pointers.as_ptr() as u64,
            envp.len() as u64,
        ],
    )
}

pub fn spawn_with_stdio(
    path: &CStr,
    argv: &[&CStr],
    envp: &[&CStr],
    stdio_fds: [i64; 3],
) -> SysResult<u64> {
    if argv.len() > 32 || envp.len() > 32 {
        return Err(Errno(22));
    }
    let mut argv_pointers: [*const u8; 32] = [core::ptr::null(); 32];
    let mut envp_pointers: [*const u8; 32] = [core::ptr::null(); 32];
    for (slot, value) in argv_pointers.iter_mut().zip(argv) {
        *slot = value.as_ptr().cast();
    }
    for (slot, value) in envp_pointers.iter_mut().zip(envp) {
        *slot = value.as_ptr().cast();
    }
    let options = udin_udinsys::SpawnStdioOptions {
        path_ptr: path.as_ptr() as u64,
        path_len: path.to_bytes().len() as u64,
        argv_ptr: argv_pointers.as_ptr() as u64,
        argc: argv.len() as u64,
        envp_ptr: envp_pointers.as_ptr() as u64,
        envc: envp.len() as u64,
        stdio_fds,
    };
    call(
        SYS_SPAWN_STDIO,
        [&options as *const _ as u64, 0, 0, 0, 0, 0],
    )
}

/// Calls `SYS_SPAWN` with raw ABI arguments.
///
/// # Safety
/// Pointer arguments must be valid user addresses unless deliberately testing
/// the kernel's invalid-pointer handling.
pub unsafe fn spawn_raw(args: [u64; 6]) -> SysResult<u64> {
    call(SYS_SPAWN, args)
}

pub fn exit(status: i32) -> ! {
    let _ = syscall6(SYS_EXIT, [status as u32 as u64, 0, 0, 0, 0, 0]);
    loop {
        core::hint::spin_loop();
    }
}

struct PrintWriter;

impl fmt::Write for PrintWriter {
    fn write_str(&mut self, mut text: &str) -> fmt::Result {
        while !text.is_empty() {
            let mut end = text.len().min(4096);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let (chunk, remainder) = text.split_at(end);
            match write(1, chunk.as_bytes()) {
                Ok(count) if count == chunk.len() => text = remainder,
                _ => return Err(fmt::Error),
            }
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(arguments: fmt::Arguments<'_>) {
    use fmt::Write;
    let _ = PrintWriter.write_fmt(arguments);
}

#[macro_export]
macro_rules! print {
    ($format:literal $(, $($arg:tt)*)?) => {
        $crate::_print(core::format_args!($format $(, $($arg)*)?))
    };
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::_print(core::format_args!("\n"))
    };
    ($format:literal $(, $($arg:tt)*)?) => {{
        $crate::_print(core::format_args!($format $(, $($arg)*)?));
        $crate::_print(core::format_args!("\n"));
    }};
}

pub mod allocator {
    use super::{Layout, PAGE_SIZE};
    use core::mem::{align_of, size_of};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct MappingHeader {
        base: *mut u8,
        length: usize,
    }

    pub struct MmapAllocatorCore;

    impl MmapAllocatorCore {
        /// Obtains a page-rounded mapping and returns an aligned allocation in it.
        ///
        /// # Safety
        /// `map` must return a writable mapping of at least the requested length
        /// or null. The mapping must remain valid until passed to `deallocate_with`.
        pub unsafe fn allocate_with(
            layout: Layout,
            mut map: impl FnMut(usize) -> *mut u8,
        ) -> *mut u8 {
            let alignment = layout.align().max(align_of::<MappingHeader>());
            let payload = layout.size().max(1);
            let Some(required) = payload
                .checked_add(size_of::<MappingHeader>())
                .and_then(|value| value.checked_add(alignment - 1))
            else {
                return core::ptr::null_mut();
            };
            let Some(length) = required
                .checked_add(PAGE_SIZE - 1)
                .map(|value| value & !(PAGE_SIZE - 1))
            else {
                return core::ptr::null_mut();
            };

            let base = map(length);
            if base.is_null() {
                return core::ptr::null_mut();
            }
            let Some(start) = (base as usize).checked_add(size_of::<MappingHeader>()) else {
                return core::ptr::null_mut();
            };
            let Some(aligned) = start
                .checked_add(alignment - 1)
                .map(|value| value & !(alignment - 1))
            else {
                return core::ptr::null_mut();
            };
            let user = aligned as *mut u8;
            // SAFETY: `user` is at least one header-sized offset into the mapping.
            let header = unsafe { user.sub(size_of::<MappingHeader>()) }.cast::<MappingHeader>();
            // SAFETY: The mapping has room for the header, alignment padding,
            // and payload; the header is aligned by `alignment`.
            unsafe {
                header.write(MappingHeader { base, length });
            }
            user
        }

        /// Releases the mapping that contains an allocation returned above.
        ///
        /// # Safety
        /// `pointer` must be a live allocation from `allocate_with`, and `unmap`
        /// must release the complete mapping described by its private header.
        pub unsafe fn deallocate_with(pointer: *mut u8, mut unmap: impl FnMut(*mut u8, usize)) {
            if pointer.is_null() {
                return;
            }
            // SAFETY: The caller guarantees that this allocation's header is live.
            let header = unsafe { pointer.sub(size_of::<MappingHeader>()) }.cast::<MappingHeader>();
            // SAFETY: The caller guarantees that this allocation's header is live.
            let mapping = unsafe { header.read() };
            unmap(mapping.base, mapping.length);
        }
    }
}

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
struct GlobalMmapAllocator;

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
unsafe impl core::alloc::GlobalAlloc for GlobalMmapAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: The kernel returns writable anonymous mappings and this
        // allocator returns each mapping only through the matching munmap.
        unsafe {
            allocator::MmapAllocatorCore::allocate_with(layout, |length| {
                mmap(
                    core::ptr::null_mut(),
                    length,
                    PROT_READ | PROT_WRITE,
                    MAP_PRIVATE | MAP_ANONYMOUS,
                )
                .map_or(core::ptr::null_mut(), |pointer| pointer)
            })
        }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, _layout: Layout) {
        // SAFETY: GlobalAlloc's caller supplies a live allocation from alloc.
        unsafe {
            allocator::MmapAllocatorCore::deallocate_with(pointer, |base, length| {
                let _ = munmap(base, length);
            });
        }
    }
}

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
#[global_allocator]
static GLOBAL_ALLOCATOR: GlobalMmapAllocator = GlobalMmapAllocator;

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
core::arch::global_asm!(
    r#"
    .global _start
    .type _start,@function
_start:
    xor rbp, rbp
    mov rdi, qword ptr [rsp]
    lea rsi, [rsp + 8]
    lea rdx, [rsi + rdi * 8 + 8]
    and rsp, -16
    call __udin_start
    ud2
    .size _start, .-_start
"#
);

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
#[no_mangle]
extern "C" fn __udin_start(argc: usize, argv: *const *const u8, envp: *const *const u8) -> ! {
    unsafe extern "C" {
        fn main(argc: usize, argv: *const *const u8, envp: *const *const u8) -> i32;
    }
    // SAFETY: `_start` derives argv and envp from the kernel's initial stack.
    let status = unsafe { main(argc, argv, envp) };
    exit(status)
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests {
    use super::allocator::MmapAllocatorCore;
    use super::{args, env::Environment, path, UdinStat, FILE_TYPE_DIRECTORY, FILE_TYPE_REGULAR};
    use alloc::string::String;
    use core::alloc::Layout;
    use core::ptr;
    use std::alloc::{alloc, dealloc};

    #[test]
    fn allocator_core_aligns_and_releases_a_mapping() {
        let requested = Layout::from_size_align(137, 256).unwrap();
        let mut mapping = None;
        // SAFETY: The host mapping callback uses the matching Rust allocator.
        let pointer = unsafe {
            MmapAllocatorCore::allocate_with(requested, |length| {
                let layout = Layout::from_size_align(length, super::PAGE_SIZE).unwrap();
                let base = alloc(layout);
                mapping = Some((base, layout));
                base
            })
        };
        assert!(!pointer.is_null());
        assert_eq!(pointer as usize % requested.align(), 0);
        unsafe {
            pointer.write(0x5a);
            assert_eq!(*pointer, 0x5a);
        }
        let (base, layout) = mapping.unwrap();
        assert_eq!(layout.size() % super::PAGE_SIZE, 0);

        let mut released = false;
        // SAFETY: `pointer` is the live allocation above and this callback
        // releases the exact host mapping layout.
        unsafe {
            MmapAllocatorCore::deallocate_with(pointer, |released_base, released_length| {
                assert_eq!(released_base, base);
                assert_eq!(released_length, layout.size());
                dealloc(released_base, layout);
                released = true;
            });
        }
        assert!(released);
    }

    #[test]
    fn allocator_core_propagates_mapping_failure() {
        let requested = Layout::from_size_align(64, 16).unwrap();
        let mut requested_length = 0;
        // SAFETY: A null result correctly represents a failed mapping.
        let pointer = unsafe {
            MmapAllocatorCore::allocate_with(requested, |length| {
                requested_length = length;
                ptr::null_mut()
            })
        };
        assert!(pointer.is_null());
        assert_eq!(requested_length % super::PAGE_SIZE, 0);
        assert!(requested_length >= requested.size());
    }

    #[test]
    fn syscall_table_covers_existing_and_planned_v1_ids() {
        let ids = [
            super::SYS_EXIT,
            super::SYS_WRITE,
            super::SYS_YIELD,
            super::SYS_SLEEP_MS,
            super::SYS_GETPID,
            super::SYS_MMAP,
            super::SYS_MUNMAP,
            super::SYS_PIPE,
            super::SYS_READ,
            super::SYS_CLOSE,
            super::SYS_WAITPID,
            super::SYS_OPEN,
            super::SYS_LSEEK,
            super::SYS_MKDIR,
            super::SYS_UNLINK,
            super::SYS_STAT,
            super::SYS_SPAWN,
            super::SYS_GETPPID,
            super::SYS_RMDIR,
            super::SYS_READDIR,
            super::SYS_UPTIME_MS,
            super::SYS_SPAWN_STDIO,
            super::SYS_SYNC,
            super::SYS_NET_INFO,
            super::SYS_NET_CONFIG,
            super::SYS_ICMP_PING,
            super::SYS_SOCKET,
            super::SYS_BIND,
            super::SYS_LISTEN,
            super::SYS_ACCEPT,
            super::SYS_CONNECT,
            super::SYS_SENDTO,
            super::SYS_RECVFROM,
            super::SYS_SETSOCKOPT,
            super::SYS_DNS_RESOLVE,
        ];
        assert_eq!(ids, core::array::from_fn(|index| index as u64));
    }

    #[test]
    fn sockaddr_ipv4_uses_network_byte_order_for_ports() {
        let address = super::sockaddr_ipv4([192, 0, 2, 1], 0x1234);
        assert_eq!(address.family, super::AF_INET as u16);
        assert_eq!(address.address, [192, 0, 2, 1]);
        assert_eq!(address.port_be.to_ne_bytes(), [0x12, 0x34]);
        assert_eq!(super::ntohs(address.port_be), 0x1234);
    }

    #[test]
    fn environment_helpers_validate_and_update_entries() {
        let mut environment = Environment::default();
        environment.setenv("HOME", "/home/user", true).unwrap();
        environment.setenv("HOME", "/tmp", false).unwrap();
        assert_eq!(environment.getenv("HOME"), Some("/home/user"));
        environment.setenv("HOME", "/tmp", true).unwrap();
        assert_eq!(environment.getenv("HOME"), Some("/tmp"));
        assert_eq!(environment.unsetenv("HOME"), Ok(true));
        assert_eq!(environment.getenv("HOME"), None);
        assert_eq!(
            environment.setenv("BAD=KEY", "value", true),
            Err(super::Errno(22))
        );
    }

    #[test]
    fn resolves_and_changes_working_directory_with_normalization() {
        let mut environment = Environment::default();
        environment.setenv("PWD", "/work/sub", true).unwrap();
        assert_eq!(path::cwd(&environment), "/work/sub");
        assert_eq!(
            path::resolve_path(path::cwd(&environment), "../notes/./todo"),
            Ok(String::from("/work/notes/todo"))
        );
        assert_eq!(
            path::resolve_path("/work", "/a/../../"),
            Ok(String::from("/"))
        );
        assert_eq!(path::resolve_path("/work", ""), Err(super::Errno(22)));
        assert_eq!(
            path::chdir_with(&mut environment, "..", |_| {
                Ok(UdinStat {
                    file_type: FILE_TYPE_DIRECTORY,
                    ..UdinStat::default()
                })
            }),
            Ok(())
        );
        assert_eq!(path::cwd(&environment), "/work");
        assert_eq!(
            path::chdir_with(&mut environment, "file", |_| {
                Ok(UdinStat {
                    file_type: FILE_TYPE_REGULAR,
                    ..UdinStat::default()
                })
            }),
            Err(super::Errno(20))
        );
    }

    #[test]
    fn parses_short_option_clusters_and_stops_at_operands() {
        let parsed = args::parse_short_flags(&["-la", "--", "-file"], &['l', 'a']).unwrap();
        assert_eq!(parsed.flags, ['l', 'a']);
        assert_eq!(parsed.operands, ["-file"]);
        assert_eq!(
            args::parse_short_flags(&["-x"], &['l']),
            Err(super::Errno(22))
        );
    }
}
