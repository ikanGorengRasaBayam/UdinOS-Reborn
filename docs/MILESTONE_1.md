# Milestone 1: Boot-to-Serial

## Acceptance
- Workspace builds with the repository's Rust dependencies.
- UdinBoot is a PE32+ EFI application named `BOOTX64.EFI`.
- UdinBoot validates ELF64 identification, machine type, and loadable segments.
- UdinKernel starts at `_start`, validates UBP, initializes COM1, and prints
  serial diagnostics.
- QEMU/OVMF reaches the kernel, prints boot diagnostics, and enters its
  interrupt-driven idle loop.

## Verified Result
The milestone boots under QEMU/OVMF from a GPT disk with a FAT32 ESP:

```text
PCI scan: <function count> functions, <UC count> memory BARs UC, <WC count> memory BARs WC, <skipped count> memory BARs skipped
Local APIC/IOAPIC routing enabled
Udin OS (Rust) booting
UBP v1 validated
Memory map entries: <UEFI memory-map entry count>
Framebuffer GOP: 1280x800, stride 1280, base 0x0000000080000000, size 4096000 bytes, format 1
Framebuffer initial UC aliases: verified
Framebuffer cache policy: UC (WC not advertised or PAT unavailable)
Framebuffer boot splash: rendered
IOAPIC timer IRQ0 delivered
Local APIC timer calibrated from PIT
Local APIC timer delivered
Local APIC timer reached 100 periodic ticks
```

Headless QEMU/OVMF exposes the active BGR GOP mode, and the kernel verifies UC
mapping of both aliases before reporting its metadata. APIC/NX and PIC/no-NX
boots both reach idle. A static geometric splash transitions to an interactive
framebuffer text console. PS/2 Set 1 text is echoed outside the ISR with
wrapping, backspace, newline, tab, and visible-row scrolling; key events remain
reported on serial. PageUp/PageDown navigate a fixed-capacity history of up to
256 total lines; new output returns the display to the live console. The
canonical TTY edits up to 128 bytes, supports backspace and Tab-as-space, and
submits completed lines through a bounded queue on Enter. The kernel dispatches
submitted lines through built-ins `help`, `clear`, `mem`, and `uptime`; this is not a
general shell with arguments, processes, or program execution. ANSI SGR
colors/bold/reset and line/screen erase are supported, as are cursor
positioning/movement via CSI `H`/`f`, `A`-`D`, `G`, and `d`. Extended colors
remain unsupported.
Assigned PCI memory BARs within the HHDM are discovered and mapped UC through
both aliases. Prefetchable BARs may use WC only with full UEFI WC capability and
PAT support; framebuffer WC is skipped if it overlaps a non-prefetchable BAR.
QEMU currently verifies the UC fallback and BAR probe-and-restore path.

## Records - 2026-12-07

### Boot and Handoff
- Added the Cargo workspace, UBP v1, UEFI loader, custom kernel target, and
  GPT/FAT32 image build.
- Kernel is linked as a fixed-address `ET_EXEC`. UdinBoot now uses UEFI
  `AllocateAddress` at the page-aligned load base and rejects incompatible
  segment address layouts instead of assuming a relocatable image.
- GDT contents are prepared before `ExitBootServices`, but loaded only after
  boot services end. Interrupts are disabled before GDT/CR3 handoff.
- The boot-owned identity page tables map the first 512 GiB.

### Phase 2 Progress
- GDT and IDT structures are loaded; all 32 exception vectors have gates and
  assembly stubs.
- The kernel loads its own GDT and TSS; IST stacks are assigned to #DF, NMI,
  #MC, #GP, and #PF.
- Exception stubs normalize the error-code slot, save GPRs, and align the stack
  before calling the fatal Rust dispatcher.
- Controlled OVMF `INT3` dispatch printed the vector, error code, and `CR2`,
  then halted. The test instruction was removed from normal boot.
- Controlled OVMF #GP and #PF tests verified hardware error-code delivery,
  dedicated IST stacks, `CR2`, `RIP`, and saved GPR output. Test triggers were
  removed from normal boot.
- A controlled delivery failure escalated to #DF on IST1; software vector 2
  and 18 deliveries exercised the NMI and machine-check IST stacks. These are
  gate/stack tests, not hardware NMI or machine-check tests.
