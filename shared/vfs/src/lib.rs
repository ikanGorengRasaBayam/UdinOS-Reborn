// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

pub const MAX_MOUNTS: usize = 8;
pub const MAX_OPEN_FILES: usize = 64;
pub const MAX_PATH_BYTES: usize = 256;
pub const DIRENT_RECORD_SIZE: usize = 68;

pub const O_RDONLY: u32 = 0;
pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_ACCMODE: u32 = 3;
pub const O_CREAT: u32 = 1 << 6;
pub const O_TRUNC: u32 = 1 << 9;
pub const O_APPEND: u32 = 1 << 10;
const OPEN_FLAGS: u32 = O_ACCMODE | O_CREAT | O_TRUNC | O_APPEND;

pub const MODE_DIRECTORY: u16 = 0x4000;
pub const MODE_REGULAR: u16 = 0x8000;
pub const MODE_CHARACTER: u16 = 0x2000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VfsError {
    NotFound,
    AlreadyExists,
    IsDirectory,
    NotDirectory,
    BadFileDescriptor,
    InvalidArgument,
    NoSpace,
    ReadOnly,
    BrokenPipe,
    AccessDenied,
    Busy,
    DirectoryNotEmpty,
    TooManyOpenFiles,
    TooManyMounts,
    InvalidPath,
    NotSeekable,
    WouldBlock,
    Io,
    OutOfMemory,
}

