// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::arch;
use crate::memory::address_space::AddressSpace;
use crate::memory::stack::GuardedStack;
use crate::sync::InterruptSpinLock;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use udin_scheduler::{
    DeadlineQueue, DeadlineQueueError, ProcessControlBlock, ProcessError, ProcessId,
    ProcessSlotPool, ProcessState, RunQueue, RunQueueError, SlotError, ThreadLifecycle,
    ThreadSlotPool, TimeSlice, TransitionError, WaitQueue as WaitQueueState,
};
pub(crate) use udin_scheduler::{ThreadId, ThreadState};
use udin_udinsys::{Descriptor, DescriptorError, DescriptorTable};

const MAX_THREADS: usize = udin_memory::stack::STACK_SLOT_CAPACITY;
const MAX_PROCESSES: usize = 16;
const THREAD_STACK_PAGES: usize = 16;
const TIME_SLICE_TICKS: u8 = 5;
const THREAD_PANIC_EXIT_CODE: i32 = -70;
const PROCESS_PROBE_CYCLES: usize = 4;
const PROBE_ROUNDS: usize = 8;
const PROBE_TASK_COUNT: usize = 3;
const PREEMPT_PROBE_DURATION_TICKS: u64 = 30;
const PREEMPT_PROBE_SLEEP_MS: u64 = 120;
const PREEMPT_PROBE_TASK_COUNT: usize = 5;
const USER_PROBE_TIMEOUT_TICKS: u64 = 300;

struct KernelStack {
    backing: Option<GuardedStack>,
}

impl KernelStack {
    fn from_guarded(backing: GuardedStack) -> Self {
        Self {
            backing: Some(backing),
        }
    }

    fn allocate() -> Result<Self, &'static str> {
        // SAFETY: Called by the BSP with a valid CPU-local identity; this stack
        // remains inactive until its initial context is published in the queue.
        let stack = unsafe {
            crate::memory::stack::allocate_dynamic(
                THREAD_STACK_PAGES,
                crate::memory::paging::nx_enabled(),
            )
        }?;
        Ok(Self::from_guarded(stack))
    }

    fn top(&self) -> u64 {
        self.backing.map_or(0, |stack| stack.top)
    }
}

impl Drop for KernelStack {
    fn drop(&mut self) {
        let Some(stack) = self.backing.take() else {
            return;
        };
        // SAFETY: TCB reaping drops this owner only after its stack is inactive,
        // on the BSP CPU that allocated the dynamic stack.
        if unsafe { crate::memory::stack::release(stack) }.is_err() {
            crate::serial::write_raw("Udin OS (Rust): terminated thread stack release failed\n");
            crate::halt();
        }
    }
}

#[repr(C)]
struct SavedContext {
    r15: u64,
    r14: u64,
    r13: u64,
    r12: u64,
    rbx: u64,
    rbp: u64,
    rflags: u64,
    return_address: u64,
}

const _: () = assert!(core::mem::size_of::<SavedContext>() == 64);

struct ThreadControlBlock {
    lifecycle: ThreadLifecycle,
    process_id: ProcessId,
    stack: KernelStack,
    saved_rsp: u64,
    entry: Option<ThreadEntry>,
    idle: bool,
    exit_code: i32,
    time_slice: TimeSlice,
    blocked_on: BlockedOn,
}

#[derive(Clone, Copy)]
enum ThreadEntry {
    Kernel(fn()),
    User { entry: u64, stack_top: u64 },
}

struct ProcessEntry {
    control_block: ProcessControlBlock<MAX_THREADS>,
    address_space: Option<AddressSpace>,
    syscall_user_rsp: u64,
    parent: Option<ProcessId>,
    join_waiters: WaitQueueState<MAX_THREADS>,
    joiner: Option<ThreadId>,
    descriptors: DescriptorTable,
}

impl ProcessEntry {
    fn new(id: ProcessId, address_space: AddressSpace) -> Self {
        let mut descriptors = DescriptorTable::new();
        descriptors.initialize_standard();
        Self::new_with_descriptors(id, address_space, descriptors, 0, None)
    }

    fn new_with_descriptors(
        id: ProcessId,
        address_space: AddressSpace,
        descriptors: DescriptorTable,
        syscall_user_rsp: u64,
        parent: Option<ProcessId>,
    ) -> Self {
        Self {
            control_block: ProcessControlBlock::new(id),
            address_space: Some(address_space),
            syscall_user_rsp,
            parent,
            join_waiters: WaitQueueState::new(),
            joiner: None,
            descriptors,
        }
    }

    fn address_space_root(&self) -> Option<u64> {
        self.address_space.as_ref().map(AddressSpace::root)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockedOn {
    None,
    Sleep(u64),
    WaitQueue,
    Process(ProcessId),
}

impl ThreadControlBlock {
    fn idle(id: ThreadId, process_id: ProcessId, stack: KernelStack) -> Self {
        Self {
            lifecycle: ThreadLifecycle::new(id, ThreadState::Running),
            process_id,
            stack,
            saved_rsp: 0,
            entry: None,
            idle: true,
            exit_code: 0,
            time_slice: TimeSlice::new(TIME_SLICE_TICKS),
            blocked_on: BlockedOn::None,
        }
    }

    fn ready(
        id: ThreadId,
        process_id: ProcessId,
        stack: KernelStack,
        entry: ThreadEntry,
        saved_rsp: u64,
    ) -> Self {
        Self {
            lifecycle: ThreadLifecycle::new(id, ThreadState::Ready),
            process_id,
            stack,
            saved_rsp,
            entry: Some(entry),
            idle: false,
            exit_code: 0,
            time_slice: TimeSlice::new(TIME_SLICE_TICKS),
            blocked_on: BlockedOn::None,
        }
    }
}

fn prepare_initial_context(stack_top: u64) -> Result<u64, &'static str> {
    let top = stack_top;
    let Some(frame_address) = top.checked_sub(core::mem::size_of::<SavedContext>() as u64 + 8)
    else {
        return Err("new thread stack is too small for its context frame");
    };
    if top & 0xf != 0 || frame_address & 0x7 != 0 {
        return Err("new thread stack context is not ABI aligned");
    }
    let frame = SavedContext {
        r15: 0,
        r14: 0,
        r13: 0,
        r12: 0,
        rbx: 0,
        rbp: 0,
        rflags: 0x2,
        return_address: thread_start_trampoline as *const () as u64,
    };
    // SAFETY: The stack is exclusively owned, mapped, and not active yet.
    unsafe {
        core::ptr::write(frame_address as *mut SavedContext, frame);
        core::ptr::write(
            (frame_address + core::mem::size_of::<SavedContext>() as u64) as *mut u64,
            thread_returned_trap as *const () as u64,
        );
    }
    Ok(frame_address)
}

struct SchedulerState {
    slots: ThreadSlotPool<MAX_THREADS>,
    process_slots: ProcessSlotPool<MAX_PROCESSES>,
    ready: RunQueue<MAX_THREADS>,
    sleepers: DeadlineQueue<MAX_THREADS>,
    threads: [Option<ThreadControlBlock>; MAX_THREADS],
    processes: [Option<ProcessEntry>; MAX_PROCESSES],
    kernel_process_id: Option<ProcessId>,
    initialized: bool,
}

impl SchedulerState {
    const fn new() -> Self {
        Self {
            slots: ThreadSlotPool::new(),
            process_slots: ProcessSlotPool::new(),
            ready: RunQueue::new(),
            sleepers: DeadlineQueue::new(),
            threads: [const { None }; MAX_THREADS],
            processes: [const { None }; MAX_PROCESSES],
            kernel_process_id: None,
            initialized: false,
        }
    }
}

static SCHEDULER: InterruptSpinLock<SchedulerState> = InterruptSpinLock::new(SchedulerState::new());
static NEED_RESCHED: AtomicBool = AtomicBool::new(false);
static PROBE_COMPLETED: AtomicU64 = AtomicU64::new(0);
static PROBE_FAILED: AtomicBool = AtomicBool::new(false);
static PROBE_COUNTS: [AtomicU64; PROBE_TASK_COUNT] =
    [const { AtomicU64::new(0) }; PROBE_TASK_COUNT];
static PREEMPT_PROBE_STARTED: AtomicU64 = AtomicU64::new(0);
#[repr(align(64))]
struct AlignedAtomicU64(AtomicU64);

impl AlignedAtomicU64 {
    const fn new(value: u64) -> Self {
        Self(AtomicU64::new(value))
    }

    fn load(&self, ordering: Ordering) -> u64 {
        self.0.load(ordering)
    }

    fn store(&self, value: u64, ordering: Ordering) {
        self.0.store(value, ordering);
    }

    fn fetch_add(&self, value: u64, ordering: Ordering) -> u64 {
        self.0.fetch_add(value, ordering)
    }
}

static PREEMPT_PROBE_COUNTERS: [AlignedAtomicU64; 2] =
    [AlignedAtomicU64::new(0), AlignedAtomicU64::new(0)];
static PREEMPT_PROBE_SCHEDULE_COUNTS: [AlignedAtomicU64; 2] =
    [AlignedAtomicU64::new(0), AlignedAtomicU64::new(0)];
static PREEMPT_PROBE_THREAD_IDS: [AtomicU64; 2] =
    [AtomicU64::new(u64::MAX), AtomicU64::new(u64::MAX)];
static PREEMPT_PROBE_FINISHED: AtomicU64 = AtomicU64::new(0);
static PREEMPT_PROBE_SLEEP_ELAPSED_MS: AtomicU64 = AtomicU64::new(0);
static PREEMPT_PROBE_FAILED: AtomicBool = AtomicBool::new(false);
static PREEMPT_PROBE_WAITED: AtomicU64 = AtomicU64::new(0);
static PREEMPT_PROBE_WAKE_ALL_COUNT: AtomicU64 = AtomicU64::new(0);
static PREEMPT_PROBE_WAIT_QUEUE: WaitQueue = WaitQueue::new();
static PROCESS_PROBE_DONE: AtomicBool = AtomicBool::new(false);
static PROCESS_PROBE_FAILED: AtomicBool = AtomicBool::new(false);
static PROCESS_PROBE_FINISHED: AtomicU64 = AtomicU64::new(0);
static PROCESS_PROBE_PROGRESS: AtomicU64 = AtomicU64::new(0);
static PROCESS_PANIC_ABORT_COUNT: AtomicU64 = AtomicU64::new(0);
static USER_PROBE_DONE: AtomicBool = AtomicBool::new(false);
static USER_PROBE_FAILED: AtomicBool = AtomicBool::new(false);
static USER_PROBE_EXIT_CODE: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_FAULT_EXIT_CODE: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_MMAP_EXIT_CODE: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_VFS_EXIT_CODE: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_PIPE_READER_PROCESS_ID: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_PIPE_WRITER_PROCESS_ID: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_PIPE_PROBE_FAILED: AtomicBool = AtomicBool::new(false);
static INIT_PROCESS_ID: AtomicU64 = AtomicU64::new(u64::MAX);
static USER_SHELL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(crate) struct WaitQueue {
    waiters: InterruptSpinLock<WaitQueueState<MAX_THREADS>>,
}

#[derive(Clone, Copy)]
enum ScheduleAction<'a> {
    Yield,
    Exit(i32),
    Sleep(u64),
    Wait(&'a WaitQueue),
    Join(ProcessId),
}

impl WaitQueue {
    pub(crate) const fn new() -> Self {
        Self {
            waiters: InterruptSpinLock::new(WaitQueueState::new()),
        }
    }