- The legacy PIC is remapped to vectors 0x20/0x28; IRQ0 is enabled after setup,
  and PIT channel 0 is configured near 100 Hz. Repeated timer IRQs returned
  through the assembly `iretq` path under OVMF. IRQ1 is enabled only after PS/2
  initialization succeeds.
- The PS/2 controller is initialized with IRQ1 masked until setup completes;
  setup errors are reported and keep IRQ1 masked. OVMF/QEMU `sendkey a` produced
  make (`0x1e`) and break (`0x9e`) scan codes, which the handler read before EOI.
- The 8042 Set 1 translation bit is enabled and read back. A bounded SPSC queue
  moves keyboard bytes out of IRQ1; the idle loop translates make/break,
  extended navigation, Pause, modifiers, Caps/Num Lock, and US ASCII text.
  QEMU injected `a`, Shift+A, Caps Lock, and Up events in APIC and PIC fallback
  boots; serial output confirmed expected key events and text values.
- Added a framebuffer text console over the validated UC HHDM mapping. It
  renders ASCII glyphs, shows a cursor, echoes translated text, handles
  backspace/tab/newline, wraps at the screen width, and scrolls visible rows.
  QEMU APIC input verified text, punctuation, editing, and newline; PIC fallback
  injected 45 newlines before more text, and the screendump showed correct
  bottom-of-screen scrolling and continued input.
- Added a 256-line scrollback ring navigated by PageUp/PageDown and a canonical
  TTY with a 128-byte edit limit, backspace, Tab-as-space, and an eight-line
  submission queue. Host tests verify overflow, queue-full preservation, and
  line delivery. QEMU APIC/NX and PIC/no-NX verified backspace editing,
  punctuation, Tab, Enter submission, scrollback, and the live prompt. At that
  checkpoint, submitted lines were only reported over serial, not executed.
- Added ANSI SGR 8/bright colors, bold, reset, and CSI line/screen erase to the
  terminal model and framebuffer renderer. Host tests cover styling, erase,
  split sequences, and malformed-sequence recovery; QEMU APIC/PIC boot
  screendumps verified the colored banner.
- ACPI/MADT-based xAPIC/IOAPIC routing now carries PIT IRQ0, PS/2 IRQ1/IRQ12,
  COM1 IRQ4, and RTC IRQ8;
  unsupported configurations report and fall back to the working PIC path.
  MADT local-APIC NMI entries configure the matching LINT inputs.
  QEMU reported repeated IOAPIC timer/keyboard deliveries, and a
  `-cpu qemu64,-apic` boot verified timer, keyboard, and mouse operation on
  fallback.
- The local APIC timer is calibrated against 100 PIT intervals and then runs
  periodically near 100 Hz. QEMU monitor NMI and MCE injections reached vectors
  2 and 18 on IST2/IST3; physical-hardware NMI/MCE validation remains open.
- COM1 receive IRQ4 is routed through APIC vector 67 and through the PIC
  fallback when xAPIC is unavailable. A QEMU COM1 socket sent byte `0x5a`, and
  the kernel reported it from the IRQ-fed receive buffer in both modes.
- RTC periodic IRQ8 is configured at 2 Hz, with alarm and update sources
  disabled. Its handler acknowledges status register C before EOI. QEMU
  delivered four periodic events through APIC vector 68 and the PIC fallback's
  vector 40.
- Added PS/2 mouse reset and data-reporting setup with IRQ12 disabled until
  routing is ready. Mouse bytes are buffered in a bounded SPSC ring and
  assembled into synchronized three-byte packets in the idle loop.
- QEMU monitor mouse movement and button injection produced packets through
  APIC vector 69 and the PIC IRQ12 path. Keyboard make/break input remained
  operational in both modes.
- Other device IRQs, x2APIC/SMP, physical NMI/machine-check validation, and
  exception recovery remain incomplete.
- At the time of this Phase 2 record, full ANSI support and shell
  consumption/execution of submitted TTY lines remained separate work; see the
  current follow-up progress below.

