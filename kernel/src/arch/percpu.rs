use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

const IA32_GS_BASE: u32 = 0xc000_0101;
const IA32_KERNEL_GS_BASE: u32 = 0xc000_0102;
const MAX_CPU_LOCALS: usize = 256;
const NO_APIC_ID: u32 = u32::MAX;

#[repr(C, align(64))]
struct CpuLocal {
    self_pointer: AtomicU64,
    logical_id: AtomicU32,
    apic_id: AtomicU32,
    online: AtomicBool,
    current_thread_id: AtomicU64,
    idle_thread_id: AtomicU64,
    syscall_kernel_rsp: AtomicU64,
    syscall_user_rsp: AtomicU64,
}

impl CpuLocal {
    const fn empty() -> Self {
        Self {
            self_pointer: AtomicU64::new(0),
            logical_id: AtomicU32::new(0),
            apic_id: AtomicU32::new(NO_APIC_ID),
            online: AtomicBool::new(false),
            current_thread_id: AtomicU64::new(0),
            idle_thread_id: AtomicU64::new(0),
            syscall_kernel_rsp: AtomicU64::new(0),
            syscall_user_rsp: AtomicU64::new(0),
        }
    }
}

const _: () = assert!(core::mem::size_of::<CpuLocal>() == 64);
const _: () = assert!(core::mem::offset_of!(CpuLocal, self_pointer) == 0);
const _: () = assert!(core::mem::offset_of!(CpuLocal, syscall_kernel_rsp) == 40);
const _: () = assert!(core::mem::offset_of!(CpuLocal, syscall_user_rsp) == 48);

static CPU_LOCALS: [CpuLocal; MAX_CPU_LOCALS] = [const { CpuLocal::empty() }; MAX_CPU_LOCALS];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct CpuLocalInfo {
    pub(crate) logical_id: u32,
    pub(crate) apic_id: Option<u32>,
}

pub(crate) fn initialize_bootstrap(apic_id: Option<u32>) -> Result<CpuLocalInfo, &'static str> {
    let local = &CPU_LOCALS[0];
    let pointer = local as *const CpuLocal as u64;

    local.logical_id.store(0, Ordering::Relaxed);
    local
        .apic_id
        .store(apic_id.unwrap_or(NO_APIC_ID), Ordering::Relaxed);
    local.current_thread_id.store(0, Ordering::Relaxed);
    local.idle_thread_id.store(0, Ordering::Relaxed);
    local.syscall_kernel_rsp.store(0, Ordering::Relaxed);
    local.syscall_user_rsp.store(0, Ordering::Relaxed);
    local.self_pointer.store(pointer, Ordering::Relaxed);
    local.online.store(true, Ordering::Release);

    write_gs_base(pointer);

    let info = current().ok_or("GS base did not resolve to an online CPU-local record")?;
    if info.logical_id != 0 || info.apic_id != apic_id {
        return Err("bootstrap CPU-local identity readback mismatch");
    }
    if !verify_self_pointer_checks(pointer) {
        return Err("CPU-local GS self-pointer bounds check failed");
    }
    Ok(info)
}

pub(crate) fn initialize_application_processor(
    logical_id: u32,
    apic_id: u32,
) -> Result<CpuLocalInfo, &'static str> {
    if logical_id == 0 || logical_id as usize >= MAX_CPU_LOCALS || apic_id > u32::from(u8::MAX) {
        return Err("invalid application-processor CPU-local identity");
    }

    let local = &CPU_LOCALS[logical_id as usize];
    if local.online.load(Ordering::Acquire) {
        return Err("application-processor CPU-local slot is already online");
    }
    let pointer = local as *const CpuLocal as u64;
    local.logical_id.store(logical_id, Ordering::Relaxed);
    local.apic_id.store(apic_id, Ordering::Relaxed);
    local.current_thread_id.store(0, Ordering::Relaxed);
    local.idle_thread_id.store(0, Ordering::Relaxed);
    local.syscall_kernel_rsp.store(0, Ordering::Relaxed);
    local.syscall_user_rsp.store(0, Ordering::Relaxed);
    local.self_pointer.store(pointer, Ordering::Release);
    write_gs_base(pointer);
    local.online.store(true, Ordering::Release);

    let info = current().ok_or("AP GS base did not resolve to an online CPU-local record")?;
    if info.logical_id != logical_id || info.apic_id != Some(apic_id) {
        return Err("application-processor CPU-local identity readback mismatch");
    }
    Ok(info)
}

