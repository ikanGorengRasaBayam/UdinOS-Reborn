// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use alloc::boxed::Box;
use alloc::string::ToString;
use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};
use udin_storage::udinfs::{
    check_udinfs, format_udinfs, FileInfo, UdinFs, UdinFsError, INODE_MODE_DIRECTORY,
    INODE_MODE_REGULAR,
};
use udin_vfs::{
    ConsoleIo, DeviceFilesystem, OpenFileId, VfsDirEntry, VfsError, VfsFilesystem, VfsManager,
    VfsNode, VfsNodeType,
};

use crate::storage::virtio_blk::VirtioBlockDevice;
use crate::storage::PartitionSliceDevice;
use crate::sync::{InterruptSpinLock, TTY_LOCK_RANK, VFS_LOCK_RANK};

const TTY_INPUT_CAPACITY: usize = 1024;
const TTY_OUTPUT_CAPACITY: usize = 4096;

struct StaticCell<T> {
    value: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: The cell is initialized once before publication; its value is
// immutable thereafter and the contained device is Send + Sync.
unsafe impl<T: Send + Sync> Sync for StaticCell<T> {}

impl<T> StaticCell<T> {
    const fn new() -> Self {
        Self {
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    unsafe fn write_once(&self, value: T) {
        // SAFETY: The caller guarantees the cell has not yet been initialized.
        unsafe { (*self.value.get()).write(value) };
    }

    fn get(&self) -> &'static T {
        // SAFETY: Callers first observe READY with Acquire after initialization.
        unsafe { (&*self.value.get()).assume_init_ref() }
    }
}

struct ByteRing<const N: usize> {
    bytes: [u8; N],
    head: usize,
    tail: usize,
    len: usize,
}

impl<const N: usize> ByteRing<N> {
    const fn new() -> Self {
        Self {
            bytes: [0; N],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    fn push(&mut self, input: &[u8]) -> usize {
        let count = input.len().min(N - self.len);
        for byte in input.iter().take(count) {
            self.bytes[self.tail] = *byte;
            self.tail = (self.tail + 1) % N;
        }
        self.len += count;
        count
    }

    fn push_line(&mut self, line: &[u8]) -> bool {
        if line.len().saturating_add(1) > N - self.len {
            return false;
        }
        self.push(line);
        self.push(b"\n") == 1
    }

    fn pop(&mut self, output: &mut [u8]) -> usize {
        let count = output.len().min(self.len);
        for byte in output.iter_mut().take(count) {
            *byte = self.bytes[self.head];
            self.head = (self.head + 1) % N;
        }
        self.len -= count;
        count
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }
}

struct UdinFsAdapter {
    filesystem: UdinFs<'static, PartitionSliceDevice<VirtioBlockDevice>>,
}

impl UdinFsAdapter {
    fn node(info: FileInfo) -> VfsNode {
        let node_type = match info.mode & 0xf000 {
            INODE_MODE_DIRECTORY => VfsNodeType::Directory,
            INODE_MODE_REGULAR => VfsNodeType::Regular,
            _ => VfsNodeType::Regular,
        };
        VfsNode {
            inode: u64::from(info.inode),
            mode: info.mode
                | if node_type == VfsNodeType::Directory {
                    0o755
                } else {
                    0o644
                },
            size: info.size_bytes,
            node_type,
        }
    }
}

impl VfsFilesystem for UdinFsAdapter {
    fn lookup(&mut self, path: &str) -> Result<VfsNode, VfsError> {
        self.filesystem
            .stat(path)
            .map(Self::node)
            .map_err(map_udinfs_error)
    }

    fn create_file(&mut self, path: &str) -> Result<VfsNode, VfsError> {
        self.filesystem
            .create_file(path)
            .map(Self::node)
            .map_err(map_udinfs_error)
    }

    fn read_at(&mut self, path: &str, offset: u64, buffer: &mut [u8]) -> Result<usize, VfsError> {
        self.filesystem
            .read_at(path, offset, buffer)
            .map_err(map_udinfs_error)
    }

    fn write_at(&mut self, path: &str, offset: u64, buffer: &[u8]) -> Result<usize, VfsError> {
        self.filesystem
            .write_at(path, offset, buffer)
            .map_err(map_udinfs_error)
    }

    fn truncate(&mut self, path: &str, size: u64) -> Result<(), VfsError> {
        self.filesystem
            .truncate(path, size)
            .map_err(map_udinfs_error)
    }

    fn readdir(&mut self, path: &str) -> Result<alloc::vec::Vec<VfsDirEntry>, VfsError> {
        let entries = self.filesystem.readdir(path).map_err(map_udinfs_error)?;
        let mut result = alloc::vec::Vec::new();
        result
            .try_reserve_exact(entries.len())
            .map_err(|_| VfsError::OutOfMemory)?;
        for entry in entries {
            let name_length = usize::from(entry.name_len);
            let name = core::str::from_utf8(&entry.name[..name_length])
                .map_err(|_| VfsError::Io)?
                .to_string();
            let child_path = if path == "/" {
                alloc::format!("/{name}")
            } else {
                alloc::format!("{path}/{name}")
            };
            let info = self
                .filesystem
                .stat(&child_path)
                .map_err(map_udinfs_error)?;
            result.push(VfsDirEntry {
                name,
                node: VfsNode { ..Self::node(info) },
            });
        }
        Ok(result)
    }

    fn mkdir(&mut self, path: &str) -> Result<(), VfsError> {
        self.filesystem.mkdir(path).map_err(map_udinfs_error)
    }

    fn unlink(&mut self, path: &str) -> Result<(), VfsError> {
        self.filesystem.unlink(path).map_err(map_udinfs_error)
    }

    fn rmdir(&mut self, path: &str) -> Result<(), VfsError> {
        self.filesystem.rmdir(path).map_err(map_udinfs_error)
    }

    fn sync(&mut self) -> Result<(), VfsError> {
        self.filesystem.sync().map_err(map_udinfs_error)
    }
}

struct KernelConsoleIo;

impl ConsoleIo for KernelConsoleIo {
    fn read(&mut self, _tty: bool, buffer: &mut [u8]) -> Result<usize, VfsError> {
        read_canonical_input(buffer)
    }

    fn write(&mut self, buffer: &[u8]) -> Result<usize, VfsError> {
        let mut output = TTY_OUTPUT.lock();
        let count = output.push(buffer);
        if count == 0 && !buffer.is_empty() {
            Err(VfsError::WouldBlock)
        } else {
            Ok(count)
        }
    }
}

static PARTITION: StaticCell<PartitionSliceDevice<VirtioBlockDevice>> = StaticCell::new();
static READY: AtomicBool = AtomicBool::new(false);
static MANAGER: InterruptSpinLock<VfsManager> =
    InterruptSpinLock::new_ranked(VfsManager::new(), VFS_LOCK_RANK);
static TTY_INPUT: InterruptSpinLock<ByteRing<TTY_INPUT_CAPACITY>> =
    InterruptSpinLock::new_ranked(ByteRing::new(), TTY_LOCK_RANK);
static TTY_OUTPUT: InterruptSpinLock<ByteRing<TTY_OUTPUT_CAPACITY>> =
    InterruptSpinLock::new_ranked(ByteRing::new(), TTY_LOCK_RANK);
static FRAMEBUFFER_OUTPUT: InterruptSpinLock<ByteRing<TTY_OUTPUT_CAPACITY>> =
    InterruptSpinLock::new_ranked(ByteRing::new(), TTY_LOCK_RANK);
static TTY_EOF_PENDING: AtomicBool = AtomicBool::new(false);
static TTY_WAIT: crate::scheduler::WaitQueue = crate::scheduler::WaitQueue::new();

pub(crate) fn initialize() -> Result<(), &'static str> {
    if READY.load(Ordering::Acquire) {
        return Err("VFS was initialized more than once");
    }
    let partition = crate::storage::virtio_blk::udinfs_partition()?;
    if check_udinfs(&partition).is_err() {
        if !crate::storage::virtio_blk::udinfs_partition_is_blank(&partition)? {
            return Err("UdinFS partition is not blank and fails consistency checks");
        }
        format_udinfs(&partition, 128, *b"UDINOS-QEMU-TEST")
            .map_err(|_| "VFS could not format the blank UdinFS partition")?;
    }
    // SAFETY: Boot calls initialize once on the BSP before publishing VFS.
    unsafe { PARTITION.write_once(partition) };
    let filesystem = UdinFs::mount(PARTITION.get()).map_err(|_| "VFS could not mount UdinFS")?;
    let mut manager = VfsManager::new();
    manager
        .mount("/", Box::new(UdinFsAdapter { filesystem }))
        .map_err(|_| "VFS could not install the root mount")?;
    manager
        .mount(
            "/dev",
            Box::new(DeviceFilesystem::with_console(Box::new(KernelConsoleIo))),
        )
        .map_err(|_| "VFS could not install /dev")?;
    *MANAGER.lock() = manager;
    READY.store(true, Ordering::Release);
    Ok(())
}

pub(crate) fn open(path: &str, flags: u32) -> Result<OpenFileId, VfsError> {
    ensure_ready()?;
    MANAGER.lock().open(path, flags)
}

pub(crate) fn read(id: OpenFileId, buffer: &mut [u8]) -> Result<usize, VfsError> {
    ensure_ready()?;
    MANAGER.lock().read(id, buffer)
}

pub(crate) fn readdir(id: OpenFileId, buffer: &mut [u8]) -> Result<usize, VfsError> {
    ensure_ready()?;
    MANAGER.lock().read_dir(id, buffer)
}

pub(crate) fn write(id: OpenFileId, buffer: &[u8]) -> Result<usize, VfsError> {
    ensure_ready()?;
    MANAGER.lock().write(id, buffer)
}

pub(crate) fn seek(id: OpenFileId, offset: i64, whence: u32) -> Result<u64, VfsError> {
    ensure_ready()?;
    MANAGER.lock().seek(id, offset, whence)
}

pub(crate) fn close(id: OpenFileId) -> Result<(), VfsError> {
    ensure_ready()?;
    MANAGER.lock().close(id)
}

pub(crate) fn duplicate(id: OpenFileId) -> Result<OpenFileId, VfsError> {
    ensure_ready()?;
    MANAGER.lock().duplicate(id)
}

pub(crate) fn stat(path: &str) -> Result<VfsNode, VfsError> {
    ensure_ready()?;
    MANAGER.lock().stat(path)
}

pub(crate) fn mkdir(path: &str) -> Result<(), VfsError> {
    ensure_ready()?;
    MANAGER.lock().mkdir(path)
}

pub(crate) fn unlink(path: &str) -> Result<(), VfsError> {
    ensure_ready()?;
    MANAGER.lock().unlink(path)
}

pub(crate) fn rmdir(path: &str) -> Result<(), VfsError> {
    ensure_ready()?;
    MANAGER.lock().rmdir(path)
}

pub(crate) fn sync() -> Result<(), VfsError> {
    ensure_ready()?;
    MANAGER.lock().sync()
}

pub(crate) fn check_consistency() -> Result<(), VfsError> {
    ensure_ready()?;
    MANAGER.lock().sync()?;
    check_udinfs(PARTITION.get())
        .map(|_| ())
        .map_err(map_udinfs_error)
}

pub(crate) fn read_file(path: &str, maximum_size: usize) -> Result<alloc::vec::Vec<u8>, VfsError> {
    let node = stat(path)?;
    if node.node_type != VfsNodeType::Regular {
        return Err(VfsError::IsDirectory);
    }
    let size = usize::try_from(node.size).map_err(|_| VfsError::NoSpace)?;
    if size > maximum_size {
        return Err(VfsError::NoSpace);
    }
    let file = open(path, udin_vfs::O_RDONLY)?;
    let mut bytes = alloc::vec::Vec::new();
    if bytes.try_reserve_exact(size).is_err() {
        close(file)?;
        return Err(VfsError::OutOfMemory);
    }
    bytes.resize(size, 0);
    let result = (|| {
        let mut read = 0;
        while read < size {
            let end = (read + 4096).min(size);
            let count = self_read(file, &mut bytes[read..end])?;
            if count == 0 {
                return Err(VfsError::Io);
            }
            read += count;
        }
        Ok(bytes)
    })();
    let close_result = close(file);
    match (result, close_result) {
        (Ok(bytes), Ok(())) => Ok(bytes),
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
    }
}

fn self_read(file: OpenFileId, buffer: &mut [u8]) -> Result<usize, VfsError> {
    MANAGER.lock().read(file, buffer)
}

pub(crate) fn push_canonical_line(line: &[u8]) -> bool {
    let accepted = TTY_INPUT.lock().push_line(line);
    if accepted {
        TTY_WAIT.wake_all();
    }
    accepted
}

pub(crate) fn push_canonical_eof() {
    TTY_EOF_PENDING.store(true, Ordering::Release);
    TTY_WAIT.wake_all();
}

pub(crate) fn read_canonical_input(buffer: &mut [u8]) -> Result<usize, VfsError> {
    let mut input = TTY_INPUT.lock();
    let count = input.pop(buffer);
    if count == 0 && !buffer.is_empty() {
        if TTY_EOF_PENDING.swap(false, Ordering::AcqRel) {
            Ok(0)
        } else {
            Err(VfsError::WouldBlock)
        }
    } else {
        Ok(count)
    }
}

pub(crate) fn wait_for_canonical_input() {
    TTY_WAIT.wait_while(|| TTY_INPUT.lock().is_empty() && !TTY_EOF_PENDING.load(Ordering::Acquire));
}

pub(crate) fn flush_console_output(framebuffer_ready: bool) {
    let mut buffer = [0; 128];
    loop {
        let count = TTY_OUTPUT.lock().pop(&mut buffer);
        if count == 0 {
            break;
        }
        crate::serial::write_bytes(&buffer[..count]);
        write_framebuffer_if_ready(framebuffer_ready, &buffer[..count]);
    }
    if framebuffer_ready {
        loop {
            let count = FRAMEBUFFER_OUTPUT.lock().pop(&mut buffer);
            if count == 0 {
                break;
            }
            write_framebuffer_if_ready(true, &buffer[..count]);
        }
    }
}

fn write_framebuffer_if_ready(framebuffer_ready: bool, bytes: &[u8]) {
    if framebuffer_ready {
        // SAFETY: This is called by the sole console consumer in the idle loop.
        if let Err(reason) = unsafe { crate::framebuffer::write_console_bytes(bytes) } {
            crate::serial::write_raw("Framebuffer diagnostic output failed: ");
            crate::serial::write_raw(reason);
            crate::serial::write_raw("\n");
        }
    }
}

pub(crate) fn queue_console_output(message: &str) -> bool {
    FRAMEBUFFER_OUTPUT.lock().push(message.as_bytes()) == message.len()
}

pub(crate) fn queue_framebuffer_output(bytes: &[u8]) -> bool {
    FRAMEBUFFER_OUTPUT.lock().push(bytes) == bytes.len()
}

fn ensure_ready() -> Result<(), VfsError> {
    if READY.load(Ordering::Acquire) {
        Ok(())
    } else {
        Err(VfsError::Io)
    }
}

fn map_udinfs_error(error: UdinFsError) -> VfsError {
    match error {
        UdinFsError::NotFound => VfsError::NotFound,
        UdinFsError::AlreadyExists => VfsError::AlreadyExists,
        UdinFsError::IsDirectory => VfsError::IsDirectory,
        UdinFsError::NotDirectory => VfsError::NotDirectory,
        UdinFsError::InvalidPath | UdinFsError::NameTooLong | UdinFsError::InvalidOffset => {
            VfsError::InvalidPath
        }
        UdinFsError::DirectoryNotEmpty => VfsError::DirectoryNotEmpty,
        UdinFsError::NoSpace
        | UdinFsError::DirectoryFull
        | UdinFsError::TooManyExtents
        | UdinFsError::CacheFull => VfsError::NoSpace,
        UdinFsError::OutOfMemory => VfsError::OutOfMemory,
        UdinFsError::Block(udin_storage::BlockError::Unsupported) => VfsError::ReadOnly,
        _ => VfsError::Io,
    }
}
