# Memory Management

## Current Implementation

### Kernel Load and Higher-Half Mapping

The kernel is linked at `0xffffffff80000000` and its ELF64 `PT_LOAD` segments
carry separate virtual and physical addresses. UdinBoot loads the fixed
physical image beginning at `0x00100000`, validates each segment and the
executable entry point, rejects overlapping segments and writable-executable
segments, then creates both higher-half mappings and matching identity aliases.
The loader currently accepts at most 16 loadable segments, each page-aligned
and below the 512 GiB physical mapping limit. Identity aliases are available at
handoff and during early kernel initialization; the kernel removes the first
512 GiB identity-map entry after switching to its PMM-backed stack and
consuming boot information.

The higher-half `.text`, `.rodata`, and `.data`/`.bss` mappings use the ELF
segment permissions (RX, R, and RW respectively). Kernel physical identity
aliases receive the same leaf permissions. UdinBoot enables EFER.NXE only
after `ExitBootServices`; on CPUs without NX, read-only and writable
permissions still apply, but execute permissions cannot be restricted.
CR0.WP is enabled by the kernel before permission probes.

Boot-time fault probes verify that higher-half text and rodata reject writes,
data remains writable, and data execution faults when NX is supported. These
are supervisor-mode mapping checks, not user/kernel isolation.

### Boot Memory Map and PMM

UdinBoot transfers normalized 40-byte `MemoryMapEntry` records through UBP v1.
The map begins at `UdinBootInfo + memory_map_offset`; the current buffer limit
is 64 KiB. The kernel validates every record and rejects any overlapping
physical descriptors before initializing the PMM.

The PMM:

- allocates Conventional and (after `ExitBootServices`) Boot Services
  Code/Data pages only when they have WB cache capability and no runtime
  attribute; the runtime attribute excludes a descriptor regardless of its
  memory type, including a descriptor labeled conventional;
- keeps otherwise reclaimable candidates without WB capability out of the
  allocator and reports their page count; initialization fails if no
  allocatable range remains, with a specific boot diagnostic;
- excludes physical frame zero and addresses at or above the 512 GiB HHDM
  limit;
- leaves Loader Code/Data (including the kernel image, boot info, and
  bootloader page tables), ACPI reclaim/NVS, runtime, MMIO, and all other
  reserved types unavailable;
- sorts and coalesces adjacent managed regions, tracks allocations with bump
  cursors, and reuses freed extents;
- detects unaligned, unallocated, and double-freed frames.

`MemoryAccounting` reports total, conventional, Boot Services, loader, ACPI,
runtime, MMIO, other reserved, managed, reclaimed, above-limit, and
otherwise-reclaimable-without-WB page counts.
The runtime count includes descriptors carrying the UEFI runtime attribute or
using an EFI Runtime Services Code/Data type; it may therefore overlap the
type-specific totals. Metadata is statically bounded to 256 regions and 1,024
free extents. PMM
access is serialized by a PMM-ranked `InterruptSpinLock`; each acquisition
masks local maskable interrupts and protects metadata across CPUs. PMM paths
do not allocate from the kernel heap.
Host tests verify that runtime-attributed Boot Services and conventional
descriptors are not allocated, that non-WB candidates are excluded, and that
both runtime attributes and runtime service types contribute to runtime
accounting.

### Initial VMM and HHDM

The VMM edits the active four-level page tables and supports 4 KiB leaf
mapping, unmapping, and permission changes with supervisor read-only or
writable and optional NX flags. Mapping checks collisions before modifying
page tables; an already-present 1 GiB, 2 MiB, or 4 KiB mapping is rejected
without changing it. For a new mapping, all required page-table frames are
allocated before any are linked into the active tree. Partial allocation
failure returns every temporary frame to the PMM.

Unmap and permission changes split 1 GiB or 2 MiB leaves to 4 KiB pages as
needed while preserving physical addresses and leaf attributes. Splitting is
one-way; empty VMM-owned tables are reclaimed, but adjacent leaves are not
coalesced. Page-table frames are accessed through the identity map only before
HHDM initialization and through the HHDM afterward. Translations are
invalidated, and an ownership bit prevents cleanup from freeing boot-owned
page tables.

### User Address Space (UdinSys Milestone 7.1-7.3)

`UserAddressSpace` allocates a private PML4 frame and copies only kernel
higher-half entries 256–511 from the initialized kernel root. The copied
entries are supervisor-only; lower-half entries remain empty. User mapping is
a separate BSP-only VMM path that accepts only lower-half addresses and sets
`PTE_USER` in every parent and leaf entry. General VMM mutation policy remains
unchanged: after AP startup, ordinary kernel mapping changes still return
`SmpMutationUnsupported`.