    pub(crate) fn wait(&self) {
        schedule_next(ScheduleAction::Wait(self));
    }

    pub(crate) fn wait_while(&self, condition: impl FnOnce() -> bool) {
        let interrupts_were_enabled = disable_interrupts();
        let waiters = self.waiters.lock();
        if !condition() {
            drop(waiters);
            restore_interrupts(interrupts_were_enabled);
            return;
        }
        schedule_next_with_waiters(
            ScheduleAction::Wait(self),
            Some(waiters),
            interrupts_were_enabled,
        );
    }

    pub(crate) fn wake_one(&self) -> bool {
        wake_wait_queue(self, false) != 0
    }

    pub(crate) fn wake_all(&self) -> usize {
        wake_wait_queue(self, true)
    }
}

global_asm!(
    r#"
.global udinos_verify_context_registers
.type udinos_verify_context_registers,@function
.text
.align 16
udinos_verify_context_registers:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    sub rsp, 24
    mov qword ptr [rsp], 4
    movabs rbx, 0x1122334455667788
    movabs rbp, 0x8877665544332211
    movabs r12, 0x123456789abcdef0
    movabs r13, 0x0fedcba987654321
    movabs r14, 0x55aa55aa33cc33cc
    movabs r15, 0xaa55aa55cc33cc33
1:
    call udinos_scheduler_yield_now
    movabs rax, 0x1122334455667788
    cmp rbx, rax
    jne 2f
    movabs rax, 0x8877665544332211
    cmp rbp, rax
    jne 2f
    movabs rax, 0x123456789abcdef0
    cmp r12, rax
    jne 2f
    movabs rax, 0x0fedcba987654321
    cmp r13, rax
    jne 2f
    movabs rax, 0x55aa55aa33cc33cc
    cmp r14, rax
    jne 2f
    movabs rax, 0xaa55aa55cc33cc33
    cmp r15, rax
    jne 2f
    pushfq
    pop rax
    test rax, 0x200
    jz 2f
    dec qword ptr [rsp]
    jnz 1b
    mov eax, 1
    jmp 3f
2:
    xor eax, eax
3:
    add rsp, 24
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret
"#
);

unsafe extern "C" {
    fn udinos_verify_context_registers() -> u64;
}

pub(crate) fn initialize_idle(stack: GuardedStack) -> Result<(), &'static str> {
    if arch::logical_cpu_id() != Some(0) {
        return Err("scheduler bootstrap must run on the BSP");
    }
    let stack = KernelStack::from_guarded(stack);
    let stack_top = stack.top();
    let active_root = crate::memory::paging::active_root();
    let mut scheduler = SCHEDULER.lock();
    if scheduler.initialized {
        return Err("scheduler was initialized more than once");
    }
    let process_id = scheduler.process_slots.allocate().map_err(slot_error)?;
    let id = match scheduler.slots.allocate() {
        Ok(id) => id,
        Err(error) => {
            scheduler
                .process_slots
                .release(process_id)
                .unwrap_or_else(|release_error| scheduler_fatal(slot_error(release_error)));
            return Err(slot_error(error));
        }
    };
    let mut process = ProcessEntry::new(process_id, AddressSpace::kernel(active_root));
    process
        .control_block
        .attach_thread(id)
        .unwrap_or_else(|_| scheduler_fatal("could not attach BSP idle thread to kernel process"));
    scheduler.processes[process_id.slot()] = Some(process);
    scheduler.kernel_process_id = Some(process_id);
    let slot = id.slot();
    scheduler.threads[slot] = Some(ThreadControlBlock::idle(id, process_id, stack));
    scheduler.initialized = true;
    drop(scheduler);

    if !arch::percpu::set_scheduler_thread_ids(id.as_u64(), id.as_u64())
        || !arch::set_current_rsp0(stack_top)
    {
        return Err("scheduler could not install BSP idle-thread state");
    }
    Ok(())
}

pub(crate) fn spawn_kernel_thread(entry: fn()) -> Result<ThreadId, &'static str> {
    if arch::logical_cpu_id() != Some(0) {
        return Err("kernel threads are currently restricted to the BSP");
    }
    let process_id = SCHEDULER
        .lock()
        .kernel_process_id
        .ok_or("kernel process is not initialized")?;
    spawn_process_thread(process_id, entry)
}

pub(crate) fn spawn_process(entry: fn()) -> Result<ProcessId, &'static str> {
    spawn_process_with_address_space(
        ThreadEntry::Kernel(entry),
        AddressSpace::kernel(crate::memory::paging::active_root()),
        None,
    )
}

pub(crate) fn spawn_elf_user_process(
    image: crate::elf::LoadedUserImage,
) -> Result<ProcessId, &'static str> {
    let descriptors = current_process_id()
        .and_then(inherited_standard_descriptors)
        .unwrap_or_else(|| {
            let mut descriptors = DescriptorTable::new();
            descriptors.initialize_standard();
            descriptors
        });
    spawn_elf_user_process_with_descriptors(image, descriptors)
}

pub(crate) fn spawn_elf_user_process_with_descriptors(
    image: crate::elf::LoadedUserImage,
    descriptors: DescriptorTable,
) -> Result<ProcessId, &'static str> {
    spawn_process_with_address_space(
        ThreadEntry::User {
            entry: image.entry,
            stack_top: image.stack_top,
        },
        AddressSpace::User(image.address_space),
        Some(descriptors),
    )
}

pub(crate) fn discard_loaded_user_image(image: crate::elf::LoadedUserImage) {
    discard_address_space(AddressSpace::User(image.address_space));
}

fn inherited_standard_descriptors(process_id: ProcessId) -> Option<DescriptorTable> {
    let scheduler = SCHEDULER.lock();
    scheduler
        .processes
        .get(process_id.slot())?
        .as_ref()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .map(|process| process.descriptors.inherit_standard())
}

pub(crate) fn spawn_elf_from_vfs(
    path: &str,
    argv: &[alloc::string::String],
    envp: &[alloc::string::String],
) -> Result<ProcessId, &'static str> {
    let image = crate::elf::load_from_vfs(path, argv, envp).map_err(|error| error.description())?;
    spawn_elf_user_process(image)
}

pub(crate) fn launch_init() -> Result<ProcessId, &'static str> {
    let argv = alloc::vec![alloc::string::String::from("/sbin/init")];
    let envp = alloc::vec![alloc::string::String::from("PATH=/bin:/sbin")];
    let process_id = spawn_elf_from_vfs("/sbin/init", &argv, &envp)?;
    INIT_PROCESS_ID.store(process_id.as_u64(), Ordering::Release);
    if spawn_kernel_thread(init_supervisor).is_err() {
        let _ = join_process(process_id);
        return Err("could not create the PID 1 supervisor thread");
    }
    Ok(process_id)
}

fn init_supervisor() {
    let raw = INIT_PROCESS_ID.load(Ordering::Acquire);
    if raw == u64::MAX {
        crate::halt();
    }
    let process_id = ProcessId::from_u64(raw);
    let result = join_process(process_id);
    set_user_shell_active(false);
    crate::serial::write_raw("UdinOS: udin-init (PID 1) exited unexpectedly: ");
    match result {
        Ok(code) => crate::write_decimal(code as i64 as u64),
        Err(_) => crate::serial::write_raw("wait/reap failed"),
    }
    crate::serial::write_raw("; entering diagnostic fallback\n");
    if !crate::vfs::queue_console_output(
        "UdinOS: udin-init exited unexpectedly; kernel diagnostic fallback is active\n",
    ) {
        crate::serial::write_raw("UdinOS: framebuffer diagnostic queue full\n");
    }
    loop {
        sleep_ms(1000);
    }
}

pub(crate) fn spawn_elf_user_process_with_pipe_reader(
    image: crate::elf::LoadedUserImage,
    pipe_id: u16,
) -> Result<ProcessId, &'static str> {
    if !crate::syscall::add_pipe_reader(pipe_id) {
        return Err("pipe reader endpoint is unavailable");
    }
    let mut descriptors = DescriptorTable::new();
    descriptors.initialize_standard();
    descriptors
        .allocate(Descriptor::PipeReader(pipe_id))
        .map_err(|_| "could not install pipe reader descriptor")?;
    let result = spawn_process_with_address_space(
        ThreadEntry::User {
            entry: image.entry,
            stack_top: image.stack_top,
        },
        AddressSpace::User(image.address_space),
        Some(descriptors),
    );
    if result.is_err() {
        crate::syscall::close_pipe_descriptor(Descriptor::PipeReader(pipe_id));
    }
    result
}

fn spawn_process_with_address_space(
    entry: ThreadEntry,
    address_space: AddressSpace,
    descriptors: Option<DescriptorTable>,
) -> Result<ProcessId, &'static str> {
    if arch::logical_cpu_id() != Some(0) {
        discard_address_space(address_space);
        return Err("processes are currently restricted to the BSP");
    }
    let syscall_user_rsp = match entry {
        ThreadEntry::Kernel(_) => 0,
        ThreadEntry::User { stack_top, .. } => stack_top,
    };
    let parent = current_process_id();
    let stack = match KernelStack::allocate() {
        Ok(stack) => stack,
        Err(error) => {
            discard_address_space(address_space);
            return Err(error);
        }
    };
    let saved_rsp = match prepare_initial_context(stack.top()) {
        Ok(saved_rsp) => saved_rsp,
        Err(error) => {
            drop(stack);
            discard_address_space(address_space);
            return Err(error);
        }
    };
    let mut scheduler = SCHEDULER.lock();
    if !scheduler.initialized {
        drop(scheduler);
        drop(stack);
        discard_address_space(address_space);
        return Err("scheduler is not initialized");
    }
    let process_id = match scheduler.process_slots.allocate() {
        Ok(process_id) => process_id,
        Err(error) => {
            drop(scheduler);
            drop(stack);
            discard_address_space(address_space);
            return Err(slot_error(error));
        }
    };
    let thread_id = match scheduler.slots.allocate() {
        Ok(id) => id,
        Err(error) => {
            scheduler
                .process_slots
                .release(process_id)
                .unwrap_or_else(|release_error| scheduler_fatal(slot_error(release_error)));
            drop(scheduler);
            drop(stack);
            discard_address_space(address_space);
            return Err(slot_error(error));
        }
    };
    let slot = thread_id.slot();
    if scheduler.threads[slot].is_some() || scheduler.processes[process_id.slot()].is_some() {
        scheduler
            .slots
            .release(thread_id)
            .unwrap_or_else(|error| scheduler_fatal(slot_error(error)));
        scheduler
            .process_slots
            .release(process_id)
            .unwrap_or_else(|error| scheduler_fatal(slot_error(error)));
        drop(scheduler);
        drop(stack);
        discard_address_space(address_space);
        return Err("process or thread slot is unexpectedly occupied");
    }
    if let Err(error) = scheduler.ready.enqueue(thread_id) {
        scheduler
            .slots
            .release(thread_id)
            .unwrap_or_else(|release_error| scheduler_fatal(slot_error(release_error)));
        scheduler
            .process_slots
            .release(process_id)
            .unwrap_or_else(|release_error| scheduler_fatal(slot_error(release_error)));
        drop(scheduler);
        drop(stack);
        discard_address_space(address_space);
        return Err(runqueue_error(error));
    }
    let mut process = match descriptors {
        Some(descriptors) => ProcessEntry::new_with_descriptors(
            process_id,
            address_space,
            descriptors,
            syscall_user_rsp,
            parent,
        ),
        None => {
            let mut process = ProcessEntry::new(process_id, address_space);
            process.syscall_user_rsp = syscall_user_rsp;
            process.parent = parent;
            process
        }
    };
    process
        .control_block
        .attach_thread(thread_id)
        .unwrap_or_else(|_| scheduler_fatal("could not attach process entry thread"));
    let thread = ThreadControlBlock::ready(thread_id, process_id, stack, entry, saved_rsp);
    scheduler.threads[slot] = Some(thread);
    scheduler.processes[process_id.slot()] = Some(process);
    Ok(process_id)
}