### Phase 3 Progress: UEFI Memory Map, PMM, VMM, and HHDM - 2026-12-07
- UdinBoot now reserves a contiguous UBP/map allocation before the final
  `GetMemoryMap`/`ExitBootServices` retry loop. It converts firmware descriptors
  in place to the stable 40-byte UBP `MemoryMapEntry` layout after boot
  services end.
- UBP defines `memory_map_offset` relative to `UdinBootInfo`; the header
  validates the entry count, entry size, alignment, checksum, and 64 KiB map
  capacity. The kernel validates every entry before consuming the map.
- Added the `udin-memory` no_std crate with a region-based physical frame
  allocator. It only allocates UEFI conventional memory, excludes physical
  frame zero, sorts and merges adjacent regions, rejects overlapping regions,
  and detects invalid/double frees. Static limits are 256 conventional
  regions and 1,024 free extents; it only returns frames below the current
  512 GiB HHDM limit. Allocation access is currently single-core and
  requires serialized access.
- The kernel initializes the allocator during boot and performs one
  allocate/free smoke check. An initial active-address-space VMM maps and
  unmaps 4 KiB pages using PMM-backed page tables, invalidates the TLB, and
  returns empty VMM-owned page-table frames to the PMM. A software ownership
  bit distinguishes VMM-created tables from boot-owned tables during cleanup.
- The kernel enables CR0.WP and enables EFER.NXE when CPUID reports support.
  QEMU verified a writable/NX mapping and a read-only/NX alias of the same
  frame, read data through both aliases, then unmapped both pages.
- Added an HHDM at `0xffff800000000000` for physical addresses below 512 GiB,
  using 1 GiB writable huge pages and NX when supported. A boot-time test
  allocates a PMM frame and verifies a write/read through the HHDM helper.
- VMM now splits 1 GiB mappings into 2 MiB leaves and 2 MiB mappings into 4 KiB
  leaves on demand, preserving physical addresses and leaf attributes.
  The HHDM smoke test changes one direct-map page to read-only/NX, verifies
  expected write-protection and instruction-fetch #PFs, then restores access
  and verifies writes. Recovery is limited to the exact expected vector, CR2,
  faulting RIP, and error code; other exceptions remain fatal.
- At UdinBoot handoff, non-kernel identity mappings are broad RWX; the kernel
  removes the first 512 GiB identity map after consuming boot data and
  switching to its guarded stack. Full region-specific MMIO/cache policy,
  general guarded stacks, heap, DMA, huge-page coalescing, and SMP-safe
  allocator access remain open.
- Added host tests for map validation/statistics and PMM allocation, freeing,
  reuse, coalescing, overlap rejection, and physical page-zero handling.

### Verified Commands and Runtime Checks
```sh
make build
make image
make test
```

For the latest memory-management update, `make build` passed and `make test`
passed all 12 unit tests (8 PMM and 4 UBP); targeted `rustfmt --check` also
passed. `make image` could not overwrite the existing
`build/udin-os.img` because it is owned by `libvirt-qemu`; the file was left
untouched. A temporary GPT/FAT32 image was assembled instead and booted with
OVMF/QEMU in both routing modes:

- Q35/APIC: 106 UBP entries, 8 conventional regions, 189 MiB conventional
  memory, and 48,426 available PMM frames after page-table setup; NXE and
  CR0.WP were enabled, expected write-protection and NX faults were recovered,
  HHDM access, 1 GiB/2 MiB splitting, and 4 KiB VMM map/access/unmap checks
  passed, and the 100-tick Local APIC timer and RTC periodic IRQ checks
  completed.
- `-cpu qemu64,-apic`: 111 UBP entries, 8 conventional regions, 189 MiB
  conventional memory, and 48,426 available PMM frames after page-table setup;
  NXE and CR0.WP were enabled, expected write-protection and NX faults were
  recovered, HHDM access, 1 GiB/2 MiB splitting, and the 4 KiB VMM check
  passed, and PIC timer and RTC checks completed.
- `-cpu qemu64,-nx`: NXE was reported unsupported; the CR0.WP fault probe and
  1 GiB/2 MiB split still passed, and boot completed through the APIC timer and
  RTC checks. The NX instruction-fault probe was correctly skipped/reported as
  unsupported.

