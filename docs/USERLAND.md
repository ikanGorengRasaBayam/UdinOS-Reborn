# UdinOS User-space Runtime

## Target and executable format

User programs are `#![no_std]` x86-64 ELF64 `ET_EXEC` binaries built for
`x86_64-unknown-none`. The user workspace is under `user/`; `user/user.ld`
places loadable segments from `0x0040_0000` in the canonical lower half. The
kernel accepts bounded `PT_LOAD` segments, rejects W+X or overlapping
segments, checks all address and file ranges, and maps writable data
non-executable. Executables are read from the mounted VFS and limited to
2 MiB.

The loader allocates a three-page user stack with a lower unmapped guard page.
The mapped stack is user-readable/writable and NX when supported. On entry to
`_start`, `RSP` is 16-byte aligned and points to this little-endian word
sequence:

```text
argc: u64
argv[0] ... argv[argc - 1]: u64 pointers
NULL: u64
envp[0] ... envp[envc - 1]: u64 pointers
NULL: u64
```

The pointed-to NUL-terminated UTF-8 argument/environment strings are stored
within the stack mapping. Each vector is limited to 32 entries and each string
to 256 bytes; embedded NUL, malformed pointers, and stack overflow are
rejected. ELF mapping and stack construction roll back the address space on
failure. `libudin`'s `_start` extracts the vectors, aligns the call stack,
invokes `main(argc, argv, envp)`, and passes its return status to `SYS_EXIT`.

## `libudin`

`user/libudin` provides safe Rust wrappers for the UdinSys v1 process, memory,
descriptor, VFS, pipe, sleep, and time calls. Raw pointer access is limited to
explicitly unsafe syscall escape hatches. It also provides `print!` and
`println!` on descriptor 1. The `env` helper owns a validated environment
vector with `getenv`, `setenv`, `unsetenv`, `environ`, and serialization back to
`envp`. The `path` helper tracks `PWD`, normalizes relative paths including
`.`/`..`, and verifies directories when changing the working directory.
`args::parse_short_flags` supplies a small tested parser for grouped short
options.

The target-only global allocator uses anonymous `SYS_MMAP` mappings. Each
allocation has an aligned private header recording its mapping base and length;
deallocation releases the whole mapping with `SYS_MUNMAP`. Allocation failure
returns null according to `GlobalAlloc`. Host tests exercise alignment,
mapping-size rounding, failure propagation, and matching unmap behavior using
a bounded mock mapping callback.

## Process creation and descriptors

`SYS_SPAWN` reads an executable from VFS, validates and copies the caller's
`argv` and `envp` after checking every user range, builds a new user stack,
and creates a process. `SYS_SPAWN_STDIO` additionally takes a validated
`SpawnStdioOptions` structure: each of the three entries selects a caller fd
or `-1` to inherit the matching standard fd. Open VFS descriptions are
reference-counted and share their read/write offset across children; pipe
reader/writer counts are updated when descriptors are duplicated and closed.
Only selected descriptors are passed to the child. The returned process ID is
a generation-checked `(generation, slot)` handle, not a small Unix-style
integer. The first user process is called PID 1 by role, while diagnostics may
also print its opaque handle.

`SYS_WAITPID(pid, status)` waits for the specified process handle. Passing
`u64::MAX` (the unsigned representation of `-1`) reaps any exited child of the
calling process: it returns a child handle and writes the exit status, returns
`-EAGAIN` if children exist but no unclaimed zombie is available, and
`-ECHILD` if there are no children. `SYS_GETPPID` returns the parent handle.
When a process exits,
its remaining children are reparented to the live init process (or the kernel
process if init itself is exiting); init periodically sleeps and reaps exited
children, rather than polling in a busy loop.

## Init and boot failure behavior

After storage and VFS initialization, the kernel loads `/sbin/init` from the
UdinFS root and launches it with `argv[0] = "/sbin/init"` and
`PATH=/bin:/sbin`. Descriptors 0/1/2 are connected to the console. `udin-init`
checks `/dev/null`, `/dev/zero`, and `/dev/tty`, performs file and process
self-checks, verifies argument/environment delivery and TTY blocking, then
starts `/bin/udsh`. PID 1 waits for the shell while also reaping other children
and respawns it after normal or abnormal exit with a short delay.

If `/sbin/init` is missing, cannot be read, fails ELF validation, or exits
unexpectedly, the kernel emits a specific COM1 diagnostic and queues a
diagnostic message to the framebuffer console. The kernel remains in its
controlled diagnostic/idle fallback; it does not claim that a general
user-space service manager or shell is available.

## Current execution boundary

The VFS, user-root mutation, and process operations remain BSP-only; APs do not
run user processes. The kernel mounts UdinFS before starting init. UdinFS has
no journal, so its documented data/metadata/superblock ordering is not a
general power-loss transaction guarantee. `udin-init` and `udsh` are minimal
runtime/shell components, not a full service manager or POSIX environment.

## Verification

`make user` builds `/sbin/init`, `/bin/udsh`, and the `/bin/udbox` utility
aliases including `ip`, `ping`, and `sync`. `ip addr`/`ip config` expose the
static Virtio-Net configuration and `ping` performs ICMP Echo requests; the
networking contract is described in [`NETWORKING.md`](./NETWORKING.md), and
its gate status is tracked in [`ROADMAP.md`](../ROADMAP.md).
`make storage-image` installs binaries on the UdinFS image and runs its
consistency checker. Host tests exercise the allocator,
environment, path, argument, and shell parser helpers. `make qemu-test` checks init launch,
VFS/device checks, spawn/waitpid including wait-any, negative executable/
pointer cases, canonical TTY blocking and input delivery, shell commands,
redirection, pipelines, utilities, `$?`, and PID 1 respawn, then continues the
Ring 3, storage, and resource-cleanup probes on APIC/NX 1-vCPU, APIC SMP 4/8,
PIC/no-NX, and KVM SMP 4 when available. See [`UDSH.md`](./UDSH.md) for the
shell grammar and command contract.
