# SMP and AP Startup

## Verified baseline

- TCG `-smp 4` and `-smp 8` reach all MADT processors, publish AP online
  state, verify cross-CPU IPI delivery, and run bounded allocator stress.
- KVM `-smp 1`, `-smp 4`, and `-smp 8` reach kernel idle and timer probes;
  KVM multi-vCPU runs also pass AP startup, cross-CPU IPI, and allocator stress.
- `make test` and `cargo fmt --all -- --check` pass.
- `make qemu-test` passes the single-vCPU APIC/NX, TCG 4/8-vCPU, and PIC/no-NX
  matrix, including framebuffer and terminal input/screendump assertions.

## KVM multi-vCPU status

The KVM `-smp 4` stall was at the protected-to-long-mode far jump. QEMU monitor
state showed the AP at that instruction with paging and `CR0.WP` enabled. The
64-bit code descriptor's Accessed bit was clear, while the copied trampoline
and its GDT were mapped read-only; the CPU's descriptor update therefore
faulted. The long-mode code descriptor now has Accessed pre-set. A second
multi-vCPU race was also fixed by waiting for each AP-to-BSP IPI acknowledgement
before starting the next AP, preventing same-vector LAPIC pending-bit
coalescing when KVM runs APs quickly.

INIT assert/deassert are targeted to each MADT APIC ID. INIT delays and the
inter-SIPI interval use bounded PIT Channel 2 polling rather than waiting on
IRQ0. Startup still publishes parameters before SIPI, keeps the page-table
root below 4 GiB, sends two SIPIs, and does not poll ICR after SIPI.

Verified on this host: KVM `-smp 1`, `-smp 4`, and `-smp 8` reached idle and
timer probes; KVM 4/8 also completed AP startup, cross-CPU IPI checks, VMM
mutation-gate checks, and 32 allocator/stack stress cycles per AP. The host
warns that KVM recommends at most four vCPUs, but the eight-vCPU run passed.
`make test`, formatting, and the complete `make qemu-test` matrix passed.

## Interactive launcher policy

`make run` and `make run-gui` automatically use KVM with `-cpu host` when
`/dev/kvm` is accessible, for the configured `QEMU_SMP` value. They fall back
to TCG when KVM is unavailable. Set `QEMU_ACCEL=` to force TCG or
`QEMU_ACCEL=-enable-kvm` to select KVM explicitly. Interactive targets pass
`-no-reboot -no-shutdown` so reset behavior is observable.