fn discard_address_space(address_space: AddressSpace) {
    if address_space.destroy().is_err() {
        scheduler_fatal("failed to release an uncommitted process address space");
    }
}

pub(crate) fn spawn_process_thread(
    process_id: ProcessId,
    entry: fn(),
) -> Result<ThreadId, &'static str> {
    if arch::logical_cpu_id() != Some(0) {
        return Err("process threads are currently restricted to the BSP");
    }
    let stack = KernelStack::allocate()?;
    let saved_rsp = prepare_initial_context(stack.top())?;
    let mut scheduler = SCHEDULER.lock();
    let Some(process) = scheduler
        .processes
        .get(process_id.slot())
        .and_then(Option::as_ref)
    else {
        return Err("process ID is stale or invalid");
    };
    if process.control_block.lifecycle().id() != process_id
        || process.control_block.lifecycle().state() != ProcessState::Alive
    {
        return Err("process is not alive");
    }
    let id = scheduler.slots.allocate().map_err(slot_error)?;
    let slot = id.slot();
    if scheduler.threads[slot].is_some() {
        scheduler.slots.release(id).map_err(slot_error)?;
        return Err("scheduler thread slot is unexpectedly occupied");
    }
    let thread =
        ThreadControlBlock::ready(id, process_id, stack, ThreadEntry::Kernel(entry), saved_rsp);
    if let Err(error) = scheduler.ready.enqueue(id) {
        if let Err(release_error) = scheduler.slots.release(id) {
            drop(scheduler);
            drop(thread);
            return Err(slot_error(release_error));
        }
        drop(scheduler);
        drop(thread);
        return Err(runqueue_error(error));
    }
    let Some(process) = scheduler.processes[process_id.slot()].as_mut() else {
        scheduler_fatal("validated process disappeared while spawning its thread");
    };
    if let Err(error) = process.control_block.attach_thread(id) {
        scheduler.ready.remove(id).unwrap_or_else(|_| {
            scheduler_fatal("failed to roll back queued thread for rejected process member")
        });
        scheduler
            .slots
            .release(id)
            .unwrap_or_else(|release_error| scheduler_fatal(slot_error(release_error)));
        drop(scheduler);
        drop(thread);
        return Err(process_error(error));
    }
    scheduler.threads[slot] = Some(thread);
    Ok(id)
}

pub(crate) fn current_process_id() -> Option<ProcessId> {
    let current_raw = arch::percpu::current_thread_id()?;
    let current_id = ThreadId::from_u64(current_raw);
    let scheduler = SCHEDULER.lock();
    scheduler
        .threads
        .get(current_id.slot())?
        .as_ref()
        .filter(|thread| {
            thread.lifecycle.id() == current_id && thread.lifecycle.state() == ThreadState::Running
        })
        .map(|thread| thread.process_id)
}

pub(crate) fn current_parent_process_id() -> Option<ProcessId> {
    let process_id = current_process_id()?;
    let scheduler = SCHEDULER.lock();
    scheduler
        .processes
        .get(process_id.slot())?
        .as_ref()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .and_then(|process| process.parent)
}

pub(crate) fn set_user_shell_active(active: bool) {
    USER_SHELL_ACTIVE.store(active, Ordering::Release);
}

pub(crate) fn user_shell_active() -> bool {
    USER_SHELL_ACTIVE.load(Ordering::Acquire)
}

pub(crate) fn process_address_space_root(process_id: ProcessId) -> Option<u64> {
    let scheduler = SCHEDULER.lock();
    let process = scheduler.processes.get(process_id.slot())?.as_ref()?;
    (process.control_block.lifecycle().id() == process_id)
        .then(|| process.address_space_root())
        .flatten()
}

pub(crate) fn mmap_user(
    hint: u64,
    length: u64,
    prot: u32,
    flags: u32,
) -> Result<u64, AddressSpaceMutationError> {
    mutate_current_address_space(|address_space| address_space.mmap(hint, length, prot, flags))
}

pub(crate) fn munmap_user(start: u64, length: u64) -> Result<(), AddressSpaceMutationError> {
    mutate_current_address_space(|address_space| address_space.munmap(start, length))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AddressSpaceMutationError {
    ProcessUnavailable,
    Paging(crate::memory::paging::PagingError),
}

fn mutate_current_address_space<T>(
    operation: impl FnOnce(&mut AddressSpace) -> Result<T, crate::memory::paging::PagingError>,
) -> Result<T, AddressSpaceMutationError> {
    let Some(process_id) = current_process_id() else {
        return Err(AddressSpaceMutationError::ProcessUnavailable);
    };
    let mut address_space = {
        let mut scheduler = SCHEDULER.lock();
        let Some(process) = scheduler.processes[process_id.slot()].as_mut() else {
            return Err(AddressSpaceMutationError::ProcessUnavailable);
        };
        if process.control_block.lifecycle().id() != process_id
            || process.control_block.lifecycle().state() != ProcessState::Alive
        {
            return Err(AddressSpaceMutationError::ProcessUnavailable);
        }
        process
            .address_space
            .take()
            .ok_or(AddressSpaceMutationError::ProcessUnavailable)?
    };
    let result = operation(&mut address_space);
    let mut scheduler = SCHEDULER.lock();
    let Some(process) = scheduler.processes[process_id.slot()].as_mut() else {
        drop(scheduler);
        drop(address_space);
        scheduler_fatal("process disappeared during address-space mutation");
    };
    if process.control_block.lifecycle().id() != process_id || process.address_space.is_some() {
        drop(scheduler);
        drop(address_space);
        scheduler_fatal("process identity changed during address-space mutation");
    }
    process.address_space = Some(address_space);
    result.map_err(AddressSpaceMutationError::Paging)
}

pub(crate) fn current_descriptor(descriptor: u64) -> Result<Descriptor, DescriptorError> {
    let Some(process_id) = current_process_id() else {
        return Err(DescriptorError::InvalidDescriptor);
    };
    let scheduler = SCHEDULER.lock();
    let result = scheduler.processes[process_id.slot()]
        .as_ref()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .ok_or(DescriptorError::InvalidDescriptor)?
        .descriptors
        .get(descriptor);
    result
}

pub(crate) fn allocate_current_descriptors(
    first: Descriptor,
    second: Descriptor,
) -> Result<[u64; 2], DescriptorError> {
    let Some(process_id) = current_process_id() else {
        return Err(DescriptorError::InvalidDescriptor);
    };
    let mut scheduler = SCHEDULER.lock();
    let result = scheduler.processes[process_id.slot()]
        .as_mut()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .ok_or(DescriptorError::InvalidDescriptor)?
        .descriptors
        .allocate_pair(first, second);
    result
}

pub(crate) fn allocate_current_descriptor(descriptor: Descriptor) -> Result<u64, DescriptorError> {
    let Some(process_id) = current_process_id() else {
        return Err(DescriptorError::InvalidDescriptor);
    };
    let mut scheduler = SCHEDULER.lock();
    scheduler.processes[process_id.slot()]
        .as_mut()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .ok_or(DescriptorError::InvalidDescriptor)?
        .descriptors
        .allocate(descriptor)
}

pub(crate) fn replace_current_descriptor(
    descriptor: u64,
    value: Descriptor,
) -> Result<Descriptor, DescriptorError> {
    let Some(process_id) = current_process_id() else {
        return Err(DescriptorError::InvalidDescriptor);
    };
    let mut scheduler = SCHEDULER.lock();
    scheduler.processes[process_id.slot()]
        .as_mut()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .ok_or(DescriptorError::InvalidDescriptor)?
        .descriptors
        .replace(descriptor, value)
}

pub(crate) fn close_current_descriptor(descriptor: u64) -> Result<Descriptor, DescriptorError> {
    let Some(process_id) = current_process_id() else {
        return Err(DescriptorError::InvalidDescriptor);
    };
    let mut scheduler = SCHEDULER.lock();
    scheduler.processes[process_id.slot()]
        .as_mut()
        .filter(|process| process.control_block.lifecycle().id() == process_id)
        .ok_or(DescriptorError::InvalidDescriptor)?
        .descriptors
        .close(descriptor)
}

pub(crate) fn join_process(process_id: ProcessId) -> Result<i32, &'static str> {
    if arch::logical_cpu_id() != Some(0) {
        return Err("process join is currently restricted to the BSP");
    }
    let Some(current_raw) = arch::percpu::current_thread_id() else {
        return Err("process join requires a scheduled thread");
    };
    let current_id = ThreadId::from_u64(current_raw);
    if arch::percpu::idle_thread_id() == Some(current_raw) {
        return Err("idle thread cannot join a process");
    }

    loop {
        let interrupts_were_enabled = disable_interrupts();
        let result = {
            let mut scheduler = SCHEDULER.lock();
            let Some(current) = scheduler.threads[current_id.slot()].as_ref() else {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("joining thread control block is missing");
            };
            if current.lifecycle.id() != current_id
                || current.lifecycle.state() != ThreadState::Running
            {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("process join requires the current thread to be running");
            }
            if current.process_id == process_id {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("a process cannot join itself");
            }
            if scheduler.kernel_process_id == Some(process_id) {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("the kernel process cannot be joined");
            }
            let Some(process) = scheduler
                .processes
                .get_mut(process_id.slot())
                .and_then(Option::as_mut)
            else {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("process ID is stale or invalid");
            };
            if process.control_block.lifecycle().id() != process_id {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("process ID is stale or invalid");
            }
            if process.joiner.is_some_and(|joiner| joiner != current_id) {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err("process already has a joiner");
            }
            process.joiner = Some(current_id);
            if process.control_block.lifecycle().state() != ProcessState::Zombie {
                None
            } else {
                let exit_code = process.control_block.lifecycle().exit_code();
                process
                    .control_block
                    .mark_terminated()
                    .unwrap_or_else(|_| scheduler_fatal("zombie process failed to terminate"));
                scheduler.processes[process_id.slot()] = None;
                scheduler
                    .process_slots
                    .release(process_id)
                    .unwrap_or_else(|error| scheduler_fatal(slot_error(error)));
                Some(exit_code)
            }
        };
        restore_interrupts(interrupts_were_enabled);
        if let Some(exit_code) = result {
            return Ok(exit_code);
        }
        schedule_next(ScheduleAction::Join(process_id));
    }
}

