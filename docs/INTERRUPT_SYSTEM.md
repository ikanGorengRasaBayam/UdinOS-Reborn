# Interrupt System

## Current Status
- UdinBoot prepares its own GDT while UEFI services are available, then loads
  it only after `ExitBootServices`.
- Interrupts stay disabled at handoff until interrupt routing and all enabled
  handlers are initialized; only then does the idle loop enable IRQ delivery.
- The kernel installs interrupt gates (`0x8e`) for vectors 0-31.
- Legacy PIC vectors 32-47 and xAPIC vectors 64-71 and 255 are installed.
- With xAPIC support and a valid ACPI MADT, IRQ0 (PIT), IRQ1 (PS/2), IRQ4
  (COM1), IRQ8 (RTC), and IRQ12 (PS/2 mouse) are routed through the IOAPIC to
  the bootstrap processor. All other IOAPIC inputs and both 8259 PICs remain
  masked; IMCR routes external interrupts to APIC. PIT channel 0 runs at
  approximately 100 Hz.
- ACPI RSDP, root table, and MADT checksums and entry bounds are validated.
  Enabled/online-capable xAPIC processor entries must have unique UIDs and APIC
  IDs; reserved flags are rejected and the running BSP must be listed enabled.
  ISA interrupt-source overrides determine GSI, polarity, and trigger mode.
  Unsupported or invalid APIC configurations are reported and fall back to the
  remapped PIC/PIT path; x2APIC is not yet supported.
- The PS/2 controller is configured with IRQ1 disabled during setup, Set 1
  scan-code translation is enabled and verified, and its scan-enable response
  is consumed before enabling the interrupt source. Initialization failure is
  reported and leaves IRQ1 masked.
- The auxiliary PS/2 port is reset and its data-reporting response is consumed
  with IRQ12 disabled. After routing is configured, IRQ12 is enabled; mouse
  bytes are buffered and assembled into synchronized three-byte packets outside
  interrupt context. Mouse setup failure leaves IRQ12 masked.
- Local APIC LINT0/LINT1 NMI inputs are configured from applicable MADT local
  APIC NMI entries; unconfigured inputs remain masked.
- The local APIC timer is calibrated against 100 PIT intervals, then runs
  periodically at approximately 100 Hz. PIT IRQ0 remains active as its
  calibration reference and a fallback clock source. Every PIT IRQ0 increments
  the same saturating monotonic counter in APIC and PIC mode. The `uptime`
  built-in converts this count to milliseconds using the programmed PIT divisor
  and nominal 1,193,182 Hz input clock; its resolution is approximately 10 ms,
  not high-resolution or wall-clock time. QEMU verifies the counter and
  increasing uptime samples in both routing modes. `monotonic_snapshot()`
  samples the tick counter once and derives milliseconds from that same sample,
  keeping the displayed tick/time pair coherent.
- xAPIC vector 70 is reserved for a fixed-delivery self-IPI boot probe. Vector
  71 handles fixed-delivery cross-CPU IPIs; both handlers count deliveries and
  acknowledge them with local-APIC EOI. ICR busy polling is bounded.
- The bootstrap processor has a 64-byte-aligned CPU-local record selected
  through `IA32_GS_BASE`, with logical ID 0 and its APIC ID when local APIC
  routing is active. The GS accessor validates the pointer against a fixed
  256-entry array and verifies the self-pointer and online state. Boot also
  tests rejection of unaligned and out-of-range pointers. In the four- and
  eight-vCPU profiles, APs install their own GS records before becoming online.

## AP Startup and Cross-CPU IPI - 2026-12-09
- APs are started sequentially with xAPIC INIT assert/deassert and SIPI. A
  copied trampoline resides in one executable identity-mapped physical page
  below 1 MiB; it switches to long mode with a copied active PML4 below 4 GiB.
  Startup occurs after the BSP has removed its broad identity map.
- Each AP receives six guarded stack slots, a private GDT/TSS, the shared IDT,
  its local APIC configuration, and a CPU-local GS record. It is marked online
  only after identity and initialization checks succeed, then remains parked
  with interrupts enabled and `hlt`.
- QEMU `-smp 4` and `-smp 8` verify all three and seven APs online,
  respectively, AP-to-BSP acknowledgements, and one unicast BSP-to-AP vector-71
  delivery per AP. The low trampoline frame is reserved before allocating AP
  stacks, which is required to preserve SIPI memory at the maximum topology.
  Single-vCPU and PIC/no-NX profiles verify explicit AP-startup skips. This does
  not enable scheduling, shared-work execution, or general SMP guarantees; the
  platform limit is eight CPUs and x2APIC is unsupported.