The APIC and PIC QEMU runs verified boot, NXE/WP, recovered read-only write and
NX instruction-fetch faults, HHDM access and permission restore, 1 GiB/2 MiB
splitting, VMM map/access/unmap, timer, and RTC checks. QEMU was intentionally
stopped by the 15-second timeout after reaching the idle loop (exit status
124); required serial log assertions passed for both runs.

QEMU/OVMF checks verified normal boot-to-serial, xAPIC/IOAPIC-routed PIT IRQ0,
the PIT-calibrated local APIC timer, PS/2 IRQ1 make/break scancodes, PS/2 IRQ12
mouse movement/button packets, COM1 IRQ4 receive, and four RTC periodic IRQ8
events in APIC and PIC modes. Separate controlled exception tests, QEMU monitor
NMI/MCE injections, and prior software deliveries to vectors 2 and 18 validated
the exception dispatch paths. `make test` now runs behavioral UBP and PMM unit
tests; these host tests complement, rather than replace, QEMU verification.

### Phase 3 Progress: Higher-Half, Permission Policy, and PMM Reclamation - 2026-12-08
- The kernel now links at `0xffffffff80000000`; ELF `PT_LOAD` segments retain
  their low physical load addresses. UdinBoot validates segment bounds,
  canonical VMA, overlap, executable entry membership, and W^X before loading.
- Boot page tables map `.text` RX, `.rodata` R, and `.data`/`.bss` RW/NX when
  supported. Kernel physical identity aliases receive matching leaf
  permissions. NXE is activated only after `ExitBootServices`; the broad
  non-kernel identity map and inherited boot stack remain active.
- The PMM now accounts for UEFI memory types and reclaims Boot Services
  Code/Data only after `ExitBootServices` and only without the runtime
  attribute. Loader, ACPI reclaim/NVS, runtime, MMIO, reserved types, frame
  zero, and pages beyond 512 GiB remain unavailable. Overlapping map
  descriptors are rejected.
- VMM mapping rejects existing 4 KiB/2 MiB/1 GiB mappings before mutating page
  tables. Required page-table frames are allocated before linking; a partial
  allocation failure frees every temporary frame. Boot checks also verify a
  duplicate map leaves the original mapping intact and restores PMM counts.
- The VMM now tracks up to 64 explicitly reserved guard pages. Reservations
  require a canonical, unmapped 4 KiB page, and mapping an address reserved as
  a guard fails before page-table allocation or mutation. QEMU verifies a
  write fault with the non-present supervisor error bits (`P=0`, `W=1`,
  `U/S=0`) and checks that the rejected mapping leaves the PMM count unchanged.
  Reserving an already-mapped page is rejected and restores the original
  mapping and PMM count. Stack allocations do not yet consume guards
  automatically.
- `cargo test -p udin-ubp -p udin-memory` passed 19 host tests (15 PMM, 4 UBP);
  `make build`, `make image`, and `readelf -lW build/esp/udin-kernel.elf`
  passed. The ELF reports entry `0xffffffff80000000` and three page-aligned
  load segments with RX, R, and RW flags.
- QEMU/OVMF Q35 APIC boot reached idle: serial reported the high entry,
  `NXE: enabled`, read-only `.text`/`.rodata`, writable `.data`, `.data NX`,
  allocation rollback, collision rollback, HHDM/VMM checks, 100 Local APIC
  timer ticks, and four RTC periodic ticks. The guard-page fault and protected
  mapping attempt passed. The PMM reported 59,771 available frames after setup
  and reclaimed 11,356 Boot Services frames in this run.
- QEMU/OVMF with `-cpu qemu64,-apic,-nx` reached idle through PIC: higher-half
  and read/write permission probes passed, NX was reported unsupported, and
  PIC timer/RTC checks completed. It reported 59,771 available frames and
  reclaimed 11,358 Boot Services frames. The QEMU processes were intentionally
  stopped after reaching idle (timeout status 124).

## Continuation Gate
APIC/IOAPIC routing for PIT, PS/2 keyboard/mouse, COM1, and RTC is verified, and
the PIC fallback remains available. MADT NMI inputs are configured and QEMU
NMI/MCE injection reaches their IST handlers; physical-hardware validation,
additional devices, SMP, and exception recovery remain open.
Do not restart UEFI boot, fixed-address ELF loading, GPT/FAT32, or COM1 work
unless a regression is observed.