pub(crate) enum WaitAnyError {
    NoChildren,
    Scheduler,
}

pub(crate) fn reap_any_child() -> Result<Option<(ProcessId, i32)>, WaitAnyError> {
    if arch::logical_cpu_id() != Some(0) {
        return Err(WaitAnyError::Scheduler);
    }
    let Some(current_raw) = arch::percpu::current_thread_id() else {
        return Err(WaitAnyError::Scheduler);
    };
    let current_id = ThreadId::from_u64(current_raw);
    if arch::percpu::idle_thread_id() == Some(current_raw) {
        return Err(WaitAnyError::Scheduler);
    }
    let Some(parent_id) = current_process_id() else {
        return Err(WaitAnyError::Scheduler);
    };

    let interrupts_were_enabled = disable_interrupts();
    let result = {
        let mut scheduler = SCHEDULER.lock();
        let current = scheduler.threads[current_id.slot()]
            .as_ref()
            .filter(|thread| {
                thread.lifecycle.id() == current_id
                    && thread.lifecycle.state() == ThreadState::Running
                    && thread.process_id == parent_id
            });
        if current.is_none() {
            drop(scheduler);
            restore_interrupts(interrupts_were_enabled);
            return Err(WaitAnyError::Scheduler);
        }

        let mut has_children = false;
        let mut zombie = None;
        for process in scheduler.processes.iter().flatten() {
            if process.parent != Some(parent_id)
                || process.control_block.lifecycle().id() == parent_id
            {
                continue;
            }
            has_children = true;
            if process.control_block.lifecycle().state() == ProcessState::Zombie
                && process.joiner.is_none()
            {
                zombie = Some((
                    process.control_block.lifecycle().id(),
                    process.control_block.lifecycle().exit_code(),
                ));
                break;
            }
        }

        if let Some((child_id, exit_code)) = zombie {
            let Some(child) = scheduler.processes[child_id.slot()].as_mut() else {
                drop(scheduler);
                restore_interrupts(interrupts_were_enabled);
                return Err(WaitAnyError::Scheduler);
            };
            child
                .control_block
                .mark_terminated()
                .unwrap_or_else(|_| scheduler_fatal("zombie child failed to terminate"));
            scheduler.processes[child_id.slot()] = None;
            scheduler
                .process_slots
                .release(child_id)
                .unwrap_or_else(|error| scheduler_fatal(slot_error(error)));
            (Some((child_id, exit_code)), true)
        } else if has_children {
            (None, true)
        } else {
            (None, false)
        }
    };
    restore_interrupts(interrupts_were_enabled);
    match result {
        (Some(child), _) => Ok(Some(child)),
        (None, true) => Ok(None),
        (None, false) => Err(WaitAnyError::NoChildren),
    }
}

pub(crate) fn yield_now() {
    schedule_next(ScheduleAction::Yield)
}

pub(crate) fn sleep_ms(milliseconds: u64) {
    if milliseconds == 0 {
        yield_now();
        return;
    }
    schedule_next(ScheduleAction::Sleep(milliseconds));
}

pub(crate) fn on_timer_tick() {
    if !crate::sync::interrupt_preemption_is_safe() {
        NEED_RESCHED.store(true, Ordering::Release);
        return;
    }

    let now = crate::time::monotonic_snapshot().milliseconds;
    let should_reschedule = {
        let mut scheduler = SCHEDULER.lock();
        if !scheduler.initialized {
            return;
        }
        let mut woke_sleepers = false;
        while let Some(id) = scheduler.sleepers.pop_latest_due(now) {
            let Some(thread) = scheduler.threads[id.slot()].as_mut() else {
                drop(scheduler);
                scheduler_fatal("sleep queue references a missing thread control block");
            };
            if thread.lifecycle.id() != id
                || thread.lifecycle.state() != ThreadState::Blocked
                || !matches!(thread.blocked_on, BlockedOn::Sleep(deadline) if deadline <= now)
            {
                drop(scheduler);
                scheduler_fatal("sleep queue references an invalid blocked thread");
            }
            thread
                .lifecycle
                .mark_ready()
                .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
            thread.blocked_on = BlockedOn::None;
            scheduler
                .ready
                .enqueue_front(id)
                .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
            woke_sleepers = true;
        }

        let Some(current_raw) = arch::percpu::current_thread_id() else {
            drop(scheduler);
            scheduler_fatal("timer interrupt has no current scheduler thread");
        };
        let current_id = ThreadId::from_u64(current_raw);
        let current_slot = current_id.slot();
        let (is_idle, slice_expired) = {
            let Some(current) = scheduler.threads[current_slot].as_mut() else {
                drop(scheduler);
                scheduler_fatal("timer interrupt current thread control block is missing");
            };
            if current.lifecycle.id() != current_id
                || current.lifecycle.state() != ThreadState::Running
            {
                drop(scheduler);
                scheduler_fatal("timer interrupt current thread lifecycle is inconsistent");
            }
            (current.idle, current.time_slice.tick())
        };
        let pending = NEED_RESCHED.swap(false, Ordering::AcqRel);
        let runnable = !scheduler.ready.is_empty();
        let should_reschedule = runnable && (pending || woke_sleepers || is_idle || slice_expired);
        if !should_reschedule && slice_expired {
            let Some(current) = scheduler.threads[current_slot].as_mut() else {
                drop(scheduler);
                scheduler_fatal("timer current thread disappeared while resetting quantum");
            };
            current.time_slice.reset();
        }
        should_reschedule
    };

    if should_reschedule {
        schedule_next(ScheduleAction::Yield);
    }
}

fn wake_wait_queue(wait_queue: &WaitQueue, wake_all: bool) -> usize {
    let mut waiters = wait_queue.waiters.lock();
    let mut scheduler = SCHEDULER.lock();
    let mut woken = 0;
    loop {
        if !wake_all && woken == 1 {
            break;
        }
        let Some(id) = waiters.wake_one() else {
            break;
        };
        let Some(thread) = scheduler.threads[id.slot()].as_mut() else {
            drop(scheduler);
            drop(waiters);
            scheduler_fatal("wait queue references a missing thread control block");
        };
        if thread.lifecycle.id() != id
            || thread.lifecycle.state() != ThreadState::Blocked
            || thread.blocked_on != BlockedOn::WaitQueue
        {
            drop(scheduler);
            drop(waiters);
            scheduler_fatal("wait queue references an invalid blocked thread");
        }
        thread
            .lifecycle
            .mark_ready()
            .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
        thread.blocked_on = BlockedOn::None;
        scheduler
            .ready
            .enqueue(id)
            .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
        woken += 1;
    }
    drop(scheduler);
    drop(waiters);
    if woken != 0 {
        NEED_RESCHED.store(true, Ordering::Release);
    }
    woken
}

fn ensure_idle_ready(scheduler: &mut SchedulerState, current_id: ThreadId) {
    let Some(idle_raw) = arch::percpu::idle_thread_id() else {
        scheduler_fatal("current CPU has no idle thread ID");
    };
    let idle_id = ThreadId::from_u64(idle_raw);
    if idle_id == current_id || scheduler.ready.contains(idle_id) {
        return;
    }
    let Some(idle) = scheduler.threads[idle_id.slot()].as_ref() else {
        scheduler_fatal("idle thread control block is missing");
    };
    if idle.lifecycle.id() != idle_id || idle.lifecycle.state() != ThreadState::Ready {
        scheduler_fatal("idle thread is not ready as a scheduling fallback");
    }
    scheduler
        .ready
        .enqueue(idle_id)
        .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
}

pub(crate) fn exit_current_thread() -> ! {
    exit_current_thread_with_code(0)
}

pub(crate) fn exit_current_thread_with_code(exit_code: i32) -> ! {
    schedule_next(ScheduleAction::Exit(exit_code));
    crate::serial::write_raw("Udin OS (Rust): terminated thread was resumed\n");
    crate::halt()
}

pub(crate) fn abort_current_thread(exit_code: i32) -> Result<(), &'static str> {
    if !crate::sync::controlled_thread_abort_is_safe() {
        return Err("thread abort is unsafe while interrupts or locks are active");
    }
    let Some(current) = arch::percpu::current_thread_id() else {
        return Err("thread abort requires an active scheduler thread");
    };
    if arch::percpu::idle_thread_id() == Some(current) {
        return Err("idle thread cannot be aborted");
    }
    if exit_code == THREAD_PANIC_EXIT_CODE {
        PROCESS_PANIC_ABORT_COUNT.fetch_add(1, Ordering::AcqRel);
    }
    schedule_next(ScheduleAction::Exit(exit_code));
    Err("terminated thread was resumed")
}

pub(crate) fn abort_panicking_thread() -> Result<(), &'static str> {
    abort_current_thread(THREAD_PANIC_EXIT_CODE)
}

fn schedule_next(action: ScheduleAction<'_>) {
    let interrupts_were_enabled = disable_interrupts();
    let waiters = match action {
        ScheduleAction::Wait(wait_queue) => Some(wait_queue.waiters.lock()),
        _ => None,
    };
    schedule_next_with_waiters(action, waiters, interrupts_were_enabled);
}