- `InterruptSpinLock<T>` disables local maskable interrupts before acquiring
  its atomic lock and restores the saved IF state when its RAII guard drops.
  The guard is non-`Send` so it cannot be dropped on a different CPU. The lock
  is non-reentrant; NMI and machine-check handlers must not acquire it because
  `cli` does not mask those events. It is currently a primitive/self-test, not
  yet the synchronization contract for PMM, console, or interrupt-owned state.
- COM1 receive IRQ4 is enabled only after routing is established. Its handler
  drains UART status/data before EOI and places received bytes into a bounded
  SPSC ring; the idle loop reports bytes and any ring/line errors.
- RTC periodic IRQ8 is configured for 2 Hz only after routing is ready. Alarm
  and update interrupts remain disabled; the handler reads status register C
  before EOI and reports after four periodic ticks. Failed RTC setup leaves
  IRQ8 masked.
- IRQ stubs save/restore GPRs and return with `iretq`. Keyboard IRQ1 and mouse
  IRQ12 drain the 8042 output buffer before PIC/APIC EOI. Keyboard IRQ1 places
  raw bytes in a bounded SPSC ring; the idle loop decodes Set 1 make/break,
  E0 navigation, Pause, modifiers, Caps/Num Lock, and a US ASCII keymap, then
  reports key events on serial and forwards translated text to the framebuffer
  console outside interrupt context. Ring overflow is counted, reported, and
  resets decoder state. Mouse packets are assembled and reported from the idle
  loop. The APIC spurious-vector handler returns without EOI. The idle loop uses
  `sti; hlt`; unexpected IRQs are fatal.
- The kernel loads its own GDT and a 64-bit TSS with RSP0 plus IST stacks for
  double fault, NMI, machine check, general protection, and page fault. Before
  interrupt routing is enabled, the TSS pointers are retargeted from static
  bootstrap storage to PMM-backed 16-KiB stacks with lower guard pages. Boot
  verifies all mappings and guards, then faults the active page-fault IST guard
  to confirm that the new IST stack handles #PF.
- Assembly stubs normalize CPU error-code/no-error-code frames, save GPRs, align
  the stack for the Rust ABI, and call the Rust dispatcher.
- The dispatcher prints the vector, error code, `CR2`, saved `RIP`, GPRs, and
  frame stack address for unexpected exceptions, then halts. During the boot
  permission smoke test only, it resumes a #PF when vector, `CR2`, faulting
  `RIP`, and error-code bits match the armed probe exactly.
- Recoverable exception return and device IRQ handlers beyond the PS/2
  keyboard/mouse, COM1 UART, and RTC periodic interrupt are not implemented.

## Verified Gate - 2026-12-07
The earlier `INT3` -> `#GP` (`0x1a`) failure had two related handoff causes:

1. UEFI `AllocatePages` type `1` means `AllocateMaxAddress`, not exact-address
   allocation. That could place a non-relocatable `ET_EXEC` kernel away from its
   linked addresses. UdinBoot now requests `AllocateAddress` at the page-aligned
   ELF load base, checks the returned address, and requires identity-mapped
   `PT_LOAD` addresses.
2. UEFI interrupts could arrive after the boot GDT was loaded while the firmware
   IDT was still active. The GDT is now activated only after `ExitBootServices`,
   with interrupts disabled before descriptor/page-table handoff.

Verification:
- `make build` and `make image` succeed.
- A controlled OVMF `INT3` test reached the vector-3 assembly stub and printed
  `CPU exception: 3 error=0 CR2=0x0000000000000000`.
- QEMU trace recorded vector 3 at the kernel's linked address; the test halted
  as intended without a triple fault.
- The temporary `INT3` instruction was removed from normal startup.
- A normal OVMF boot still prints the Udin OS and UBP serial messages.

## TSS/IST and Error-Code Gate - 2026-12-07
Verified under OVMF using temporary fault triggers, removed after testing:
- `#GP` from loading an out-of-range GDT selector dispatched as vector 13 with
  error code `0x38`. The printed frame address was inside the dedicated #GP IST
  stack.
- `#PF` from reading an unmapped canonical address dispatched as vector 14 with
  error code `0` and `CR2=0x0000008000000000`. Its frame address was inside the
  dedicated page-fault IST stack.
- A controlled fault while delivering `#GP` escalated to vector 8 (`#DF`),
  printed error code `0`, and used the dedicated double-fault IST stack without
  triple fault.
- Software deliveries to vectors 2 and 18 exercised the NMI and machine-check
  IST gates and no-error-code frame path. These do not simulate hardware NMI or
  machine-check signaling.
