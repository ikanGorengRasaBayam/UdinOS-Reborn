# UdinSys ABI v1

UdinSys v1 is the initial x86-64 user-to-kernel syscall contract. It is an
internal kernel ABI; the initial ELF64 loader and runtime are intentionally
limited, with no compatibility promise for future major versions.

## Calling convention

User code places the syscall number in `RAX` and up to six arguments in
`RDI, RSI, RDX, R10, R8, R9`. The result is returned in `RAX`. A negative
result is `-errno`; positive errno constants are listed below.

`SYSCALL` hardware overwrites `RCX` with the return RIP and `R11` with user
RFLAGS. UdinSys therefore defines `RAX`, `RCX`, and `R11` as clobbered; the
entry stub preserves the other general-purpose registers. `IA32_FMASK` clears
IF, DF, TF, and AC while in the kernel. Pure syscall returns use validated
`SYSRETQ`; initial entry and interrupt/preemption returns continue to use
`IRETQ` because those contexts have a full interrupt frame.
Interrupt and exception stubs also execute `CLD` before calling Rust handlers;
`IRETQ` restores the interrupted flags, including a user-set direction flag.
`IA32_STAR` is configured with the matching `SYSRETQ` selector layout.

`SYSCALL` does not change `RSP`. The entry stub first executes `SWAPGS`, saves
the user stack pointer in the active CPU `CpuLocal`, and loads the kernel stack top
that is also installed in `TSS.RSP0`. Each scheduler switch updates both stack
references. User-origin IRQs and exceptions conditionally execute `SWAPGS`
before accessing per-CPU state.

## Selectors and MSRs

The GDT selectors are:

| Purpose | Selector |
| --- | ---: |
| Kernel code | `0x08` |
| Kernel data | `0x10` |
| User data | `0x18` |
| User code | `0x20` |

`IA32_STAR[47:32]` is `0x08` for syscall entry. `IA32_STAR[63:48]` is `0x10`;
`SYSRETQ` consequently selects user code `0x23` and user data `0x1b`.
`IRETQ` user frames use the same user selectors with RPL 3. The BSP enables
`IA32_EFER.SCE`, points `IA32_LSTAR` at the syscall entry stub, and sets
`IA32_FMASK` to clear IF/DF/TF/AC. APs remain parked and do not enter user mode.
Interrupt and exception entry clears DF for the Rust ABI and relies on the
hardware return frame to restore the prior user flags.

## Syscall numbers

