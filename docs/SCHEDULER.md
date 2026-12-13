# Scheduler dan Kernel Thread

Dokumen ini mencatat milestone 6.1–6.3 dan fondasi 7.1: kernel thread, context
switch x86-64, timer preemption, sleep/wakeup, lifecycle process, dan address
space user awal pada BSP. ELF loading dan dukungan SMP scheduler belum tersedia.

## Cakupan saat ini

- Hanya BSP yang membuat dan menjadwalkan kernel thread. AP tetap parkir pada
  `sti; hlt`; scheduler dan process table hanya dimutasi BSP, slot `percpu` AP
  tidak diikutkan dalam runqueue.
- Thread menjalankan fungsi Rust `fn()` tanpa argumen. Thread yang selesai
  otomatis masuk ke `exit_current_thread()` dan tidak kembali ke pemanggil.
- Scheduler berpindah karena `yield_now()`, blokir, exit, atau kuantum timer.
  `sleep_ms()` dan `WaitQueue` menyediakan blokir dasar. Thread dimiliki oleh
  kernel process PID 0, process kernel sementara, atau process user UdinSys.
  Belum ada migrasi thread/penjadwalan AP, loader ELF, syscall SYSRET, atau
  panic recovery saat berada dalam critical section.
- `ThreadState::Blocked` dipakai untuk thread tidur atau menunggu wait queue.
  Belum ada API wakeup untuk predicate/event umum di luar `WaitQueue`.

## Data dan kepemilikan

`ThreadControlBlock` menyimpan `ThreadId`/lifecycle, stack ber-guard, saved RSP,
entry function, `ProcessId` pemilik, penanda idle, exit code, kuantum, serta
alasan blokir. `ProcessControlBlock` menyimpan process ID generasional,
lifecycle/exit code, dan keanggotaan `ThreadId` bounded. `ProcessEntry` memiliki
`AddressSpace::Kernel` untuk process kernel atau `AddressSpace::User` yang
memiliki PML4 privat dan daftar frame halaman user. Process/thread table dan
queue wait/join bounded berada di bawah scheduler lock BSP. State, pool ID
generasional, FIFO runqueue, time-slice, deadline queue, wait queue, dan model
process host-testable berada dalam crate
`no_std`
[`udin-scheduler`](../shared/scheduler/src/lib.rs).

Pool process menyediakan 16 slot; process pertama, slot/PID 0, adalah kernel
process permanen dan tidak dapat di-join/reap. Pool TCB menyediakan 64 slot dan
idle thread memakai satu slot. Kapasitas thread efektif juga dibatasi allocator
stack ber-guard yang digunakan stack bootstrap, TSS/IST, dan AP. Setiap kernel
thread meminta stack dinamis 16 halaman (64 KiB pada page 4 KiB) dengan guard
page. Stack terikat pada CPU pemiliknya; release lintas CPU ditolak.

PID 0 dan process kernel meminjam root kernel aktif yang tidak pernah dibebaskan
oleh process reaper. Process user mendapat root PML4 privat yang menyalin entri
higher-half `256..511` sebagai supervisor-only; lower-half kosong pada awalnya.
Pemetaan user menandai bit `USER` pada seluruh level tabel dan hanya dapat
dimutasi lewat jalur khusus BSP untuk root privat. Setiap leaf frame dicatat
sebelum dipublikasikan, tabel kosong `PTE_OWNED_TABLE` direbut kembali saat
unmap, lalu root dilepas setelah semua thread berhenti dan CR3 sudah berpindah.
Panic/setup failure tidak boleh menjatuhkan proses sambil scheduler lock masih
dipegang.

Per-CPU GS menyimpan ID thread aktif/idle serta stack syscall. `TSS.RSP0` dan
stack syscall CPU aktif diperbarui ke puncak stack thread tujuan sebelum
perpindahan konteks, sehingga interrupt dari Ring 3 dan `SYSCALL` mendarat pada
stack kernel thread yang benar.

## Fondasi Ring 3 dan syscall

UdinSys v1 menggunakan `RAX` untuk nomor syscall, `RDI, RSI, RDX, R10, R8, R9`
untuk argumen, dan `RAX` untuk hasil. `IA32_EFER.SCE`, `STAR`, `LSTAR`, dan
`FMASK` dikonfigurasi pada BSP. Entry `SYSCALL` menukar GS, menyimpan RSP user
dan berpindah ke stack per-CPU; return memakai `IRETQ` dengan frame yang
dibangun kernel. IRQ/exception dari Ring 3 juga menukar GS berdasarkan CPL.
`GETPID`, `WRITE`, `YIELD`, `SLEEP_MS`, `EXIT`, `MMAP`, `MUNMAP`, `PIPE`,
`READ`, `CLOSE`, `WAITPID`, `OPEN`, `LSEEK`, `MKDIR`, `UNLINK`, dan `STAT`
aktif. Pointer divalidasi per halaman dan
disalin melalui HHDM. Return syscall murni memakai `SYSRETQ`; `IRETQ`
dipertahankan untuk entry awal dan context dari interrupt/preemption.
Exception CPL 3 (`#PF`, `#GP`, `#UD`, `#DE`) tidak lagi fatal: scheduler
mengakhiri thread/proses dengan exit code ABI yang terdokumentasi dan melakukan
reap normal.

