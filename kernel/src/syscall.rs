// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::arch::global_asm;
use core::sync::atomic::{AtomicU16, Ordering};
use udin_udinsys::{
    error, Descriptor, DescriptorError, NetConfig, NetInfo, PipeError, PipeState, SockAddrIn,
    SpawnStdioOptions, SyscallNumber, Timespec, UdinStat, CLOCK_MONOTONIC, CLOCK_REALTIME, EBADF,
    EFAULT, EINVAL, ENFILE, ENODEV, ENOMEM, ENOSYS, EPIPE, GETRANDOM_MAX_BYTES,
    SPAWN_STDIO_INHERIT,
};
use udin_vfs::{OpenFileId, VfsError, VfsNodeType, DIRENT_RECORD_SIZE};

const IA32_EFER: u32 = 0xc000_0080;
const IA32_STAR: u32 = 0xc000_0081;
const IA32_LSTAR: u32 = 0xc000_0082;
const IA32_FMASK: u32 = 0xc000_0084;
const EFER_SCE: u64 = 1;
const STAR_VALUE: u64 = (0x10u64 << 48) | (0x08u64 << 32);
const FMASK_VALUE: u64 = (1 << 8) | (1 << 9) | (1 << 10) | (1 << 18);
const USER_WRITE_LIMIT: usize = 4096;
const USER_COPY_CHUNK: usize = 128;
const USER_PATH_LIMIT: usize = 256;
const PIPE_CAPACITY: usize = 16;

global_asm!(
    r#"
.global udinos_syscall_entry
.type udinos_syscall_entry,@function
.text
.align 16
udinos_syscall_entry:
    swapgs
    mov qword ptr gs:[48], rsp
    mov rsp, qword ptr gs:[40]

    push 0x1b
    push qword ptr gs:[48]
    push r11
    push 0x23
    push rcx

    push rdi
    push rsi
    push rdx
    push rbx
    push rbp
    push r8
    push r9
    push r10
    push r12
    push r13
    push r14
    push r15

    sub rsp, 8
    mov r12, rax
    mov rax, qword ptr [rsp + 48]
    mov qword ptr [rsp], rax
    mov r9, r8
    mov r8, r10
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, r12
    call udinos_syscall_dispatch
    add rsp, 8

    pop r15
    pop r14
    pop r13
    pop r12
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rbx
    pop rdx
    pop rsi
    pop rdi
    mov rcx, qword ptr [rsp]
    test rcx, rcx
    jz syscall_invalid_return
    push rax
    mov rax, 0x0000800000000000
    cmp rcx, rax
    pop rax
    jae syscall_invalid_return
    mov r11, qword ptr [rsp + 16]
    mov rsp, qword ptr gs:[48]
    swapgs
    sysretq
syscall_invalid_return:
    call udinos_syscall_invalid_return_impl
    ud2

.global udinos_enter_user_mode
.type udinos_enter_user_mode,@function
udinos_enter_user_mode:
    push 0x1b
    push rsi
    push 0x202
    push 0x23
    push rdi
    swapgs
    iretq
"#,
);

unsafe extern "C" {
    fn udinos_syscall_entry();
    fn udinos_enter_user_mode(entry: u64, stack_top: u64) -> !;
}

#[no_mangle]
extern "C" fn udinos_syscall_invalid_return_impl() -> ! {
    crate::scheduler::exit_current_thread_with_code(udin_udinsys::USER_PAGE_FAULT_EXIT_CODE)
}

pub(crate) fn initialize() -> Result<(), &'static str> {
    if crate::arch::logical_cpu_id() != Some(0) {
        return Err("UdinSys syscall MSRs can only be initialized on the BSP");
    }
    let mut efer = read_msr(IA32_EFER);
    efer |= EFER_SCE;
    write_msr(IA32_EFER, efer);
    write_msr(IA32_STAR, STAR_VALUE);
    write_msr(IA32_LSTAR, udinos_syscall_entry as *const () as u64);
    write_msr(IA32_FMASK, FMASK_VALUE);

    if read_msr(IA32_EFER) & EFER_SCE == 0
        || read_msr(IA32_STAR) != STAR_VALUE
        || read_msr(IA32_LSTAR) != udinos_syscall_entry as *const () as u64
        || read_msr(IA32_FMASK) != FMASK_VALUE
    {
        return Err("UdinSys syscall MSR readback mismatch");
    }
    Ok(())
}

pub(crate) unsafe fn enter_user_mode(entry: u64, stack_top: u64) -> ! {
    // SAFETY: The caller supplies mapped user code/stack and runs on a kernel
    // thread whose TSS.RSP0 and per-CPU syscall stack are installed.
    unsafe { udinos_enter_user_mode(entry, stack_top) }
}

#[no_mangle]
extern "C" fn udinos_syscall_dispatch(
    number: u64,
    arg0: u64,
    arg1: u64,
    arg2: u64,
    arg3: u64,
    arg4: u64,
    arg5: u64,
) -> u64 {
    let Some(number) = SyscallNumber::from_raw(number) else {
        return error(ENOSYS) as u64;
    };
    match number {
        SyscallNumber::Exit => {
            crate::scheduler::exit_current_thread_with_code(arg0 as i32);
        }
        SyscallNumber::Write => syscall_write(arg0, arg1, arg2),
        SyscallNumber::Yield => {
            crate::scheduler::yield_now();
            0
        }
        SyscallNumber::SleepMs => {
            crate::scheduler::sleep_ms(arg0);
            0
        }
        SyscallNumber::GetPid => crate::scheduler::current_process_id()
            .map_or(error(EFAULT) as u64, |process_id| process_id.as_u64()),
        SyscallNumber::Mmap => syscall_mmap(arg0, arg1, arg2, arg3),
        SyscallNumber::Munmap => syscall_munmap(arg0, arg1),
        SyscallNumber::Pipe => syscall_pipe(arg0),
        SyscallNumber::Read => syscall_read(arg0, arg1, arg2),
        SyscallNumber::Close => syscall_close(arg0),
        SyscallNumber::WaitPid => syscall_waitpid(arg0, arg1),
        SyscallNumber::Open => syscall_open(arg0, arg1, arg2, arg3),
        SyscallNumber::Lseek => syscall_lseek(arg0, arg1 as i64, arg2),
        SyscallNumber::Mkdir => syscall_mkdir(arg0, arg1),
        SyscallNumber::Unlink => syscall_unlink(arg0, arg1),
        SyscallNumber::Stat => syscall_stat(arg0, arg1, arg2),
        SyscallNumber::Spawn => syscall_spawn(arg0, arg1, arg2, arg3, arg4, arg5),
        SyscallNumber::GetPpid => crate::scheduler::current_parent_process_id()
            .map_or(0, |process_id| process_id.as_u64()),
        SyscallNumber::Rmdir => syscall_rmdir(arg0, arg1),
        SyscallNumber::Readdir => syscall_readdir(arg0, arg1, arg2),
        SyscallNumber::UptimeMs => crate::time::monotonic_snapshot().milliseconds,
        SyscallNumber::SpawnStdio => syscall_spawn_stdio(arg0),
        SyscallNumber::Sync => crate::vfs::sync().map_or_else(vfs_error, |_| 0),
        SyscallNumber::NetInfo => syscall_net_info(arg0),
        SyscallNumber::NetConfig => syscall_net_config(arg0),
        SyscallNumber::IcmpPing => syscall_icmp_ping(arg0, arg1, arg2, arg3),
        SyscallNumber::Socket => syscall_socket(arg0, arg1, arg2),
        SyscallNumber::Bind => syscall_bind(arg0, arg1, arg2),
        SyscallNumber::Listen => syscall_listen(arg0, arg1),
        SyscallNumber::Accept => syscall_accept(arg0, arg1, arg2),
        SyscallNumber::DnsResolve => syscall_dns_resolve(arg0, arg1, arg2),
        SyscallNumber::Shutdown => syscall_shutdown(arg0, arg1),
        SyscallNumber::ClockGettime => syscall_clock_gettime(arg0, arg1),
        SyscallNumber::ClockSettime => syscall_clock_settime(arg0, arg1),
        SyscallNumber::Getrandom => syscall_getrandom(arg0, arg1, arg2),
        SyscallNumber::Connect => syscall_connect(arg0, arg1, arg2),
        SyscallNumber::SetSockOpt => syscall_setsockopt(arg0, arg1, arg2, arg3, arg4),
        SyscallNumber::SendTo => syscall_sendto(arg0, arg1, arg2, arg3, arg4, arg5),
        SyscallNumber::RecvFrom => syscall_recvfrom(arg0, arg1, arg2, arg3, arg4, arg5),
    }
}