| Number | Name | Arguments | Result |
| ---: | --- | --- | --- |
| 0 | `SYS_EXIT` | `status: i32` in `RDI` | Does not return; terminates the current thread. |
| 1 | `SYS_WRITE` | `fd`, user buffer, byte length | Bytes written, or negative errno. Supports console, pipes, devices, and writable VFS descriptions; one call is limited to 4096 bytes. |
| 2 | `SYS_YIELD` | — | `0` after the thread is scheduled again. |
| 3 | `SYS_SLEEP_MS` | milliseconds in `RDI` | `0` after the deadline wakes the thread; PIT resolution is about 10 ms. |
| 4 | `SYS_GETPID` | — | Generation/slot process ID encoded as `u64`. |
| 5 | `SYS_MMAP` | `hint, length, prot, flags` | Page-aligned mapping address, or negative errno. |
| 6 | `SYS_MUNMAP` | `address, length` | `0`, or negative errno. |
| 7 | `SYS_PIPE` | pointer to two `u64` descriptors | `0`, or negative errno. |
| 8 | `SYS_READ` | `fd`, buffer, byte length | Bytes read, `0` for EOF, or negative errno. |
| 9 | `SYS_CLOSE` | `fd` | `0`, or negative errno. |
| 10 | `SYS_WAITPID` | `pid`, pointer to 32-bit status | Reaped PID, or negative errno. |
| 11 | `SYS_OPEN` | path pointer, path length, flags, mode | New descriptor, or negative errno. |
| 12 | `SYS_LSEEK` | `fd`, signed offset, whence | New 64-bit offset, or negative errno. |
| 13 | `SYS_MKDIR` | path pointer, path length | `0`, or negative errno. |
| 14 | `SYS_UNLINK` | path pointer, path length | `0`, or negative errno. |
| 15 | `SYS_STAT` | path pointer, path length, `UdinStat*` | `0`, or negative errno. |
| 16 | `SYS_SPAWN` | path pointer, path length, `argv` pointer-array, `argc`, `envp` pointer-array, `envc` | Generation-checked child process handle, or negative errno. |
| 17 | `SYS_GETPPID` | — | Parent process handle. |
| 18 | `SYS_RMDIR` | path pointer, path length | `0`, or negative errno; removes an empty directory. |
| 19 | `SYS_READDIR` | directory fd, output buffer, byte length | Bytes written as complete 68-byte records, `0` at end, or negative errno. |
| 20 | `SYS_UPTIME_MS` | — | Monotonic uptime in milliseconds. |
| 21 | `SYS_SPAWN_STDIO` | pointer to `SpawnStdioOptions` | Spawn a VFS ELF with explicitly selected standard descriptors, or negative errno. |
| 22 | `SYS_SYNC` | — | Flushes the mounted VFS/block cache to storage; `0` or negative errno. |
| 23 | `SYS_NET_INFO` | writable `NetInfo*` in `RDI` | Copies link, MAC, IPv4 configuration, DNS server, packet counters, and live ARP entry count; `0` or negative errno. |
| 24 | `SYS_NET_CONFIG` | readable `NetConfig*` in `RDI` | Sets static IPv4, netmask, gateway, and DNS server after validation; `0` or negative errno. |
| 25 | `SYS_ICMP_PING` | destination IPv4 `u32`, sequence `u16`, payload length `u32`, timeout ms `u64` | Round-trip time in milliseconds or negative errno. The kernel selects an identifier from the caller process ID. |
| 26 | `SYS_SOCKET` | domain, socket type, protocol | Creates an IPv4 UDP (`SOCK_DGRAM`, protocol 0/17) or TCP (`SOCK_STREAM`, protocol 0/6) FD. |
| 27 | `SYS_BIND` | fd, readable `SockAddrIn*`, address length | Binds either socket type; port zero requests an ephemeral port. |
| 28 | `SYS_LISTEN` | fd, backlog | Marks a bound TCP stream socket as a listener. Backlog is bounded to 1–8. |
| 29 | `SYS_ACCEPT` | fd, optional writable `SockAddrIn*`, optional readable/writable address-length pointer | Blocks until a completed handshake or configured `SO_RCVTIMEO`; returns a new FD and optionally the peer address. Both output pointers must be null or nonnull. |
| 30 | `SYS_CONNECT` | fd, readable `SockAddrIn*`, address length | Associates a UDP peer or performs a TCP three-way handshake. TCP uses a 10-second default timeout unless `SO_RCVTIMEO` is set; a peer RST returns `-ECONNREFUSED`. |
| 31 | `SYS_SENDTO` | fd, readable buffer, length, flags, optional readable `SockAddrIn*`, address length | Sends one UDP datagram, or writes bytes to a connected TCP stream. TCP may omit the address or supply the connected peer; flags must be zero. |
| 32 | `SYS_RECVFROM` | fd, writable buffer, length, flags, optional address and address-length outputs (both null or both nonnull) | Receives one UDP datagram or ordered TCP stream bytes; TCP returns zero on drained EOF/FIN. Flags must be zero. |
| 33 | `SYS_SETSOCKOPT` | fd, level, option, readable value pointer, value length | Supports `SOL_SOCKET=1`, `SO_RCVTIMEO=20`, with a native-endian `u32` millisecond value (maximum 60000); zero means no receive/accept timeout. |
| 34 | `SYS_DNS_RESOLVE` | readable hostname pointer/length, writable `[u8;4]` output | Resolves an IPv4 A record through the configured DNS server; NXDOMAIN is `-ENOENT`, timeout is `-ETIMEDOUT`. |
| 35 | `SYS_SHUTDOWN` | fd, `how` | `SHUT_WR=1` sends TCP FIN while retaining the read side; other values and datagram sockets are rejected. |
| 36 | `SYS_CLOCK_GETTIME` | `clock_id`, writable `Timespec*` | Reads `CLOCK_REALTIME=0` or `CLOCK_MONOTONIC=1`; `0` or negative errno. Realtime returns `-ENODEV` until initialized. |
| 37 | `SYS_CLOCK_SETTIME` | `clock_id`, readable `Timespec*` | Sets `CLOCK_REALTIME` only; `0` or negative errno. |
| 38 | `SYS_GETRANDOM` | writable buffer, byte length, flags | Fills at most 256 bytes; flags must be zero. Returns bytes written or negative errno. |