Pemetaan user memakai frame PMM yang di-zero sebelum dipasang. Probe masuk
Ring 3 lewat `IRETQ` dari ELF valid, memanggil `GETPID`/`WRITE`/`EXIT`, lalu
menjalankan ELF negatif untuk validasi pointer dan fault isolation; coordinator
join menunggu teardown selesai. NX diterapkan ke segmen dan stack jika CPU
mendukung, sedangkan profil no-NX melaporkan ketidakmampuan hardware menegakkan
larangan eksekusi.

## Context switch dan preemption

Puncak stack baru disejajarkan 16-byte. Frame awal diletakkan pada `top - 72`
dengan susunan alamat dari RSP: `R15, R14, R13, R12, RBX, RBP, RFLAGS`, lalu
return address ke trampoline; trap sintetis ditempatkan tepat di bawah puncak.
Alamat frame bukan kelipatan 16, tetapi puncak stack tetap aligned dan setelah
urutan `pop`/`ret` awal trampoline menerima `RSP % 16 == 8`, sesuai System V
AMD64 function-entry ABI. RFLAGS awal hanya menyertakan bit reserved bit 1;
trampoline menjalankan `STI` sebelum memanggil entry.

[`context_switch.rs`](../kernel/src/arch/context_switch.rs) menyimpan dan
memulihkan RFLAGS, RBP, RBX, serta R12–R15 menggunakan assembly x86-64.
Kuantum BSP adalah lima PIT ticks (sekitar 50 ms). PIT IRQ0 menjadi satu-satunya
sumber tick scheduler pada mode PIC maupun APIC: PIC meng-ack IRQ sebelum
callback; jalur IOAPIC mengirim LAPIC EOI sebelum callback. LAPIC timer vector
66 tetap untuk jalur timer/diagnostik yang sudah ada dan tidak dihitung sebagai
tick scheduler kedua.

IRQ stub menyimpan register lengkap pada stack thread sebelum memanggil
dispatcher. Setelah EOI, handler timer menandai `need_resched`, memperbarui
kuantum, dan membangunkan sleeper yang deadline-nya tercapai. Bila aman,
scheduler berpindah dari call stack handler itu; ketika thread dipilih kembali,
handler melanjutkan epilog dan `iretq` memulihkan konteks interrupt asli.

`InterruptSpinLock` mematikan IF dan menghitung lock-depth per CPU, termasuk
lock rank 0. Hook preemption hanya berjalan setelah EOI dan memeriksa IF mati,
depth nol, dan rank aktif nol sebelum mengambil scheduler lock. Jika pemeriksaan
gagal, `need_resched` tertunda sampai tick aman berikutnya. Scheduler lock dan
semua lock lain dilepas sebelum context switch atau pelepasan stack. Lock
ranked mengikuti `KStack -> VFS -> TTY -> Heap -> VMM -> PMM`; dispatcher
melepaskan scheduler lock sebelum memasuki VFS.

## Sleep, wait queue, dan reaping

`sleep_ms(ms)` menghitung deadline saturating dari
`time::monotonic_snapshot().milliseconds`; nilai nol menjadi yield. Deadline
disimpan terurut. Pada tick pertama dengan waktu mencapai deadline, sleeper
berpindah `Blocked -> Ready` di depan runqueue (dengan urutan deadline tetap)
agar tidak menunggu kuantum lain sebelum jalan. Resolusi sumber waktunya tetap
sekitar 10 ms, bukan timer high-resolution.

`WaitQueue::wait()` mencatat waiter dan mentransisikan thread ke `Blocked`
dengan IF dimatikan sebelum lock dilepas dan context switch dilakukan.
`wake_one()` dan `wake_all()` mentransisikan waiter ke `Ready`. Lock wait queue
selalu diambil sebelum scheduler lock; keduanya dilepas sebelum switch.
Pemanggil tetap harus menyinkronkan predicate/event dengan wakeup agar pola
check-then-wait tidak kehilangan event.

Idle thread dipastikan tersedia sebagai fallback setiap kali thread keluar atau
terblokir. Thread terminated direap setelah stack-nya tidak aktif; TCB/slot
dilepas di luar scheduler lock, lalu Drop `KernelStack` melepas stack ber-guard.
Kegagalan invariant atau pelepasan stack dilaporkan melalui serial dan
fail-stop.

## Process lifecycle, join, dan panic