The final UEFI memory map, single-core PMM, initial 4 KiB VMM, on-demand
1 GiB/2 MiB splitting, a 512 GiB HHDM, and explicit guard-page reservations
are now boot-tested. GOP metadata handoff, a safe UC default with capability-
gated WC selection, and a static framebuffer splash are implemented and
verified in QEMU/OVMF with APIC/NX and PIC/no-NX. Assigned PCI memory BARs on
segment 0 default to UC; WC is gated by BAR prefetchability, full UEFI
capability coverage, and PAT support. Phase 3 remains open: add
MMIO/cache coverage for other reserved/device ranges before introducing a heap.
The bootstrap stack and TSS RSP0/IST1-5 now
use guarded PMM stacks; future task stacks still need a general allocator. Physical NMI/MCE validation, SMP, exception recovery, and user-mode
isolation remain separate open work.

### Phase 3 Progress: Initial MMIO Cache Policy - 2026-12-08
- The kernel establishes PAT index 3 as UC while retaining the active PAT index
  0 as WB. If PAT is unavailable, the implementation uses the legacy PCD/PWT
  encoding; this fallback is implemented but not independently hardware-tested.
- UEFI `EfiMemoryMappedIO` descriptors and MADT local-APIC/IOAPIC register
  pages are marked UC and NX where supported in both identity and HHDM aliases.
  Mapping updates split huge pages only at partial-range boundaries; both
  aliases are pre-split before cache flags are changed so allocation failure
  cannot leave their cache attributes inconsistent. WBINVD and CR3 reloads
  bracket the cache-type update.
- The APIC path verifies the UC PTE attributes at both endpoints of each
  register range before the first MMIO access and reports
  `Local APIC/IOAPIC MMIO UC aliases verified`.
- `make test` passed 20 host tests, including the PMM check that rejects
  MMIO ranges overlapping managed RAM; `cargo fmt --all -- --check`,
  `make build`, and `make image` passed. QEMU/OVMF Q35 APIC/NX boot and
  `-cpu qemu64,-apic,-nx` PIC fallback both reached idle. The APIC path verified
  MMIO UC aliases, and both paths retained the timer/RTC checks. The PMM
  reported 59,770 available frames after the new page-table splits; 11,356
  Boot Services frames were reclaimed in the APIC run and 11,358 in PIC.
- GOP discovery now validates the current mode's RGB/BGR/bitmask metadata and
  transfers it through the existing UBP v1 framebuffer record. Invalid,
  unavailable, and BLT-only modes are reported unsupported without blocking
  boot. The kernel page-rounds valid ranges with checked arithmetic and marks
  both aliases UC; overlap with PMM-managed RAM or a mapping error halts boot.
  The static splash renderer uses a custom 5x7 uppercase/digit glyph set and
  clipped rectangle fills; it does not provide a terminal or input.
- `cargo fmt --all -- --check`, `make test` (25 host tests: 16 PMM, 9 UBP),
  `make build`, and `make image` passed. Headless QEMU/OVMF APIC/NX and PIC
  (`-cpu qemu64,-apic,-nx`) boots reached idle, verified the active BGR
  framebuffer (1280x800, stride 1280, base `0x80000000`, 4,096,000 bytes) and
  UC aliases, and rendered the splash. A QEMU screendump verified accent,
  background, title, and subtitle pixel values. At this initial-policy stage,
  PCI BARs and other reserved/device ranges were not yet covered. The broad
  non-kernel identity map and HHDM remain.

### Phase 3 Progress: PCI BAR UC Cache Policy - 2026-12-08
- Added `udin-pci`, a `no_std` BAR decoder with host tests for 32-bit,
  64-bit, below-1-MiB, unimplemented, reserved, malformed, and misaligned
  encodings.
- The kernel scans PCI segment 0 via configuration mechanism 1, starting at
  bus 0 and following secondary buses from PCI-to-PCI bridges. It sizes
  supported memory BARs while I/O and memory decoding are disabled, restores
  each BAR and the command register, then verifies that state was restored.
  Assigned ranges are checked, page-rounded, limited to the HHDM, and marked
  UC in identity and HHDM aliases. I/O/unassigned BARs are not mapped; invalid
  or out-of-HHDM ranges are counted as skipped. A failed in-range UC mapping
  stops boot instead of leaving a false success report.