`SockAddrIn` is an 8-byte `repr(C)` record: native-endian `family:u16`
(`AF_INET=2`), big-endian `port_be:u16`, and four IPv4 address octets.
`Timespec` is a 16-byte `repr(C)` structure containing signed
`tv_sec:i64` and `tv_nsec:i64`. Clock syscalls validate the full user range
before copying; nanoseconds must be in `0..1_000_000_000`. `CLOCK_MONOTONIC`
is derived from PIT ticks and cannot be set. `CLOCK_REALTIME` is initialized
from a stable CMOS RTC snapshot at boot, then advances from the monotonic clock;
`SYS_CLOCK_SETTIME` resets its epoch offset.
Socket handles are generation-checked in a bounded 32-slot kernel pool; each
process has the normal 16-descriptor limit. `dup` and stdio spawn share the
socket reference count. Closing the final TCP descriptor sends FIN when
possible (RST if unread data remains); a listener close resets and reclaims
unaccepted child connections. Retransmission and socket wakeups are handled by
the network polling path, with waiters notified after the network lock is
released.

`SYS_STAT` writes a 24-byte little-endian `UdinStat`:
`inode:u64, size:u64, mode:u32, file_type:u32` (`1` regular, `2` directory,
`3` character device). `SYS_LSEEK` uses `SEEK_SET=0`, `SEEK_CUR=1`, and
`SEEK_END=2`; negative resulting positions and unsupported whence values are
rejected.

`SYS_OPEN` uses the documented `O_*` values and ignores `mode` until
permissions are implemented. `SYS_MKDIR` creates a directory and `SYS_UNLINK`
removes a regular file. Successful `SYS_MKDIR`, `SYS_UNLINK`, and `SYS_RMDIR`
operations synchronize VFS storage before returning; `SYS_SYNC` explicitly
requests the same flush. Paths are absolute UTF-8 byte sequences; invalid path
shape returns `-EINVAL`, inaccessible user pointers return `-EFAULT`, and a
missing path returns `-ENOENT`.

`NetInfo` is a 64-byte `repr(C)` structure: `link_up:u32`, `mac:[u8;6]`,
`arp_entries:u16`, `ipv4:u32`, `netmask:u32`, `gateway:u32`,
`dns_server:[u8;4]`, alignment padding, then `tx_packets:u64`, `tx_bytes:u64`,
`rx_packets:u64`, and `rx_bytes:u64`.
`arp_entries` is the number of unexpired ARP-cache mappings at query time.
IPv4 fields in `NetInfo` use network-order numeric values
(`u32::from_be_bytes`); `dns_server` is four network-order octets.
`NetConfig` is a 16-byte `repr(C)` structure containing `ipv4`, `netmask`,
`gateway`, and `dns_server` in that order. Both syscalls validate the full user range before
copying; `NET_INFO` requires writable memory, while `NET_CONFIG` requires
readable memory. Invalid pointers return `-EFAULT`; invalid masks, addresses,
or gateway/subnet combinations return `-EINVAL`. An all-zero DNS server means
that no DNS resolver is configured.

`SYS_ICMP_PING` accepts payloads up to 1400 bytes and timeouts from 1 through
60000 ms. It sends IPv4 ICMP Echo Requests, resolves the next-hop MAC with ARP,
and polls without holding the network lock while sleeping. Invalid values
return `-EINVAL`, an unavailable link/device returns `-ENODEV`, and an
unanswered request returns `-ETIMEDOUT`. IPv4 addresses use the same network-
order `u32` representation as `NetInfo`.

All socket calls validate complete user ranges with `validate_user_range`
semantics before copying from or to user memory. A zero `SO_RCVTIMEO` blocks
until data, a completed accept, EOF, or an error; a nonzero timeout returns
`-ETIMEDOUT`. UDP queues hold at most four datagrams per socket and excess
datagrams are dropped. UDP sockets use a 32-slot generation-checked pool,
ephemeral ports, and per-process descriptors; `dup`/stdio-spawn duplication
shares the socket reference.

TCP listen backlogs are bounded to eight pending connections. `accept` returns
only after the child has completed the three-way handshake. TCP stream reads
preserve order, return buffered data before EOF, and return zero once FIN is
observed and the receive buffer is drained. Writes are MSS/window bounded and
may return a partial byte count; the current sender permits one outstanding
data segment at a time and retransmits it with bounded exponential backoff.
`SYS_SHUTDOWN(SHUT_WR)` sends FIN while preserving the read half. Final close
and process descriptor cleanup send FIN for a clean stream, use RST when unread
data remains, and retain an orphaned connection only while TCP teardown is
pending. Closing a listener resets and frees unaccepted children. Network wait
queues are awakened only after releasing the network lock.

The DNS resolver caches up to eight names, with 60-second positive and
10-second negative monotonic expiries. Hostname and output ranges are validated
before access. The DHCP applet uses the UDP socket API and applies a lease with
`SYS_NET_CONFIG`; `udin-init` starts it when the NIC link is up and falls back
to the QEMU static configuration on failure. TCP is IPv4-only; there is no
IPv6, `SO_REUSEADDR`, nonblocking mode, or sliding-window/congestion-control
implementation.