Each user leaf frame is zeroed before mapping and recorded in the owning
address-space metadata. `unmap_user_page` targets the explicit private root;
it detaches the leaf, invalidates the local translation, and frees empty
`PTE_OWNED_TABLE` ancestors. Process teardown occurs after the scheduler has
switched to a different CR3 and released its lock; the reaper unmaps tracked
leaves, frees their PMM frames, then frees the now-empty PML4. HHDM aliases of
these PMM frames remain supervisor-only.

User pointer reads validate overflow-safe lower-half ranges and require present
`USER` bits at every page-table level before copying through HHDM into kernel
memory. Writable copies also require `PTE_WRITABLE` on the leaf. `copy_to_user`
uses the same traversal and is available for future syscall paths.

The BSP is the only CPU that can load a user root; APs remain parked on the
kernel root. This intentionally avoids cross-CPU shootdown in the current
design, but does not establish a general SMP-safe address-space API. User stack
pages are NX when supported; the no-NX profile cannot enforce execute
protection.

The ELF64 loader validates `ET_EXEC`/x86-64 headers, program-header bounds,
segment sizes/alignment, user-space bounds, overlap, and W+X rejection. It
maps `R`, `RX`, or `RW+NX` pages, copies file bytes and zeros `.bss`, then
creates a guarded RW+NX stack. Any mapping/write failure invokes complete
address-space rollback before the process is published to the scheduler.

Milestone 7.3 adds bounded VMA metadata to the address-space owner. Anonymous
private mappings are page-aligned, non-overlapping, below `USER_SPACE_END`,
and prohibit `W+X`. `mmap` allocates each PMM page, records the VMA, and
rolls back mapped pages plus metadata on failure. `munmap` removes an exact
VMA, unmaps every leaf, frees frames and empty page-table ancestors, and
invalidates local translations. Process teardown also releases any remaining
dynamic VMA pages before freeing the private root.

### Bounded Kernel Heap and `alloc`

The kernel has a fixed 4 MiB heap at `0xffff900000000000`, backed by 1,024
PMM frames mapped writable and NX when supported. A reserved, unmapped 4 KiB
guard page follows the heap and QEMU verifies the expected non-present write
fault. Heap mapping is initialized after AP stack/trampoline preparation so
the early allocation cannot consume low-memory frames needed by SIPI startup.
The heap is fully backed during boot; allocations do not request new PMM
frames or VMM mappings.

The shared `no_std` allocator uses slab pages for object classes 16, 32, 64,
128, 256, 512, 1,024, and 2,048 bytes. Larger or more highly aligned layouts
use a first-fit contiguous page run. It is a bounded slab/page-run allocator,
not a buddy allocator. Allocation metadata is statically bounded to the heap's
1,024 pages. Alignment, reuse, mixed-layout allocation churn with live-range
overlap checks, fragmented runs, capacity exhaustion, layout mismatch, and
double-free detection have host tests.

`GlobalAlloc` serializes access with a heap-ranked IRQ-save spin lock. A raw
allocation that cannot fit returns null; infallible `Box`/`Vec`-style
allocation failure uses an explicit `alloc_error_handler` diagnostic and
halts instead of silently continuing. Invalid `dealloc` is fatal and reports
the detected heap error. `Box`, `Vec`, `Arc`, and `BTreeMap` are exercised in the QEMU boot
self-test. The same allocator is exercised concurrently by APs in the QEMU
four- and eight-CPU profiles using repeated `Box`/`Vec` allocations. The heap
is fixed-size and does not provide per-task arenas, virtual growth, guard pages
per allocation, or recovery from allocator metadata corruption. Heap operations
do not enter VMM or PMM while holding the heap lock.

### Guard Pages and Kernel Execution Stack

The VMM supports up to 128 explicit 4 KiB guard-page reservations. Reservations
must be canonical and currently unmapped; reserving a mapped page fails.
`map_page` checks the reservation before allocating page-table frames or
modifying page tables, and a reservation is removed only through the explicit
release operation. QEMU boot verifies that a write to a reserved page raises
the expected non-present #PF and that a mapping attempt is rejected without
changing the PMM frame count. A mapped-page reservation is also rejected, and
the probe restores its mapping and PMM accounting. The expected write fault
has the non-present supervisor error bits (`P=0`, `W=1`, `U/S=0`).

The kernel allocates a permanent 64-KiB bootstrap execution stack and six
16-KiB stacks for TSS RSP0 and IST1-5 from PMM frames. Each stack has a separate
4-KiB guard page in a fixed virtual slot. Mappings are writable and NX when
supported. Boot probes each guard and a mapped stack access, then switches
`RSP` to the bootstrap stack before entering the idle loop. It retargets the
TSS after all six exception stacks are mapped and read-back verified, then
faults the page-fault IST guard again to prove the active IST handles #PF on
the new stack.