- `cargo fmt --all -- --check`, `make test` (52 host tests), and `make image`
  passed. QEMU/OVMF Q35 APIC/NX and PIC/no-NX boots each found 5 PCI functions,
  mapped 3 memory BARs UC, skipped none, and reached the idle loop. The QEMU
  runs were stopped after their required serial checks (timeout status 124).
- This does not add PCI drivers, ECAM or nonzero PCI segments, hotplug,
  expansion-ROM BAR handling, WC policy for PCI BARs, or support for MMIO BARs
  outside the 512-GiB HHDM.

### Phase 3 Progress: Guarded Bootstrap and TSS Stacks
- Added a fixed 64-KiB execution stack backed by PMM frames at a dedicated
  canonical virtual range, with a 4-KiB guard page immediately below it.
  Stack pages are writable and NX when supported. Allocation failures unwind
  mappings, frames, and the guard reservation; cleanup failures are reported
  as boot-fatal errors.
- Replaced the active TSS RSP0 and IST1-5 targets with six separate 16-KiB
  PMM-backed stacks, each with a 4-KiB guard. The TSS fields are read back
  after installation. Static stack storage remains mapped as bootstrap
  fallback, and the inherited UEFI stack and broad identity map remain.
- Boot probes the guard with the existing expected non-present write-fault
  handler, verifies writable access to the mapped stack, and switches `RSP`
  using a small x86-64 assembly entry before entering the idle loop. A serial
  marker from that callback confirms execution continued on the new stack.
  After the TSS update, boot faults the page-fault IST guard again; successful
  recovery verifies the active page-fault handler is using its new guarded
  stack.
- `cargo fmt --all -- --check`, `make test` (52 host tests), `make build`, and
  `make image` passed. QEMU/OVMF Q35 APIC/NX and
  `-cpu qemu64,-apic,-nx` PIC/no-NX each verified the guard-fault and
  post-switch markers. QMP-injected `a`+Enter produced a submitted TTY line
  through PS/2 IRQs on the bootstrap stack in both modes. Both boots reached
  idle.
- These are fixed boot-time slots, not a general task-stack allocator. At this
  milestone the inherited UEFI stack and broad identity map remained; the
  subsequent identity-map transition is recorded below.

### Phase 3 Progress: Identity-Map Transition
- After boot info and ACPI are consumed, all page-table frame access uses the
  HHDM, APIC/IOAPIC registers use their UC HHDM aliases, and execution is on
  the PMM-backed guarded higher-half stack. The kernel clears PML4 entry 0,
  flushes global and non-global translations, and stops before mutation if
  CR4.PCIDE is enabled.
- The runtime probe verifies the PML4 entry is absent, a PMM frame's identity
  address faults with the expected non-present #PF, and its HHDM marker
  remains unchanged. A VMM map/write/read/unmap cycle then verifies page-table
  access and cleanup through HHDM. The inherited UEFI stack is inactive; its
  memory is reserved and remains available through the HHDM.
- `cargo fmt --all -- --check`, `make test` (52 host tests), `make build`, and
  `make image` passed. QEMU/OVMF Q35 256 MiB APIC/NX and
  `-cpu qemu64,-apic,-nx` PIC/no-NX both reached idle. QMP `a`+Enter submitted
  a TTY line after transition in both configurations. PCID/SMP and physical
  hardware are not covered.

### Phase 3 Progress: Typed MMIO Cache Policy
- UBP now names the UEFI cacheability attributes and checks full page-aligned
  range coverage across valid, non-overlapping descriptors. These attributes
  are treated as advertised capabilities, not as the page-table cache mode.
- PAT index 3 remains UC, index 4 is configured as WC, and index 0 remains WB.
  The framebuffer is changed from UC to WC only when its entire page-rounded
  range is covered by `EfiMemoryMappedIO` descriptors advertising WC and PAT
  is available. Prefetchable PCI BARs use the same gate; BARs start UC and a
  framebuffer overlapping a non-prefetchable BAR remains UC. Cache updates
  verify aliases, flush global and non-global TLB translations, and reject
  PCID. After identity-map removal, cache-policy changes use the HHDM alias.