struct PipePool {
    pipes: [Option<PipeState>; PIPE_CAPACITY],
}

impl PipePool {
    const fn new() -> Self {
        Self {
            pipes: [const { None }; PIPE_CAPACITY],
        }
    }

    fn allocate(&mut self) -> Option<u16> {
        let index = self.pipes.iter().position(Option::is_none)?;
        self.pipes[index] = Some(PipeState::new());
        Some(index as u16)
    }

    fn release(&mut self, id: u16) {
        if let Some(pipe) = self.pipes.get_mut(id as usize) {
            *pipe = None;
        }
    }
}

static PIPE_POOL: crate::sync::InterruptSpinLock<PipePool> =
    crate::sync::InterruptSpinLock::new(PipePool::new());
static PIPE_READ_WAIT: [crate::scheduler::WaitQueue; PIPE_CAPACITY] =
    [const { crate::scheduler::WaitQueue::new() }; PIPE_CAPACITY];
static PIPE_WRITE_WAIT: [crate::scheduler::WaitQueue; PIPE_CAPACITY] =
    [const { crate::scheduler::WaitQueue::new() }; PIPE_CAPACITY];
static PIPE_TEST_CREATED_ID: AtomicU16 = AtomicU16::new(u16::MAX);
static SOCKET_READ_WAIT: [crate::scheduler::WaitQueue; 32] =
    [const { crate::scheduler::WaitQueue::new() }; 32];

pub(crate) fn wake_socket_reader(index: usize) {
    if let Some(wait) = SOCKET_READ_WAIT.get(index) {
        wait.wake_one();
    }
}

pub(crate) fn close_process_descriptors(
    descriptors: [Option<Descriptor>; udin_udinsys::MAX_DESCRIPTORS],
) {
    for descriptor in descriptors.into_iter().flatten() {
        match descriptor {
            Descriptor::VfsFile(id) => {
                if crate::vfs::close(OpenFileId::from_raw(id)).is_err() {
                    crate::serial::write_raw(
                        "Udin OS (Rust): VFS close/sync failed while reaping process descriptor\n",
                    );
                }
            }
            Descriptor::Socket(handle) => crate::net::socket_close(handle),
            other => close_pipe_descriptor(other),
        }
    }
}

pub(crate) fn add_pipe_reader(pipe_id: u16) -> bool {
    let mut pool = PIPE_POOL.lock();
    let Some(pipe) = pool
        .pipes
        .get_mut(pipe_id as usize)
        .and_then(Option::as_mut)
    else {
        return false;
    };
    pipe.open_reader();
    true
}

pub(crate) fn add_pipe_writer(pipe_id: u16) -> bool {
    let mut pool = PIPE_POOL.lock();
    let Some(pipe) = pool
        .pipes
        .get_mut(pipe_id as usize)
        .and_then(Option::as_mut)
    else {
        return false;
    };
    pipe.open_writer();
    true
}

pub(crate) fn take_created_pipe_id() -> Option<u16> {
    let id = PIPE_TEST_CREATED_ID.swap(u16::MAX, Ordering::AcqRel);
    (id != u16::MAX).then_some(id)
}

fn syscall_mmap(hint: u64, length: u64, prot: u64, flags: u64) -> u64 {
    let Ok(prot) = u32::try_from(prot) else {
        return error(EINVAL) as u64;
    };
    let Ok(flags) = u32::try_from(flags) else {
        return error(EINVAL) as u64;
    };
    match crate::scheduler::mmap_user(hint, length, prot, flags) {
        Ok(address) => address,
        Err(crate::scheduler::AddressSpaceMutationError::Paging(
            crate::memory::paging::PagingError::OutOfMemory,
        )) => error(ENOMEM) as u64,
        Err(_) => error(EINVAL) as u64,
    }
}

fn syscall_munmap(address: u64, length: u64) -> u64 {
    crate::scheduler::munmap_user(address, length).map_or_else(|_| error(EINVAL) as u64, |_| 0)
}

fn syscall_pipe(user_fds: u64) -> u64 {
    let Some(process_id) = crate::scheduler::current_process_id() else {
        return error(EFAULT) as u64;
    };
    let Some(root) = crate::scheduler::process_address_space_root(process_id) else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_fds, 16).is_err() {
        return error(EFAULT) as u64;
    }
    let pipe_id = {
        let mut pool = PIPE_POOL.lock();
        match pool.allocate() {
            Some(id) => id,
            None => return error(ENFILE) as u64,
        }
    };
    PIPE_TEST_CREATED_ID.store(pipe_id, Ordering::Release);
    let descriptors = [
        Descriptor::PipeReader(pipe_id),
        Descriptor::PipeWriter(pipe_id),
    ];
    let fds = match crate::scheduler::allocate_current_descriptors(descriptors[0], descriptors[1]) {
        Ok(fds) => fds,
        Err(DescriptorError::Capacity) => {
            PIPE_POOL.lock().release(pipe_id);
            return error(ENFILE) as u64;
        }
        Err(_) => {
            PIPE_POOL.lock().release(pipe_id);
            return error(EFAULT) as u64;
        }
    };
    let bytes = fds.map(|fd| fd.to_le_bytes());
    // SAFETY: The output range was validated against the current process root.
    if unsafe {
        crate::memory::paging::copy_to_user(
            root,
            bytes.as_ptr().cast(),
            user_fds,
            core::mem::size_of::<[u64; 2]>(),
        )
    }
    .is_err()
    {
        for fd in fds {
            if let Ok(descriptor) = crate::scheduler::close_current_descriptor(fd) {
                close_pipe_descriptor(descriptor);
            }
        }
        return error(EFAULT) as u64;
    }
    0
}

fn syscall_read(descriptor: u64, user_buffer: u64, length: u64) -> u64 {
    let Ok(length) = usize::try_from(length) else {
        return error(EINVAL) as u64;
    };
    if length > USER_WRITE_LIMIT {
        return error(EINVAL) as u64;
    }
    let descriptor = match crate::scheduler::current_descriptor(descriptor) {
        Ok(descriptor) => descriptor,
        Err(_) => return error(EBADF) as u64,
    };
    match descriptor {
        Descriptor::Null => 0,
        Descriptor::Stdout | Descriptor::Stderr => error(EBADF) as u64,
        Descriptor::Console => console_read(user_buffer, length),
        Descriptor::PipeReader(pipe_id) => pipe_read(pipe_id, user_buffer, length),
        Descriptor::PipeWriter(_) => error(EBADF) as u64,
        Descriptor::VfsFile(id) => vfs_read(id, user_buffer, length),
        Descriptor::Socket(handle) => socket_read(handle, user_buffer, length),
    }
}

fn syscall_write(descriptor: u64, user_buffer: u64, length: u64) -> u64 {
    let Ok(length) = usize::try_from(length) else {
        return error(EINVAL) as u64;
    };
    if length > USER_WRITE_LIMIT {
        return error(EINVAL) as u64;
    }
    let descriptor = match crate::scheduler::current_descriptor(descriptor) {
        Ok(descriptor) => descriptor,
        Err(_) => return error(EBADF) as u64,
    };
    match descriptor {
        Descriptor::Null => error(EBADF) as u64,
        Descriptor::Stdout | Descriptor::Stderr => serial_write(user_buffer, length),
        Descriptor::Console => error(EBADF) as u64,
        Descriptor::PipeWriter(pipe_id) => pipe_write(pipe_id, user_buffer, length),
        Descriptor::PipeReader(_) => error(EBADF) as u64,
        Descriptor::VfsFile(id) => vfs_write(id, user_buffer, length),
        Descriptor::Socket(handle) => socket_write(handle, user_buffer, length),
    }
}

fn serial_write(user_buffer: u64, length: usize) -> u64 {
    let Some(process_id) = crate::scheduler::current_process_id() else {
        return error(EFAULT) as u64;
    };
    let Some(root) = crate::scheduler::process_address_space_root(process_id) else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut buffer = [0u8; USER_COPY_CHUNK];
    let mut copied = 0usize;
    while copied < length {
        let chunk = (length - copied).min(buffer.len());
        if unsafe {
            crate::memory::paging::copy_from_user(
                root,
                user_buffer + copied as u64,
                buffer.as_mut_ptr(),
                chunk,
            )
        }
        .is_err()
        {
            return error(EFAULT) as u64;
        }
        crate::serial::write_bytes(&buffer[..chunk]);
        if !crate::vfs::queue_framebuffer_output(&buffer[..chunk]) {
            crate::serial::write_raw("Framebuffer console output queue is full\n");
        }
        copied += chunk;
    }
    length as u64
}