Process berjalan melalui `Alive -> Exiting -> Zombie -> Terminated`. Setiap TCB
tetap terdaftar sebagai anggota sampai TCB yang sudah terminated di-reap dan
stack-nya dilepas. Thread normal memberi exit code 0; controlled abort memberi
code yang diminta. Process menyimpan exit code thread non-zero pertama, jika
ada; selain itu code process adalah 0. Setelah anggota terakhir dibersihkan,
process menjadi Zombie. Satu joiner dapat menunggu; `join_process()` memblokir
hingga Zombie, mengembalikan exit code, lalu menandai Terminated dan melepas
slot process generasional. Self-join, join ke PID 0, dan join kedua ditolak.

`exit_current_thread()` menggunakan alur yang sama dengan exit code 0.
`abort_current_thread(code)` dan panic handler hanya dapat mematikan thread BSP
yang sedang berjalan ketika IF aktif dan lock-depth/rank aktif nol. Panic
`no_std` tetap dikonfigurasi `panic=abort`: handler tidak melakukan unwinding,
melainkan mencatat code non-zero dan menyerahkan stack kepada scheduler untuk
reaping. Panic saat IF mati, ketika lock aktif, pada idle thread, atau sebelum
scheduler/thread aktif tetap fail-stop; tidak ada klaim pemulihan dari state
kernel yang mungkin sudah inkonsisten.

Thread yang sedang berjalan tidak lagi terdaftar dalam runqueue, deadline queue,
atau wait queue: wakeup mengeluarkannya dari queue sebelum state menjadi Ready,
dan pemilihan thread membersihkan alasan blokir. Exit juga membersihkan
keanggotaan queue yang masih dapat direferensikan scheduler (runqueue, deadline,
dan process join queue). Remote kill terhadap thread Blocked serta process-wide
kill belum didukung; thread Blocked tidak dapat menjalankan exit/panic handler
sendiri.

### Kontrak Milestone 7.2-7.3 dan SMP

Milestone 7.2 memuat ELF64 `ET_EXEC` ke root privat, menetapkan permission
`R/RX/RW+NX`, menulis `.bss`, dan membuat stack guard. Target user disimpan
dalam TCB sebagai entry user sehingga trampoline menjalankan `IRETQ` tanpa
memakai alamat kernel sebagai entry. Gagal map/isi/stack memanggil rollback
address-space; fault Ring 3 mengikuti jalur exit yang sama. Scheduler/process
table tetap BSP-only sampai protokol AP ownership, reschedule IPI, dan TLB
shootdown lintas-CPU dirancang serta diuji.

Setiap process memiliki tabel descriptor 16 slot. Pipe kernel 4096-byte
memakai WaitQueue read/write dan lifecycle refcount reader/writer. Proses
yang exit menutup seluruh descriptor sebelum address-space teardown; writer
atau reader terakhir membangunkan peer. `WAITPID` memakai join process yang
sudah ada dan menulis status melalui validated writable user pointer.

## Verifikasi

- `make test`: 162 host tests lulus, termasuk proses/thread ownership,
  exit-code/lifecycle, process ID stale-handle, serta 128 siklus create/reap
  dengan semua slot model kembali tersedia, dan tes ABI/rentang user/
  metadata address-space, validator ELF, VMA, descriptor, pipe, dan rollback
  OOM.
- `cargo fmt --all -- --check` dan `make kernel`: lulus.
- `make qemu-test`: lulus pada single-vCPU APIC/NX, APIC `-smp 4`, APIC
  `-smp 8`, PIC/no-NX, serta KVM `-smp 4` jika `/dev/kvm` dapat diakses.
  Probe 7.3 memuat ELF valid/negatif, menjalankan anonymous mmap/munmap dan
  post-unmap fault, lalu menghubungkan dua process melalui pipe/read/write dan
  waitpid. Teardown PML4/frame, descriptor, pipe, dan pengembalian
  PMM/heap/stack/process slot ke baseline diverifikasi.
  Probe 6.2 menjalankan dua thread CPU-bound tanpa `yield_now()` selama 30 PIT
  ticks, sleeper 120 ms, dan waiter `wake_one()`/`wake_all()`. Probe 6.3
  mengulang empat siklus yang masing-masing membuat dua process dan beberapa
  thread: CPU-bound/preemptive, sleep, panic hook terkontrol, exit code, join,
  serta reap. Seluruh TCB/process/stack/heap harus kembali persis ke baseline;
  QEMU juga mengonfirmasi tepat empat panic probe yang ditangani, bukan panic
  kernel yang tak terduga.
- Matriks QEMU tetap menguji keyboard/TTY, clear dan piksel framebuffer, input
  penuh di bawah serial load, PageUp/PageDown, IRQ mouse, serta boot APIC/PIC.

Hasil ini hanya memvalidasi konfigurasi QEMU/OVMF tersebut. Penjadwalan AP,
sleep/wakeup berbasis device, preemption multi-CPU, address-space mutation SMP,
TLB shootdown, signal delivery, dan panic recovery saat critical section belum
tersedia.
**Gate Tahap 6 dan Gate Tahap 7 terpenuhi; Milestone 7.1-7.3 telah lulus.**