fn write_gs_base(pointer: u64) {
    // SAFETY: Runs at ring 0. The pointer is a permanently mapped CPU-local slot.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") IA32_GS_BASE,
            in("eax") pointer as u32,
            in("edx") (pointer >> 32) as u32,
            options(nostack),
        );
        core::arch::asm!(
            "wrmsr",
            in("ecx") IA32_KERNEL_GS_BASE,
            in("eax") 0u32,
            in("edx") 0u32,
            options(nostack),
        );
    }
}

pub(crate) fn set_syscall_kernel_stack_top(stack_top: u64) -> bool {
    if stack_top == 0 || stack_top & 0xf != 0 {
        return false;
    }
    let Some(local) = current_local() else {
        return false;
    };
    if !local.online.load(Ordering::Acquire) {
        return false;
    }
    local.syscall_kernel_rsp.store(stack_top, Ordering::Release);
    true
}

pub(crate) fn syscall_user_rsp() -> u64 {
    current_local()
        .map(|local| local.syscall_user_rsp.load(Ordering::Acquire))
        .unwrap_or(0)
}

pub(crate) fn set_syscall_user_rsp(stack_pointer: u64) -> bool {
    let Some(local) = current_local() else {
        return false;
    };
    if !local.online.load(Ordering::Acquire) {
        return false;
    }
    local
        .syscall_user_rsp
        .store(stack_pointer, Ordering::Release);
    true
}

pub(crate) fn current() -> Option<CpuLocalInfo> {
    let local = current_local()?;
    if !local.online.load(Ordering::Acquire) {
        return None;
    }
    let apic_id = local.apic_id.load(Ordering::Relaxed);
    Some(CpuLocalInfo {
        logical_id: local.logical_id.load(Ordering::Relaxed),
        apic_id: (apic_id != NO_APIC_ID).then_some(apic_id),
    })
}

pub(crate) fn set_scheduler_thread_ids(current: u64, idle: u64) -> bool {
    let Some(local) = current_local() else {
        return false;
    };
    if !local.online.load(Ordering::Acquire) {
        return false;
    }
    local.idle_thread_id.store(idle, Ordering::Relaxed);
    local.current_thread_id.store(current, Ordering::Release);
    true
}

pub(crate) fn set_current_thread_id(current: u64) -> bool {
    let Some(local) = current_local() else {
        return false;
    };
    if !local.online.load(Ordering::Acquire) {
        return false;
    }
    local.current_thread_id.store(current, Ordering::Release);
    true
}

pub(crate) fn current_thread_id() -> Option<u64> {
    let local = current_local()?;
    local
        .online
        .load(Ordering::Acquire)
        .then(|| local.current_thread_id.load(Ordering::Acquire))
}

pub(crate) fn idle_thread_id() -> Option<u64> {
    let local = current_local()?;
    local
        .online
        .load(Ordering::Acquire)
        .then(|| local.idle_thread_id.load(Ordering::Acquire))
}

fn current_local() -> Option<&'static CpuLocal> {
    let pointer: u64;
    // SAFETY: This reads the self pointer at GS:0; it does not modify CPU state.
    unsafe {
        core::arch::asm!(
            "mov {pointer}, gs:[0]",
            pointer = out(reg) pointer,
            options(nostack, readonly, preserves_flags),
        );
    }

    let base = CPU_LOCALS.as_ptr() as u64;
    let size = core::mem::size_of::<CpuLocal>() as u64;
    let end = base.checked_add(size * MAX_CPU_LOCALS as u64)?;
    if pointer < base || pointer >= end || (pointer - base) % size != 0 {
        return None;
    }

    // SAFETY: The GS pointer was range/alignment checked against the static array.
    let local = unsafe { &*(pointer as *const CpuLocal) };
    (local.self_pointer.load(Ordering::Acquire) == pointer).then_some(local)
}

fn verify_self_pointer_checks(pointer: u64) -> bool {
    let local = &CPU_LOCALS[0];
    local
        .self_pointer
        .store(pointer.wrapping_add(1), Ordering::Relaxed);
    let unaligned_rejected = current_local().is_none();

    let outside = pointer.checked_add((core::mem::size_of::<CpuLocal>() * MAX_CPU_LOCALS) as u64);
    let Some(outside) = outside else {
        local.self_pointer.store(pointer, Ordering::Release);
        return false;
    };
    local.self_pointer.store(outside, Ordering::Relaxed);
    let out_of_range_rejected = current_local().is_none();

    local.self_pointer.store(pointer, Ordering::Release);
    unaligned_rejected && out_of_range_rejected && current().is_some()
}