fn syscall_close(descriptor: u64) -> u64 {
    match crate::scheduler::close_current_descriptor(descriptor) {
        Ok(descriptor) => match descriptor {
            Descriptor::VfsFile(id) => {
                crate::vfs::close(OpenFileId::from_raw(id)).map_or_else(vfs_error, |_| 0)
            }
            Descriptor::Socket(handle) => {
                crate::net::socket_close(handle);
                0
            }
            other => {
                close_pipe_descriptor(other);
                0
            }
        },
        Err(_) => error(EBADF) as u64,
    }
}

fn syscall_open(path_pointer: u64, path_length: u64, flags: u64, _mode: u64) -> u64 {
    let Ok(flags) = u32::try_from(flags) else {
        return error(EINVAL) as u64;
    };
    let path = match copy_user_path(path_pointer, path_length) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    let fd = match crate::scheduler::allocate_current_descriptor(Descriptor::Null) {
        Ok(fd) => fd,
        Err(DescriptorError::Capacity) => return error(ENFILE) as u64,
        Err(_) => return error(EFAULT) as u64,
    };
    let file = match crate::vfs::open(&path, flags) {
        Ok(file) => file,
        Err(error) => {
            let _ = crate::scheduler::close_current_descriptor(fd);
            return vfs_error(error);
        }
    };
    if crate::scheduler::replace_current_descriptor(fd, Descriptor::VfsFile(file.raw())).is_err() {
        let _ = crate::scheduler::close_current_descriptor(fd);
        let _ = crate::vfs::close(file);
        return error(EFAULT) as u64;
    }
    fd
}

fn syscall_lseek(descriptor: u64, offset: i64, whence: u64) -> u64 {
    let Ok(whence) = u32::try_from(whence) else {
        return error(EINVAL) as u64;
    };
    let descriptor = match crate::scheduler::current_descriptor(descriptor) {
        Ok(Descriptor::VfsFile(id)) => OpenFileId::from_raw(id),
        Ok(_) => return vfs_error(VfsError::NotSeekable),
        Err(_) => return error(EBADF) as u64,
    };
    crate::vfs::seek(descriptor, offset, whence).map_or_else(vfs_error, |value| value)
}

fn syscall_mkdir(path_pointer: u64, path_length: u64) -> u64 {
    let path = match copy_user_path(path_pointer, path_length) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    if let Err(error) = crate::vfs::mkdir(&path) {
        return vfs_error(error);
    }
    crate::vfs::sync().map_or_else(vfs_error, |_| 0)
}

fn syscall_unlink(path_pointer: u64, path_length: u64) -> u64 {
    let path = match copy_user_path(path_pointer, path_length) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    if let Err(error) = crate::vfs::unlink(&path) {
        return vfs_error(error);
    }
    crate::vfs::sync().map_or_else(vfs_error, |_| 0)
}

fn syscall_stat(path_pointer: u64, path_length: u64, stat_pointer: u64) -> u64 {
    let path = match copy_user_path(path_pointer, path_length) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, stat_pointer, UdinStat::BYTE_SIZE as u64)
        .is_err()
    {
        return error(EFAULT) as u64;
    }
    let node = match crate::vfs::stat(&path) {
        Ok(node) => node,
        Err(error) => return vfs_error(error),
    };
    let file_type = match node.node_type {
        VfsNodeType::Regular => 1,
        VfsNodeType::Directory => 2,
        VfsNodeType::Character => 3,
    };
    let stat = UdinStat {
        inode: node.inode,
        size: node.size,
        mode: u32::from(node.mode),
        file_type,
    }
    .to_bytes();
    // SAFETY: The entire stat output range was validated as user-writable.
    if unsafe { crate::memory::paging::copy_to_user(root, stat.as_ptr(), stat_pointer, stat.len()) }
        .is_err()
    {
        error(EFAULT) as u64
    } else {
        0
    }
}

fn syscall_rmdir(path_pointer: u64, path_length: u64) -> u64 {
    let path = match copy_user_path(path_pointer, path_length) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    if let Err(error) = crate::vfs::rmdir(&path) {
        return vfs_error(error);
    }
    crate::vfs::sync().map_or_else(vfs_error, |_| 0)
}

