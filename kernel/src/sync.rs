use core::cell::UnsafeCell;
use core::hint::spin_loop;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

pub(crate) const KSTACK_LOCK_RANK: u8 = 1;
pub(crate) const VFS_LOCK_RANK: u8 = 2;
pub(crate) const TTY_LOCK_RANK: u8 = 3;
pub(crate) const NET_LOCK_RANK: u8 = 4;
pub(crate) const HEAP_LOCK_RANK: u8 = 5;
pub(crate) const VMM_LOCK_RANK: u8 = 6;
pub(crate) const PMM_LOCK_RANK: u8 = 7;
const MAX_LOCK_CPUS: usize = 8;

static ACTIVE_LOCK_RANKS: [AtomicU8; MAX_LOCK_CPUS] = [const { AtomicU8::new(0) }; MAX_LOCK_CPUS];
static ACTIVE_LOCK_DEPTHS: [AtomicUsize; MAX_LOCK_CPUS] =
    [const { AtomicUsize::new(0) }; MAX_LOCK_CPUS];

/// A non-reentrant spin lock that masks local maskable interrupts while held.
///
/// Do not acquire this lock from NMI or machine-check handlers: `cli` does not
/// mask those events.
pub(crate) struct InterruptSpinLock<T> {
    locked: AtomicBool,
    value: UnsafeCell<T>,
    rank: u8,
}

// SAFETY: Access to `value` is exclusive while `locked` is set, and unlocking
// publishes writes with Release ordering to the next Acquire operation.
unsafe impl<T: Send> Sync for InterruptSpinLock<T> {}

impl<T> InterruptSpinLock<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(value),
            rank: 0,
        }
    }

    pub(crate) const fn new_ranked(value: T, rank: u8) -> Self {
        Self {
            locked: AtomicBool::new(false),
            value: UnsafeCell::new(value),
            rank,
        }
    }

    pub(crate) fn lock(&self) -> InterruptSpinLockGuard<'_, T> {
        let interrupts_were_enabled = disable_interrupts();
        let cpu = lock_cpu_index();
        let previous_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed);
        if self.rank != 0 && self.rank <= previous_rank {
            lock_order_violation();
        }
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            spin_loop();
        }
        if self.rank != 0 {
            ACTIVE_LOCK_RANKS[cpu].store(self.rank, Ordering::Relaxed);
        }
        increment_lock_depth(cpu);

        InterruptSpinLockGuard {
            lock: self,
            interrupts_were_enabled,
            cpu,
            previous_rank,
            rank_tracked: self.rank != 0,
            _not_send: PhantomData,
        }
    }

    pub(crate) fn try_lock(&self) -> Option<InterruptSpinLockGuard<'_, T>> {
        let interrupts_were_enabled = disable_interrupts();
        let cpu = lock_cpu_index();
        let previous_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed);
        if self.rank != 0 && self.rank <= previous_rank {
            lock_order_violation();
        }
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            restore_interrupts(interrupts_were_enabled);
            return None;
        }
        if self.rank != 0 {
            ACTIVE_LOCK_RANKS[cpu].store(self.rank, Ordering::Relaxed);
        }
        increment_lock_depth(cpu);

        Some(InterruptSpinLockGuard {
            lock: self,
            interrupts_were_enabled,
            cpu,
            previous_rank,
            rank_tracked: self.rank != 0,
            _not_send: PhantomData,
        })
    }
}

pub(crate) struct InterruptSpinLockGuard<'a, T> {
    lock: &'a InterruptSpinLock<T>,
    interrupts_were_enabled: bool,
    cpu: usize,
    previous_rank: u8,
    rank_tracked: bool,
    _not_send: PhantomData<*mut ()>,
}

impl<T> Deref for InterruptSpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: This guard owns the lock, so no mutable or competing reference exists.
        unsafe { &*self.lock.value.get() }
    }
}

impl<T> DerefMut for InterruptSpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: This guard owns the lock, so no other reference to the value exists.
        unsafe { &mut *self.lock.value.get() }
    }
}

impl<T> Drop for InterruptSpinLockGuard<'_, T> {
    fn drop(&mut self) {
        if self.rank_tracked {
            ACTIVE_LOCK_RANKS[self.cpu].store(self.previous_rank, Ordering::Relaxed);
        }
        self.lock.locked.store(false, Ordering::Release);
        decrement_lock_depth(self.cpu);
        restore_interrupts(self.interrupts_were_enabled);
    }
}

fn lock_cpu_index() -> usize {
    if let Some(cpu) = crate::arch::logical_cpu_id()
        .and_then(|id| usize::try_from(id).ok())
        .filter(|id| *id < MAX_LOCK_CPUS)
    {
        return cpu;
    }
    if crate::arch::multiprocessor_online() {
        crate::serial::write_raw(
            "Udin OS (Rust): lock acquisition without a valid online CPU identity\n",
        );
        crate::halt();
    }
    0
}

fn lock_order_violation() -> ! {
    crate::serial::write_raw("Udin OS (Rust): memory lock hierarchy violation\n");
    crate::halt()
}

pub(crate) fn kernel_stack_lock_held() -> bool {
    let cpu = lock_cpu_index();
    ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == KSTACK_LOCK_RANK
}

pub(crate) fn interrupt_preemption_is_safe() -> bool {
    let cpu = lock_cpu_index();
    let flags: u64;
    // SAFETY: Reading RFLAGS does not change processor state.
    unsafe { core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(nomem, nostack)) };
    flags & (1 << 9) == 0
        && ACTIVE_LOCK_DEPTHS[cpu].load(Ordering::Acquire) == 0
        && ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == 0
}