fn schedule_next_with_waiters(
    action: ScheduleAction<'_>,
    mut waiters: Option<crate::sync::InterruptSpinLockGuard<'_, WaitQueueState<MAX_THREADS>>>,
    interrupts_were_enabled: bool,
) {
    let Some(current_raw) = arch::percpu::current_thread_id() else {
        scheduler_fatal("current CPU has no scheduler thread");
    };
    let current_id = ThreadId::from_u64(current_raw);
    let (previous_rsp, next_rsp, next_top, next_root, next_user_rsp) = {
        let mut scheduler = SCHEDULER.lock();
        if !scheduler.initialized {
            drop(scheduler);
            scheduler_fatal("scheduler is not initialized");
        }
        if let ScheduleAction::Join(process_id) = action {
            let Some(process) = scheduler
                .processes
                .get(process_id.slot())
                .and_then(Option::as_ref)
            else {
                drop(scheduler);
                scheduler_fatal("join action references a missing process");
            };
            if process.control_block.lifecycle().id() != process_id {
                drop(scheduler);
                scheduler_fatal("join action references a stale process ID");
            }
            if process.control_block.lifecycle().state() == ProcessState::Zombie {
                drop(scheduler);
                drop(waiters);
                restore_interrupts(interrupts_were_enabled);
                return;
            }
        }
        if matches!(action, ScheduleAction::Yield) && scheduler.ready.is_empty() {
            drop(scheduler);
            drop(waiters);
            restore_interrupts(interrupts_were_enabled);
            return;
        }
        let current_slot = current_id.slot();
        let Some(current) = scheduler.threads[current_slot].as_ref() else {
            drop(scheduler);
            scheduler_fatal("current thread control block is missing");
        };
        if current.lifecycle.id() != current_id || current.lifecycle.state() != ThreadState::Running
        {
            drop(scheduler);
            scheduler_fatal("current thread lifecycle is inconsistent");
        }
        let current_process_id = current.process_id;
        let current_is_idle = current.idle;
        let current_user_process = scheduler
            .processes
            .get(current_process_id.slot())
            .and_then(Option::as_ref)
            .filter(|process| process.control_block.lifecycle().id() == current_process_id)
            .is_some_and(|process| {
                matches!(process.address_space.as_ref(), Some(AddressSpace::User(_)))
            });
        if current_user_process {
            if let Some(process) = scheduler
                .processes
                .get_mut(current_process_id.slot())
                .and_then(Option::as_mut)
                .filter(|process| process.control_block.lifecycle().id() == current_process_id)
            {
                process.syscall_user_rsp = arch::percpu::syscall_user_rsp();
            }
        }
        if matches!(
            action,
            ScheduleAction::Exit(_)
                | ScheduleAction::Sleep(_)
                | ScheduleAction::Wait(_)
                | ScheduleAction::Join(_)
        ) && current_is_idle
        {
            drop(scheduler);
            scheduler_fatal("idle thread cannot block or terminate");
        }
        let sleep_deadline = if let ScheduleAction::Sleep(milliseconds) = action {
            let deadline = crate::time::monotonic_snapshot()
                .milliseconds
                .saturating_add(milliseconds);
            scheduler
                .sleepers
                .enqueue(current_id, deadline)
                .unwrap_or_else(|error| scheduler_fatal(deadline_error(error)));
            Some(deadline)
        } else {
            None
        };
        if matches!(action, ScheduleAction::Wait(_)) {
            waiters
                .as_mut()
                .unwrap_or_else(|| scheduler_fatal("wait action has no wait queue"))
                .enqueue(current_id)
                .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
        }
        if let ScheduleAction::Join(process_id) = action {
            let Some(process) = scheduler.processes[process_id.slot()].as_mut() else {
                drop(scheduler);
                scheduler_fatal("process disappeared while registering a joiner");
            };
            process
                .join_waiters
                .enqueue(current_id)
                .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
        }
        if matches!(action, ScheduleAction::Exit(_)) {
            if scheduler.ready.contains(current_id) {
                scheduler
                    .ready
                    .remove(current_id)
                    .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
            }
            let _ = scheduler.sleepers.remove(current_id);
            for process in scheduler.processes.iter_mut().flatten() {
                if process.join_waiters.contains(current_id) {
                    process
                        .join_waiters
                        .remove(current_id)
                        .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
                }
            }
        }
        match action {
            ScheduleAction::Yield => {
                let Some(current) = scheduler.threads[current_slot].as_mut() else {
                    drop(scheduler);
                    scheduler_fatal("current thread disappeared while yielding");
                };
                current
                    .lifecycle
                    .mark_ready()
                    .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
                current.blocked_on = BlockedOn::None;
            }
            ScheduleAction::Exit(exit_code) => {
                let Some(current) = scheduler.threads[current_slot].as_mut() else {
                    drop(scheduler);
                    scheduler_fatal("current thread disappeared while exiting");
                };
                current
                    .lifecycle
                    .terminate()
                    .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
                current.exit_code = exit_code;
                current.blocked_on = BlockedOn::None;
            }
            ScheduleAction::Sleep(_) => {
                let Some(deadline) = sleep_deadline else {
                    drop(scheduler);
                    scheduler_fatal("sleep action has no deadline");
                };
                let Some(current) = scheduler.threads[current_slot].as_mut() else {
                    drop(scheduler);
                    scheduler_fatal("current thread disappeared while sleeping");
                };
                current
                    .lifecycle
                    .mark_blocked()
                    .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
                current.blocked_on = BlockedOn::Sleep(deadline);
            }
            ScheduleAction::Wait(_) => {
                let Some(current) = scheduler.threads[current_slot].as_mut() else {
                    drop(scheduler);
                    scheduler_fatal("current thread disappeared while waiting");
                };
                current
                    .lifecycle
                    .mark_blocked()
                    .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
                current.blocked_on = BlockedOn::WaitQueue;
            }
            ScheduleAction::Join(process_id) => {
                let Some(current) = scheduler.threads[current_slot].as_mut() else {
                    drop(scheduler);
                    scheduler_fatal("current thread disappeared while joining a process");
                };
                current
                    .lifecycle
                    .mark_blocked()
                    .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
                current.blocked_on = BlockedOn::Process(process_id);
            }
        }
        if matches!(action, ScheduleAction::Yield) {
            scheduler
                .ready
                .enqueue(current_id)
                .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
        }
        if matches!(
            action,
            ScheduleAction::Exit(_)
                | ScheduleAction::Sleep(_)
                | ScheduleAction::Wait(_)
                | ScheduleAction::Join(_)
        ) {
            ensure_idle_ready(&mut scheduler, current_id);
        }
        let Some(next_id) = scheduler.ready.dequeue() else {
            drop(scheduler);
            scheduler_fatal("scheduler has no runnable thread, including idle");
        };
        for (index, thread_id) in PREEMPT_PROBE_THREAD_IDS.iter().enumerate() {
            if thread_id.load(Ordering::Acquire) == next_id.as_u64() {
                PREEMPT_PROBE_SCHEDULE_COUNTS[index].fetch_add(1, Ordering::Relaxed);
            }
        }
        let next_slot = next_id.slot();
        let Some(next) = scheduler.threads[next_slot].as_mut() else {
            drop(scheduler);
            scheduler_fatal("runqueue references a missing thread control block");
        };
        if next.lifecycle.id() != next_id {
            drop(scheduler);
            scheduler_fatal("runqueue references a stale thread ID");
        }
        next.lifecycle
            .mark_running()
            .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
        next.time_slice.reset();
        next.blocked_on = BlockedOn::None;
        let Some(previous) = scheduler.threads[current_slot].as_mut() else {
            drop(scheduler);
            scheduler_fatal("current thread control block disappeared during scheduling");
        };
        let previous_rsp = &mut previous.saved_rsp as *mut u64;
        let Some(next) = scheduler.threads[next_slot].as_ref() else {
            drop(scheduler);
            scheduler_fatal("next thread control block disappeared during scheduling");
        };
        let next_rsp = next.saved_rsp;
        let next_top = next.stack.top();
        let next_process_id = next.process_id;
        let next_process = scheduler.processes[next_process_id.slot()]
            .as_ref()
            .filter(|process| process.control_block.lifecycle().id() == next_process_id);
        let Some(next_process) = next_process else {
            drop(scheduler);
            scheduler_fatal("next thread's process has no live address space");
        };
        let Some(next_root) = next_process.address_space_root() else {
            drop(scheduler);
            scheduler_fatal("next thread's process has no live address space");
        };
        let next_user_rsp = next_process.syscall_user_rsp;
        if next_rsp == 0 || next_top == 0 {
            drop(scheduler);
            scheduler_fatal("next thread has an invalid stack context");
        }
        if !arch::percpu::set_current_thread_id(next_id.as_u64()) {
            drop(scheduler);
            scheduler_fatal("could not update the current CPU-local thread ID");
        }
        (previous_rsp, next_rsp, next_top, next_root, next_user_rsp)
    };
    drop(waiters);

    if !arch::set_current_rsp0(next_top) {
        scheduler_fatal("could not update the current CPU's TSS RSP0");
    }
    if !arch::percpu::set_syscall_user_rsp(next_user_rsp) {
        scheduler_fatal("could not restore the next thread's saved user RSP");
    }
    if crate::memory::paging::active_root() != next_root {
        // SAFETY: The selected process owns a live root with shared kernel
        // mappings; APs remain on the kernel root and scheduler is BSP-only.
        if unsafe { crate::memory::paging::activate_root(next_root) }.is_err() {
            scheduler_fatal("could not activate the next process address space");
        }
    }

    // SAFETY: The queue lock is released, IF remains disabled, and both
    // contexts own live stacks until their respective switches complete.
    unsafe { arch::context_switch::switch_context(previous_rsp, next_rsp) };
    reap_terminated();
    restore_interrupts(interrupts_were_enabled);
}

fn reap_terminated() {
    loop {
        let (retired, process_id, process_is_empty) = {
            let mut scheduler = SCHEDULER.lock();
            let current = arch::percpu::current_thread_id();
            let Some(slot) = scheduler.threads.iter().position(|thread| {
                thread.as_ref().is_some_and(|thread| {
                    thread.lifecycle.state() == ThreadState::Terminated
                        && Some(thread.lifecycle.id().as_u64()) != current
                })
            }) else {
                return;
            };
            let Some(thread) = scheduler.threads[slot].take() else {
                drop(scheduler);
                scheduler_fatal("terminated thread control block disappeared during reaping");
            };
            let process_id = thread.process_id;
            let process_is_empty = {
                let Some(process) = scheduler.processes[process_id.slot()].as_mut() else {
                    drop(scheduler);
                    drop(thread);
                    scheduler_fatal("terminated thread references a missing process");
                };
                if process.control_block.lifecycle().id() != process_id {
                    drop(scheduler);
                    drop(thread);
                    scheduler_fatal("terminated thread references a stale process ID");
                }
                process
                    .control_block
                    .detach_thread(thread.lifecycle.id(), thread.exit_code)
                    .unwrap_or_else(|_| scheduler_fatal("process membership reaping failed"))
            };
            if scheduler.slots.release(thread.lifecycle.id()).is_err() {
                drop(scheduler);
                drop(thread);
                scheduler_fatal("reaping a stale thread ID");
            }
            (thread, process_id, process_is_empty)
        };
        drop(retired);
        if process_is_empty {
            finish_process_reaping(process_id);
        }
    }
}