impl VfsError {
    pub const fn errno(self) -> i64 {
        match self {
            Self::NotFound => 2,
            Self::AlreadyExists => 17,
            Self::IsDirectory => 21,
            Self::NotDirectory => 20,
            Self::BadFileDescriptor => 9,
            Self::InvalidArgument | Self::InvalidPath | Self::NotSeekable => 22,
            Self::NoSpace => 28,
            Self::ReadOnly => 30,
            Self::BrokenPipe => 32,
            Self::AccessDenied => 13,
            Self::Busy => 16,
            Self::DirectoryNotEmpty => 39,
            Self::TooManyOpenFiles | Self::TooManyMounts => 24,
            Self::WouldBlock => 11,
            Self::Io => 5,
            Self::OutOfMemory => 12,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VfsNodeType {
    Regular,
    Directory,
    Character,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VfsNode {
    pub inode: u64,
    pub mode: u16,
    pub size: u64,
    pub node_type: VfsNodeType,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VfsDirEntry {
    pub name: String,
    pub node: VfsNode,
}

pub trait VfsFilesystem: Send {
    fn lookup(&mut self, path: &str) -> Result<VfsNode, VfsError>;

    fn create_file(&mut self, _path: &str) -> Result<VfsNode, VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn read_at(
        &mut self,
        _path: &str,
        _offset: u64,
        _buffer: &mut [u8],
    ) -> Result<usize, VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn write_at(&mut self, _path: &str, _offset: u64, _buffer: &[u8]) -> Result<usize, VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn truncate(&mut self, _path: &str, _size: u64) -> Result<(), VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn readdir(&mut self, _path: &str) -> Result<Vec<VfsDirEntry>, VfsError> {
        Err(VfsError::NotDirectory)
    }

    fn mkdir(&mut self, _path: &str) -> Result<(), VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn unlink(&mut self, _path: &str) -> Result<(), VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn rmdir(&mut self, _path: &str) -> Result<(), VfsError> {
        Err(VfsError::ReadOnly)
    }

    fn sync(&mut self) -> Result<(), VfsError> {
        Ok(())
    }
}

pub trait ConsoleIo: Send {
    fn read(&mut self, tty: bool, buffer: &mut [u8]) -> Result<usize, VfsError>;
    fn write(&mut self, buffer: &[u8]) -> Result<usize, VfsError>;
}

pub struct DeviceFilesystem {
    console: Option<Box<dyn ConsoleIo>>,
}

impl DeviceFilesystem {
    pub const fn new() -> Self {
        Self { console: None }
    }

    pub fn with_console(console: Box<dyn ConsoleIo>) -> Self {
        Self {
            console: Some(console),
        }
    }

    fn device_type(path: &str) -> Result<(u64, VfsNodeType), VfsError> {
        match path {
            "/" => Ok((1, VfsNodeType::Directory)),
            "/null" => Ok((2, VfsNodeType::Character)),
            "/zero" => Ok((3, VfsNodeType::Character)),
            "/console" => Ok((4, VfsNodeType::Character)),
            "/tty" => Ok((5, VfsNodeType::Character)),
            _ if ["/null", "/zero", "/console", "/tty"].iter().any(|device| {
                path.strip_prefix(device)
                    .is_some_and(|tail| tail.starts_with('/'))
            }) =>
            {
                Err(VfsError::NotDirectory)
            }
            _ => Err(VfsError::NotFound),
        }
    }
}

impl Default for DeviceFilesystem {
    fn default() -> Self {
        Self::new()
    }
}

impl VfsFilesystem for DeviceFilesystem {
    fn lookup(&mut self, path: &str) -> Result<VfsNode, VfsError> {
        let (inode, node_type) = Self::device_type(path)?;
        Ok(VfsNode {
            inode,
            mode: match node_type {
                VfsNodeType::Directory => MODE_DIRECTORY | 0o755,
                VfsNodeType::Character => MODE_CHARACTER | 0o666,
                VfsNodeType::Regular => MODE_REGULAR | 0o444,
            },
            size: 0,
            node_type,
        })
    }

    fn read_at(&mut self, path: &str, _offset: u64, buffer: &mut [u8]) -> Result<usize, VfsError> {
        match path {
            "/null" => Ok(0),
            "/zero" => {
                buffer.fill(0);
                Ok(buffer.len())
            }
            "/console" | "/tty" => self
                .console
                .as_mut()
                .ok_or(VfsError::Io)?
                .read(path == "/tty", buffer),
            "/" => Err(VfsError::IsDirectory),
            _ => Err(VfsError::NotFound),
        }
    }

    fn write_at(&mut self, path: &str, _offset: u64, buffer: &[u8]) -> Result<usize, VfsError> {
        match path {
            "/null" | "/zero" => Ok(buffer.len()),
            "/console" | "/tty" => self.console.as_mut().ok_or(VfsError::Io)?.write(buffer),
            "/" => Err(VfsError::IsDirectory),
            _ => Err(VfsError::NotFound),
        }
    }

    fn readdir(&mut self, path: &str) -> Result<Vec<VfsDirEntry>, VfsError> {
        if path != "/" {
            return Err(match Self::device_type(path) {
                Ok((_, VfsNodeType::Directory)) => VfsError::NotDirectory,
                Ok(_) => VfsError::NotDirectory,
                Err(error) => error,
            });
        }
        let mut entries = Vec::new();
        entries
            .try_reserve_exact(4)
            .map_err(|_| VfsError::OutOfMemory)?;
        for name in ["null", "zero", "console", "tty"] {
            entries.push(VfsDirEntry {
                name: name.to_string(),
                node: self.lookup(&format_path(name))?,
            });
        }
        Ok(entries)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenFileId(u64);

impl OpenFileId {
    pub const fn raw(self) -> u64 {
        self.0
    }

    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

struct Mount {
    path: String,
    filesystem: Box<dyn VfsFilesystem>,
    open_files: usize,
}

struct OpenFile {
    mount_index: usize,
    path: String,
    flags: u32,
    offset: u64,
    node_type: VfsNodeType,
    references: usize,
}

struct OpenFileSlot {
    generation: u32,
    retired: bool,
    file: Option<OpenFile>,
}

pub struct VfsManager {
    mounts: [Option<Mount>; MAX_MOUNTS],
    files: [OpenFileSlot; MAX_OPEN_FILES],
}

impl VfsManager {
    pub const fn new() -> Self {
        Self {
            mounts: [const { None }; MAX_MOUNTS],
            files: [const {
                OpenFileSlot {
                    generation: 0,
                    retired: false,
                    file: None,
                }
            }; MAX_OPEN_FILES],
        }
    }

    pub fn mount(
        &mut self,
        mount_path: &str,
        filesystem: Box<dyn VfsFilesystem>,
    ) -> Result<(), VfsError> {
        let path = normalize_path(mount_path)?;
        if self.mounts.iter().flatten().any(|mount| mount.path == path) {
            return Err(VfsError::AlreadyExists);
        }
        let index = self
            .mounts
            .iter()
            .position(Option::is_none)
            .ok_or(VfsError::TooManyMounts)?;
        self.mounts[index] = Some(Mount {
            path,
            filesystem,
            open_files: 0,
        });
        Ok(())
    }

    pub fn unmount(&mut self, mount_path: &str) -> Result<(), VfsError> {
        let path = normalize_path(mount_path)?;
        if path == "/" {
            return Err(VfsError::Busy);
        }
        let index = self
            .mounts
            .iter()
            .position(|mount| mount.as_ref().is_some_and(|mount| mount.path == path))
            .ok_or(VfsError::NotFound)?;
        let mount = self.mounts[index].as_mut().ok_or(VfsError::NotFound)?;
        if mount.open_files != 0 {
            return Err(VfsError::Busy);
        }
        mount.filesystem.sync()?;
        self.mounts[index] = None;
        Ok(())
    }

    pub fn lookup(&mut self, path: &str) -> Result<VfsNode, VfsError> {
        let path = normalize_path(path)?;
        let (index, local_path) = self.resolve_mount(&path)?;
        self.mounts[index]
            .as_mut()
            .ok_or(VfsError::NotFound)?
            .filesystem
            .lookup(&local_path)
    }

    pub fn stat(&mut self, path: &str) -> Result<VfsNode, VfsError> {
        self.lookup(path)
    }

    pub fn open(&mut self, path: &str, flags: u32) -> Result<OpenFileId, VfsError> {
        validate_flags(flags)?;
        let slot_index = self
            .files
            .iter()
            .position(|slot| slot.file.is_none() && !slot.retired)
            .ok_or(VfsError::TooManyOpenFiles)?;
        let path = normalize_path(path)?;
        let (mount_index, local_path) = self.resolve_mount(&path)?;
        let filesystem = &mut self.mounts[mount_index]
            .as_mut()
            .ok_or(VfsError::NotFound)?
            .filesystem;
        let node = match filesystem.lookup(&local_path) {
            Ok(node) => node,
            Err(VfsError::NotFound) if flags & O_CREAT != 0 => {
                filesystem.create_file(&local_path)?
            }
            Err(error) => return Err(error),
        };
        if node.node_type == VfsNodeType::Directory && flags & O_TRUNC != 0 {
            return Err(VfsError::IsDirectory);
        }
        if flags & O_TRUNC != 0 && flags & O_ACCMODE == O_RDONLY {
            return Err(VfsError::InvalidArgument);
        }
        if flags & O_TRUNC != 0 {
            filesystem.truncate(&local_path, 0)?;
        }
        let offset = if flags & O_APPEND != 0 {
            filesystem.lookup(&local_path)?.size
        } else {
            0
        };

        let slot = &mut self.files[slot_index];
        let Some(generation) = slot.generation.checked_add(1) else {
            slot.retired = true;
            return Err(VfsError::TooManyOpenFiles);
        };
        slot.generation = generation;
        let token = (u64::from(generation) << 16) | slot_index as u64;
        slot.file = Some(OpenFile {
            mount_index,
            path: local_path,
            flags,
            offset,
            node_type: node.node_type,
            references: 1,
        });
        self.mounts[mount_index]
            .as_mut()
            .ok_or(VfsError::NotFound)?
            .open_files += 1;
        Ok(OpenFileId(token))
    }

    pub fn read(&mut self, id: OpenFileId, buffer: &mut [u8]) -> Result<usize, VfsError> {
        let (slot_index, generation) = decode_id(id)?;
        let (files, mounts) = (&mut self.files, &mut self.mounts);
        let slot = files
            .get_mut(slot_index)
            .ok_or(VfsError::BadFileDescriptor)?;
        if slot.generation != generation {
            return Err(VfsError::BadFileDescriptor);
        }
        let file = slot.file.as_mut().ok_or(VfsError::BadFileDescriptor)?;
        if file.flags & O_ACCMODE == O_WRONLY {
            return Err(VfsError::BadFileDescriptor);
        }
        if file.node_type == VfsNodeType::Directory {
            return Err(VfsError::IsDirectory);
        }
        let mount = mounts[file.mount_index]
            .as_mut()
            .ok_or(VfsError::BadFileDescriptor)?;
        let count = mount.filesystem.read_at(&file.path, file.offset, buffer)?;
        file.offset = file
            .offset
            .checked_add(count as u64)
            .ok_or(VfsError::InvalidArgument)?;
        Ok(count)
    }

    pub fn write(&mut self, id: OpenFileId, buffer: &[u8]) -> Result<usize, VfsError> {
        let (slot_index, generation) = decode_id(id)?;
        let (files, mounts) = (&mut self.files, &mut self.mounts);
        let slot = files
            .get_mut(slot_index)
            .ok_or(VfsError::BadFileDescriptor)?;
        if slot.generation != generation {
            return Err(VfsError::BadFileDescriptor);
        }
        let file = slot.file.as_mut().ok_or(VfsError::BadFileDescriptor)?;
        if file.flags & O_ACCMODE == O_RDONLY {
            return Err(VfsError::BadFileDescriptor);
        }
        if file.node_type == VfsNodeType::Directory {
            return Err(VfsError::IsDirectory);
        }
        let mount = mounts[file.mount_index]
            .as_mut()
            .ok_or(VfsError::BadFileDescriptor)?;
        if file.flags & O_APPEND != 0 {
            file.offset = mount.filesystem.lookup(&file.path)?.size;
        }
        let count = mount.filesystem.write_at(&file.path, file.offset, buffer)?;
        file.offset = file
            .offset
            .checked_add(count as u64)
            .ok_or(VfsError::InvalidArgument)?;
        Ok(count)
    }

    pub fn seek(&mut self, id: OpenFileId, offset: i64, whence: u32) -> Result<u64, VfsError> {
        let (slot_index, generation) = decode_id(id)?;
        let (files, mounts) = (&mut self.files, &mut self.mounts);
        let slot = files
            .get_mut(slot_index)
            .ok_or(VfsError::BadFileDescriptor)?;
        if slot.generation != generation {
            return Err(VfsError::BadFileDescriptor);
        }
        let file = slot.file.as_mut().ok_or(VfsError::BadFileDescriptor)?;
        if file.node_type != VfsNodeType::Regular {
            return Err(VfsError::NotSeekable);
        }
        let base = match whence {
            0 => 0,
            1 => file.offset,
            2 => {
                mounts[file.mount_index]
                    .as_mut()
                    .ok_or(VfsError::BadFileDescriptor)?
                    .filesystem
                    .lookup(&file.path)?
                    .size
            }
            _ => return Err(VfsError::InvalidArgument),
        };
        file.offset = if offset >= 0 {
            base.checked_add(offset as u64)
                .ok_or(VfsError::InvalidArgument)?
        } else {
            base.checked_sub(offset.unsigned_abs())
                .ok_or(VfsError::InvalidArgument)?
        };
        Ok(file.offset)
    }

    pub fn read_dir(&mut self, id: OpenFileId, buffer: &mut [u8]) -> Result<usize, VfsError> {
        let (slot_index, generation) = decode_id(id)?;
        let (files, mounts) = (&mut self.files, &mut self.mounts);
        let slot = files
            .get_mut(slot_index)
            .ok_or(VfsError::BadFileDescriptor)?;
        if slot.generation != generation {
            return Err(VfsError::BadFileDescriptor);
        }
        let file = slot.file.as_mut().ok_or(VfsError::BadFileDescriptor)?;
        if file.flags & O_ACCMODE == O_WRONLY {
            return Err(VfsError::BadFileDescriptor);
        }
        if file.node_type != VfsNodeType::Directory {
            return Err(VfsError::NotDirectory);
        }
        let mount = mounts[file.mount_index]
            .as_mut()
            .ok_or(VfsError::BadFileDescriptor)?;
        let entries = mount.filesystem.readdir(&file.path)?;
        let start = usize::try_from(file.offset).map_err(|_| VfsError::InvalidArgument)?;
        if start >= entries.len() || buffer.is_empty() {
            return Ok(0);
        }
        if buffer.len() < DIRENT_RECORD_SIZE {
            return Err(VfsError::InvalidArgument);
        }
        let record_count = (buffer.len() / DIRENT_RECORD_SIZE).min(entries.len() - start);
        for (index, entry) in entries.iter().skip(start).take(record_count).enumerate() {
            let record = &mut buffer[index * DIRENT_RECORD_SIZE..(index + 1) * DIRENT_RECORD_SIZE];
            let name = entry.name.as_bytes();
            if name.len() > 58 {
                return Err(VfsError::Io);
            }
            record[0] = name.len() as u8;
            record[1] = match entry.node.node_type {
                VfsNodeType::Regular => 1,
                VfsNodeType::Directory => 2,
                VfsNodeType::Character => 3,
            };
            record[2..10].copy_from_slice(&entry.node.size.to_le_bytes());
            record[10..10 + name.len()].copy_from_slice(name);
        }
        file.offset = file
            .offset
            .checked_add(record_count as u64)
            .ok_or(VfsError::InvalidArgument)?;
        Ok(record_count * DIRENT_RECORD_SIZE)
    }

    pub fn close(&mut self, id: OpenFileId) -> Result<(), VfsError> {
        let (slot_index, generation) = decode_id(id)?;
        let file_slot = self
            .files
            .get_mut(slot_index)
            .ok_or(VfsError::BadFileDescriptor)?;
        if file_slot.generation != generation {
            return Err(VfsError::BadFileDescriptor);
        }
        let file = file_slot.file.as_mut().ok_or(VfsError::BadFileDescriptor)?;
        file.references = file
            .references
            .checked_sub(1)
            .ok_or(VfsError::BadFileDescriptor)?;
        let final_reference = file.references == 0;
        let mount_index = file.mount_index;
        let mount = self.mounts[mount_index]
            .as_mut()
            .ok_or(VfsError::BadFileDescriptor)?;
        mount.open_files = mount
            .open_files
            .checked_sub(1)
            .ok_or(VfsError::BadFileDescriptor)?;
        if final_reference {
            file_slot.file = None;
            mount.filesystem.sync()
        } else {
            Ok(())
        }
    }

    pub fn duplicate(&mut self, id: OpenFileId) -> Result<OpenFileId, VfsError> {
        let (slot_index, generation) = decode_id(id)?;
        let file_slot = self
            .files
            .get_mut(slot_index)
            .ok_or(VfsError::BadFileDescriptor)?;
        if file_slot.generation != generation {
            return Err(VfsError::BadFileDescriptor);
        }
        let file = file_slot.file.as_mut().ok_or(VfsError::BadFileDescriptor)?;
        let next_references = file.references.checked_add(1).ok_or(VfsError::NoSpace)?;
        let mount_index = file.mount_index;
        let next_open_files = self.mounts[mount_index]
            .as_ref()
            .ok_or(VfsError::BadFileDescriptor)?
            .open_files
            .checked_add(1)
            .ok_or(VfsError::NoSpace)?;
        file.references = next_references;
        let mount = self.mounts[mount_index]
            .as_mut()
            .ok_or(VfsError::BadFileDescriptor)?;
        mount.open_files = next_open_files;
        Ok(id)
    }

    pub fn mkdir(&mut self, path: &str) -> Result<(), VfsError> {
        self.with_filesystem(path, |filesystem, local| filesystem.mkdir(local))
    }

    pub fn unlink(&mut self, path: &str) -> Result<(), VfsError> {
        self.with_filesystem(path, |filesystem, local| filesystem.unlink(local))
    }

    pub fn rmdir(&mut self, path: &str) -> Result<(), VfsError> {
        self.with_filesystem(path, |filesystem, local| filesystem.rmdir(local))
    }

    pub fn readdir(&mut self, path: &str) -> Result<Vec<VfsDirEntry>, VfsError> {
        self.with_filesystem(path, |filesystem, local| filesystem.readdir(local))
    }

    pub fn sync(&mut self) -> Result<(), VfsError> {
        for mount in self.mounts.iter_mut().flatten() {
            mount.filesystem.sync()?;
        }
        Ok(())
    }

    fn resolve_mount(&self, path: &str) -> Result<(usize, String), VfsError> {
        let index = self
            .mounts
            .iter()
            .enumerate()
            .filter_map(|(index, mount)| {
                let mount = mount.as_ref()?;
                path_has_prefix(path, &mount.path).then_some((index, mount.path.len()))
            })
            .max_by_key(|(_, length)| *length)
            .map(|(index, _)| index)
            .ok_or(VfsError::NotFound)?;
        let mount_path = &self.mounts[index].as_ref().ok_or(VfsError::NotFound)?.path;
        let local = if mount_path == "/" {
            path.to_string()
        } else if path.len() == mount_path.len() {
            "/".to_string()
        } else {
            path[mount_path.len()..].to_string()
        };
        Ok((index, local))
    }

    fn with_filesystem<T>(
        &mut self,
        path: &str,
        operation: impl FnOnce(&mut dyn VfsFilesystem, &str) -> Result<T, VfsError>,
    ) -> Result<T, VfsError> {
        let path = normalize_path(path)?;
        let (index, local_path) = self.resolve_mount(&path)?;
        let filesystem = &mut self.mounts[index]
            .as_mut()
            .ok_or(VfsError::NotFound)?
            .filesystem;
        operation(filesystem.as_mut(), &local_path)
    }
}

impl Default for VfsManager {
    fn default() -> Self {
        Self::new()
    }
}

pub fn normalize_path(path: &str) -> Result<String, VfsError> {
    if path.is_empty() || !path.starts_with('/') || path.len() > MAX_PATH_BYTES {
        return Err(VfsError::InvalidPath);
    }
    if path.as_bytes().contains(&0) {
        return Err(VfsError::InvalidPath);
    }
    let mut normalized = String::new();
    normalized
        .try_reserve_exact(path.len())
        .map_err(|_| VfsError::OutOfMemory)?;
    normalized.push('/');
    let mut first = true;
    for component in path.split('/').filter(|component| !component.is_empty()) {
        if component == "." || component == ".." {
            return Err(VfsError::InvalidPath);
        }
        if !first {
            normalized.push('/');
        }
        normalized.push_str(component);
        first = false;
    }
    Ok(normalized)
}

fn validate_flags(flags: u32) -> Result<(), VfsError> {
    if flags & !OPEN_FLAGS != 0
        || flags & O_ACCMODE == O_ACCMODE
        || flags & O_TRUNC != 0 && flags & O_ACCMODE == O_RDONLY
    {
        return Err(VfsError::InvalidArgument);
    }
    Ok(())
}

fn path_has_prefix(path: &str, mount: &str) -> bool {
    if mount == "/" {
        return path.starts_with('/');
    }
    path == mount
        || path
            .strip_prefix(mount)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn decode_id(id: OpenFileId) -> Result<(usize, u32), VfsError> {
    let slot = (id.0 & 0xffff) as usize;
    let generation = (id.0 >> 16) as u32;
    if slot >= MAX_OPEN_FILES || generation == 0 {
        return Err(VfsError::BadFileDescriptor);
    }
    Ok((slot, generation))
}

fn format_path(name: &str) -> String {
    let mut path = String::with_capacity(name.len() + 1);
    path.push('/');
    path.push_str(name);
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    struct MemoryFs {
        files: BTreeMap<String, Vec<u8>>,
        dirs: Vec<String>,
    }

    impl MemoryFs {
        fn new() -> Self {
            Self {
                files: BTreeMap::new(),
                dirs: alloc::vec!["/".to_string()],
            }
        }
    }

    impl VfsFilesystem for MemoryFs {
        fn lookup(&mut self, path: &str) -> Result<VfsNode, VfsError> {
            if self.dirs.iter().any(|dir| dir == path) {
                return Ok(VfsNode {
                    inode: 1,
                    mode: MODE_DIRECTORY | 0o755,
                    size: 0,
                    node_type: VfsNodeType::Directory,
                });
            }
            if let Some(data) = self.files.get(path) {
                return Ok(VfsNode {
                    inode: 2,
                    mode: MODE_REGULAR | 0o644,
                    size: data.len() as u64,
                    node_type: VfsNodeType::Regular,
                });
            }
            if self.files.keys().any(|file| {
                path.strip_prefix(file)
                    .is_some_and(|suffix| suffix.starts_with('/'))
            }) {
                return Err(VfsError::NotDirectory);
            }
            Err(VfsError::NotFound)
        }

        fn create_file(&mut self, path: &str) -> Result<VfsNode, VfsError> {
            if self.files.contains_key(path) {
                return Err(VfsError::AlreadyExists);
            }
            self.files.insert(path.to_string(), Vec::new());
            self.lookup(path)
        }

        fn read_at(
            &mut self,
            path: &str,
            offset: u64,
            buffer: &mut [u8],
        ) -> Result<usize, VfsError> {
            let data = self.files.get(path).ok_or(VfsError::NotFound)?;
            let start = usize::try_from(offset).map_err(|_| VfsError::InvalidArgument)?;
            if start >= data.len() {
                return Ok(0);
            }
            let count = buffer.len().min(data.len() - start);
            buffer[..count].copy_from_slice(&data[start..start + count]);
            Ok(count)
        }

        fn write_at(&mut self, path: &str, offset: u64, buffer: &[u8]) -> Result<usize, VfsError> {
            let data = self.files.get_mut(path).ok_or(VfsError::NotFound)?;
            let start = usize::try_from(offset).map_err(|_| VfsError::InvalidArgument)?;
            let end = start.checked_add(buffer.len()).ok_or(VfsError::NoSpace)?;
            data.try_reserve(end.saturating_sub(data.len()))
                .map_err(|_| VfsError::OutOfMemory)?;
            if end > data.len() {
                data.resize(end, 0);
            }
            data[start..end].copy_from_slice(buffer);
            Ok(buffer.len())
        }

        fn truncate(&mut self, path: &str, size: u64) -> Result<(), VfsError> {
            let data = self.files.get_mut(path).ok_or(VfsError::NotFound)?;
            let size = usize::try_from(size).map_err(|_| VfsError::NoSpace)?;
            data.resize(size, 0);
            Ok(())
        }

        fn mkdir(&mut self, path: &str) -> Result<(), VfsError> {
            self.dirs.push(path.to_string());
            Ok(())
        }
    }

    #[test]
    fn paths_normalize_and_reject_traversal_and_overlong_input() {
        assert_eq!(normalize_path("/"), Ok("/".to_string()));
        assert_eq!(normalize_path("//dev///null/"), Ok("/dev/null".to_string()));
        assert_eq!(normalize_path(""), Err(VfsError::InvalidPath));
        assert_eq!(normalize_path("/a/../b"), Err(VfsError::InvalidPath));
        assert_eq!(normalize_path("/./b"), Err(VfsError::InvalidPath));
        assert_eq!(
            normalize_path(&alloc::format!("/{}", "x".repeat(MAX_PATH_BYTES))),
            Err(VfsError::InvalidPath)
        );
    }

    #[test]
    fn longest_mount_prefix_routes_devices_and_rejects_missing_or_non_directory() {
        let mut vfs = VfsManager::new();
        vfs.mount("/", Box::new(MemoryFs::new())).unwrap();
        vfs.mount("/dev", Box::new(DeviceFilesystem::new()))
            .unwrap();
        assert_eq!(vfs.lookup("/").unwrap().node_type, VfsNodeType::Directory);
        assert_eq!(vfs.lookup("/dev/null").unwrap().inode, 2);
        assert_eq!(vfs.lookup("/missing"), Err(VfsError::NotFound));
        assert_eq!(vfs.lookup("/dev/null/child"), Err(VfsError::NotDirectory));
        let file = vfs.open("/file", O_CREAT | O_RDWR).unwrap();
        vfs.close(file).unwrap();
        assert_eq!(vfs.lookup("/file/child"), Err(VfsError::NotDirectory));
        assert_eq!(vfs.unmount("/dev"), Ok(()));
        assert_eq!(vfs.lookup("/dev/null"), Err(VfsError::NotFound));
    }

    #[test]
    fn null_and_zero_devices_obey_character_device_semantics() {
        let mut vfs = VfsManager::new();
        vfs.mount("/", Box::new(MemoryFs::new())).unwrap();
        vfs.mount("/dev", Box::new(DeviceFilesystem::new()))
            .unwrap();
        let null = vfs.open("/dev/null", O_RDWR).unwrap();
        assert_eq!(vfs.write(null, b"discard"), Ok(7));
        assert_eq!(vfs.read(null, &mut [1; 4]), Ok(0));
        vfs.close(null).unwrap();
        let zero = vfs.open("/dev/zero", O_RDONLY).unwrap();
        let mut bytes = [0xff; 8];
        assert_eq!(vfs.read(zero, &mut bytes), Ok(8));
        assert_eq!(bytes, [0; 8]);
        vfs.close(zero).unwrap();
    }

    #[test]
    fn directory_descriptor_returns_fixed_little_endian_records() {
        let mut vfs = VfsManager::new();
        vfs.mount("/", Box::new(MemoryFs::new())).unwrap();
        vfs.mount("/dev", Box::new(DeviceFilesystem::new()))
            .unwrap();
        let directory = vfs.open("/dev", O_RDONLY).unwrap();
        let mut record = [0; DIRENT_RECORD_SIZE];
        assert_eq!(vfs.read_dir(directory, &mut record), Ok(DIRENT_RECORD_SIZE));
        assert_eq!(record[0], 4);
        assert_eq!(record[1], 3);
        assert_eq!(&record[10..14], b"null");
        assert_eq!(
            vfs.read_dir(directory, &mut [0; DIRENT_RECORD_SIZE * 4]),
            Ok(DIRENT_RECORD_SIZE * 3)
        );
        assert_eq!(vfs.read_dir(directory, &mut record), Ok(0));
        vfs.close(directory).unwrap();
        let file = vfs.open("/dev/null", O_RDONLY).unwrap();
        assert_eq!(vfs.read_dir(file, &mut record), Err(VfsError::NotDirectory));
        vfs.close(file).unwrap();
    }

    #[test]
    fn open_write_seek_read_truncate_append_and_busy_unmount() {
        let mut vfs = VfsManager::new();
        vfs.mount("/", Box::new(MemoryFs::new())).unwrap();
        vfs.mount("/dev", Box::new(DeviceFilesystem::new()))
            .unwrap();
        let file = vfs.open("/file", O_CREAT | O_RDWR).unwrap();
        assert_eq!(vfs.write(file, b"hello"), Ok(5));
        assert_eq!(vfs.unmount("/dev"), Ok(()));
        assert_eq!(vfs.unmount("/"), Err(VfsError::Busy));
        let mut bytes = [0; 5];
        assert_eq!(vfs.seek(file, 0, 0), Ok(0));
        assert_eq!(vfs.read(file, &mut bytes), Ok(5));
        assert_eq!(&bytes, b"hello");
        vfs.close(file).unwrap();
        assert_eq!(vfs.read(file, &mut bytes), Err(VfsError::BadFileDescriptor));

        let trunc = vfs.open("/file", O_RDWR | O_TRUNC).unwrap();
        assert_eq!(vfs.lookup("/file").unwrap().size, 0);
        vfs.close(trunc).unwrap();
        let append = vfs.open("/file", O_WRONLY | O_APPEND).unwrap();
        assert_eq!(vfs.write(append, b"tail"), Ok(4));
        vfs.close(append).unwrap();
        assert_eq!(vfs.lookup("/file").unwrap().size, 4);
    }

    #[test]
    fn active_descriptors_prevent_unmount() {
        let mut vfs = VfsManager::new();
        vfs.mount("/data", Box::new(MemoryFs::new())).unwrap();
        let file = vfs.open("/data/file", O_CREAT | O_RDWR).unwrap();
        assert_eq!(vfs.unmount("/data"), Err(VfsError::Busy));
        vfs.close(file).unwrap();
        assert_eq!(vfs.unmount("/data"), Ok(()));
    }

    #[test]
    fn duplicated_open_description_shares_offset_and_mount_lifetime() {
        let mut vfs = VfsManager::new();
        vfs.mount("/data", Box::new(MemoryFs::new())).unwrap();
        let writable = vfs.open("/data/file", O_CREAT | O_RDWR).unwrap();
        assert_eq!(vfs.write(writable, b"abc"), Ok(3));
        vfs.close(writable).unwrap();

        let first = vfs.open("/data/file", O_RDONLY).unwrap();
        let second = vfs.duplicate(first).unwrap();
        assert_eq!(first, second);
        assert_eq!(vfs.unmount("/data"), Err(VfsError::Busy));
        let mut byte = [0; 1];
        assert_eq!(vfs.read(first, &mut byte), Ok(1));
        assert_eq!(&byte, b"a");
        assert_eq!(vfs.read(second, &mut byte), Ok(1));
        assert_eq!(&byte, b"b");
        vfs.close(first).unwrap();
        assert_eq!(vfs.read(second, &mut byte), Ok(1));
        assert_eq!(&byte, b"c");
        vfs.close(second).unwrap();
        assert_eq!(vfs.unmount("/data"), Ok(()));
    }
}