Stack mapping failures unwind mapped pages, PMM frames, and guard reservations;
the architecture setup also releases earlier exception stacks if a later
allocation fails. If the post-install IST probe fails, the TSS is restored to
static bootstrap storage before rollback. Cleanup failure is reported as a
boot-fatal error.

In addition to these fixed boot-time stacks, the kernel provides a bounded
`KernelStack` allocator over a 64-slot virtual arena beginning at
`0xffffa00000000000`. Slots use a 128-KiB stride, with the lowest 4-KiB page
left unmapped and up to 16 writable/NX pages above it. Returned stack tops are
16-byte aligned. The token exposes its slot read-only and the backing metadata
is opaque, so callers cannot mutate the slot/frame list accepted by release. A
checked 64-bit generation token detects stale handles and double release; a
slot at generation exhaustion is permanently excluded rather than wrapping to
a value that could validate an old token.
Allocation rolls back already mapped pages, PMM frames, and the guard
reservation when PMM allocation or page mapping fails; rollback failures are
reported as errors rather than treated as success. If page cleanup or guard
release fails while freeing a stack, the slot remains active and cannot be
cancelled or reused; callers must propagate the error rather than resume normal
allocation with a partially released stack.

After a dynamic stack is successfully backed, its slot becomes permanently
associated with that logical CPU, including after release. An abandoned
reservation or a PMM/VMM failure whose rollback completes does not pin an
otherwise unused slot; rollback failure keeps the slot reserved. A handle must
stay on its owner CPU and the stack must remain inactive while being released.
This ownership constraint allows local `invlpg` to safely cover slot reuse
without a cross-CPU TLB shootdown. The original UEFI stack remains mapped, and
static TSS stack storage remains available as a fallback but is no longer the
active TSS target after successful setup. UBP is consumed and ACPI parsed before
the stack switch.
Page-table operations then use the HHDM, and APIC/IOAPIC registers are accessed
through their UC HHDM aliases. From the guarded higher-half stack, the kernel
clears PML4 entry 0 and flushes global and non-global translations. The
inactive UEFI stack and static TSS fallback remain mapped through the HHDM.

`KStack`, `VFS`, `TTY`, `Heap`, `VMM`, and `PMM` use `InterruptSpinLock` ranks
in the one-way order `KStack -> VFS -> TTY -> Heap -> VMM -> PMM`. Rank state
is tracked per logical CPU; an inversion or same-rank re-entry is fatal. The VMM serializes
page-table/guard-registry metadata and may acquire PMM while it holds VMM.
The boot lock-order probe reads back each active rank and its restoration after
each guard is dropped. Before AP startup, unknown CPU identity uses the BSP
rank slot for serialized boot operations; after SMP is online, an invalid CPU
identity fails-stop instead of aliasing the BSP rank state.
Page-table mutations still invalidate the local CPU only, so general mappings
must not be concurrently accessed or removed from another CPU without a
shootdown protocol. To fail closed, once APs are online the VMM rejects
map/unmap and guard reserve/release operations outside the kernel stack arena,
and rejects stack-arena mutations unless the current CPU holds the `KStack`
lock. Permission and cache-policy mutations are rejected entirely while APs
are online with `PagingError::SmpMutationUnsupported`. The stack-arena
exception is used by the CPU-affine allocator;
its virtual page-table hierarchy is pre-established by the boot/AP stack
mappings before the AP page-table root is cloned. This guard is a safety
boundary, not a substitute for cross-CPU TLB shootdown.

The QEMU BSP probe checks a dynamic stack's non-present guard fault, writes and
reads the bottom and top mapped boundaries, and verifies 16-byte alignment.
Host tests verify the 64-slot allocator capacity and exhaustion behavior. The
guard registry has 128 entries so the heap guard and all 64 kernel-stack slots
can be reserved concurrently. The boot-time BSP probe does not consume all
remaining dynamic slots because successful reservations are permanently
CPU-affine and would otherwise reserve them away from APs.
Host tests exercise slot capacity/reuse, CPU ownership, double-free/stale
handles, rollback after simulated PMM exhaustion or VMM map failure, and
fail-closed behavior when page cleanup or guard release fails. On
QEMU `-smp 4` and `-smp 8`, every AP performs 32 concurrent heap and guarded
stack allocate/access/release cycles before parking again. The QEMU SMP gate
verifies that direct map/unmap/guard mutations are rejected without the
`KStack` lock, including attempts inside the stack arena; the subsequent AP
stress confirms that the allocator's locked path can still mutate its pinned
stack slots.
The SMP lock probe uses a shared ranked lock held by the BSP until each AP
reports a failed `try_lock` and enters blocking `lock()` acquisition. After
the BSP releases it, all CPUs update a protected counter, which must equal the
CPU count. The QEMU matrix verifies this on both 4- and 8-vCPU profiles.
`try_lock` also preserves the caller's IF state on failure in the boot probe.
This does not establish that acquiring these locks from an ISR is safe; NMI
and machine-check handlers must not use them. A CPU blocked in `lock()` keeps
maskable interrupts disabled, so a future TLB shootdown protocol must not wait
for an IPI handler on a CPU that can be spinning on a lock held by the sender.

