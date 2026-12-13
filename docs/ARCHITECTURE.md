# Udin OS Architecture

## Toolchain
- Rust nightly with `rust-src` and `llvm-tools-preview`.
- UdinBoot: `x86_64-unknown-uefi`.
- UdinKernel: custom `config/x86_64-udin-kernel.json`.
- UdinFS and shared protocols are `#![no_std]`.

## Canonical Memory Map
- User: `0x0000_0000_0000_0000 - 0x0000_7fff_ffff_ffff`
- HHDM: `0xffff_8000_0000_0000`
- Kernel dynamic/MMIO regions: separate higher-half ranges
- Kernel image: `0xffff_ffff_8000_0000`; physical load base: `0x0010_0000`
- Boot mappings: the kernel ELF segments are mapped at their higher-half
  virtual addresses with ELF RX/R/RW permissions, with matching protected
  identity aliases at UdinBoot handoff. The kernel adds the HHDM at
  `0xffff_8000_0000_0000` using 1 GiB pages and switches physical page-table,
  ACPI, and APIC access to that direct map. Once UBP/ACPI use is complete and
  execution is on the guarded higher-half stack, the kernel removes the first
  512 GiB identity map. The VMM can reserve up to 64 canonical, unmapped 4 KiB
  guard pages;
  attempts to map a reserved page are rejected before page-table or PMM
  changes. The kernel establishes a known PAT UC entry and marks UEFI MMIO
  and MMIO port-space descriptors, local-APIC/IOAPIC register pages, a
  validated GOP framebuffer, and in-range assigned PCI memory BARs uncached in
  both identity and HHDM aliases before removing the identity map. UEFI
  `EfiPalCode` ranges remain reserved from PMM and use WB only when the complete
  descriptor advertises WB capability, otherwise UC. PCI enumeration uses
  configuration mechanism 1 on segment 0 and probes BAR sizes with I/O and
  memory decoding disabled, restoring and verifying BARs and command state
  before mapping. Conventional PCI capability-list traversal validates pointer
  alignment, range, and cycles. ACPI MCFG allocations are checksum/structure
  validated; only discovered segment-0 PCIe function pages covered by UEFI
  Reserved/MMIO descriptors are mapped UC for read-only ECAM access.
  Conventional and PCIe extended capability chains are bounded and cycle
  checked; validated PCIe extended-capability IDs, versions, and offsets are
  reported read-only. MSI control and MSI-X table/PBA metadata are decoded;
  table/PBA ranges are checked against measured BAR sizes without accessing
  the device tables or enabling interrupts. Other segments, device interrupt
  routing, and DMA are not implemented. GOP
  discovery accepts the active RGB, BGR, or validated bitmask mode; BLT-only
  and malformed modes are reported unsupported. The kernel draws a static startup
  splash using the mapped framebuffer, then starts a fixed-capacity text
  console. Rendering targets a page-rounded PMM-backed WB shadow image; the
  framebuffer MMIO mapping retains its selected UC/WC policy and is updated
  only by dirty-rectangle flushes using aligned 64-bit writes. Keyboard/TTY
  output is batched on the BSP, which restores the prior interrupt state and
  holds no allocator lock during the MMIO transfer. The fixed-capacity
  shadow metadata is heap-backed, while its pixel storage is not. PS/2 key
  events are decoded outside interrupt context and printable ASCII is echoed
  with wrapping and visible-row scrolling. The fixed-capacity
  buffer keeps up to 256 lines total; PageUp/PageDown navigate history, and
  new output returns the view to the live console. Canonical TTY input edits
  lines up to 128 bytes, treats Tab as one space, and submits through an
  eight-line queue. The kernel dispatches `help`, `clear`, `mem`, and `uptime`
  through a small `no_std` parser; unknown commands and arguments are reported.
  `uptime` reads the monotonic PIT IRQ0 clock, which has approximately 10 ms
  resolution in both APIC and PIC routing modes. Its tick and millisecond
  values come from one monotonic snapshot. `clear` affects only the
  framebuffer console. This is not a general shell: processes, user-space, and
  program execution are not implemented. ANSI supports SGR
  colors/bold/reset, line/screen erase, and cursor positioning/movement via
  CSI `H`/`f`, `A`-`D`, `G`, and `d`. Cursor coordinates default to the first
  cell and clamp to the visible screen; extended colors are not supported.