fn syscall_readdir(descriptor: u64, user_buffer: u64, length: u64) -> u64 {
    let Ok(length) = usize::try_from(length) else {
        return error(EINVAL) as u64;
    };
    if length > USER_WRITE_LIMIT || length != 0 && length < DIRENT_RECORD_SIZE {
        return error(EINVAL) as u64;
    }
    let id = match crate::scheduler::current_descriptor(descriptor) {
        Ok(Descriptor::VfsFile(id)) => OpenFileId::from_raw(id),
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut buffer = [0; USER_WRITE_LIMIT];
    let count = match crate::vfs::readdir(id, &mut buffer[..length]) {
        Ok(count) => count,
        Err(error) => return vfs_error(error),
    };
    // SAFETY: The user destination range was validated before the directory read.
    if unsafe { crate::memory::paging::copy_to_user(root, buffer.as_ptr(), user_buffer, count) }
        .is_err()
    {
        error(EFAULT) as u64
    } else {
        count as u64
    }
}

fn syscall_net_info(user_info: u64) -> u64 {
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(
        root,
        user_info,
        core::mem::size_of::<NetInfo>() as u64,
    )
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let info = match crate::net::info() {
        Ok(info) => info,
        Err(error) => return network_error(error),
    };
    // SAFETY: The full destination object was validated writable above.
    if unsafe {
        crate::memory::paging::copy_to_user(
            root,
            (&info as *const NetInfo).cast(),
            user_info,
            core::mem::size_of::<NetInfo>(),
        )
    }
    .is_err()
    {
        error(EFAULT) as u64
    } else {
        0
    }
}

fn syscall_net_config(user_config: u64) -> u64 {
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(
        root,
        user_config,
        core::mem::size_of::<NetConfig>() as u64,
    )
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let mut config = core::mem::MaybeUninit::<NetConfig>::uninit();
    // SAFETY: The complete configuration structure was validated readable.
    if unsafe {
        crate::memory::paging::copy_from_user(
            root,
            user_config,
            config.as_mut_ptr().cast(),
            core::mem::size_of::<NetConfig>(),
        )
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    // SAFETY: The kernel initialized every byte from the validated user struct.
    crate::net::configure(unsafe { config.assume_init() }).map_or_else(network_error, |_| 0)
}

fn syscall_clock_gettime(clock_id: u64, user_timespec: u64) -> u64 {
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(
        root,
        user_timespec,
        core::mem::size_of::<Timespec>() as u64,
    )
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let value = match clock_id {
        CLOCK_REALTIME => crate::time::realtime_timespec(),
        CLOCK_MONOTONIC => crate::time::monotonic_timespec(),
        _ => return error(EINVAL) as u64,
    };
    let Some((tv_sec, tv_nsec)) = value else {
        return error(ENODEV) as u64;
    };
    let value = Timespec { tv_sec, tv_nsec };
    // SAFETY: The entire timespec destination was validated writable above.
    if unsafe {
        crate::memory::paging::copy_to_user(
            root,
            (&value as *const Timespec).cast(),
            user_timespec,
            core::mem::size_of::<Timespec>(),
        )
    }
    .is_err()
    {
        error(EFAULT) as u64
    } else {
        0
    }
}

fn syscall_clock_settime(clock_id: u64, user_timespec: u64) -> u64 {
    if clock_id != CLOCK_REALTIME {
        return error(EINVAL) as u64;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(
        root,
        user_timespec,
        core::mem::size_of::<Timespec>() as u64,
    )
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let mut value = core::mem::MaybeUninit::<Timespec>::uninit();
    // SAFETY: The full input timespec was validated readable above.
    if unsafe {
        crate::memory::paging::copy_from_user(
            root,
            user_timespec,
            value.as_mut_ptr().cast(),
            core::mem::size_of::<Timespec>(),
        )
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    // SAFETY: The kernel initialized every byte from the validated user struct.
    let value = unsafe { value.assume_init() };
    if !crate::time::set_realtime(value.tv_sec, value.tv_nsec) {
        return error(EINVAL) as u64;
    }
    0
}

fn syscall_getrandom(user_buffer: u64, length: u64, flags: u64) -> u64 {
    let Ok(length) = usize::try_from(length) else {
        return error(EINVAL) as u64;
    };
    if flags != 0 || length > GETRANDOM_MAX_BYTES {
        return error(EINVAL) as u64;
    }
    if length == 0 {
        return 0;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut bytes = [0; GETRANDOM_MAX_BYTES];
    crate::random::fill_bytes(&mut bytes[..length]);
    // SAFETY: The complete output range was validated writable above.
    if unsafe { crate::memory::paging::copy_to_user(root, bytes.as_ptr(), user_buffer, length) }
        .is_err()
    {
        error(EFAULT) as u64
    } else {
        length as u64
    }
}

fn syscall_icmp_ping(destination: u64, sequence: u64, payload_length: u64, timeout_ms: u64) -> u64 {
    let (Ok(destination), Ok(sequence), Ok(payload_length)) = (
        u32::try_from(destination),
        u16::try_from(sequence),
        u32::try_from(payload_length),
    ) else {
        return error(EINVAL) as u64;
    };
    let identifier =
        crate::scheduler::current_process_id().map_or(0, |process_id| process_id.as_u64() as u16);
    crate::net::ping(
        destination,
        identifier,
        sequence,
        payload_length as usize,
        timeout_ms,
    )
    .map_or_else(network_error, |rtt| rtt)
}

fn syscall_socket(domain: u64, sock_type: u64, protocol: u64) -> u64 {
    if domain != udin_udinsys::AF_INET {
        return error(udin_udinsys::EAFNOSUPPORT) as u64;
    }
    if (sock_type != udin_udinsys::SOCK_DGRAM || protocol != 0 && protocol != 17)
        && (sock_type != udin_udinsys::SOCK_STREAM || protocol != 0 && protocol != 6)
    {
        return error(udin_udinsys::EPROTONOSUPPORT) as u64;
    }
    let handle = match crate::net::socket_create(sock_type) {
        Ok(handle) => handle,
        Err(errno) => return error(errno) as u64,
    };
    match crate::scheduler::allocate_current_descriptor(Descriptor::Socket(handle)) {
        Ok(fd) => fd,
        Err(DescriptorError::Capacity) => {
            crate::net::socket_close(handle);
            error(ENFILE) as u64
        }
        Err(_) => {
            crate::net::socket_close(handle);
            error(EFAULT) as u64
        }
    }
}

fn copy_sockaddr_in(root: u64, pointer: u64, length: u64) -> Result<SockAddrIn, i64> {
    if length != core::mem::size_of::<SockAddrIn>() as u64 {
        return Err(EINVAL);
    }
    if crate::memory::paging::validate_user_read(root, pointer, length).is_err() {
        return Err(EFAULT);
    }
    let mut address = core::mem::MaybeUninit::<SockAddrIn>::uninit();
    // SAFETY: The exact sockaddr range was validated as readable user memory.
    unsafe {
        crate::memory::paging::copy_from_user(
            root,
            pointer,
            address.as_mut_ptr().cast(),
            core::mem::size_of::<SockAddrIn>(),
        )
    }
    .map_err(|_| EFAULT)?;
    // SAFETY: The complete structure was copied from the validated range.
    let address = unsafe { address.assume_init() };
    if u64::from(address.family) != udin_udinsys::AF_INET {
        return Err(udin_udinsys::EAFNOSUPPORT);
    }
    Ok(address)
}

fn syscall_bind(fd: u64, address_pointer: u64, address_length: u64) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    let address = match copy_sockaddr_in(root, address_pointer, address_length) {
        Ok(address) => address,
        Err(errno) => return error(errno) as u64,
    };
    crate::net::socket_bind(
        handle,
        udin_net::Ipv4Addr(address.address),
        u16::from_be(address.port_be),
    )
    .map_or_else(|errno| error(errno) as u64, |_| 0)
}

fn syscall_connect(fd: u64, address_pointer: u64, address_length: u64) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    let address = match copy_sockaddr_in(root, address_pointer, address_length) {
        Ok(address) => address,
        Err(errno) => return error(errno) as u64,
    };
    let remote_ip = udin_net::Ipv4Addr(address.address);
    let remote_port = u16::from_be(address.port_be);
    match crate::net::socket_type(handle) {
        Ok(udin_udinsys::SOCK_DGRAM) => crate::net::socket_connect(handle, remote_ip, remote_port)
            .map_or_else(|errno| error(errno) as u64, |_| 0),
        Ok(udin_udinsys::SOCK_STREAM) => syscall_tcp_connect(handle, remote_ip, remote_port),
        Ok(_) => error(udin_udinsys::EPROTONOSUPPORT) as u64,
        Err(errno) => error(errno) as u64,
    }
}

fn syscall_listen(fd: u64, backlog: u64) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Ok(backlog) = usize::try_from(backlog) else {
        return error(EINVAL) as u64;
    };
    crate::net::socket_listen(handle, backlog).map_or_else(|errno| error(errno) as u64, |_| 0)
}

fn syscall_shutdown(fd: u64, how: u64) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    if how != udin_udinsys::SHUT_WR {
        return error(EINVAL) as u64;
    }
    crate::net::socket_tcp_shutdown_write(handle).map_or_else(|errno| error(errno) as u64, |_| 0)
}

fn syscall_accept(fd: u64, address_pointer: u64, address_length_pointer: u64) -> u64 {
    let listener = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if (address_pointer == 0) != (address_length_pointer == 0) {
        return error(EFAULT) as u64;
    }
    if address_pointer != 0 {
        if crate::memory::paging::validate_user_write(
            root,
            address_pointer,
            core::mem::size_of::<SockAddrIn>() as u64,
        )
        .is_err()
            || crate::memory::paging::validate_user_read(
                root,
                address_length_pointer,
                core::mem::size_of::<u32>() as u64,
            )
            .is_err()
            || crate::memory::paging::validate_user_write(
                root,
                address_length_pointer,
                core::mem::size_of::<u32>() as u64,
            )
            .is_err()
        {
            return error(EFAULT) as u64;
        }
        let mut bytes = [0; 4];
        if unsafe {
            crate::memory::paging::copy_from_user(
                root,
                address_length_pointer,
                bytes.as_mut_ptr(),
                bytes.len(),
            )
        }
        .is_err()
            || u32::from_ne_bytes(bytes) < core::mem::size_of::<SockAddrIn>() as u32
        {
            return error(EINVAL) as u64;
        }
    }
    let timeout_ms = match crate::net::socket_timeout(listener) {
        Ok(timeout) => timeout,
        Err(errno) => return error(errno) as u64,
    };
    let deadline = crate::time::monotonic_snapshot()
        .milliseconds
        .saturating_add(timeout_ms);
    loop {
        match crate::net::socket_accept(listener) {
            Ok(Some(child)) => {
                if address_pointer != 0 {
                    let (remote_ip, remote_port) = match crate::net::socket_peer(child) {
                        Ok(peer) => peer,
                        Err(errno) => {
                            crate::net::socket_close(child);
                            return error(errno) as u64;
                        }
                    };
                    let address = SockAddrIn {
                        family: udin_udinsys::AF_INET as u16,
                        port_be: remote_port.to_be(),
                        address: remote_ip.0,
                    };
                    let size = (core::mem::size_of::<SockAddrIn>() as u32).to_ne_bytes();
                    if unsafe {
                        crate::memory::paging::copy_to_user(
                            root,
                            (&address as *const SockAddrIn).cast(),
                            address_pointer,
                            core::mem::size_of::<SockAddrIn>(),
                        )
                    }
                    .is_err()
                        || unsafe {
                            crate::memory::paging::copy_to_user(
                                root,
                                size.as_ptr(),
                                address_length_pointer,
                                size.len(),
                            )
                        }
                        .is_err()
                    {
                        crate::net::socket_close(child);
                        return error(EFAULT) as u64;
                    }
                }
                return match crate::scheduler::allocate_current_descriptor(Descriptor::Socket(
                    child,
                )) {
                    Ok(fd) => fd,
                    Err(_) => {
                        crate::net::socket_close(child);
                        error(ENFILE) as u64
                    }
                };
            }
            Ok(None) if timeout_ms == 0 => SOCKET_READ_WAIT[listener as u32 as usize]
                .wait_while(|| crate::net::socket_accept_empty(listener)),
            Ok(None) => {
                if crate::time::monotonic_snapshot().milliseconds >= deadline {
                    return error(udin_udinsys::ETIMEDOUT) as u64;
                }
                crate::scheduler::sleep_ms(1);
            }
            Err(errno) => return error(errno) as u64,
        }
    }
}

fn syscall_tcp_connect(handle: u64, remote_ip: udin_net::Ipv4Addr, remote_port: u16) -> u64 {
    if let Err(errno) = crate::net::socket_tcp_connect_start(handle, remote_ip, remote_port) {
        return error(errno) as u64;
    }
    let timeout_ms = match crate::net::socket_timeout(handle) {
        Ok(0) => crate::net::TCP_CONNECT_TIMEOUT_MS,
        Ok(timeout) => timeout,
        Err(errno) => return error(errno) as u64,
    };
    let deadline = crate::time::monotonic_snapshot()
        .milliseconds
        .saturating_add(timeout_ms);
    loop {
        match crate::net::socket_tcp_status(handle) {
            Ok((udin_net::TcpState::Established, _, _)) => return 0,
            Ok((_, errno, _)) if errno != 0 => return error(errno) as u64,
            Ok(_) => {
                if crate::time::monotonic_snapshot().milliseconds >= deadline {
                    crate::net::socket_tcp_abort(handle);
                    return error(udin_udinsys::ETIMEDOUT) as u64;
                }
                crate::scheduler::sleep_ms(1);
            }
            Err(errno) => return error(errno) as u64,
        }
    }
}

fn syscall_setsockopt(
    fd: u64,
    level: u64,
    option: u64,
    value_pointer: u64,
    value_length: u64,
) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    if level != 1 || option != 20 || value_length != core::mem::size_of::<u32>() as u64 {
        return error(EINVAL) as u64;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, value_pointer, value_length).is_err() {
        return error(EFAULT) as u64;
    }
    let mut bytes = [0; 4];
    // SAFETY: The entire option value range was validated readable.
    if unsafe {
        crate::memory::paging::copy_from_user(root, value_pointer, bytes.as_mut_ptr(), bytes.len())
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let timeout_ms = u32::from_ne_bytes(bytes);
    if timeout_ms > 60_000 {
        return error(EINVAL) as u64;
    }
    crate::net::socket_set_timeout(handle, u64::from(timeout_ms))
        .map_or_else(|errno| error(errno) as u64, |_| 0)
}

fn syscall_dns_resolve(name_pointer: u64, name_length: u64, output_pointer: u64) -> u64 {
    let Ok(name_length) = usize::try_from(name_length) else {
        return error(EINVAL) as u64;
    };
    if name_length == 0 || name_length > 253 {
        return error(EINVAL) as u64;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, name_pointer, name_length as u64).is_err()
        || crate::memory::paging::validate_user_write(root, output_pointer, 4).is_err()
    {
        return error(EFAULT) as u64;
    }
    let mut name = [0; 253];
    // SAFETY: The complete hostname range was validated readable above.
    if unsafe {
        crate::memory::paging::copy_from_user(root, name_pointer, name.as_mut_ptr(), name_length)
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let Ok(name) = core::str::from_utf8(&name[..name_length]) else {
        return error(EINVAL) as u64;
    };
    let address = match crate::net::dns_resolve(name) {
        Ok(address) => address,
        Err(errno) => return error(errno) as u64,
    };
    // SAFETY: The four-byte IPv4 output range was validated writable.
    if unsafe { crate::memory::paging::copy_to_user(root, address.0.as_ptr(), output_pointer, 4) }
        .is_err()
    {
        error(EFAULT) as u64
    } else {
        0
    }
}

fn syscall_sendto(
    fd: u64,
    user_buffer: u64,
    length: u64,
    flags: u64,
    address_pointer: u64,
    address_length: u64,
) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Ok(length) = usize::try_from(length) else {
        return error(EINVAL) as u64;
    };
    if flags != 0 || length > USER_WRITE_LIMIT {
        return error(EINVAL) as u64;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let sock_type = match crate::net::socket_type(handle) {
        Ok(sock_type) => sock_type,
        Err(errno) => return error(errno) as u64,
    };
    if sock_type == udin_udinsys::SOCK_STREAM {
        let peer = match crate::net::socket_peer(handle) {
            Ok(peer) => peer,
            Err(errno) => return error(errno) as u64,
        };
        if address_pointer != 0 || address_length != 0 {
            let address = match copy_sockaddr_in(root, address_pointer, address_length) {
                Ok(address) => address,
                Err(errno) => return error(errno) as u64,
            };
            if peer.0 != udin_net::Ipv4Addr(address.address)
                || peer.1 != u16::from_be(address.port_be)
            {
                return error(udin_udinsys::EINVAL) as u64;
            }
        }
        return socket_write(handle, user_buffer, length);
    }
    if sock_type != udin_udinsys::SOCK_DGRAM || length > udin_net::UDP_PAYLOAD_CAPACITY {
        return error(EINVAL) as u64;
    }
    let address = match copy_sockaddr_in(root, address_pointer, address_length) {
        Ok(address) => address,
        Err(errno) => return error(errno) as u64,
    };
    let mut buffer = [0; udin_net::UDP_PAYLOAD_CAPACITY];
    if unsafe {
        crate::memory::paging::copy_from_user(root, user_buffer, buffer.as_mut_ptr(), length)
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    crate::net::socket_sendto(
        handle,
        udin_net::Ipv4Addr(address.address),
        u16::from_be(address.port_be),
        &buffer[..length],
    )
    .map_or_else(|errno| error(errno) as u64, |sent| sent as u64)
}

fn syscall_recvfrom(
    fd: u64,
    user_buffer: u64,
    length: u64,
    flags: u64,
    address_pointer: u64,
    address_length_pointer: u64,
) -> u64 {
    let handle = match crate::scheduler::current_descriptor(fd) {
        Ok(Descriptor::Socket(handle)) => handle,
        Ok(_) | Err(_) => return error(EBADF) as u64,
    };
    let Ok(length) = usize::try_from(length) else {
        return error(EINVAL) as u64;
    };
    if flags != 0 || length > USER_WRITE_LIMIT {
        return error(EINVAL) as u64;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    if address_pointer != 0 || address_length_pointer != 0 {
        if address_pointer == 0
            || address_length_pointer == 0
            || crate::memory::paging::validate_user_write(
                root,
                address_length_pointer,
                core::mem::size_of::<u32>() as u64,
            )
            .is_err()
            || crate::memory::paging::validate_user_read(
                root,
                address_length_pointer,
                core::mem::size_of::<u32>() as u64,
            )
            .is_err()
            || crate::memory::paging::validate_user_write(
                root,
                address_pointer,
                core::mem::size_of::<SockAddrIn>() as u64,
            )
            .is_err()
        {
            return error(EFAULT) as u64;
        }
        let mut supplied_length = [0; 4];
        // SAFETY: The length pointer was validated readable and writable.
        if unsafe {
            crate::memory::paging::copy_from_user(
                root,
                address_length_pointer,
                supplied_length.as_mut_ptr(),
                supplied_length.len(),
            )
        }
        .is_err()
        {
            return error(EFAULT) as u64;
        }
        if u32::from_ne_bytes(supplied_length) < core::mem::size_of::<SockAddrIn>() as u32 {
            return error(EINVAL) as u64;
        }
    }
    if crate::net::socket_type(handle) == Ok(udin_udinsys::SOCK_STREAM) {
        let result = socket_read(handle, user_buffer, length);
        if (result as i64) >= 0 && address_pointer != 0 {
            let (remote_ip, remote_port) = match crate::net::socket_peer(handle) {
                Ok(peer) => peer,
                Err(errno) => return error(errno) as u64,
            };
            let address = SockAddrIn {
                family: udin_udinsys::AF_INET as u16,
                port_be: remote_port.to_be(),
                address: remote_ip.0,
            };
            let size = (core::mem::size_of::<SockAddrIn>() as u32).to_ne_bytes();
            if unsafe {
                crate::memory::paging::copy_to_user(
                    root,
                    (&address as *const SockAddrIn).cast(),
                    address_pointer,
                    core::mem::size_of::<SockAddrIn>(),
                )
            }
            .is_err()
                || unsafe {
                    crate::memory::paging::copy_to_user(
                        root,
                        size.as_ptr(),
                        address_length_pointer,
                        size.len(),
                    )
                }
                .is_err()
            {
                return error(EFAULT) as u64;
            }
        }
        return result;
    }
    let timeout_ms = match crate::net::socket_timeout(handle) {
        Ok(timeout) => timeout,
        Err(errno) => return error(errno) as u64,
    };
    let deadline = crate::time::monotonic_snapshot()
        .milliseconds
        .saturating_add(timeout_ms);
    loop {
        match crate::net::socket_receive(handle) {
            Ok(Some(datagram)) => {
                let count = datagram.length.min(length);
                // SAFETY: Destination buffer was validated writable above.
                if unsafe {
                    crate::memory::paging::copy_to_user(
                        root,
                        datagram.payload.as_ptr(),
                        user_buffer,
                        count,
                    )
                }
                .is_err()
                {
                    return error(EFAULT) as u64;
                }
                if address_pointer != 0 {
                    let address = SockAddrIn {
                        family: udin_udinsys::AF_INET as u16,
                        port_be: datagram.source_port.to_be(),
                        address: datagram.source_ip.0,
                    };
                    let size = (core::mem::size_of::<SockAddrIn>() as u32).to_le_bytes();
                    // SAFETY: Both optional output structures were validated writable.
                    if unsafe {
                        crate::memory::paging::copy_to_user(
                            root,
                            (&address as *const SockAddrIn).cast(),
                            address_pointer,
                            core::mem::size_of::<SockAddrIn>(),
                        )
                    }
                    .is_err()
                        || unsafe {
                            crate::memory::paging::copy_to_user(
                                root,
                                size.as_ptr(),
                                address_length_pointer,
                                size.len(),
                            )
                        }
                        .is_err()
                    {
                        return error(EFAULT) as u64;
                    }
                }
                return count as u64;
            }
            Ok(None) if timeout_ms == 0 => SOCKET_READ_WAIT[handle as u32 as usize]
                .wait_while(|| crate::net::socket_empty(handle)),
            Ok(None) => {
                if crate::time::monotonic_snapshot().milliseconds >= deadline {
                    return error(udin_udinsys::ETIMEDOUT) as u64;
                }
                crate::scheduler::sleep_ms(1);
            }
            Err(errno) => return error(errno) as u64,
        }
    }
}

fn socket_read(handle: u64, user_buffer: u64, length: usize) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    if crate::net::socket_type(handle) == Ok(udin_udinsys::SOCK_STREAM) {
        return socket_tcp_read_user(handle, root, user_buffer, length);
    }
    let timeout_ms = match crate::net::socket_timeout(handle) {
        Ok(timeout) => timeout,
        Err(errno) => return error(errno) as u64,
    };
    let deadline = crate::time::monotonic_snapshot()
        .milliseconds
        .saturating_add(timeout_ms);
    loop {
        match crate::net::socket_receive(handle) {
            Ok(Some(datagram)) => {
                let count = datagram.length.min(length);
                // SAFETY: The requested user buffer was validated writable.
                return unsafe {
                    crate::memory::paging::copy_to_user(
                        root,
                        datagram.payload.as_ptr(),
                        user_buffer,
                        count,
                    )
                }
                .map_or_else(|_| error(EFAULT) as u64, |_| count as u64);
            }
            Ok(None) if timeout_ms == 0 => SOCKET_READ_WAIT[handle as u32 as usize]
                .wait_while(|| crate::net::socket_empty(handle)),
            Ok(None) => {
                if crate::time::monotonic_snapshot().milliseconds >= deadline {
                    return error(udin_udinsys::ETIMEDOUT) as u64;
                }
                crate::scheduler::sleep_ms(1);
            }
            Err(errno) => return error(errno) as u64,
        }
    }
}

fn socket_write(handle: u64, user_buffer: u64, length: usize) -> u64 {
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    match crate::net::socket_type(handle) {
        Ok(udin_udinsys::SOCK_STREAM) => {
            if length == 0 {
                return 0;
            }
            let capacity = match crate::net::socket_tcp_send_capacity(handle) {
                Ok(capacity) => capacity,
                Err(errno) => return error(errno) as u64,
            };
            if capacity == 0 {
                let state = match crate::net::socket_tcp_status(handle) {
                    Ok((_, errno, _)) if errno != 0 => return error(errno) as u64,
                    Ok((state, _, _)) => state,
                    Err(errno) => return error(errno) as u64,
                };
                if !matches!(
                    state,
                    udin_net::TcpState::Established | udin_net::TcpState::CloseWait
                ) {
                    return error(udin_udinsys::EPIPE) as u64;
                }
                let timeout_ms = match crate::net::socket_timeout(handle) {
                    Ok(timeout) => timeout,
                    Err(errno) => return error(errno) as u64,
                };
                if timeout_ms == 0 {
                    SOCKET_READ_WAIT[handle as u32 as usize].wait_while(|| {
                        crate::net::socket_tcp_send_capacity(handle)
                            .is_ok_and(|capacity| capacity == 0)
                            && matches!(
                                crate::net::socket_tcp_status(handle),
                                Ok((
                                    udin_net::TcpState::Established | udin_net::TcpState::CloseWait,
                                    0,
                                    _
                                ))
                            )
                    });
                } else {
                    let deadline = crate::time::monotonic_snapshot()
                        .milliseconds
                        .saturating_add(timeout_ms);
                    while crate::net::socket_tcp_send_capacity(handle)
                        .is_ok_and(|capacity| capacity == 0)
                        && matches!(
                            crate::net::socket_tcp_status(handle),
                            Ok((
                                udin_net::TcpState::Established | udin_net::TcpState::CloseWait,
                                0,
                                _
                            ))
                        )
                        && crate::time::monotonic_snapshot().milliseconds < deadline
                    {
                        crate::scheduler::sleep_ms(1);
                    }
                }
            }
            let capacity = match crate::net::socket_tcp_send_capacity(handle) {
                Ok(capacity) => capacity,
                Err(errno) => return error(errno) as u64,
            };
            if capacity == 0 {
                let state = crate::net::socket_tcp_status(handle);
                return match state {
                    Ok((udin_net::TcpState::Closed, errno, _)) if errno != 0 => error(errno) as u64,
                    Ok((udin_net::TcpState::Closed, _, _)) => error(udin_udinsys::EPIPE) as u64,
                    Ok(_) => error(udin_udinsys::ETIMEDOUT) as u64,
                    Err(errno) => error(errno) as u64,
                };
            }
            let count = length.min(capacity);
            let mut buffer = [0; udin_net::TCP_MSS as usize];
            if unsafe {
                crate::memory::paging::copy_from_user(root, user_buffer, buffer.as_mut_ptr(), count)
            }
            .is_err()
            {
                return error(EFAULT) as u64;
            }
            return crate::net::socket_tcp_send_and_transmit(handle, &buffer[..count])
                .map_or_else(|errno| error(errno) as u64, |sent| sent as u64);
        }
        Ok(udin_udinsys::SOCK_DGRAM) => {}
        Ok(_) => return error(udin_udinsys::EPROTONOSUPPORT) as u64,
        Err(errno) => return error(errno) as u64,
    }
    if length > udin_net::UDP_PAYLOAD_CAPACITY {
        return error(EINVAL) as u64;
    }
    let (destination, port) = match crate::net::socket_peer(handle) {
        Ok(peer) => peer,
        Err(errno) => return error(errno) as u64,
    };
    let mut buffer = [0; udin_net::UDP_PAYLOAD_CAPACITY];
    if unsafe {
        crate::memory::paging::copy_from_user(root, user_buffer, buffer.as_mut_ptr(), length)
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    crate::net::socket_sendto(handle, destination, port, &buffer[..length])
        .map_or_else(|errno| error(errno) as u64, |sent| sent as u64)
}

fn socket_tcp_read_user(handle: u64, root: u64, user_buffer: u64, length: usize) -> u64 {
    let timeout_ms = match crate::net::socket_timeout(handle) {
        Ok(timeout) => timeout,
        Err(errno) => return error(errno) as u64,
    };
    let deadline = crate::time::monotonic_snapshot()
        .milliseconds
        .saturating_add(timeout_ms);
    let mut buffer = [0; USER_COPY_CHUNK];
    loop {
        let read_length = length.min(buffer.len());
        let (count, eof) = match crate::net::socket_tcp_read(handle, &mut buffer[..read_length]) {
            Ok(result) => result,
            Err(errno) => return error(errno) as u64,
        };
        if count != 0 {
            let count = count.min(length);
            return unsafe {
                crate::memory::paging::copy_to_user(root, buffer.as_ptr(), user_buffer, count)
            }
            .map_or_else(|_| error(EFAULT) as u64, |_| count as u64);
        }
        if let Ok((_, errno, _)) = crate::net::socket_tcp_status(handle) {
            if errno != 0 {
                return error(errno) as u64;
            }
        }
        if eof {
            return 0;
        }
        if timeout_ms == 0 {
            SOCKET_READ_WAIT[handle as u32 as usize]
                .wait_while(|| crate::net::socket_tcp_read_empty(handle));
        } else {
            if crate::time::monotonic_snapshot().milliseconds >= deadline {
                return error(udin_udinsys::ETIMEDOUT) as u64;
            }
            crate::scheduler::sleep_ms(1);
        }
        if let Ok((_, errno, _)) = crate::net::socket_tcp_status(handle) {
            if errno != 0 {
                return error(errno) as u64;
            }
        }
    }
}

fn network_error(net_error: udin_net::NetError) -> u64 {
    let errno = match net_error {
        udin_net::NetError::Timeout => udin_udinsys::ETIMEDOUT,
        udin_net::NetError::InvalidLength | udin_net::NetError::InvalidConfig => EINVAL,
        udin_net::NetError::PendingFull => udin_udinsys::EAGAIN,
        udin_net::NetError::Unsupported => udin_udinsys::ENODEV,
        udin_net::NetError::Truncated
        | udin_net::NetError::BufferTooSmall
        | udin_net::NetError::BadChecksum
        | udin_net::NetError::CacheFull => udin_udinsys::EIO,
    };
    error(errno) as u64
}

fn syscall_spawn(
    path_pointer: u64,
    path_length: u64,
    argv_pointer: u64,
    argc: u64,
    envp_pointer: u64,
    envc: u64,
) -> u64 {
    let path = match copy_user_path(path_pointer, path_length) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    let argv = match copy_user_string_vector(argv_pointer, argc) {
        Ok(values) => values,
        Err(errno) => return error(errno) as u64,
    };
    let envp = match copy_user_string_vector(envp_pointer, envc) {
        Ok(values) => values,
        Err(errno) => return error(errno) as u64,
    };
    let image = match crate::elf::load_from_vfs(&path, &argv, &envp) {
        Ok(image) => image,
        Err(crate::elf::ElfLoadError::Vfs(error)) => return vfs_error(error),
        Err(_) => return error(EINVAL) as u64,
    };
    match crate::scheduler::spawn_elf_user_process(image) {
        Ok(process_id) => process_id.as_u64(),
        Err(_) => error(ENOMEM) as u64,
    }
}

fn syscall_spawn_stdio(config_pointer: u64) -> u64 {
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(
        root,
        config_pointer,
        core::mem::size_of::<SpawnStdioOptions>() as u64,
    )
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let mut config = core::mem::MaybeUninit::<SpawnStdioOptions>::uninit();
    // SAFETY: The entire source range was validated as readable user memory.
    if unsafe {
        crate::memory::paging::copy_from_user(
            root,
            config_pointer,
            config.as_mut_ptr().cast(),
            core::mem::size_of::<SpawnStdioOptions>(),
        )
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    // SAFETY: A complete initialized value was copied into the local storage.
    let config = unsafe { config.assume_init() };
    if config
        .stdio_fds
        .iter()
        .any(|descriptor| *descriptor < SPAWN_STDIO_INHERIT)
    {
        return error(EINVAL) as u64;
    }
    let path = match copy_user_path(config.path_ptr, config.path_len) {
        Ok(path) => path,
        Err(errno) => return error(errno) as u64,
    };
    let argv = match copy_user_string_vector(config.argv_ptr, config.argc) {
        Ok(values) => values,
        Err(errno) => return error(errno) as u64,
    };
    let envp = match copy_user_string_vector(config.envp_ptr, config.envc) {
        Ok(values) => values,
        Err(errno) => return error(errno) as u64,
    };
    let image = match crate::elf::load_from_vfs(&path, &argv, &envp) {
        Ok(image) => image,
        Err(crate::elf::ElfLoadError::Vfs(error)) => return vfs_error(error),
        Err(_) => return error(EINVAL) as u64,
    };

    let mut inherited = [None; 3];
    for (index, requested) in config.stdio_fds.iter().copied().enumerate() {
        let source = if requested == SPAWN_STDIO_INHERIT {
            index as u64
        } else {
            requested as u64
        };
        let descriptor = match crate::scheduler::current_descriptor(source) {
            Ok(descriptor) => descriptor,
            Err(_) => {
                close_spawn_descriptors(inherited);
                crate::scheduler::discard_loaded_user_image(image);
                return error(EBADF) as u64;
            }
        };
        match duplicate_descriptor(descriptor) {
            Ok(descriptor) => inherited[index] = Some(descriptor),
            Err(errno) => {
                close_spawn_descriptors(inherited);
                crate::scheduler::discard_loaded_user_image(image);
                return error(errno) as u64;
            }
        }
    }
    let mut descriptors = udin_udinsys::DescriptorTable::new();
    let [Some(stdin), Some(stdout), Some(stderr)] = inherited else {
        close_spawn_descriptors(inherited);
        return error(EFAULT) as u64;
    };
    descriptors.set_standard([stdin, stdout, stderr]);
    match crate::scheduler::spawn_elf_user_process_with_descriptors(image, descriptors) {
        Ok(process_id) => {
            if path == "/bin/udsh" {
                crate::scheduler::set_user_shell_active(true);
            }
            process_id.as_u64()
        }
        Err(_) => {
            close_spawn_descriptors(inherited);
            error(ENOMEM) as u64
        }
    }
}

fn duplicate_descriptor(descriptor: Descriptor) -> Result<Descriptor, i64> {
    match descriptor {
        Descriptor::VfsFile(raw) => crate::vfs::duplicate(OpenFileId::from_raw(raw))
            .map(|file| Descriptor::VfsFile(file.raw()))
            .map_err(|error| vfs_error_number(error)),
        Descriptor::Socket(handle) if crate::net::socket_duplicate(handle).is_ok() => {
            Ok(Descriptor::Socket(handle))
        }
        Descriptor::PipeReader(pipe_id) if add_pipe_reader(pipe_id) => {
            Ok(Descriptor::PipeReader(pipe_id))
        }
        Descriptor::PipeWriter(pipe_id) if add_pipe_writer(pipe_id) => {
            Ok(Descriptor::PipeWriter(pipe_id))
        }
        Descriptor::PipeReader(_) | Descriptor::PipeWriter(_) | Descriptor::Socket(_) => Err(EBADF),
        other => Ok(other),
    }
}

fn close_spawn_descriptors(descriptors: [Option<Descriptor>; 3]) {
    for descriptor in descriptors.into_iter().flatten() {
        match descriptor {
            Descriptor::VfsFile(raw) => {
                let _ = crate::vfs::close(OpenFileId::from_raw(raw));
            }
            Descriptor::Socket(handle) => crate::net::socket_close(handle),
            other => close_pipe_descriptor(other),
        }
    }
}

fn copy_user_string_vector(
    pointer: u64,
    count: u64,
) -> Result<alloc::vec::Vec<alloc::string::String>, i64> {
    let count = usize::try_from(count).map_err(|_| EINVAL)?;
    if count > udin_elf::MAX_ARGS {
        return Err(EINVAL);
    }
    if count == 0 {
        return Ok(alloc::vec::Vec::new());
    }
    let byte_length = count
        .checked_mul(core::mem::size_of::<u64>())
        .ok_or(EINVAL)?;
    let root = current_user_root().ok_or(EFAULT)?;
    if crate::memory::paging::validate_user_read(root, pointer, byte_length as u64).is_err() {
        return Err(EFAULT);
    }
    let mut strings = alloc::vec::Vec::new();
    strings.try_reserve_exact(count).map_err(|_| ENOMEM)?;
    for index in 0..count {
        let address = pointer
            .checked_add((index * core::mem::size_of::<u64>()) as u64)
            .ok_or(EFAULT)?;
        let mut encoded_pointer = [0; 8];
        // SAFETY: The pointer array was validated as readable for all entries.
        unsafe {
            crate::memory::paging::copy_from_user(
                root,
                address,
                encoded_pointer.as_mut_ptr(),
                encoded_pointer.len(),
            )
        }
        .map_err(|_| EFAULT)?;
        strings.push(copy_user_c_string(
            root,
            u64::from_le_bytes(encoded_pointer),
        )?);
    }
    Ok(strings)
}

fn copy_user_c_string(root: u64, pointer: u64) -> Result<alloc::string::String, i64> {
    let mut bytes = [0; udin_elf::MAX_ARG_LEN];
    for index in 0..=udin_elf::MAX_ARG_LEN {
        let address = pointer.checked_add(index as u64).ok_or(EFAULT)?;
        if crate::memory::paging::validate_user_read(root, address, 1).is_err() {
            return Err(EFAULT);
        }
        let mut byte = [0];
        // SAFETY: The byte was validated readable in the caller's address space.
        unsafe { crate::memory::paging::copy_from_user(root, address, byte.as_mut_ptr(), 1) }
            .map_err(|_| EFAULT)?;
        if byte[0] == 0 {
            let value = core::str::from_utf8(&bytes[..index]).map_err(|_| EINVAL)?;
            return Ok(alloc::string::String::from(value));
        }
        if index == udin_elf::MAX_ARG_LEN {
            return Err(EINVAL);
        }
        bytes[index] = byte[0];
    }
    Err(EINVAL)
}

fn copy_user_path(path_pointer: u64, path_length: u64) -> Result<alloc::string::String, i64> {
    let length = usize::try_from(path_length).map_err(|_| EINVAL)?;
    if length == 0 || length > USER_PATH_LIMIT {
        return Err(EINVAL);
    }
    let root = current_user_root().ok_or(EFAULT)?;
    if crate::memory::paging::validate_user_read(root, path_pointer, length as u64).is_err() {
        return Err(EFAULT);
    }
    let mut bytes = [0; USER_PATH_LIMIT];
    // SAFETY: The user path was validated as readable for its exact length.
    unsafe {
        crate::memory::paging::copy_from_user(root, path_pointer, bytes.as_mut_ptr(), length)
    }
    .map_err(|_| EFAULT)?;
    let path = core::str::from_utf8(&bytes[..length]).map_err(|_| EINVAL)?;
    Ok(alloc::string::String::from(path))
}

fn current_user_root() -> Option<u64> {
    let process_id = crate::scheduler::current_process_id()?;
    crate::scheduler::process_address_space_root(process_id)
}

fn console_read(user_buffer: u64, length: usize) -> u64 {
    read_to_user(user_buffer, length, |buffer| {
        crate::vfs::read_canonical_input(buffer)
    })
}

fn vfs_read(id: u64, user_buffer: u64, length: usize) -> u64 {
    read_to_user(user_buffer, length, |buffer| {
        crate::vfs::read(OpenFileId::from_raw(id), buffer)
    })
}

fn read_to_user(
    user_buffer: u64,
    length: usize,
    mut read: impl FnMut(&mut [u8]) -> Result<usize, VfsError>,
) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut buffer = [0; USER_WRITE_LIMIT];
    let count = loop {
        match read(&mut buffer[..length]) {
            Ok(count) => break count,
            Err(VfsError::WouldBlock) => crate::vfs::wait_for_canonical_input(),
            Err(error) => return vfs_error(error),
        }
    };
    // SAFETY: The destination range was validated writable before reading.
    if unsafe { crate::memory::paging::copy_to_user(root, buffer.as_ptr(), user_buffer, count) }
        .is_err()
    {
        error(EFAULT) as u64
    } else {
        count as u64
    }
}

fn vfs_write(id: u64, user_buffer: u64, length: usize) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(root) = current_user_root() else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut buffer = [0; USER_WRITE_LIMIT];
    // SAFETY: The source range was validated readable for the exact length.
    if unsafe {
        crate::memory::paging::copy_from_user(root, user_buffer, buffer.as_mut_ptr(), length)
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    crate::vfs::write(OpenFileId::from_raw(id), &buffer[..length])
        .map_or_else(vfs_error, |count| count as u64)
}

fn vfs_error(error: VfsError) -> u64 {
    udin_udinsys::error(error.errno()) as u64
}

fn vfs_error_number(error: VfsError) -> i64 {
    error.errno()
}

fn syscall_waitpid(pid: u64, status_pointer: u64) -> u64 {
    let Some(process_id) = crate::scheduler::current_process_id() else {
        return error(EFAULT) as u64;
    };
    let Some(root) = crate::scheduler::process_address_space_root(process_id) else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, status_pointer, 4).is_err() {
        return error(EFAULT) as u64;
    }
    let (child, exit_code) = if pid == u64::MAX {
        match crate::scheduler::reap_any_child() {
            Ok(Some((child, exit_code))) => (child, exit_code),
            Ok(None) => return error(udin_udinsys::EAGAIN) as u64,
            Err(crate::scheduler::WaitAnyError::NoChildren) => {
                return error(udin_udinsys::ECHILD) as u64
            }
            Err(_) => return error(EINVAL) as u64,
        }
    } else {
        let child = udin_scheduler::ProcessId::from_u64(pid);
        let exit_code = match crate::scheduler::join_process(child) {
            Ok(exit_code) => exit_code,
            Err(_) => return error(EINVAL) as u64,
        };
        (child, exit_code)
    };
    let bytes = (exit_code as u32).to_le_bytes();
    // SAFETY: The status range was validated before join and is writable.
    if unsafe {
        crate::memory::paging::copy_to_user(root, bytes.as_ptr(), status_pointer, bytes.len())
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    child.as_u64()
}

fn pipe_read(pipe_id: u16, user_buffer: u64, length: usize) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(process_id) = crate::scheduler::current_process_id() else {
        return error(EFAULT) as u64;
    };
    let Some(root) = crate::scheduler::process_address_space_root(process_id) else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_write(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut buffer = [0u8; USER_WRITE_LIMIT];
    loop {
        let result = {
            let mut pool = PIPE_POOL.lock();
            let Some(pipe) = pool
                .pipes
                .get_mut(pipe_id as usize)
                .and_then(Option::as_mut)
            else {
                return error(EBADF) as u64;
            };
            pipe.read(&mut buffer[..length])
        };
        match result {
            Ok(0) => return 0,
            Ok(count) => {
                if unsafe {
                    crate::memory::paging::copy_to_user(root, buffer.as_ptr(), user_buffer, count)
                }
                .is_err()
                {
                    return error(EFAULT) as u64;
                }
                PIPE_WRITE_WAIT[pipe_id as usize].wake_one();
                return count as u64;
            }
            Err(PipeError::WouldBlock) => PIPE_READ_WAIT[pipe_id as usize].wait(),
            Err(PipeError::EndOfFile) => return 0,
            Err(PipeError::BrokenPipe) => return error(EPIPE) as u64,
        }
    }
}

fn pipe_write(pipe_id: u16, user_buffer: u64, length: usize) -> u64 {
    if length == 0 {
        return 0;
    }
    let Some(process_id) = crate::scheduler::current_process_id() else {
        return error(EFAULT) as u64;
    };
    let Some(root) = crate::scheduler::process_address_space_root(process_id) else {
        return error(EFAULT) as u64;
    };
    if crate::memory::paging::validate_user_read(root, user_buffer, length as u64).is_err() {
        return error(EFAULT) as u64;
    }
    let mut buffer = [0u8; USER_WRITE_LIMIT];
    if unsafe {
        crate::memory::paging::copy_from_user(root, user_buffer, buffer.as_mut_ptr(), length)
    }
    .is_err()
    {
        return error(EFAULT) as u64;
    }
    let mut written = 0usize;
    while written < length {
        let result = {
            let mut pool = PIPE_POOL.lock();
            let Some(pipe) = pool
                .pipes
                .get_mut(pipe_id as usize)
                .and_then(Option::as_mut)
            else {
                return error(EBADF) as u64;
            };
            pipe.write(&buffer[written..])
        };
        match result {
            Ok(count) => {
                written += count;
                PIPE_READ_WAIT[pipe_id as usize].wake_one();
                if written == length {
                    return written as u64;
                }
            }
            Err(PipeError::WouldBlock) => PIPE_WRITE_WAIT[pipe_id as usize].wait(),
            Err(PipeError::BrokenPipe) => return error(EPIPE) as u64,
            Err(PipeError::EndOfFile) => return error(EPIPE) as u64,
        }
    }
    written as u64
}

pub(crate) fn close_pipe_descriptor(descriptor: Descriptor) {
    let (pipe_id, reader) = match descriptor {
        Descriptor::PipeReader(id) => (id, true),
        Descriptor::PipeWriter(id) => (id, false),
        _ => return,
    };
    let (wake_readers, wake_writers, release) = {
        let mut pool = PIPE_POOL.lock();
        let Some(pipe) = pool
            .pipes
            .get_mut(pipe_id as usize)
            .and_then(Option::as_mut)
        else {
            return;
        };
        if reader {
            pipe.close_reader();
        } else {
            pipe.close_writer();
        }
        (
            !pipe.has_writers(),
            !pipe.has_readers(),
            !pipe.has_readers() && !pipe.has_writers(),
        )
    };
    if release {
        PIPE_POOL.lock().release(pipe_id);
    }
    if wake_readers {
        PIPE_READ_WAIT[pipe_id as usize].wake_all();
    }
    if wake_writers {
        PIPE_WRITE_WAIT[pipe_id as usize].wake_all();
    }
}

fn read_msr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: Syscall MSRs are available in long mode at ring 0.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    (u64::from(high) << 32) | u64::from(low)
}

fn write_msr(msr: u32, value: u64) {
    // SAFETY: Caller supplies the architectural syscall MSR and valid value.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") value as u32,
            in("edx") (value >> 32) as u32,
            options(nomem, nostack, preserves_flags),
        );
    }
}