The RTC reader handles binary/BCD and 12/24-hour CMOS formats, waits out
update-in-progress, and requires two matching snapshots. SNTPv4 uses bounded
48-byte client requests and validates server mode, version, stratum, and the
originate timestamp before converting the transmit timestamp from the NTP
epoch. `/bin/ntpdate [server[:port]]` defaults to `pool.ntp.org:123`; the
optional port form supports local test servers.
`SYS_GETRANDOM` uses CPUID-gated RDRAND with retries when available. Otherwise
it mixes RDTSC, PIT ticks, the RTC-derived realtime clock, and an atomic counter.
That fallback is best-effort and is not a cryptographic entropy guarantee;
cryptographic consumers must not treat it as a CSPRNG.

`SpawnStdioOptions` is a 72-byte `repr(C)` structure containing six `u64`
fields (`path_ptr`, `path_len`, `argv_ptr`, `argc`, `envp_ptr`, `envc`) followed
by `stdio_fds: [i64; 3]`. For each child standard descriptor, `-1` selects and
duplicates the matching parent standard descriptor; a nonnegative value
selects that parent descriptor. Values below `-1` are rejected. The kernel
validates the options structure and each nested path/vector/string pointer
before access, then duplicates selected resources with rollback on failure.
Duplicated VFS descriptors share one reference-counted open-file description
and offset; pipe endpoint reference counts are also incremented. Each child
receives only its three selected standard descriptors, and process exit closes
the child references.

Defined errors include `EINVAL=22`, `EFAULT=14`, `ENOMEM=12`, `ENOSYS=38`,
`EDOM=33`, `EBADF=9`, `EPIPE=32`, `ENFILE=23`, `ENOENT=2`, `ECHILD=10`,
`EEXIST=17`, `EISDIR=21`, `ENOTDIR=20`, `ENOSPC=28`, `EROFS=30`,
`EACCES=13`, `EBUSY=16`, `EAGAIN=11`, `ENODEV=19`, `EIO=5`,
`ENETUNREACH=101`, `ETIMEDOUT=110`, `EPROTONOSUPPORT=93`,
`EAFNOSUPPORT=97`, `EADDRINUSE=98`, `ENOTCONN=107`, and
`ECONNREFUSED=111`; syscall results carry their negatives. Unknown numbers
return `-ENOSYS`.
`SYS_WRITE` rejects unsupported descriptors or lengths over 4096 with
`-EINVAL`. User-buffer validation requires a canonical lower-half range and
present `USER` mappings at every page-table level; writable copies additionally
require `PTE_WRITABLE` at the leaf. Null pointers, arithmetic overflow, and
higher-half addresses are rejected before any dereference. Data is copied
through the kernel HHDM alias before output. A zero-length range performs no
memory read.

## SYSRET and syscall return

Pure syscall returns use `SYSRETQ`; the entry stub validates `RCX` as a
non-null canonical lower-half address before restoring `R11` and the saved
user RSP. An invalid return address terminates the process with `-EFAULT`.
`IRETQ` remains the required path for initial user entry and for returns
interrupted by exception/preemption because those contexts are not pure
`SYSCALL` return frames.

## Dynamic memory and descriptors

`SYS_MMAP` accepts anonymous private mappings only. Length and hint are
page-aligned, the range is overflow-safe and below `USER_SPACE_END`, and
`PROT_WRITE | PROT_EXEC` is rejected. A VMA is recorded before pages are
mapped; failure rolls back every page and the VMA. `SYS_MUNMAP` requires an
exact mapped VMA, unmaps every page, frees PMM frames and empty tables, and
invalidates local translations.

Each process owns 16 descriptors. `0` is canonical console input, `1`/`2` are
serial/console output, and pipe or VFS endpoints occupy the first free slots.
Pipe descriptors use the bounded 4096-byte ring: `SYS_READ` blocks while empty
and writers remain, and `SYS_WRITE` blocks while full and readers remain.
Closing the final writer returns EOF; closing the final reader makes writes
return `-EPIPE`.
`SYS_WAITPID` validates a writable 32-bit status pointer and uses the existing
generation-safe process join/reap path. A specific handle can be joined using
the current kernel policy (a generation-valid non-self process handle; parent
ownership is not enforced); `pid = u64::MAX` reaps any unclaimed exited child
belonging to the caller, returning `-EAGAIN` if children exist but none is
available yet and `-ECHILD` when none remain. Process IDs are generation/slot
handles, not Unix PIDs.