For this milestone, `make test` passed 127 host tests, `cargo fmt --all -- --
check` passed, `make build` completed, and the full `make qemu-test` matrix
passed: APIC/NX with 1, 4, and 8 vCPUs plus PIC/no-NX. Cargo reports a
future-incompatibility notice from the toolchain's `core` build-std source
because this kernel target disables SSE; no kernel or workspace crate compiler
warnings were emitted. The notice is upstream/toolchain-generated and does not
represent a verified clean future-compatibility state for `core`.

The transition probe allocates a PMM frame, writes a marker through its HHDM
alias, removes the identity map, verifies the PML4 entry is absent, confirms a
write through the physical identity address raises the expected non-present
#PF, and checks that the HHDM marker is unchanged. It then maps that same frame
at a temporary kernel virtual address, writes/reads it, unmaps it, verifies the
mapping metadata and HHDM value, and frees the frame. This exercises page-table
allocation, access, and cleanup after identity removal. If CR4.PCIDE is enabled,
the kernel reports the unsupported TLB configuration and halts before changing
the mapping. This is a single-core boot transition, not an SMP-safe
address-space operation.

The HHDM begins at `0xffff800000000000` and maps physical addresses below
512 GiB with 1 GiB writable pages; pages are marked NX when supported.
`physical_to_virtual` returns an address only inside this mapped range. The
kernel configures PAT index 3 as UC and index 4 as WC while preserving WB index
0. It applies UC and NX when available to UEFI `EfiMemoryMappedIO` and
`EfiMemoryMappedIOPortSpace` descriptors, MADT local-APIC and IOAPIC register
pages, the validated GOP framebuffer, and assigned PCI memory BARs discovered
on PCI segment 0. A BAR within the HHDM uses its direct-map alias; an assigned
BAR above 512 GiB is mapped UC/NX in the dedicated kernel MMIO arena and is not
added to the broad HHDM. `physical_to_virtual` therefore remains valid only for
the direct-map range. A prefetchable BAR within the HHDM may be upgraded from
UC to WC under the same UEFI-capability and PAT checks used for the framebuffer.
PCI configuration
mechanism 1 scans bus 0 and secondary buses from PCI-to-PCI bridges. BAR sizing
temporarily disables I/O and memory decode, then restores the original BAR
values and command bits before changing page tables. I/O BARs and unassigned
BARs are not mapped; malformed ranges or physical addresses outside the
architectural address width are rejected.

UEFI descriptor cacheability attributes are treated as supported capabilities,
not as the cache mode currently active in page tables. After PCI BAR setup, the
kernel changes the page-rounded framebuffer range from UC to WC only if the
entire range is covered by non-overlapping `EfiMemoryMappedIO` descriptors
advertising WC and the CPU's PAT has the configured WC entry. Otherwise it
remains UC. The policy change updates both identity and HHDM aliases before the
identity map is removed; later cache-policy changes operate on the HHDM alias.
Large mappings are split only at partial-range boundaries; complete aligned
1-GiB/2-MiB leaves retain their large-page size. Cache lines are flushed around
the cache-type transition and global/non-global TLB translations are
invalidated. Cache updates reject PCID, which is not supported. Device ranges
are rejected if they overlap any frame managed by the PMM.

UEFI `EfiMemoryMappedIOPortSpace` describes a system memory-mapped I/O region
that translates memory cycles into I/O cycles. It is reserved from PMM and now
receives the same UC/NX mapping policy as `EfiMemoryMappedIO`. The available
OVMF map contains no type-12 descriptor: host tests verify its classification,
accounting, and PMM exclusion, but the type-specific page-table transition is
not runtime-tested.