fn finish_process_reaping(process_id: ProcessId) {
    let (address_space, descriptors) = {
        let mut scheduler = SCHEDULER.lock();
        let Some(process) = scheduler
            .processes
            .get_mut(process_id.slot())
            .and_then(Option::as_mut)
        else {
            drop(scheduler);
            scheduler_fatal("empty process disappeared before zombie transition");
        };
        if process.control_block.lifecycle().id() != process_id
            || process.control_block.thread_count() != 0
            || process.control_block.lifecycle().state() != ProcessState::Exiting
        {
            drop(scheduler);
            scheduler_fatal("process reached reaping with inconsistent lifecycle");
        }
        let Some(address_space) = process.address_space.take() else {
            drop(scheduler);
            scheduler_fatal("process address space was already detached");
        };
        let descriptors = process.descriptors.take_all();
        (address_space, descriptors)
    };
    crate::syscall::close_process_descriptors(descriptors);
    if address_space.destroy().is_err() {
        scheduler_fatal("process address-space teardown failed");
    }

    let mut scheduler = SCHEDULER.lock();
    {
        let Some(process) = scheduler
            .processes
            .get_mut(process_id.slot())
            .and_then(Option::as_mut)
        else {
            drop(scheduler);
            scheduler_fatal("process disappeared during address-space teardown");
        };
        if process.control_block.lifecycle().id() != process_id
            || process.control_block.thread_count() != 0
            || process.control_block.lifecycle().state() != ProcessState::Exiting
            || process.address_space.is_some()
        {
            drop(scheduler);
            scheduler_fatal("process lifecycle changed during address-space teardown");
        }
        process
            .control_block
            .mark_zombie()
            .unwrap_or_else(|_| scheduler_fatal("process could not enter zombie state"));
    }
    let init_raw = INIT_PROCESS_ID.load(Ordering::Acquire);
    let reaper = if init_raw != u64::MAX && init_raw != process_id.as_u64() {
        let init_id = ProcessId::from_u64(init_raw);
        scheduler.processes[init_id.slot()]
            .as_ref()
            .filter(|init| {
                init.control_block.lifecycle().id() == init_id
                    && init.control_block.lifecycle().state() != ProcessState::Zombie
            })
            .map(|_| init_id)
            .or(scheduler.kernel_process_id)
    } else {
        scheduler.kernel_process_id
    };
    if let Some(reaper) = reaper {
        for child in scheduler.processes.iter_mut().flatten() {
            if child.parent == Some(process_id) {
                child.parent = Some(reaper);
            }
        }
    }
    let mut woken = false;
    loop {
        let next_waiter = scheduler.processes[process_id.slot()]
            .as_mut()
            .unwrap_or_else(|| scheduler_fatal("zombie process disappeared while waking joiners"))
            .join_waiters
            .wake_one();
        let Some(id) = next_waiter else {
            break;
        };
        let Some(thread) = scheduler.threads[id.slot()].as_mut() else {
            drop(scheduler);
            scheduler_fatal("process join queue references a missing thread");
        };
        if thread.lifecycle.id() != id
            || thread.lifecycle.state() != ThreadState::Blocked
            || thread.blocked_on != BlockedOn::Process(process_id)
        {
            drop(scheduler);
            scheduler_fatal("process join queue references an invalid waiter");
        }
        thread
            .lifecycle
            .mark_ready()
            .unwrap_or_else(|error| scheduler_fatal(transition_error(error)));
        thread.blocked_on = BlockedOn::None;
        scheduler
            .ready
            .enqueue(id)
            .unwrap_or_else(|error| scheduler_fatal(runqueue_error(error)));
        woken = true;
    }
    drop(scheduler);
    if woken {
        NEED_RESCHED.store(true, Ordering::Release);
    }
}

fn current_entry() -> ThreadEntry {
    let current_raw = arch::percpu::current_thread_id()
        .unwrap_or_else(|| scheduler_fatal("new thread has no current ID"));
    let current_id = ThreadId::from_u64(current_raw);
    let scheduler = SCHEDULER.lock();
    scheduler.threads[current_id.slot()]
        .as_ref()
        .filter(|thread| {
            thread.lifecycle.id() == current_id
                && thread.lifecycle.state() == ThreadState::Running
                && !thread.idle
        })
        .and_then(|thread| thread.entry)
        .unwrap_or_else(|| scheduler_fatal("new thread entry is unavailable"))
}

extern "C" fn thread_start_trampoline() -> ! {
    // SAFETY: New contexts start with IF clear and a valid current TCB/RSP0.
    unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
    reap_terminated();
    match current_entry() {
        ThreadEntry::Kernel(entry) => entry(),
        ThreadEntry::User { entry, stack_top } => {
            // SAFETY: ELF loader mapped the entry and stack pages in this
            // process address space and installed the thread's RSP0.
            unsafe { crate::syscall::enter_user_mode(entry, stack_top) }
        }
    }
    exit_current_thread()
}

extern "C" fn thread_returned_trap() -> ! {
    crate::serial::write_raw("Udin OS (Rust): thread returned through its synthetic frame\n");
    crate::halt()
}

#[no_mangle]
extern "C" fn udinos_scheduler_yield_now() {
    yield_now();
}

pub(crate) fn run_boot_probe() -> Result<(), &'static str> {
    if arch::logical_cpu_id() != Some(0)
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id()
    {
        return Err("cooperative scheduler probe must start on the BSP idle thread");
    }
    PROBE_COMPLETED.store(0, Ordering::Relaxed);
    PROBE_FAILED.store(false, Ordering::Relaxed);
    for counter in &PROBE_COUNTS {
        counter.store(0, Ordering::Relaxed);
    }

    let baseline_stacks = crate::memory::stack::active_slot_count();
    let baseline_heap = crate::memory::heap::active_allocations();
    let entries: [fn(); PROBE_TASK_COUNT] = [probe_thread_zero, probe_thread_one, probe_thread_two];
    let mut expected = 0;
    let mut spawn_failed = false;
    for entry in entries {
        match spawn_kernel_thread(entry) {
            Ok(_) => expected += 1,
            Err(_) => {
                spawn_failed = true;
                break;
            }
        }
    }
    if expected == 0 {
        return Err("cooperative scheduler could not spawn any probe threads");
    }

    let mut yields = 0;
    while PROBE_COMPLETED.load(Ordering::Acquire) < expected as u64
        && yields < PROBE_ROUNDS * PROBE_TASK_COUNT * 16
    {
        yield_now();
        yields += 1;
    }
    reap_terminated();

    let scheduler = SCHEDULER.lock();
    let all_slots_reaped = scheduler.slots.available() == MAX_THREADS - 1
        && scheduler
            .threads
            .iter()
            .flatten()
            .filter(|thread| !thread.idle)
            .count()
            == 0;
    drop(scheduler);
    let counters_valid = PROBE_COUNTS
        .iter()
        .take(expected)
        .all(|counter| counter.load(Ordering::Acquire) == PROBE_ROUNDS as u64);
    if spawn_failed
        || PROBE_COMPLETED.load(Ordering::Acquire) != expected as u64
        || PROBE_FAILED.load(Ordering::Acquire)
        || !counters_valid
        || !all_slots_reaped
        || crate::memory::stack::active_slot_count() != baseline_stacks
        || crate::memory::heap::active_allocations() != baseline_heap
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id()
    {
        return Err("cooperative scheduler probe found a state, register, or resource leak");
    }
    Ok(())
}

pub(crate) fn run_preemptive_boot_probe() -> Result<(), &'static str> {
    if arch::logical_cpu_id() != Some(0)
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id()
    {
        return Err("preemptive scheduler probe must start on the BSP idle thread");
    }

    for counter in &PREEMPT_PROBE_COUNTERS {
        counter.store(0, Ordering::Relaxed);
    }
    for counter in &PREEMPT_PROBE_SCHEDULE_COUNTS {
        counter.store(0, Ordering::Relaxed);
    }
    for thread_id in &PREEMPT_PROBE_THREAD_IDS {
        thread_id.store(u64::MAX, Ordering::Relaxed);
    }
    PREEMPT_PROBE_FINISHED.store(0, Ordering::Relaxed);
    PREEMPT_PROBE_SLEEP_ELAPSED_MS.store(0, Ordering::Relaxed);
    PREEMPT_PROBE_FAILED.store(false, Ordering::Relaxed);
    PREEMPT_PROBE_WAITED.store(0, Ordering::Relaxed);
    PREEMPT_PROBE_WAKE_ALL_COUNT.store(0, Ordering::Relaxed);
    let start_tick = crate::time::monotonic_snapshot().pit_ticks;
    PREEMPT_PROBE_STARTED.store(start_tick, Ordering::Release);

    let baseline_stacks = crate::memory::stack::active_slot_count();
    let baseline_heap = crate::memory::heap::active_allocations();
    let entries: [fn(); PREEMPT_PROBE_TASK_COUNT] = [
        preempt_probe_cpu_zero,
        preempt_probe_cpu_one,
        preempt_probe_sleep,
        preempt_probe_waiter_one,
        preempt_probe_waiter_two,
    ];
    let mut expected = 0;
    let mut spawn_failed = false;
    for entry in entries {
        match spawn_kernel_thread(entry) {
            Ok(id) => {
                if expected < 2 {
                    PREEMPT_PROBE_THREAD_IDS[expected].store(id.as_u64(), Ordering::Release);
                }
                expected += 1;
            }
            Err(_) => {
                spawn_failed = true;
                break;
            }
        }
    }
    if expected == 0 {
        return Err("preemptive scheduler probe could not spawn any threads");
    }

    yield_now();
    let deadline = start_tick.saturating_add(PREEMPT_PROBE_DURATION_TICKS * 4);
    while PREEMPT_PROBE_FINISHED.load(Ordering::Acquire) < expected as u64
        && crate::time::monotonic_snapshot().pit_ticks < deadline
    {
        // SAFETY: The idle thread sleeps until a timer or device interrupt;
        // timer preemption dispatches runnable kernel threads from this stack.
        unsafe {
            core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack));
        }
    }
    reap_terminated();

    let scheduler = SCHEDULER.lock();
    let all_threads_reaped = scheduler.slots.available() == MAX_THREADS - 1
        && scheduler
            .threads
            .iter()
            .flatten()
            .filter(|thread| !thread.idle)
            .count()
            == 0;
    drop(scheduler);

    let first = PREEMPT_PROBE_COUNTERS[0].load(Ordering::Acquire);
    let second = PREEMPT_PROBE_COUNTERS[1].load(Ordering::Acquire);
    let first_schedules = PREEMPT_PROBE_SCHEDULE_COUNTS[0].load(Ordering::Acquire);
    let second_schedules = PREEMPT_PROBE_SCHEDULE_COUNTS[1].load(Ordering::Acquire);
    let elapsed = PREEMPT_PROBE_SLEEP_ELAPSED_MS.load(Ordering::Acquire);
    let fair_progress = first != 0
        && second != 0
        && first_schedules != 0
        && second_schedules != 0
        && first_schedules.max(second_schedules)
            <= first_schedules.min(second_schedules).saturating_mul(2);
    if spawn_failed {
        return Err("preemptive scheduler probe could not spawn all test threads");
    }
    if PREEMPT_PROBE_FINISHED.load(Ordering::Acquire) != expected as u64 {
        return Err("preemptive scheduler probe timed out before all threads finished");
    }
    if PREEMPT_PROBE_FAILED.load(Ordering::Acquire)
        || PREEMPT_PROBE_WAITED.load(Ordering::Acquire) != 2
        || PREEMPT_PROBE_WAKE_ALL_COUNT.load(Ordering::Acquire) != 1
    {
        return Err("preemptive scheduler probe wait queue did not wake all waiters");
    }
    if !fair_progress {
        crate::serial::write_raw("Preemption counters: ");
        crate::write_decimal(first_schedules);
        crate::serial::write_raw("/");
        crate::write_decimal(second_schedules);
        crate::serial::write_raw("\n");
        return Err("timer preemption did not fairly run both CPU-bound threads");
    }
    if !(PREEMPT_PROBE_SLEEP_MS..=PREEMPT_PROBE_SLEEP_MS + 30).contains(&elapsed) {
        crate::serial::write_raw("Scheduler sleep probe elapsed ms: ");
        crate::write_decimal(elapsed);
        crate::serial::write_raw("\n");
        return Err("sleep_ms woke outside the configured timing tolerance");
    }
    if !all_threads_reaped
        || crate::memory::stack::active_slot_count() != baseline_stacks
        || crate::memory::heap::active_allocations() != baseline_heap
    {
        return Err("preemptive scheduler probe leaked a thread, stack, or heap allocation");
    }
    if arch::percpu::current_thread_id() != arch::percpu::idle_thread_id() {
        return Err("preemptive scheduler probe did not return to the BSP idle thread");
    }
    Ok(())
}