UdinBoot now transfers the final UEFI memory map in UBP v1. The kernel validates
the normalized, non-overlapping descriptors and initializes the physical
frame allocator from conventional memory plus non-runtime UEFI Boot Services
memory after `ExitBootServices`. Loader, ACPI, runtime, MMIO, and other reserved
memory remain excluded, including UEFI `EfiPalCode` ranges. The allocator is
single-core, uses fixed metadata capacities, and only returns frames below the
512 GiB mapping limit. The
initial VMM can add and remove 4 KiB mappings, rejects collisions without
mutation, rolls back partial page-table allocation, and splits 1 GiB/2 MiB
leaves for permission changes. Guard-page reservations and a non-present-fault
probe are verified during boot. The idle loop now runs on a fixed 64-KiB
PMM-backed stack with a lower guard page. TSS RSP0 and IST1-5 are retargeted to
six separately guarded PMM stacks after memory initialization; a #PF probe
verifies the active page-fault IST. The inherited UEFI stack and static TSS
fallback storage remain mapped, and there is no general task-stack allocator.
MMIO cache updates split huge leaves only where needed; other HHDM regions
retain the broad inherited mapping policy. UEFI PAL-code cache policy follows
descriptor capability; other unclassified UEFI reserved/device ranges remain
inherited. The modern-capability Virtio block driver is the only PCI device
driver; NVMe, AHCI/SATA, xHCI/USB-MSC, other PCI segments, and expansion ROM
BARs are not implemented. CR0.WP is enabled; EFER.NXE is enabled when supported.
The bounded heap described below does not grow dynamically. The framebuffer
mapping is rejected if its
page-rounded range overflows, falls outside the HHDM, or overlaps PMM-managed
RAM; such a mapping failure halts boot rather than advertising a usable
framebuffer. The HHDM remains broad and writable, with NX when supported;
region-wide cache typing is incomplete. Identity-map removal is single-core
and halts if PCID is enabled because that TLB configuration is not supported.

The kernel provides an IRQ-save `InterruptSpinLock<T>` with a non-`Send` RAII
guard. It restores the prior local IF state; it is non-reentrant and must not
be acquired from NMI or machine-check handlers. Its boot self-test validates
both IF restoration paths in QEMU, but no subsystem relies on it yet and SMP
contention remains untested.

The kernel builds `alloc` for its custom target and installs a bounded
`GlobalAlloc`: a permanently backed 4 MiB higher-half heap with slab classes
through 2 KiB and first-fit contiguous page runs for larger layouts. A
non-present guard page terminates the range. Allocation access uses the
IRQ-save lock; exhaustion returns null at the allocator boundary, and the
explicit allocation-error handler logs and halts for infallible collection
APIs. QEMU self-tests the guard, fragmentation, exhaustion, double-free
diagnostics, and `Box`/`Vec`/`Arc`/`BTreeMap` operations. The allocator is not
buddy-based, does not grow, and is not validated for simultaneous AP access.

The kernel reserves 256 cache-line-aligned CPU-local records. The bootstrap
processor initializes logical CPU 0, records its local APIC ID when available,
and installs its record through `IA32_GS_BASE`; the accessor range/alignment
checks the GS self-pointer and verifies the record is online. Boot probes
rejecting an unaligned and out-of-range pointer. QEMU validates this on the
APIC and PIC profiles. In the four- and eight-vCPU xAPIC QEMU profiles, the BSP
starts three or seven APs sequentially with INIT/SIPI. Each AP installs its own
guarded stack, GDT/TSS, local-APIC state, and GS record before being published
online. The trampoline's low-memory frame is reserved before allocating AP
stacks so the maximum supported topology cannot consume it. A low-memory
executable page below 1 MiB enters long mode using a copied page-table root
below 4 GiB; it is prepared after the BSP removes the identity map. Vector 71
verifies one AP-to-BSP acknowledgement and one targeted
BSP-to-each-AP IPI. Startup is capped at eight CPUs and APIC IDs must be
individually addressable by xAPIC. APs then remain parked in `sti; hlt`;
there is no scheduler or general SMP-safe execution yet, and shared allocators
and locks have not been stress-tested across CPUs.

## Crate Dependency Graph
`udin-ubp -> udinboot`; `udin-ubp -> udin-memory`; `udin-input`, `udin-pci`, `udin-shell`,
and `udin-terminal -> udin-kernel`. Later phases add `udinsys`, `udinfs-core`,
kernel subsystems, and userspace crates.
See [MEMORY_MANAGEMENT.md](./MEMORY_MANAGEMENT.md) for the current PMM/VMM
contract and limitations.

## Unsafe Boundary
Only UEFI tables, ELF buffers, page tables, CPU state, PCI configuration I/O,
and UART/MMIO operations may use `unsafe`.
