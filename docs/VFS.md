# UdinOS Virtual File System

## Contract

VFS is a `no_std` path and open-file layer above storage and device filesystems.
`VfsNode` reports inode, mode, size, and node type. `VfsFilesystem` supplies
`lookup`, `create_file`, positional `read_at`/`write_at`, `truncate`,
`readdir`, `mkdir`, `unlink`, `rmdir`, and `sync`. `VfsManager` provides
`open`, descriptor-relative `read`/`write`/`seek`/`close`, path `stat`, and
mount lifecycle. Filesystem implementations do not depend on PCI, Virtio, or
the syscall dispatcher.

Errors are explicit and translate to the UdinSys errno values:

| VFS error | errno |
| --- | --- |
| NotFound | `ENOENT` |
| AlreadyExists | `EEXIST` |
| IsDirectory | `EISDIR` |
| NotDirectory | `ENOTDIR` |
| BadFileDescriptor | `EBADF` |
| InvalidArgument / InvalidPath | `EINVAL` |
| NoSpace | `ENOSPC` |
| ReadOnly | `EROFS` |
| BrokenPipe | `EPIPE` |
| AccessDenied | `EACCES` |
| Busy | `EBUSY` |
| WouldBlock | `EAGAIN` |

`OutOfMemory`, I/O errors, non-seekable nodes, and descriptor/mount capacity
failures also have defined errno mappings. Syscalls return the negative errno.

## Paths and Mount Table

Paths are absolute and limited to 256 bytes. Repeated and trailing slashes are
normalized; empty paths, embedded NUL, `.` and `..` components are rejected.
The mount table has a fixed capacity. `/` is the UdinFS root mount and `/dev`
is the device filesystem. Resolution uses the longest mount prefix with a
component boundary (`/dev` matches `/dev/null`, not `/device`).

Unmounting `/` is forbidden. A mount cannot be removed while any open
description refers to it; the final close synchronizes the filesystem before
releasing that reference.

## Open Files and Devices

Each process has 16 descriptor slots. Slots 0, 1, and 2 are the canonical
console input, serial/console output, and serial/console error streams.
Pipe reader/writer descriptors continue to use the bounded Stage 7.3 pipe
implementation. VFS descriptors refer to generation-checked open-file
descriptions containing mount identity, normalized path, access flags, and an
independent 64-bit offset. Closing a process reaps all of its descriptors.

Open flags are `O_RDONLY=0`, `O_WRONLY=1`, `O_RDWR=2`, `O_CREAT=0x40`,
`O_TRUNC=0x200`, and `O_APPEND=0x400`. Invalid access modes and unsupported
bits are rejected. Append selects the current file end on each write.
`/dev/null` discards writes and reads as EOF; `/dev/zero` returns zero-filled
reads and discards writes; `/dev/console` and `/dev/tty` use the kernel's
serial output and canonical submitted-line input. Reads from canonical TTY
input block through the scheduler wait queue until a line or explicit EOF is
available; they do not spin.

## Locking and Durability

The kernel VFS manager is protected by a ranked interrupt-masking lock. The
order is `KStack -> VFS -> TTY -> Heap -> VMM -> PMM`, allowing filesystem
allocations and console queue access without acquiring a lower-ranked lock.
Syscall code copies and validates user memory before taking the VFS lock and
never retains the scheduler lock while calling a filesystem. Block requests
use the driver's bounded polling loop; no VFS operation holds PMM or scheduler
locks across device requests.

UdinFS remains non-journaled. `close` and `sync` flush through the existing
UdinFS write ordering, but VFS does not promise atomic updates or recovery from
power loss. The system currently supports a single BSP filesystem worker; this
lock is not a claim of general AP-side VFS or remote TLB support.

## User ABI

`SYS_OPEN`, `SYS_CLOSE`, `SYS_READ`, `SYS_WRITE`, `SYS_LSEEK`, `SYS_MKDIR`,
`SYS_UNLINK`, and `SYS_STAT` use the calling convention and errno rules in
[UDINSYS_ABI.md](./UDINSYS_ABI.md). Path and output buffers are length-bounded,
validated against the active user page tables, and copied through kernel
buffers before filesystem or device operations.

The kernel mounts the validated GPT UdinFS partition at `/` and a device
filesystem at `/dev`. A blank partition is formatted; a nonblank partition
that fails consistency checking is rejected without being overwritten.
QEMU Ring 3 coverage exercises directory/file creation, write/seek/readback,
`/dev/zero`, `/dev/null`, `stat`, invalid kernel pointers, missing paths, and
unlink/descriptor cleanup, then syncs and checks UdinFS consistency. The VFS
remains BSP-only and relies on UdinFS's non-journaled durability contract.