pub(crate) fn run_process_boot_probe() -> Result<(), &'static str> {
    if arch::logical_cpu_id() != Some(0)
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id()
    {
        return Err("process lifecycle probe must start on the BSP idle thread");
    }

    PROCESS_PROBE_DONE.store(false, Ordering::Relaxed);
    PROCESS_PROBE_FAILED.store(false, Ordering::Relaxed);
    PROCESS_PROBE_FINISHED.store(0, Ordering::Relaxed);
    PROCESS_PROBE_PROGRESS.store(0, Ordering::Relaxed);
    PROCESS_PANIC_ABORT_COUNT.store(0, Ordering::Relaxed);
    let baseline_stacks = crate::memory::stack::active_slot_count();
    let baseline_heap = crate::memory::heap::active_allocations();
    let baseline_process_slots = SCHEDULER.lock().process_slots.available();
    if spawn_kernel_thread(process_probe_coordinator).is_err() {
        return Err("process lifecycle probe could not spawn its coordinator");
    }

    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(1200);
    while !PROCESS_PROBE_DONE.load(Ordering::Acquire)
        && crate::time::monotonic_snapshot().pit_ticks < deadline
    {
        // SAFETY: The BSP idle thread waits for timer-driven process threads.
        unsafe {
            core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack));
        }
    }
    reap_terminated();

    let scheduler = SCHEDULER.lock();
    let kernel_process_valid = scheduler.kernel_process_id.is_some_and(|id| {
        scheduler.processes[id.slot()]
            .as_ref()
            .is_some_and(|process| {
                process.control_block.lifecycle().id() == id
                    && process.control_block.lifecycle().state() == ProcessState::Alive
                    && process.control_block.thread_count() == 1
                    && process.address_space_root() == Some(crate::memory::paging::active_root())
            })
    });
    let all_slots_reaped = scheduler.slots.available() == MAX_THREADS - 1
        && scheduler.process_slots.available() == baseline_process_slots
        && scheduler
            .threads
            .iter()
            .flatten()
            .filter(|thread| !thread.idle)
            .count()
            == 0;
    drop(scheduler);

    if !PROCESS_PROBE_DONE.load(Ordering::Acquire) {
        return Err("process lifecycle probe timed out");
    }
    if PROCESS_PROBE_FAILED.load(Ordering::Acquire) {
        return Err("process lifecycle probe observed an invalid exit code or setup failure");
    }
    if PROCESS_PROBE_FINISHED.load(Ordering::Acquire) != (PROCESS_PROBE_CYCLES * 3) as u64
        || PROCESS_PROBE_PROGRESS.load(Ordering::Acquire) == 0
    {
        return Err("process lifecycle probe did not run its preemptive/sleep workers");
    }
    if PROCESS_PANIC_ABORT_COUNT.load(Ordering::Acquire) != PROCESS_PROBE_CYCLES as u64 {
        return Err("panic hook did not route each probe panic to controlled thread abort");
    }
    if !kernel_process_valid || !all_slots_reaped {
        return Err("process lifecycle probe leaked a process or thread slot");
    }
    if crate::memory::stack::active_slot_count() != baseline_stacks
        || crate::memory::heap::active_allocations() != baseline_heap
    {
        return Err("process lifecycle probe leaked a kernel stack or heap allocation");
    }
    if arch::percpu::current_thread_id() != arch::percpu::idle_thread_id() {
        return Err("process lifecycle probe did not return to the BSP idle thread");
    }
    crate::serial::write_raw("Process panic hook: 4 thread panics routed to controlled abort\n");
    Ok(())
}

pub(crate) fn run_user_boot_probe() -> Result<(), &'static str> {
    if arch::logical_cpu_id() != Some(0)
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id()
    {
        return Err("Ring 3 probe must start on the BSP idle thread");
    }

    USER_PROBE_DONE.store(false, Ordering::Relaxed);
    USER_PROBE_FAILED.store(false, Ordering::Relaxed);
    USER_PROBE_EXIT_CODE.store(u64::MAX, Ordering::Relaxed);
    USER_FAULT_EXIT_CODE.store(u64::MAX, Ordering::Relaxed);
    USER_MMAP_EXIT_CODE.store(u64::MAX, Ordering::Relaxed);
    USER_VFS_EXIT_CODE.store(u64::MAX, Ordering::Relaxed);
    USER_PIPE_READER_PROCESS_ID.store(u64::MAX, Ordering::Relaxed);
    USER_PIPE_WRITER_PROCESS_ID.store(u64::MAX, Ordering::Relaxed);
    USER_PIPE_PROBE_FAILED.store(false, Ordering::Relaxed);
    let baseline_frames = unsafe { crate::memory::available_pages() };
    let baseline_stacks = crate::memory::stack::active_slot_count();
    let baseline_heap = crate::memory::heap::active_allocations();
    let (baseline_thread_slots, baseline_process_slots) = {
        let scheduler = SCHEDULER.lock();
        (
            scheduler.slots.available(),
            scheduler.process_slots.available(),
        )
    };
    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(USER_PROBE_TIMEOUT_TICKS);
    if spawn_kernel_thread(user_probe_coordinator).is_err() {
        return Err("Ring 3 probe could not start its coordinator");
    }

    while (!USER_PROBE_DONE.load(Ordering::Acquire)
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id())
        && crate::time::monotonic_snapshot().pit_ticks < deadline
    {
        // SAFETY: Timer IRQs schedule the coordinator and user process while
        // the BSP idle thread waits with interrupts enabled.
        unsafe {
            core::arch::asm!("sti", "hlt", "cli", options(nomem, nostack));
        }
    }
    reap_terminated();

    let kernel_root = {
        let scheduler = SCHEDULER.lock();
        scheduler
            .kernel_process_id
            .and_then(|id| scheduler.processes[id.slot()].as_ref())
            .and_then(ProcessEntry::address_space_root)
    };
    let slots_reclaimed = {
        let scheduler = SCHEDULER.lock();
        scheduler.slots.available() == baseline_thread_slots
            && scheduler.process_slots.available() == baseline_process_slots
    };
    if !USER_PROBE_DONE.load(Ordering::Acquire)
        || USER_PROBE_FAILED.load(Ordering::Acquire)
        || USER_PROBE_EXIT_CODE.load(Ordering::Acquire) != 0
        || USER_FAULT_EXIT_CODE.load(Ordering::Acquire)
            != udin_udinsys::USER_PAGE_FAULT_EXIT_CODE as i64 as u64
        || USER_MMAP_EXIT_CODE.load(Ordering::Acquire)
            != udin_udinsys::USER_PAGE_FAULT_EXIT_CODE as i64 as u64
        || USER_VFS_EXIT_CODE.load(Ordering::Acquire) != 0
        || USER_PIPE_PROBE_FAILED.load(Ordering::Acquire)
    {
        return Err("Ring 3 syscall probe failed or timed out");
    }
    if !slots_reclaimed
        || crate::memory::stack::active_slot_count() != baseline_stacks
        || crate::memory::heap::active_allocations() != baseline_heap
        || unsafe { crate::memory::available_pages() } != baseline_frames
        || kernel_root != Some(crate::memory::paging::active_root())
        || arch::percpu::current_thread_id() != arch::percpu::idle_thread_id()
    {
        return Err("Ring 3 probe leaked process, thread, stack, heap, or page frames");
    }
    Ok(())
}