Conventional and reclaimable Boot Services RAM is now cache-typed before it
can back PMM allocations. WB-capable descriptors retain the initial WB
selector, verified at each range's first and last page through both identity
and HHDM aliases. Otherwise-reclaimable descriptors without WB capability are
excluded from PMM and mapped UC through both aliases. The serial log reports
WB/UC descriptor-range counts and the number of PMM candidates excluded for
lacking WB capability. The shared policy selector is host-tested with
synthetic Conventional and Boot Services descriptors: no-WB candidates select
UC and are independently confirmed absent from the PMM, while runtime and
ACPI descriptors are not classified as reclaimable RAM. A separate QEMU
synthetic probe uses an exclusively allocated WB PMM frame to transition both
identity and HHDM aliases WB→UC→WB, verify the frame contents through both
aliases, and restore WB before freeing it. This validates the live cache
transition and alias-update path without changing firmware-owned descriptors;
it does not simulate a firmware map entry or establish that WB-incapable RAM is
safe to use. QEMU/OVMF verified 92 WB ranges and 0 UC ranges on the APIC/NX
map, and 86 WB ranges and 0 UC ranges on the PIC/no-NX map; both reported 0
candidate pages without WB. The actual firmware-triggered UC RAM fallback
remains untested because OVMF provides no such descriptor.

UEFI `EfiReservedMemoryType` descriptors are also cache-typed: the in-HHDM
portion keeps WB only when the complete descriptor advertises WB capability;
otherwise it is configured UC. The range remains unavailable to PMM, and
cache transitions retain the existing HHDM bounds, PMM-overlap, and active
alias checks. APIC/NX and PIC/no-NX OVMF boots each verified one WB and one UC
reserved descriptor range, exercising the reserved-memory UC fallback through
both aliases.