- QEMU reported `TR=0x28` with the kernel TSS base and no double/triple fault.
- The Rust dispatcher printed saved GPRs and `RIP`; #GP, #PF, and #DF frame
  addresses were confirmed inside their respective IST stacks.
- The remapped PIC/PIT delivered IRQ0 repeatedly under OVMF. The timer handler
  acknowledged and returned from 541 kernel-mode IRQ0 trace entries with no
  triple fault; serial confirmed `PIC timer IRQ0 delivered`.
- OVMF/QEMU monitor `sendkey a` delivered PS/2 IRQ1 make (`0x1e`) and break
  (`0x9e`) scancodes. The keyboard handler read each byte before EOI and returned
  through `iretq`; no setup ACK (`0xfa`), exception, or unhandled IRQ was logged.

## Controlled Page-Fault Recovery - 2026-12-07
- The boot memory test writes to a read-only HHDM page and attempts instruction
  fetch from an NX page when NX is supported.
- Recovery requires vector 14, the expected `CR2`, faulting `RIP`, and matching
  page-fault error-code bits. The dispatcher redirects `RIP` to a probe-specific
  resume label and returns with `iretq` on the page-fault IST stack.
- QEMU APIC and PIC boots verified the CR0.WP write fault and NX instruction
  fetch fault. All unexpected exceptions remain fatal; this is not a general
  exception recovery or user-mode isolation policy.

## APIC/IOAPIC Routing - 2026-12-07
- OVMF/QEMU Q35 boot validated ACPI tables and enabled xAPIC/IOAPIC routing.
- Serial confirmed `Local APIC/IOAPIC routing enabled` and
  `IOAPIC timer IRQ0 delivered`; QEMU `info irq` showed 362 timer and 13
  keyboard GSI deliveries in the injected-key run.
- The local APIC timer calibrated from the PIT and delivered periodic vector 66
  interrupts; QEMU serial confirmed it reached 100 periodic ticks while the
  IOAPIC timer and keyboard paths remained operational.
- QEMU monitor `sendkey a` still delivered PS/2 make (`0x1e`) and break (`0x9e`)
  bytes through IRQ1 and the APIC `iretq`/EOI path, with no exception or
  unhandled interrupt.
- Sending byte `0x5a` to the QEMU COM1 socket produced
  `COM1 RX: 0x000000000000005a` through UART IRQ4. The same test passed through
  both APIC/IOAPIC and legacy PIC fallback routing.
- The QEMU RTC delivered four periodic IRQ8 events through APIC vector 68 and
  legacy PIC vector 40. The RTC status register was acknowledged before EOI;
  both runs also completed the local/PIC timer checks without an exception or
  unhandled interrupt.
- Boot-time lock verification completed 32 acquisitions with IF initially
  clear and 32 with IF initially set in both APIC/NX and PIC/no-NX profiles.
  Each guard observed IF clear; drop restored the prior state, and the protected
  counter reached 64. This is a single-core behavioral check, not an SMP
  contention or NMI/MCE safety test.
- QEMU monitor mouse movement and button events produced complete three-byte
  PS/2 packets through IRQ12 in both APIC/IOAPIC and legacy PIC boots. Injected
  keyboard make/break scancodes (`0x1e`/`0x9e`) still arrived in both modes.
- Applicable MADT local APIC NMI routes are installed on the matching LINT
  inputs.
- QEMU monitor `nmi` reached vector 2 with `frame_rsp=0x11ff60`, inside IST2
  (`NMI_STACK` at `0x11c010`, 16 KiB). QEMU `mce 0 0 0xa000000000000000 0x5 0 0`
  reached vector 18 with `frame_rsp=0x117f60`, inside IST3
  (`MACHINE_CHECK_STACK` at `0x114010`, 16 KiB). Both halted as designed, with
  no triple fault. These injections validate QEMU delivery and IST frames, not
  physical NMI or machine-check sources.
- With `-cpu qemu64,-apic`, initialization explicitly selected the legacy PIC
  fallback; timer IRQ0 and the same PS/2 make/break events continued to work.

## xAPIC Self-IPI Probe - 2026-12-09
- After entering the idle loop with interrupts disabled, the APIC profile sends
  one fixed-delivery IPI to the current processor using ICR self shorthand and
  vector 70. ICR busy polling is bounded; the handler counts the delivery and
  sends local-APIC EOI. The probe reports success only for exactly one delivery
  and reports queue/delivery timeout failures explicitly.