fn user_probe_coordinator() {
    let valid_image = match crate::elf::load(&crate::elf::test_images::valid()) {
        Ok(image) => image,
        Err(error) => {
            crate::serial::write_raw("ELF valid loader failed: ");
            crate::serial::write_raw(error.description());
            crate::serial::write_raw("\n");
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    let valid_process = match spawn_elf_user_process(valid_image) {
        Ok(process_id) => process_id,
        Err(_) => {
            crate::serial::write_raw("ELF valid process spawn failed\n");
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    match join_process(valid_process) {
        Ok(exit_code) => {
            crate::serial::write_raw("ELF valid process exit: ");
            crate::write_decimal(exit_code as u64);
            crate::serial::write_raw("\n");
            USER_PROBE_EXIT_CODE.store(exit_code as i64 as u64, Ordering::Release)
        }
        Err(_) => {
            crate::serial::write_raw("ELF valid process join failed\n");
            USER_PROBE_FAILED.store(true, Ordering::Release)
        }
    }

    let invalid_image = match crate::elf::load(&crate::elf::test_images::invalid_pointer()) {
        Ok(image) => image,
        Err(error) => {
            crate::serial::write_raw("ELF fault loader failed: ");
            crate::serial::write_raw(error.description());
            crate::serial::write_raw("\n");
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    let invalid_process = match spawn_elf_user_process(invalid_image) {
        Ok(process_id) => process_id,
        Err(_) => {
            crate::serial::write_raw("ELF fault process spawn failed\n");
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    match join_process(invalid_process) {
        Ok(exit_code) => {
            crate::serial::write_raw("ELF fault process exit: ");
            crate::write_decimal(exit_code as u64);
            crate::serial::write_raw("\n");
            USER_FAULT_EXIT_CODE.store(exit_code as i64 as u64, Ordering::Release)
        }
        Err(_) => {
            crate::serial::write_raw("ELF fault process join failed\n");
            USER_PROBE_FAILED.store(true, Ordering::Release)
        }
    }

    let mmap_image = match crate::elf::load(&crate::elf::test_images::mmap()) {
        Ok(image) => image,
        Err(_) => {
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    let mmap_process = match spawn_elf_user_process(mmap_image) {
        Ok(process_id) => process_id,
        Err(_) => {
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    crate::serial::write_raw("Ring 3 mmap probe: child spawned; waiting for termination\n");
    match join_process(mmap_process) {
        Ok(exit_code) => {
            crate::serial::write_raw("Ring 3 mmap probe: child reaped\n");
            USER_MMAP_EXIT_CODE.store(exit_code as i64 as u64, Ordering::Release)
        }
        Err(_) => USER_PROBE_FAILED.store(true, Ordering::Release),
    }

    let writer_image = match crate::elf::load(&crate::elf::test_images::pipe_writer()) {
        Ok(image) => image,
        Err(_) => {
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    let writer_process = match spawn_elf_user_process(writer_image) {
        Ok(process_id) => process_id,
        Err(_) => {
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    crate::serial::write_raw("Ring 3 pipe probe: writer spawned\n");
    USER_PIPE_WRITER_PROCESS_ID.store(writer_process.as_u64(), Ordering::Release);
    if spawn_kernel_thread(pipe_reader_probe_coordinator).is_err() {
        USER_PROBE_FAILED.store(true, Ordering::Release);
        USER_PROBE_DONE.store(true, Ordering::Release);
        return;
    }
    crate::serial::write_raw("Ring 3 pipe probe: reader coordinator started\n");
    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(USER_PROBE_TIMEOUT_TICKS);
    while USER_PIPE_READER_PROCESS_ID.load(Ordering::Acquire) == u64::MAX
        && crate::time::monotonic_snapshot().pit_ticks < deadline
    {
        yield_now();
    }
    let reader_process = ProcessId::from_u64(USER_PIPE_READER_PROCESS_ID.load(Ordering::Acquire));
    crate::serial::write_raw("Ring 3 pipe probe: reader process published\n");
    if USER_PIPE_PROBE_FAILED.load(Ordering::Acquire)
        || reader_process.as_u64() == u64::MAX
        || join_process(reader_process) != Ok(0)
    {
        USER_PROBE_FAILED.store(true, Ordering::Release);
    }
    crate::serial::write_raw("Ring 3 pipe probe: reader join completed\n");

    let vfs_image = match crate::elf::load(&crate::elf::test_images::vfs()) {
        Ok(image) => image,
        Err(_) => {
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    let vfs_process = match spawn_elf_user_process(vfs_image) {
        Ok(process_id) => process_id,
        Err(_) => {
            USER_PROBE_FAILED.store(true, Ordering::Release);
            USER_PROBE_DONE.store(true, Ordering::Release);
            return;
        }
    };
    crate::serial::write_raw("Ring 3 VFS probe: process spawned\n");
    match join_process(vfs_process) {
        Ok(exit_code) => {
            crate::serial::write_raw("Ring 3 VFS probe: child reaped\n");
            USER_VFS_EXIT_CODE.store(exit_code as i64 as u64, Ordering::Release)
        }
        Err(_) => USER_PROBE_FAILED.store(true, Ordering::Release),
    }
    crate::serial::write_raw("Ring 3 VFS probe: cleanup starting\n");
    if crate::vfs::stat("/udinfs_probe/vfs.bin").is_ok() {
        if crate::vfs::unlink("/udinfs_probe/vfs.bin").is_err() {
            USER_PROBE_FAILED.store(true, Ordering::Release);
        }
    }
    if crate::vfs::rmdir("/udinfs_probe").is_err() {
        USER_PROBE_FAILED.store(true, Ordering::Release);
    }
    if crate::vfs::check_consistency().is_err() {
        USER_PROBE_FAILED.store(true, Ordering::Release);
    }
    crate::serial::write_raw("Ring 3 VFS probe: consistency check finished\n");
    USER_PROBE_DONE.store(true, Ordering::Release);
}

fn pipe_reader_probe_coordinator() {
    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(USER_PROBE_TIMEOUT_TICKS);
    let pipe_id = loop {
        if let Some(pipe_id) = crate::syscall::take_created_pipe_id() {
            break pipe_id;
        }
        if crate::time::monotonic_snapshot().pit_ticks >= deadline {
            USER_PIPE_PROBE_FAILED.store(true, Ordering::Release);
            USER_PIPE_READER_PROCESS_ID.store(0, Ordering::Release);
            return;
        }
        yield_now();
    };
    let writer_process = USER_PIPE_WRITER_PROCESS_ID.load(Ordering::Acquire);
    if writer_process == u64::MAX {
        USER_PIPE_PROBE_FAILED.store(true, Ordering::Release);
        USER_PIPE_READER_PROCESS_ID.store(0, Ordering::Release);
        return;
    }
    let image = match crate::elf::load(&crate::elf::test_images::pipe_reader(writer_process)) {
        Ok(image) => image,
        Err(_) => {
            USER_PIPE_PROBE_FAILED.store(true, Ordering::Release);
            USER_PIPE_READER_PROCESS_ID.store(0, Ordering::Release);
            return;
        }
    };
    match spawn_elf_user_process_with_pipe_reader(image, pipe_id) {
        Ok(process_id) => USER_PIPE_READER_PROCESS_ID.store(process_id.as_u64(), Ordering::Release),
        Err(_) => {
            USER_PIPE_PROBE_FAILED.store(true, Ordering::Release);
            USER_PIPE_READER_PROCESS_ID.store(0, Ordering::Release);
        }
    }
}

fn process_probe_coordinator() {
    for _ in 0..PROCESS_PROBE_CYCLES {
        let interrupts_were_enabled = disable_interrupts();
        let created = (|| {
            let normal_process = spawn_process(process_probe_cpu_worker)?;
            spawn_process_thread(normal_process, process_probe_sleeper)?;
            let aborting_process = spawn_process(process_probe_panic_worker)?;
            spawn_process_thread(aborting_process, process_probe_sleeper)?;
            Ok::<_, &'static str>((normal_process, aborting_process))
        })();
        restore_interrupts(interrupts_were_enabled);
        let Ok((normal_process, aborting_process)) = created else {
            PROCESS_PROBE_FAILED.store(true, Ordering::Release);
            PROCESS_PROBE_DONE.store(true, Ordering::Release);
            return;
        };

        match join_process(normal_process) {
            Ok(0) => {}
            _ => PROCESS_PROBE_FAILED.store(true, Ordering::Release),
        }
        match join_process(aborting_process) {
            Ok(THREAD_PANIC_EXIT_CODE) => {}
            _ => PROCESS_PROBE_FAILED.store(true, Ordering::Release),
        }
    }
    PROCESS_PROBE_DONE.store(true, Ordering::Release);
}

fn process_probe_cpu_worker() {
    let deadline = crate::time::monotonic_snapshot()
        .pit_ticks
        .saturating_add(3);
    while crate::time::monotonic_snapshot().pit_ticks < deadline {
        PROCESS_PROBE_PROGRESS.fetch_add(1, Ordering::Relaxed);
    }
    sleep_ms(10);
    PROCESS_PROBE_FINISHED.fetch_add(1, Ordering::AcqRel);
}

fn process_probe_sleeper() {
    sleep_ms(20);
    PROCESS_PROBE_FINISHED.fetch_add(1, Ordering::AcqRel);
}

fn process_probe_panic_worker() {
    panic!("PROCESS_PANIC_PROBE");
}

fn preempt_probe_cpu_zero() {
    run_preempt_probe_cpu(0);
}

fn preempt_probe_cpu_one() {
    run_preempt_probe_cpu(1);
}

fn run_preempt_probe_cpu(index: usize) {
    let deadline = PREEMPT_PROBE_STARTED
        .load(Ordering::Acquire)
        .saturating_add(PREEMPT_PROBE_DURATION_TICKS);
    while crate::time::monotonic_snapshot().pit_ticks < deadline {
        PREEMPT_PROBE_COUNTERS[index].fetch_add(1, Ordering::Relaxed);
    }
    PREEMPT_PROBE_FINISHED.fetch_add(1, Ordering::AcqRel);
}

fn preempt_probe_sleep() {
    let started = crate::time::monotonic_snapshot().milliseconds;
    sleep_ms(PREEMPT_PROBE_SLEEP_MS);
    let finished = crate::time::monotonic_snapshot().milliseconds;
    PREEMPT_PROBE_SLEEP_ELAPSED_MS.store(finished.saturating_sub(started), Ordering::Release);
    if !PREEMPT_PROBE_WAIT_QUEUE.wake_one() {
        PREEMPT_PROBE_FAILED.store(true, Ordering::Release);
    }
    PREEMPT_PROBE_FINISHED.fetch_add(1, Ordering::AcqRel);
}

fn preempt_probe_waiter_one() {
    run_preempt_probe_waiter();
}

fn preempt_probe_waiter_two() {
    run_preempt_probe_waiter();
}

fn run_preempt_probe_waiter() {
    PREEMPT_PROBE_WAIT_QUEUE.wait();
    let woken = PREEMPT_PROBE_WAIT_QUEUE.wake_all();
    PREEMPT_PROBE_WAKE_ALL_COUNT.fetch_add(woken as u64, Ordering::AcqRel);
    PREEMPT_PROBE_WAITED.fetch_add(1, Ordering::AcqRel);
    PREEMPT_PROBE_FINISHED.fetch_add(1, Ordering::AcqRel);
}

fn probe_thread_zero() {
    run_probe_thread(0);
}

fn probe_thread_one() {
    run_probe_thread(1);
}

fn probe_thread_two() {
    run_probe_thread(2);
}

fn run_probe_thread(index: usize) {
    for _ in 0..PROBE_ROUNDS {
        // SAFETY: This assembly probe is entered through the System V ABI and
        // checks callee-saved register and IF preservation across each yield.
        let registers_valid = unsafe { udinos_verify_context_registers() } != 0;
        if !registers_valid {
            PROBE_FAILED.store(true, Ordering::Release);
        }
        PROBE_COUNTS[index].fetch_add(1, Ordering::AcqRel);
        yield_now();
    }
    PROBE_COMPLETED.fetch_add(1, Ordering::AcqRel);
}

fn disable_interrupts() -> bool {
    let flags: u64;
    // SAFETY: Reads RFLAGS and disables maskable interrupts atomically with
    // respect to the following scheduler state transition.
    unsafe {
        core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags);
    }
    flags & (1 << 9) != 0
}

fn restore_interrupts(was_enabled: bool) {
    if was_enabled {
        // SAFETY: Restore only the IF state observed at scheduler entry.
        unsafe { core::arch::asm!("sti", options(nomem, nostack)) };
    }
}

pub(crate) fn scheduler_fatal(reason: &'static str) -> ! {
    crate::serial::write_raw("Udin OS (Rust): scheduler invariant failed: ");
    crate::serial::write_raw(reason);
    crate::serial::write_raw("\n");
    crate::halt()
}

fn slot_error(error: SlotError) -> &'static str {
    match error {
        SlotError::CapacityExceeded => "scheduler ID capacity is exhausted",
        SlotError::InvalidSlot => "scheduler ID has an invalid slot",
        SlotError::StaleId => "scheduler ID is stale",
        SlotError::AlreadyReleased => "scheduler slot was already released",
    }
}

fn process_error(error: ProcessError) -> &'static str {
    match error {
        ProcessError::InvalidState => "invalid process lifecycle transition",
        ProcessError::DuplicateThread => "thread is already a process member",
        ProcessError::MissingThread => "thread is not a process member",
        ProcessError::ThreadCapacityExceeded => "process thread capacity is exhausted",
    }
}

fn transition_error(error: TransitionError) -> &'static str {
    match error {
        TransitionError::InvalidState => "invalid thread lifecycle transition",
    }
}

fn runqueue_error(error: RunQueueError) -> &'static str {
    match error {
        RunQueueError::Full => "scheduler runqueue is full",
        RunQueueError::AlreadyQueued => "thread is already in the runqueue",
        RunQueueError::NotQueued => "thread is not in the runqueue",
    }
}

fn deadline_error(error: DeadlineQueueError) -> &'static str {
    match error {
        DeadlineQueueError::Full => "scheduler sleep queue is full",
        DeadlineQueueError::AlreadyQueued => "thread already has a sleep deadline",
        DeadlineQueueError::NotQueued => "thread has no sleep deadline",
    }
}