pub(crate) fn controlled_thread_abort_is_safe() -> bool {
    let cpu = lock_cpu_index();
    let flags: u64;
    // SAFETY: Reading RFLAGS does not change processor state.
    unsafe { core::arch::asm!("pushfq", "pop {}", out(reg) flags, options(nomem, nostack)) };
    flags & (1 << 9) != 0
        && ACTIVE_LOCK_DEPTHS[cpu].load(Ordering::Acquire) == 0
        && ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == 0
}

fn increment_lock_depth(cpu: usize) {
    if ACTIVE_LOCK_DEPTHS[cpu]
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |depth| {
            depth.checked_add(1)
        })
        .is_err()
    {
        lock_order_violation();
    }
}

fn decrement_lock_depth(cpu: usize) {
    let previous = ACTIVE_LOCK_DEPTHS[cpu].fetch_sub(1, Ordering::Relaxed);
    if previous == 0 {
        lock_order_violation();
    }
}

fn disable_interrupts() -> bool {
    let flags: u64;
    // SAFETY: RFLAGS is read and the maskable-interrupt flag is disabled; the
    // push/pop pair is balanced and does not alter the caller's stack state.
    unsafe {
        core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
    }
    flags & (1 << 9) != 0
}

fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: The balanced push/pop reads the current RFLAGS without changing it.
    unsafe {
        core::arch::asm!("pushfq", "pop {}", out(reg) flags);
    }
    flags & (1 << 9) != 0
}

fn restore_interrupts(was_enabled: bool) {
    if was_enabled {
        // SAFETY: Only restore IF when it was set before the critical section.
        unsafe {
            core::arch::asm!("sti");
        }
    }
}

pub(crate) fn verify_interrupt_spin_lock() -> bool {
    const ITERATIONS: usize = 32;
    static PROBE_LOCK: InterruptSpinLock<usize> = InterruptSpinLock::new(0);

    let interrupts_were_enabled = disable_interrupts();
    let mut disabled_path_ok = true;
    for _ in 0..ITERATIONS {
        let mut guard = PROBE_LOCK.lock();
        disabled_path_ok &= !interrupts_enabled();
        *guard += 1;
    }

    let disabled_state_restored = !interrupts_enabled();
    let disabled_try_lock_state_preserved = {
        let _guard = PROBE_LOCK.lock();
        PROBE_LOCK.try_lock().is_none() && !interrupts_enabled()
    };

    // SAFETY: The interrupt table and every unmasked handler are initialized
    // before the idle loop runs.
    unsafe {
        core::arch::asm!("sti");
    }
    let enabled_path_started = interrupts_enabled();
    let mut enabled_path_ok = true;
    for _ in 0..ITERATIONS {
        let mut guard = PROBE_LOCK.lock();
        enabled_path_ok &= !interrupts_enabled();
        *guard += 1;
    }
    let enabled_state_restored = interrupts_enabled();
    let enabled_try_lock_state_preserved = {
        let _guard = PROBE_LOCK.lock();
        PROBE_LOCK.try_lock().is_none() && !interrupts_enabled()
    };
    let enabled_state_restored_after_try = interrupts_enabled();
    let (value, interrupts_masked_for_read) = {
        let guard = PROBE_LOCK.lock();
        (*guard, !interrupts_enabled())
    };
    let enabled_state_restored_after_read = interrupts_enabled();

    let final_interrupt_state = disable_interrupts();
    restore_interrupts(interrupts_were_enabled);

    disabled_path_ok
        && disabled_state_restored
        && disabled_try_lock_state_preserved
        && enabled_path_started
        && enabled_path_ok
        && enabled_state_restored
        && enabled_try_lock_state_preserved
        && enabled_state_restored_after_try
        && interrupts_masked_for_read
        && enabled_state_restored_after_read
        && final_interrupt_state
        && value == ITERATIONS * 2
}

pub(crate) fn verify_lock_hierarchy() -> bool {
    static KSTACK: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), KSTACK_LOCK_RANK);
    static VFS: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), VFS_LOCK_RANK);
    static TTY: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), TTY_LOCK_RANK);
    static NET: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), NET_LOCK_RANK);
    static HEAP: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), HEAP_LOCK_RANK);
    static VMM: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), VMM_LOCK_RANK);
    static PMM: InterruptSpinLock<()> = InterruptSpinLock::new_ranked((), PMM_LOCK_RANK);

    let cpu = lock_cpu_index();
    let kstack = KSTACK.lock();
    let kstack_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == KSTACK_LOCK_RANK;
    let vfs = VFS.lock();
    let vfs_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == VFS_LOCK_RANK;
    let tty = TTY.lock();
    let tty_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == TTY_LOCK_RANK;
    let net = NET.lock();
    let net_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == NET_LOCK_RANK;
    let heap = HEAP.lock();
    let heap_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == HEAP_LOCK_RANK;
    let vmm = VMM.lock();
    let vmm_rank = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == VMM_LOCK_RANK;
    let pmm = PMM.lock();
    drop(pmm);
    let pmm_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == VMM_LOCK_RANK;
    drop(vmm);
    let vmm_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == HEAP_LOCK_RANK;
    drop(heap);
    let heap_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == NET_LOCK_RANK;
    drop(net);
    let net_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == TTY_LOCK_RANK;
    drop(tty);
    let tty_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == VFS_LOCK_RANK;
    drop(vfs);
    let vfs_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == KSTACK_LOCK_RANK;
    drop(kstack);
    let all_unwound = ACTIVE_LOCK_RANKS[cpu].load(Ordering::Relaxed) == 0;
    kstack_rank
        && vfs_rank
        && tty_rank
        && net_rank
        && heap_rank
        && vmm_rank
        && pmm_unwound
        && vmm_unwound
        && heap_unwound
        && net_unwound
        && tty_unwound
        && vfs_unwound
        && all_unwound
}