`SYS_SPAWN` validates the path, argument/environment vector pointers, and each
string before copying them into a new user stack. It accepts at most 32
arguments and 32 environment entries, with each string at most 256 bytes.
It preserves legacy matching inheritance of descriptors 0/1/2.
`SYS_SPAWN_STDIO` provides explicit descriptor selection for redirection and
pipelines. `SYS_GETPPID` returns the parent handle. On parent exit, live
children are reparented to the live init process (or to the kernel process if
init is exiting).

`SYS_READDIR` requires a directory descriptor and emits fixed 68-byte
little-endian records: name length at byte 0, file type at byte 1 (`1`
regular, `2` directory, `3` character device), size at bytes 2..10, and up to
58 name bytes beginning at byte 10; unused bytes are zero. The open directory
description tracks its own entry offset. `SYS_RMDIR` removes only empty
directories. `SYS_UPTIME_MS` reads the monotonic PIT-backed clock.

`SYS_READ` on fd 0 and `/dev/tty` or `/dev/console` waits on the canonical TTY
queue while no complete line is available; it does not spin. Enter makes the
line readable, and explicit EOF returns zero.

VFS open descriptions carry generation-checked IDs, mount references, access
flags, and an independent 64-bit file offset. `O_RDONLY=0`, `O_WRONLY=1`,
`O_RDWR=2`, `O_CREAT=0x40`, `O_TRUNC=0x200`, and `O_APPEND=0x400`.
`SYS_CLOSE` synchronizes and releases VFS descriptions and closes pipe ends.
Process reaping closes every remaining descriptor. Path arguments are explicit
length byte sequences (1..=256), need not be NUL-terminated, and must be valid
UTF-8; user pages are validated before the kernel copies them.

## Ring-3 fault isolation

Exceptions whose saved `CS` has CPL 3 are converted to controlled process
termination instead of a kernel panic. `#PF` exits with `-EFAULT`, `#GP` and
`#UD` with `-EINVAL`, and `#DE` with `-EDOM`; the diagnostic records vector,
error code, CR2, and RIP. The scheduler marks the current thread terminated,
switches to another thread, and reaps its kernel stack, process, address space,
and PMM frames. Ring-0 exceptions retain the fatal path.

## ELF64 user loader

Milestone 7.2 accepts little-endian ELF64 `ET_EXEC` x86-64 images with a
bounded program-header table and one or more `PT_LOAD` segments. It rejects
unsupported headers, segment/file overflow, `p_filesz > p_memsz`, invalid
alignment or flags, kernel-range addresses, overlapping segments, `W+X`
segments, and an entry outside executable load memory. The loader maps pages
with `R`, `RX`, or `RW+NX`, copies file bytes, zeros `.bss`, and creates a
three-page RW+NX stack with the lowest page left unmapped. Initial `RSP` is
16-byte aligned. A failure during mapping or initialization destroys every
allocated page/table/root through the same address-space teardown used by
normal process exit.

## User address-space and lifecycle boundary

A user process receives a private PML4. The kernel higher-half entries
`256..511` are copied as supervisor-only mappings, while the lower half starts
empty and is populated only with process-owned user pages. Mapping metadata
tracks user leaf frames; empty VMM-owned page-table frames are reclaimed during
unmap, then the root frame is freed. The reaper first switches away from the
root and releases scheduler locks before teardown.

The scheduler and VMM user-root mutation path are BSP-only. APs stay parked on
the kernel root, so no remote TLB shootdown is required or claimed by this
milestone. There is no signal delivery or process-wide kill.
NX is applied to executable/data pages and user stacks when the CPU supports
it; on no-NX CPUs, write permission still applies but execution cannot be
prohibited by hardware.

## Verification

Host tests cover syscall-number decoding, negative errno values, lower-half
range edges/overflow, PTE USER/WRITABLE rules, ELF validation, VMA overlap/
W^X, descriptor allocation, pipe backpressure/EOF/EPIPE, and simulated OOM
rollback. The QEMU probe loads valid and negative ELF images, exercises
anonymous `mmap`/`munmap` plus post-unmap fault isolation, communicates
between two user processes through pipe/read/write/waitpid, and exercises VFS
create/write/seek/read/stat, `/dev/zero`, `/dev/null`, `EFAULT`/`ENOENT`, and
cleanup from Ring 3 followed by a filesystem consistency check. Every process
returns process/thread/stack/heap/PMM resources to baseline on APIC/NX
1-vCPU, APIC `-smp 4`, APIC `-smp 8`, PIC/no-NX, and KVM `-smp 4`.