- Two consecutive `make qemu-test` runs verified exactly one delivery on
  APIC/NX. The PIC/no-NX profile reported the probe skipped because local APIC
  routing is unavailable in both runs.
- This is a same-processor delivery test only. It does not initialize an
  application processor, route an IPI to another CPU, or verify SMP state and
  synchronization.

## Bootstrap CPU-local GS Test - 2026-12-09
- Boot initializes the BSP's 64-byte-aligned slot as logical CPU 0, records
  the APIC ID when available, marks it online, and installs it as `GS_BASE`.
- Readback through `GS:0` verifies identity and online state. Boot also supplies
  an unaligned and a one-past-end self-pointer to the accessor, confirms both
  are rejected without dereferencing them, and restores the valid pointer.
- Two consecutive `make qemu-test` runs passed on APIC/NX and PIC/no-NX. This
  exercises only the BSP slot; all secondary slots remain offline.

## MADT Processor Inventory Test - 2026-12-09
- The APIC/NX QEMU profile validates one enabled processor; a separate
  `-smp 4` profile validates four enabled MADT processor entries and confirms
  the BSP APIC ID is among them. Duplicate UIDs/APIC IDs and reserved processor
  flags fail APIC initialization rather than producing ambiguous CPU identity.
  A boot-time validator probe exercises duplicate UID/APIC ID rejection and
  enabled/online-capable/reserved flag handling.
- The initial inventory-only four-vCPU test completed normal device checks but
  did not start secondary CPUs. Later AP startup coverage is documented above.
- The PIC/no-NX fallback remains covered and does not require MADT APIC entries.

## PS/2 Keyboard Decode
- The 8042 translation bit is explicitly enabled and read back, making the
  kernel's Set 1 decoder contract explicit.
- QEMU monitor `sendkey a`, `sendkey shift-a`, `sendkey caps_lock`, and
  `sendkey up` produced correct make/break, modifier, ASCII, Caps Lock, and
  extended arrow events in both xAPIC/IOAPIC and legacy PIC fallback boots.
- Host tests cover Set 1 letter make/break/repeat, E0 navigation and right
  Control, Pause suppression, Shift/Caps punctuation and letter casing,
  Num Lock keypad text, FIFO wraparound, and explicit queue overflow.
- QEMU APIC input verified text echo, lowercase glyphs, Shift punctuation,
  backspace, and newline. A PIC fallback run injected 45 newlines and then
  text; the framebuffer screendump showed the console scrolled and remained
  writable.
- The canonical TTY now edits up to 128 bytes, maps Tab to one space, and
  submits completed lines through a bounded queue. QEMU APIC/NX and PIC/no-NX
  verified backspace editing, shifted punctuation, Tab, Enter submission, and
  PageUp/PageDown navigation. Submitted lines reach the built-in `help`,
  `clear`, and `mem` dispatcher; this is not a general shell.
- The terminal parser supports SGR colors/bold/reset, CSI line/screen erase,
  cursor positioning (`H`/`f`), relative movement (`A`-`D`), and absolute
  column/row (`G`/`d`). Host tests cover cursor addressing and clamping;
  APIC/NX and PIC/no-NX screendumps previously verified ANSI-colored output.
  Extended colors remain unsupported.
- `make qemu-test` now repeats APIC/NX and PIC/no-NX boot and interactive
  checks, including COM1 RX, keyboard modifiers, TTY editing/overflow, mouse
  IRQ12, and scrollback keys. Raw UART output waits for THR readiness after
  successful initialization; the stress test confirms the TTY overflow
  diagnostic remains intact while keyboard events are logged.

## Remaining Work
- Extend the built-in command set; general command arguments, process
  management, and user-space program execution are not implemented.
- Validate MADT LINT NMI routing and NMI/MCE delivery on physical hardware.
- Add handlers for additional devices; x2APIC and general SMP execution are
  not implemented. AP startup is currently a QEMU-verified bring-up probe.
- Keep all exceptions fatal except the narrowly matched boot-time page-fault
  probes; a general exception recovery policy is not implemented.

Continuation gate: xAPIC/IOAPIC IRQ0/IRQ1/IRQ4/IRQ8/IRQ12 routing, the
PIT-calibrated LAPIC timer, MADT NMI input configuration, tested PIC fallback,
and basic xAPIC AP startup/IPI delivery are implemented. Next validate on
physical hardware and add device handlers while preserving this baseline.
General SMP execution still requires concurrency validation of shared
subsystems. Keep unhandled inputs masked and all non-probe exceptions fatal. Do not repeat the
fixed-address ELF, GDT/TSS loading, or verified exception-frame investigations
unless a regression is observed.