UEFI `EfiPersistentMemory` remains unavailable to PMM and is cache-typed WB
only when its complete descriptor advertises WB capability; otherwise its
in-HHDM range is set UC. It is not treated as ordinary volatile RAM, and this
cache policy does not provide persistence flush or filesystem guarantees.
UEFI `EfiPalCode` (type 13), defined as address space reserved for
processor-specific firmware code by the
[UEFI memory-type definitions](https://github.com/tianocore/edk2/blob/master/MdePkg/Include/Uefi/UefiMultiPhase.h),
remains unavailable to PMM. Its in-HHDM range is mapped WB only when the
complete descriptor advertises WB capability; otherwise it is mapped UC, with
active aliases verified. This cache typing does not make PAL code executable
or invoke it. The available OVMF maps contain no PAL-code descriptor, so its
type-specific cache transition is host-tested for capability selection but
not runtime-tested.
UEFI `EfiUnusableMemoryType` and `EfiUnacceptedMemoryType` ranges are excluded
from both the identity map and HHDM so they cannot be accessed through broad
kernel mappings. Unaccepted memory is not accepted by this kernel; platform
acceptance protocols remain unsupported. These ranges are clipped to HHDM
bounds and rejected if they overlap PMM-managed pages. Partial huge-page
boundaries are split, fully covered 1-GiB/2-MiB leaves are removed directly,
and active aliases are checked after TLB invalidation. The available OVMF maps
contain none of these descriptors, so a boot probe exercises the same unmap
path on an allocated test frame, verifies non-present faults through identity
and HHDM aliases, restores both mappings, and checks the data.

ACPI Reclaim/NVS and runtime memory descriptors receive an explicit cache
policy after initial HHDM and MMIO setup. Runtime memory includes descriptors
whose type is EFI Runtime Services Code/Data or whose attributes include
`EFI_MEMORY_ATTRIBUTE_RUNTIME`; this covers unusual runtime-attributed
Conventional/Boot Services descriptors that PMM also excludes. WB is selected
only when the complete descriptor advertises the UEFI WB capability;
otherwise the in-HHDM range is mapped UC as a conservative fallback. Both
active aliases are updated and verified, with checked HHDM bounds and the PMM
overlap guard. Runtime services are not invoked by this kernel; the policy
only configures their reserved physical aliases. `EfiPalCode` is separately
cache-typed from its UEFI capability attributes; other reserved types remain
unchanged until their ownership and intended cache semantics are established.
A UEFI memory type alone is not evidence for a cache policy. Alias checks
verify the PTE/PAT selector; effective memory type after MTRR combination is
not independently queried or verified.

### PCI Memory BAR Discovery

The kernel uses PCI configuration mechanism 1 (`0xCF8`/`0xCFC`) on segment 0.
It scans bus 0 and follows secondary bus numbers reported by PCI-to-PCI
bridges, honoring multifunction devices and the header-specific BAR count.
For each assigned memory BAR, it saves the BAR and command values, disables
I/O and memory decoding, writes the sizing mask, reads the aperture, restores
the original values, and verifies restoration before applying cache policy.
The command word is accessed separately from the write-one-to-clear status
word.

The shared `udin-pci` decoder validates 32-bit, 64-bit, and below-1-MiB
apertures for power-of-two size, base alignment, and address overflow. The
kernel page-rounds valid in-HHDM ranges and applies UC to both active aliases.
BARs above the HHDM use a dedicated, bounded virtual arena with UC page-table
selectors; mappings are created before AP startup and remain static. In-HHDM
prefetchable BARs may be upgraded to WC only when the full rounded range is
advertised WC-capable by UEFI MMIO descriptors. An eligible WC transition or
UC mapping failure is surfaced as a boot error. Framebuffer WC is suppressed
if it overlaps a non-prefetchable BAR. This PCI setup now also supplies
validated Virtio PCI capability regions to the block driver; it does not enable
MSI/MSI-X.

The QEMU storage profiles exercise a modern Virtio block device whose
prefetchable 64-bit BAR is above the HHDM limit. The kernel maps that BAR in the
MMIO arena, configures the device, and passes the GPT partition read/write
probe on APIC/NX, SMP, PIC/no-NX, and KVM profiles.

### GOP Framebuffer Handoff

Before `ExitBootServices`, UdinBoot locates GOP and copies metadata for the
active mode into the existing 48-byte UBP `FramebufferInfo`. RGB-reserved,
BGR-reserved, and bitmask formats are supported when their metadata validates;
BLT-only, unavailable, version-unsupported, or malformed modes are reported
through the UBP unsupported flag and an empty record. The bootloader does not
change the firmware's selected mode.

After HHDM and UEFI MMIO initialization, the kernel checks the metadata again,
rounds the framebuffer byte range out to page boundaries with checked
arithmetic, and applies the same UC policy to both identity and HHDM aliases.
The operation rejects overflow, ranges outside the HHDM, and overlap with
PMM-managed RAM; failure is reported and halts boot. The kernel reports mode
metadata only after the mapping succeeds. Once PCI BAR setup is complete, the
kernel selects WC only when UEFI advertises that capability across the full
page-rounded MMIO range and PAT is available; otherwise the framebuffer stays
UC. The selected policy is verified through both active aliases before a
separate boot-time renderer uses the mapping for a static splash.

QEMU/OVMF boot verified the active 1280x800 BGR mode (stride 1280, physical
base `0x80000000`, 4,096,000 bytes), plus the UC alias check and safe UC
fallback, with both the APIC/NX configuration and
`-cpu qemu64,-apic,-nx` PIC/no-NX fallback. Both boots reached the idle loop;
the latter also verified graceful operation without NX. In these OVMF runs WC
was not selected, so the hardware WC transition is not claimed as runtime
verified. Startup splash rendering and its successful shadow flush are checked
through boot markers; console pixel samples and interactive redraws are checked
by QEMU screendumps. Physical-hardware validation remains open.
The splash uses a compact built-in uppercase/digit glyph set and fills a
background plus accent shapes; it does not provide scrolling, terminal state,
or keyboard text input. A QEMU screendump was checked at 1280x800, including
the console header, accent stripe, and body-background pixel values. A
framebuffer initialization or rendering error is reported to serial but does
not prevent the kernel from booting with its serial diagnostics.

### Framebuffer Shadow and Dirty Flush

After heap initialization, the BSP allocates a page-rounded shadow image from
PMM frames exposed through the normal WB HHDM. Only the small frame-index
metadata uses the bounded 4 MiB heap; the pixel image does not consume that
heap. Failure to reserve metadata or all backing frames rolls back acquired
frames and disables graphical output with a serial diagnostic, leaving serial
boot available. The GOP framebuffer retains its selected UC/WC MMIO cache
policy; rendering code writes pixels only into the shadow image.

The renderer unions clipped pixel rectangles into a dirty bounding rectangle.
The startup splash and initial console are flushed explicitly, while keyboard/
TTY output is rendered as a byte burst and flushed once after the BSP drains
keyboard events. Flush snapshots and resets the dirty rectangle, restores the
caller's interrupt-enable state, and uses naturally aligned volatile `u64`
MMIO writes for aligned runs, with `u32` writes only for alignment edges.
No allocator or console spinlock is held over the MMIO transfer. Interrupt
handlers only enqueue input; the BSP remains the sole renderer and flusher.
This does not make the console multi-writer or enable AP rendering.

Host tests cover dirty-rectangle union, clipping, saturating extents, reset,
and no-op regions. QEMU screendumps check framebuffer dimensions and known
header/accent/body pixels after shadow flushing, `clear` visibly removes
console text, and PageUp/PageDown are checked by comparing the scrolled image
with the restored live view. A serial marker confirms successful shadow
initialization and startup splash flush. The QEMU stability matrix keeps
software emulation for deterministic CI behavior; interactive Make targets
accept `QEMU_SMP`; they auto-enable KVM only for `QEMU_SMP=1` when `/dev/kvm`
is accessible. KVM with 4 vCPUs was reproduced resetting during AP startup
after `INIT deasserted`; observed runs did not reach an AP-online marker, and
some reset before `SIPI sent`. The same 4-vCPU run reaches all APs and idle
under software emulation, and KVM with one vCPU reaches idle. Therefore
multi-vCPU interactive launches default to TCG until the KVM AP startup path
is fixed. `-no-reboot` makes a guest reset visible as an exit instead of an
opaque boot loop; `QEMU_ACCEL=-enable-kvm` remains an explicit override and is
not recommended with multiple vCPUs for now.
Verification for this change passed `cargo fmt --all -- --check`, all 131
`make test` host tests, the kernel release build, and the complete
`make qemu-test` matrix: single-vCPU APIC/NX, four-vCPU APIC, eight-vCPU APIC,
and PIC/no-NX. Each profile passed the shadow framebuffer pixel, clear, and
scrollback image checks.

### Cache Capability Verification

The UBP host tests cover full coverage across adjacent descriptors, as well as
gaps, overlapping descriptors, wrong memory types, missing WC/WB capability,
unaligned/overflowing ranges, and invalid multi-bit queries. PCI decoder tests
also verify WC eligibility requires a prefetchable BAR and complete MMIO
capability coverage, plus UC retention when the framebuffer shares pages with
a non-prefetchable BAR. PMM tests also reject runtime-attributed Conventional
memory and account for runtime attributes separately from memory type. A
synthetic test now exercises the shared reclaimable-RAM policy selector and
checks that its UC fallback candidates remain outside the PMM. The QEMU boot
probe separately executes and verifies the live WB→UC→WB page-table transition
on an exclusively allocated test frame; this is not firmware fallback
validation. `make test` passed all 131 host tests and
`cargo fmt --all -- --check` passed.

QEMU/OVMF Q35 with 256 MiB was booted in the default APIC/NX configuration and
with `-cpu qemu64,-apic,-nx`. Both verified one WB and one UC
`EfiReservedMemoryType` range, including the UC fallback through active
aliases; 6 ACPI WB-selected ranges and 0 ACPI UC fallback ranges; and 5
runtime-memory WB-selected ranges and 0 runtime UC fallbacks. Neither map
contained a runtime-attributed Conventional/Boot Services descriptor. Both
reported the initial framebuffer UC aliases, selected the safe framebuffer UC
fallback, rendered the splash, and reached the idle loop. Runtime Services
were not invoked. Both logs reported zero unusable pages because neither OVMF
map contains `EfiUnusableMemoryType` or `EfiUnacceptedMemoryType`; both also
reported zero persistent-memory ranges. The boot probe nevertheless verified
identity/HHDM non-present faults, restoration, and retained data on a test
frame. The runtime-attributed Conventional/Boot Services cache case is
host-tested but not runtime-tested.
OVMF did not select WC for the framebuffer or PCI BARs, so the actual WC
page-table transition remains unverified until tested with firmware that
advertises WC for the full eligible resource range. ACPI and Runtime Services
UC fallbacks remain unexercised because these OVMF descriptors advertised WB.
Both QEMU runs were stopped by the 15-second timeout after their idle markers
(expected exit status 124).

This is a partial physical-region policy, not a complete one.
`EfiReservedMemoryType`, persistent memory, ACPI Reclaim/NVS, and runtime-memory
descriptors (runtime type or attribute) are explicitly typed as described
above; unusable and unaccepted memory are unmapped. Other reserved ranges not
identified as MMIO by UEFI, MADT, GOP, or a currently assigned PCI memory BAR
remain broadly mapped with inherited default cacheability. Conventional and
reclaimable Boot Services RAM candidates are WB-capability-gated for PMM and
cache-typed as described above. PCI ECAM/other segments and expansion-ROM BARs
are not yet managed. WC is limited to the framebuffer and prefetchable PCI
BARs when each complete descriptor range advertises that capability. Callers
must not infer cache type from `physical_to_virtual` alone.

The #PF dispatcher resumes only when vector, CR2, faulting RIP, and error-code
bits match an armed boot probe; all other exceptions remain fatal. QEMU boot
checks cover kernel section permissions, an HHDM write-protection/NX probe,
map/access/unmap, duplicate-map rejection, partial page-table allocation
rollback, and guard-page reservation/fault behavior.

## Current Limitations

- The kernel executes at its higher-half address, the idle loop uses a guarded
  PMM-backed stack, and TSS RSP0/IST1-5 use separate guarded PMM stacks. After
  UBP/ACPI use and the stack switch, the kernel removes the first 512 GiB
  identity map. The original UEFI stack remains inactive and mapped through
  the HHDM; runtime page-table, ACPI, framebuffer, and APIC access use HHDM
  aliases.
- The HHDM is broad and writable, with NX only when supported; unusable UEFI
  unusable and unaccepted descriptors are removed from both direct and
  identity aliases. UC cache
  policy is applied to UEFI MMIO and MMIO port-space descriptors, APIC register
  pages, a supported GOP framebuffer, and assigned PCI memory BARs discovered
  on segment 0. `EfiPalCode` remains reserved and gets WB only with complete
  descriptor capability, otherwise UC. The
  framebuffer may use WC when UEFI advertises it for every covered MMIO page
  and PAT is available. Prefetchable PCI BARs use the same gate; other
  UEFI reserved/device ranges—apart from MMIO, MMIO port space, ACPI, runtime,
  persistent, PAL code, reserved, unusable, and unaccepted memory—remain
  unclassified.
  PMM uses only WB-capable
  Conventional/reclaimable Boot Services ranges; the UC fallback for RAM
  without WB capability is not triggered by the tested OVMF maps.
  A BSP-only Ring 3 address space now exists with explicit user-page ownership
  and a validated ELF64 loader; there is still no general virtual-region
  allocator. The bounded
  kernel stack allocator uses CPU-affine slots; stack migration is not
  supported without TLB shootdown. The fixed kernel heap has one end guard.
- Huge-page splitting is one-way; no coalescing is implemented.
- PMM, heap, stack-slot, and VMM metadata operations are serialized with ranked
  locks and have passed the described QEMU AP allocator stress. This does not
  establish general SMP-safe address-space changes: VMM TLB invalidation is
  local, stack handles cannot migrate, and interrupt-handler/scheduler work on
  APs has not been enabled.
- ACPI reclaim memory and UEFI runtime memory are deliberately not reclaimed.

## Next Gate

Extend the tested cache policy to remaining reserved/device ranges and
exercise the actual UC page-table fallback for WB-incapable RAM on firmware
that provides such descriptors. Host tests cover the
shared WB-versus-UC selector and PMM exclusion; QEMU also validates actual
WB→UC→WB alias updates on a private PMM probe frame. Neither test establishes
the behavior of a firmware descriptor lacking WB capability. Conventional/
reclaimable Boot Services RAM now requires WB capability for PMM allocation,
`EfiReservedMemoryType` has
WB-capability-gated policy with its UC fallback exercised in QEMU, and
persistent memory is WB-capability-gated but was absent from the tested maps.
`EfiMemoryMappedIOPortSpace` now shares MMIO's UC policy, but no type-12
descriptor is present in the tested OVMF maps. `EfiPalCode` is kept out of PMM
and uses WB only with complete descriptor capability, otherwise UC; no type-13
descriptor is present in the tested maps.
Unusable and unaccepted memory are excluded from both aliases, though neither
descriptor type appeared in OVMF. WC
selection is currently limited to the framebuffer and prefetchable PCI BARs
and is only runtime-tested as UC fallback on the available OVMF map. PCI
ECAM/other segments and expansion-ROM BARs remain out of scope. QEMU OVMF had
no unusable, unaccepted, or persistent-memory descriptors; only the generic
alias-removal and fault/restore probe was exercised for inaccessible memory.
Scheduler-managed task/thread stacks, stack migration, and cross-CPU TLB
shootdown remain future work. The identity-map transition is performed before
AP startup. Ring 3 isolation is now probed by the Milestone 7.2 QEMU test:
valid and negative ELF processes occupy lower-half USER pages, while copied
higher-half kernel mappings remain supervisor-only. The negative process
verifies kernel-pointer `-EFAULT` and controlled `#PF` termination. This
verifies the tested QEMU profiles, not broader hardware or SMP safety.

### Identity-Map Transition Verification

The bootloader still hands off with the first 512 GiB identity mapped. Before
removing it, the kernel consumes UBP, initializes cache policy, parses ACPI via
the HHDM, sets up PCI/APIC, allocates guarded bootstrap and TSS stacks, and
switches the idle callback to the guarded higher-half stack. Page-table frame
reads and writes switch to HHDM access immediately after the HHDM is installed.
The transition clears PML4 entry 0, invalidates translations including global
entries, and refuses to proceed if PCID is active. The transition probe also
performs a VMM map/write/read/unmap cycle through the HHDM-backed page-table
helpers and confirms the same physical-frame contents through the HHDM.

`cargo fmt --all -- --check`, `make test` (52 host tests), `make build`, and
`make image` passed. QEMU/OVMF Q35 with 256 MiB reached idle in both the
APIC/NX configuration and `-cpu qemu64,-apic,-nx` PIC/no-NX fallback. Both
serial logs reported the identity-map removal, retained HHDM access, and
expected non-present identity fault. QMP-injected `a`+Enter was then received
and submitted by the TTY after the transition in both modes. The APIC run also
delivered 100 periodic Local APIC timer ticks after transition. These tests
establish the configured QEMU paths only; PCID-enabled boot and physical
hardware remain unsupported or unverified.