- `cargo fmt --all -- --check`, `make test` (57 host tests), `make build`, and
  `make image` passed. QEMU/OVMF Q35 256 MiB APIC/NX and
  `-cpu qemu64,-apic,-nx` PIC/no-NX both reported 3 BARs UC and 0 WC, logged
  the framebuffer UC fallback, rendered the splash, and reached idle. Neither
  OVMF run selected WC, so runtime WC activation remains unverified.

### Current Follow-up Progress - 2026-12-08
- TTY submissions now reach the kernel's bounded built-in dispatcher:
  `help`, `clear`, and `mem`. This closes the earlier serial-report-only gap
  without claiming a general shell or user-space command execution.
- The terminal model now supports ANSI cursor positioning (`CSI H`/`f`),
  relative movement (`CSI A`-`D`), and absolute column/row (`CSI G`/`d`).
  Coordinates default to the first cell and clamp to visible bounds. Moving
  into a blank visible row extends the buffer without overwriting existing
  lines; writes to an addressed line preserve later history.
- UdinBoot file loading now validates bounded paths and reads, rejects invalid
  protocol handles and over-reported read lengths, closes both file and root
  handles, and releases its 16 MiB staging buffer before final memory-map
  capture. These lifecycle checks are covered by mock-firmware tests.
- QEMU stress testing exposed that `write_raw` could overrun the UART transmit
  FIFO because it wrote consecutive bytes without waiting for THR readiness.
  After successful UART initialization, raw writes now poll THR before each
  byte; early initialization-failure diagnostics remain best-effort.
- UEFI `EfiMemoryMappedIOPortSpace` (type 12) is now recognized as MMIO and
  receives the same UC/NX policy as `EfiMemoryMappedIO`; the shared memory
  accounting and allocator also classify it as reserved MMIO. Host tests cover
  classification, accounting, and exclusion from PMM. OVMF contains no type-12
  descriptor, so its type-specific page-table transition remains unverified
  at runtime.
- Added the repeatable `make qemu-test` matrix. It verifies boot-time UEFI,
  memory-protection, VMM, stack-guard, cache, PCI, framebuffer, APIC/PIC timer,
  RTC, and idle markers. QMP interactions verify COM1 RX, Shift/Caps/punctuation,
  built-in commands and error cases, backspace/Tab, the 128-byte input boundary,
  one intact overflow diagnostic under load, framebuffer clear by comparing
  screendump pixel activity, PS/2 mouse packets, and PageUp/PageDown events.
- Current validation: `cargo fmt --all -- --check`, `make test` (92 host tests),
  and `make qemu-test` passed. Both APIC/NX and PIC/no-NX profiles completed all
  checks and were shut down cleanly through QMP. Host tests cover ANSI
  sequences, including cursor addressing; QMP cannot inject arbitrary ANSI
  output into the kernel console. Extended ANSI colors, physical NMI/MCE
  validation, untriggered firmware cache paths, a general shell, and
  user-space execution remain incomplete.

### Current Follow-up Progress - 2026-12-09
- Classified UEFI `EfiPalCode` (type 13) as firmware-reserved processor code.
  It remains unavailable to PMM and uses WB only when the complete descriptor
  advertises WB capability; otherwise its active aliases are configured UC.
  This does not execute PAL code or make the mapping executable.
- Added host coverage for type recognition, cache-capability selection, and
  PMM exclusion. OVMF supplies no type-13 descriptor, so the actual cache
  transition remains unverified at runtime.
- Validation: `cargo fmt --all -- --check`, `make test` (94 host tests), and
  `make qemu-test` passed for APIC/NX and PIC/no-NX.
- Added a common saturating PIT IRQ0 tick counter and millisecond conversion;
  the new no-argument `uptime` built-in reports this coarse monotonic time.
  QEMU waits for 100 ticks and verifies two increasing uptime samples in both
  APIC/NX and PIC/no-NX modes. The source is nominally 100 Hz with about 10 ms
  resolution, not high-resolution or wall-clock time.
- Validation after the timer change: `cargo fmt --all -- --check`, `make test`
  (94 host tests), and `make qemu-test` passed for APIC/NX and PIC/no-NX.
