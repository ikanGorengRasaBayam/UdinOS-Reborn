// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ThreadId {
    slot: usize,
    generation: u32,
}

impl ThreadId {
    pub const fn slot(self) -> usize {
        self.slot
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }

    pub const fn as_u64(self) -> u64 {
        ((self.generation as u64) << 32) | self.slot as u64
    }

    pub const fn from_u64(value: u64) -> Self {
        Self {
            slot: value as u32 as usize,
            generation: (value >> 32) as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Ready,
    Running,
    Blocked,
    Terminated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransitionError {
    InvalidState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadLifecycle {
    id: ThreadId,
    state: ThreadState,
}

impl ThreadLifecycle {
    pub const fn new(id: ThreadId, state: ThreadState) -> Self {
        Self { id, state }
    }

    pub const fn id(self) -> ThreadId {
        self.id
    }

    pub const fn state(self) -> ThreadState {
        self.state
    }

    pub fn mark_running(&mut self) -> Result<(), TransitionError> {
        self.transition(ThreadState::Ready, ThreadState::Running)
    }

    pub fn mark_ready(&mut self) -> Result<(), TransitionError> {
        if self.state != ThreadState::Running && self.state != ThreadState::Blocked {
            return Err(TransitionError::InvalidState);
        }
        self.state = ThreadState::Ready;
        Ok(())
    }

    pub fn mark_blocked(&mut self) -> Result<(), TransitionError> {
        self.transition(ThreadState::Running, ThreadState::Blocked)
    }

    pub fn terminate(&mut self) -> Result<(), TransitionError> {
        if self.state == ThreadState::Terminated {
            return Err(TransitionError::InvalidState);
        }
        self.state = ThreadState::Terminated;
        Ok(())
    }

    fn transition(
        &mut self,
        expected: ThreadState,
        next: ThreadState,
    ) -> Result<(), TransitionError> {
        if self.state != expected {
            return Err(TransitionError::InvalidState);
        }
        self.state = next;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotError {
    CapacityExceeded,
    InvalidSlot,
    StaleId,
    AlreadyReleased,
}

#[derive(Clone, Copy)]
struct Slot {
    generation: u32,
    occupied: bool,
    retired: bool,
}

impl Slot {
    const EMPTY: Self = Self {
        generation: 0,
        occupied: false,
        retired: false,
    };
}

pub struct ThreadSlotPool<const N: usize> {
    slots: [Slot; N],
}

impl<const N: usize> ThreadSlotPool<N> {
    pub const fn new() -> Self {
        Self {
            slots: [Slot::EMPTY; N],
        }
    }

    pub fn allocate(&mut self) -> Result<ThreadId, SlotError> {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.occupied || slot.retired {
                continue;
            }
            let Some(generation) = slot.generation.checked_add(1) else {
                slot.retired = true;
                continue;
            };
            slot.generation = generation;
            slot.occupied = true;
            return Ok(ThreadId {
                slot: index,
                generation,
            });
        }
        Err(SlotError::CapacityExceeded)
    }

    pub fn release(&mut self, id: ThreadId) -> Result<(), SlotError> {
        let Some(slot) = self.slots.get_mut(id.slot) else {
            return Err(SlotError::InvalidSlot);
        };
        if !slot.occupied {
            return Err(SlotError::AlreadyReleased);
        }
        if slot.generation != id.generation {
            return Err(SlotError::StaleId);
        }
        slot.occupied = false;
        if slot.generation == u32::MAX {
            slot.retired = true;
        }
        Ok(())
    }

    pub fn is_allocated(&self, id: ThreadId) -> bool {
        self.slots
            .get(id.slot)
            .is_some_and(|slot| slot.occupied && slot.generation == id.generation)
    }

    pub fn available(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| !slot.occupied && !slot.retired)
            .count()
    }
}

impl<const N: usize> Default for ThreadSlotPool<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcessId {
    slot: usize,
    generation: u32,
}

impl ProcessId {
    pub const fn slot(self) -> usize {
        self.slot
    }

    pub const fn generation(self) -> u32 {
        self.generation
    }

    pub const fn as_u64(self) -> u64 {
        ((self.generation as u64) << 32) | self.slot as u64
    }

    pub const fn from_u64(value: u64) -> Self {
        Self {
            slot: value as u32 as usize,
            generation: (value >> 32) as u32,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessState {
    Alive,
    Exiting,
    Zombie,
    Terminated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessError {
    InvalidState,
    DuplicateThread,
    MissingThread,
    ThreadCapacityExceeded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessLifecycle {
    id: ProcessId,
    state: ProcessState,
    exit_code: i32,
}

impl ProcessLifecycle {
    pub const fn new(id: ProcessId) -> Self {
        Self {
            id,
            state: ProcessState::Alive,
            exit_code: 0,
        }
    }

    pub const fn id(self) -> ProcessId {
        self.id
    }

    pub const fn state(self) -> ProcessState {
        self.state
    }

    pub const fn exit_code(self) -> i32 {
        self.exit_code
    }

    pub fn record_thread_exit(&mut self, exit_code: i32) -> Result<(), ProcessError> {
        if self.state != ProcessState::Alive && self.state != ProcessState::Exiting {
            return Err(ProcessError::InvalidState);
        }
        if self.exit_code == 0 && exit_code != 0 {
            self.exit_code = exit_code;
        }
        Ok(())
    }

    pub fn mark_exiting(&mut self) -> Result<(), ProcessError> {
        if self.state != ProcessState::Alive {
            return Err(ProcessError::InvalidState);
        }
        self.state = ProcessState::Exiting;
        Ok(())
    }

    pub fn mark_zombie(&mut self) -> Result<(), ProcessError> {
        if self.state != ProcessState::Exiting {
            return Err(ProcessError::InvalidState);
        }
        self.state = ProcessState::Zombie;
        Ok(())
    }

    pub fn mark_terminated(&mut self) -> Result<(), ProcessError> {
        if self.state != ProcessState::Zombie {
            return Err(ProcessError::InvalidState);
        }
        self.state = ProcessState::Terminated;
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct ProcessSlot {
    generation: u32,
    occupied: bool,
    retired: bool,
}

impl ProcessSlot {
    const EMPTY: Self = Self {
        generation: 0,
        occupied: false,
        retired: false,
    };
}

pub struct ProcessSlotPool<const N: usize> {
    slots: [ProcessSlot; N],
}

impl<const N: usize> ProcessSlotPool<N> {
    pub const fn new() -> Self {
        Self {
            slots: [ProcessSlot::EMPTY; N],
        }
    }

    pub fn allocate(&mut self) -> Result<ProcessId, SlotError> {
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.occupied || slot.retired {
                continue;
            }
            let Some(generation) = slot.generation.checked_add(1) else {
                slot.retired = true;
                continue;
            };
            slot.generation = generation;
            slot.occupied = true;
            return Ok(ProcessId {
                slot: index,
                generation,
            });
        }
        Err(SlotError::CapacityExceeded)
    }

    pub fn release(&mut self, id: ProcessId) -> Result<(), SlotError> {
        let Some(slot) = self.slots.get_mut(id.slot) else {
            return Err(SlotError::InvalidSlot);
        };
        if !slot.occupied {
            return Err(SlotError::AlreadyReleased);
        }
        if slot.generation != id.generation {
            return Err(SlotError::StaleId);
        }
        slot.occupied = false;
        if slot.generation == u32::MAX {
            slot.retired = true;
        }
        Ok(())
    }

    pub fn is_allocated(&self, id: ProcessId) -> bool {
        self.slots
            .get(id.slot)
            .is_some_and(|slot| slot.occupied && slot.generation == id.generation)
    }

    pub fn available(&self) -> usize {
        self.slots
            .iter()
            .filter(|slot| !slot.occupied && !slot.retired)
            .count()
    }
}

impl<const N: usize> Default for ProcessSlotPool<N> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct ProcessControlBlock<const N: usize> {
    lifecycle: ProcessLifecycle,
    threads: [Option<ThreadId>; N],
    thread_count: usize,
}

impl<const N: usize> ProcessControlBlock<N> {
    pub const fn new(id: ProcessId) -> Self {
        Self {
            lifecycle: ProcessLifecycle::new(id),
            threads: [None; N],
            thread_count: 0,
        }
    }

    pub const fn lifecycle(&self) -> ProcessLifecycle {
        self.lifecycle
    }

    pub const fn thread_count(&self) -> usize {
        self.thread_count
    }

    pub fn contains_thread(&self, id: ThreadId) -> bool {
        self.threads[..self.thread_count].contains(&Some(id))
    }

    pub fn attach_thread(&mut self, id: ThreadId) -> Result<(), ProcessError> {
        if self.lifecycle.state() != ProcessState::Alive {
            return Err(ProcessError::InvalidState);
        }
        if self.contains_thread(id) {
            return Err(ProcessError::DuplicateThread);
        }
        if self.thread_count == N {
            return Err(ProcessError::ThreadCapacityExceeded);
        }
        self.threads[self.thread_count] = Some(id);
        self.thread_count += 1;
        Ok(())
    }

    pub fn detach_thread(&mut self, id: ThreadId, exit_code: i32) -> Result<bool, ProcessError> {
        if !self.contains_thread(id) {
            return Err(ProcessError::MissingThread);
        }
        self.lifecycle.record_thread_exit(exit_code)?;
        let index = self.threads[..self.thread_count]
            .iter()
            .position(|thread| *thread == Some(id))
            .ok_or(ProcessError::MissingThread)?;
        for current in index..self.thread_count - 1 {
            self.threads[current] = self.threads[current + 1];
        }
        self.thread_count -= 1;
        self.threads[self.thread_count] = None;
        if self.thread_count == 0 {
            if self.lifecycle.state() == ProcessState::Alive {
                self.lifecycle.mark_exiting()?;
            }
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn mark_zombie(&mut self) -> Result<(), ProcessError> {
        if self.thread_count != 0 {
            return Err(ProcessError::InvalidState);
        }
        self.lifecycle.mark_zombie()
    }

    pub fn mark_terminated(&mut self) -> Result<(), ProcessError> {
        self.lifecycle.mark_terminated()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunQueueError {
    Full,
    AlreadyQueued,
    NotQueued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeSlice {
    quantum: u8,
    remaining: u8,
}

impl TimeSlice {
    pub const fn new(quantum: u8) -> Self {
        Self {
            quantum,
            remaining: quantum,
        }
    }

    pub fn tick(&mut self) -> bool {
        if self.remaining > 0 {
            self.remaining -= 1;
        }
        self.remaining == 0
    }

    pub fn reset(&mut self) {
        self.remaining = self.quantum;
    }

    pub const fn remaining(&self) -> u8 {
        self.remaining
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeadlineQueueError {
    Full,
    AlreadyQueued,
    NotQueued,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DeadlineEntry {
    id: ThreadId,
    deadline: u64,
}

pub struct DeadlineQueue<const N: usize> {
    entries: [Option<DeadlineEntry>; N],
    len: usize,
}

impl<const N: usize> DeadlineQueue<N> {
    pub const fn new() -> Self {
        Self {
            entries: [None; N],
            len: 0,
        }
    }

    pub fn enqueue(&mut self, id: ThreadId, deadline: u64) -> Result<(), DeadlineQueueError> {
        if self.entries[..self.len]
            .iter()
            .flatten()
            .any(|entry| entry.id == id)
        {
            return Err(DeadlineQueueError::AlreadyQueued);
        }
        if self.len == N {
            return Err(DeadlineQueueError::Full);
        }
        let insertion = self.entries[..self.len]
            .iter()
            .position(|entry| entry.is_some_and(|entry| entry.deadline > deadline))
            .unwrap_or(self.len);
        for index in (insertion..self.len).rev() {
            self.entries[index + 1] = self.entries[index];
        }
        self.entries[insertion] = Some(DeadlineEntry { id, deadline });
        self.len += 1;
        Ok(())
    }

    pub fn pop_due(&mut self, now: u64) -> Option<ThreadId> {
        let first = self.entries.first().copied().flatten()?;
        if first.deadline > now {
            return None;
        }
        for index in 1..self.len {
            self.entries[index - 1] = self.entries[index];
        }
        self.len -= 1;
        self.entries[self.len] = None;
        Some(first.id)
    }

    pub fn pop_latest_due(&mut self, now: u64) -> Option<ThreadId> {
        let last = self
            .entries
            .get(self.len.checked_sub(1)?)?
            .as_ref()
            .copied()?;
        if last.deadline > now {
            return None;
        }
        let id = last.id;
        self.len -= 1;
        self.entries[self.len] = None;
        Some(id)
    }

    pub fn remove(&mut self, id: ThreadId) -> Result<(), DeadlineQueueError> {
        let Some(index) = self.entries[..self.len]
            .iter()
            .position(|entry| entry.is_some_and(|entry| entry.id == id))
        else {
            return Err(DeadlineQueueError::NotQueued);
        };
        for current in index..self.len - 1 {
            self.entries[current] = self.entries[current + 1];
        }
        self.len -= 1;
        self.entries[self.len] = None;
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> Default for DeadlineQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct WaitQueue<const N: usize> {
    entries: [Option<ThreadId>; N],
    head: usize,
    len: usize,
}

impl<const N: usize> WaitQueue<N> {
    pub const fn new() -> Self {
        Self {
            entries: [None; N],
            head: 0,
            len: 0,
        }
    }

    pub fn enqueue(&mut self, id: ThreadId) -> Result<(), RunQueueError> {
        if self.contains(id) {
            return Err(RunQueueError::AlreadyQueued);
        }
        if self.len == N {
            return Err(RunQueueError::Full);
        }
        let tail = (self.head + self.len) % N;
        self.entries[tail] = Some(id);
        self.len += 1;
        Ok(())
    }

    pub fn wake_one(&mut self) -> Option<ThreadId> {
        if self.len == 0 {
            return None;
        }
        let id = self.entries[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        id
    }

    pub fn wake_all(&mut self, output: &mut [Option<ThreadId>]) -> usize {
        let count = self.len.min(output.len());
        for slot in output.iter_mut().take(count) {
            *slot = self.wake_one();
        }
        count
    }

    pub fn remove(&mut self, id: ThreadId) -> Result<(), RunQueueError> {
        let Some(offset) =
            (0..self.len).find(|offset| self.entries[(self.head + offset) % N] == Some(id))
        else {
            return Err(RunQueueError::NotQueued);
        };
        for index in offset..self.len - 1 {
            let current = (self.head + index) % N;
            let next = (self.head + index + 1) % N;
            self.entries[current] = self.entries[next];
        }
        let tail = (self.head + self.len - 1) % N;
        self.entries[tail] = None;
        self.len -= 1;
        Ok(())
    }

    pub fn contains(&self, id: ThreadId) -> bool {
        (0..self.len).any(|offset| self.entries[(self.head + offset) % N] == Some(id))
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> Default for WaitQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

pub struct RunQueue<const N: usize> {
    entries: [Option<ThreadId>; N],
    head: usize,
    len: usize,
}

impl<const N: usize> RunQueue<N> {
    pub const fn new() -> Self {
        Self {
            entries: [None; N],
            head: 0,
            len: 0,
        }
    }

    pub fn enqueue(&mut self, id: ThreadId) -> Result<(), RunQueueError> {
        if self.contains(id) {
            return Err(RunQueueError::AlreadyQueued);
        }
        if self.len == N {
            return Err(RunQueueError::Full);
        }
        let tail = (self.head + self.len) % N;
        self.entries[tail] = Some(id);
        self.len += 1;
        Ok(())
    }

    pub fn enqueue_front(&mut self, id: ThreadId) -> Result<(), RunQueueError> {
        if self.contains(id) {
            return Err(RunQueueError::AlreadyQueued);
        }
        if self.len == N {
            return Err(RunQueueError::Full);
        }
        self.head = if self.head == 0 { N - 1 } else { self.head - 1 };
        self.entries[self.head] = Some(id);
        self.len += 1;
        Ok(())
    }

    pub fn dequeue(&mut self) -> Option<ThreadId> {
        if self.len == 0 {
            return None;
        }
        let id = self.entries[self.head].take();
        self.head = (self.head + 1) % N;
        self.len -= 1;
        id
    }

    pub fn remove(&mut self, id: ThreadId) -> Result<(), RunQueueError> {
        let Some(offset) =
            (0..self.len).find(|offset| self.entries[(self.head + offset) % N] == Some(id))
        else {
            return Err(RunQueueError::NotQueued);
        };
        for index in offset..self.len - 1 {
            let current = (self.head + index) % N;
            let next = (self.head + index + 1) % N;
            self.entries[current] = self.entries[next];
        }
        let tail = (self.head + self.len - 1) % N;
        self.entries[tail] = None;
        self.len -= 1;
        Ok(())
    }

    pub fn contains(&self, id: ThreadId) -> bool {
        (0..self.len).any(|offset| self.entries[(self.head + offset) % N] == Some(id))
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> Default for RunQueue<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifecycle_enforces_ready_running_blocked_and_terminated_transitions() {
        let id = ThreadId {
            slot: 1,
            generation: 1,
        };
        let mut lifecycle = ThreadLifecycle::new(id, ThreadState::Ready);
        assert_eq!(lifecycle.mark_running(), Ok(()));
        assert_eq!(lifecycle.mark_blocked(), Ok(()));
        assert_eq!(lifecycle.mark_ready(), Ok(()));
        assert_eq!(lifecycle.mark_running(), Ok(()));
        assert_eq!(lifecycle.terminate(), Ok(()));
        assert_eq!(lifecycle.state(), ThreadState::Terminated);
        assert_eq!(lifecycle.mark_running(), Err(TransitionError::InvalidState));
        assert_eq!(lifecycle.terminate(), Err(TransitionError::InvalidState));
    }

    #[test]
    fn run_queue_is_fifo_and_round_robin() {
        let mut pool = ThreadSlotPool::<3>::new();
        let first = pool.allocate().unwrap();
        let second = pool.allocate().unwrap();
        let third = pool.allocate().unwrap();
        let mut queue = RunQueue::<3>::new();

        queue.enqueue(first).unwrap();
        queue.enqueue(second).unwrap();
        assert_eq!(queue.dequeue(), Some(first));
        queue.enqueue(first).unwrap();
        queue.enqueue(third).unwrap();
        assert_eq!(queue.dequeue(), Some(second));
        assert_eq!(queue.dequeue(), Some(first));
        assert_eq!(queue.dequeue(), Some(third));
        assert!(queue.is_empty());
    }

    #[test]
    fn run_queue_rejects_duplicate_and_capacity_overflow() {
        let mut pool = ThreadSlotPool::<3>::new();
        let first = pool.allocate().unwrap();
        let second = pool.allocate().unwrap();
        let third = pool.allocate().unwrap();
        let mut queue = RunQueue::<2>::new();

        queue.enqueue(first).unwrap();
        assert_eq!(queue.enqueue(first), Err(RunQueueError::AlreadyQueued));
        queue.enqueue(second).unwrap();
        assert_eq!(queue.enqueue(third), Err(RunQueueError::Full));
        assert_eq!(queue.remove(first), Ok(()));
        assert_eq!(queue.remove(first), Err(RunQueueError::NotQueued));
        queue.enqueue(third).unwrap();
        assert_eq!(queue.dequeue(), Some(second));
        assert_eq!(queue.dequeue(), Some(third));
    }

    #[test]
    fn reaping_releases_slots_without_reusing_stale_ids() {
        let mut pool = ThreadSlotPool::<1>::new();
        let first = pool.allocate().unwrap();
        assert_eq!(pool.available(), 0);
        assert!(pool.is_allocated(first));
        pool.release(first).unwrap();
        assert_eq!(pool.available(), 1);
        assert!(!pool.is_allocated(first));

        let replacement = pool.allocate().unwrap();
        assert_eq!(replacement.slot(), first.slot());
        assert_ne!(replacement.generation(), first.generation());
        assert_eq!(pool.release(first), Err(SlotError::StaleId));
        assert!(pool.is_allocated(replacement));
    }

    #[test]
    fn process_tracks_member_threads_and_becomes_zombie_after_last_reap() {
        let mut process_slots = ProcessSlotPool::<2>::new();
        let process_id = process_slots.allocate().unwrap();
        let mut thread_slots = ThreadSlotPool::<2>::new();
        let first = thread_slots.allocate().unwrap();
        let second = thread_slots.allocate().unwrap();
        let mut process = ProcessControlBlock::<2>::new(process_id);

        assert_eq!(process.lifecycle().state(), ProcessState::Alive);
        process.attach_thread(first).unwrap();
        process.attach_thread(second).unwrap();
        assert_eq!(process.thread_count(), 2);
        assert!(process.contains_thread(first));
        assert!(process.contains_thread(second));
        assert_eq!(
            process.attach_thread(first),
            Err(ProcessError::DuplicateThread)
        );

        assert_eq!(process.detach_thread(first, 0), Ok(false));
        assert_eq!(process.lifecycle().state(), ProcessState::Alive);
        assert_eq!(process.detach_thread(second, 23), Ok(true));
        assert_eq!(process.thread_count(), 0);
        assert_eq!(process.lifecycle().state(), ProcessState::Exiting);
        assert_eq!(process.lifecycle().exit_code(), 23);
        process.mark_zombie().unwrap();
        assert_eq!(process.lifecycle().state(), ProcessState::Zombie);
        process.mark_terminated().unwrap();
        assert_eq!(process.lifecycle().state(), ProcessState::Terminated);
    }

    #[test]
    fn process_id_generation_rejects_stale_handles_after_reap() {
        let mut pool = ProcessSlotPool::<1>::new();
        let first = pool.allocate().unwrap();
        assert!(pool.is_allocated(first));
        pool.release(first).unwrap();
        let replacement = pool.allocate().unwrap();

        assert_eq!(replacement.slot(), first.slot());
        assert_ne!(replacement.generation(), first.generation());
        assert_eq!(ProcessId::from_u64(first.as_u64()), first);
        assert!(!pool.is_allocated(first));
        assert_eq!(pool.release(first), Err(SlotError::StaleId));
        assert!(pool.is_allocated(replacement));
    }

    #[test]
    fn repeated_process_and_thread_creation_returns_all_slots() {
        let mut processes = ProcessSlotPool::<1>::new();
        let mut threads = ThreadSlotPool::<2>::new();
        for cycle in 0..128 {
            let process_id = processes.allocate().unwrap();
            let thread_id = threads.allocate().unwrap();
            let mut process = ProcessControlBlock::<1>::new(process_id);
            process.attach_thread(thread_id).unwrap();
            assert_eq!(process.detach_thread(thread_id, cycle), Ok(true));
            process.mark_zombie().unwrap();
            process.mark_terminated().unwrap();
            threads.release(thread_id).unwrap();
            processes.release(process_id).unwrap();
            assert_eq!(processes.available(), 1);
            assert_eq!(threads.available(), 2);
        }
    }

    #[test]
    fn exhausted_generation_retires_slot_and_uses_next_available_slot() {
        let mut pool = ThreadSlotPool::<2>::new();
        pool.slots[0].generation = u32::MAX;

        let id = pool.allocate().unwrap();
        assert_eq!(id.slot(), 1);
        assert_eq!(pool.available(), 0);
    }

    #[test]
    fn time_slice_expires_after_quantum_ticks_and_resets() {
        let mut slice = TimeSlice::new(3);
        assert_eq!(slice.remaining(), 3);
        assert!(!slice.tick());
        assert!(!slice.tick());
        assert!(slice.tick());
        assert!(slice.tick());
        slice.reset();
        assert_eq!(slice.remaining(), 3);
    }

    #[test]
    fn deadline_queue_wakes_in_deadline_order_and_keeps_equal_order() {
        let mut pool = ThreadSlotPool::<3>::new();
        let first = pool.allocate().unwrap();
        let second = pool.allocate().unwrap();
        let third = pool.allocate().unwrap();
        let mut deadlines = DeadlineQueue::<3>::new();

        deadlines.enqueue(first, 30).unwrap();
        deadlines.enqueue(second, 10).unwrap();
        deadlines.enqueue(third, 10).unwrap();
        assert_eq!(deadlines.pop_due(9), None);
        assert_eq!(deadlines.pop_due(10), Some(second));
        assert_eq!(deadlines.pop_due(10), Some(third));
        assert_eq!(deadlines.pop_due(29), None);
        assert_eq!(deadlines.pop_due(30), Some(first));
        assert!(deadlines.is_empty());
    }

    #[test]
    fn sleeping_thread_transitions_from_running_to_blocked_to_ready_when_due() {
        let id = ThreadId {
            slot: 2,
            generation: 1,
        };
        let mut lifecycle = ThreadLifecycle::new(id, ThreadState::Running);
        let mut deadlines = DeadlineQueue::<1>::new();

        lifecycle.mark_blocked().unwrap();
        deadlines.enqueue(id, 25).unwrap();
        assert_eq!(lifecycle.state(), ThreadState::Blocked);
        assert_eq!(deadlines.pop_due(24), None);
        assert_eq!(deadlines.pop_due(25), Some(id));
        lifecycle.mark_ready().unwrap();
        assert_eq!(lifecycle.state(), ThreadState::Ready);
    }

    #[test]
    fn waking_deadlines_at_front_preserves_earliest_first_order() {
        let mut pool = ThreadSlotPool::<3>::new();
        let first = pool.allocate().unwrap();
        let second = pool.allocate().unwrap();
        let third = pool.allocate().unwrap();
        let mut deadlines = DeadlineQueue::<3>::new();
        let mut ready = RunQueue::<3>::new();

        deadlines.enqueue(first, 10).unwrap();
        deadlines.enqueue(second, 20).unwrap();
        deadlines.enqueue(third, 15).unwrap();
        while let Some(id) = deadlines.pop_latest_due(20) {
            ready.enqueue_front(id).unwrap();
        }
        assert_eq!(ready.dequeue(), Some(first));
        assert_eq!(ready.dequeue(), Some(third));
        assert_eq!(ready.dequeue(), Some(second));
    }

    #[test]
    fn wait_queue_wakes_one_or_all_in_fifo_order() {
        let mut pool = ThreadSlotPool::<3>::new();
        let first = pool.allocate().unwrap();
        let second = pool.allocate().unwrap();
        let third = pool.allocate().unwrap();
        let mut waiters = WaitQueue::<3>::new();

        waiters.enqueue(first).unwrap();
        waiters.enqueue(second).unwrap();
        waiters.enqueue(third).unwrap();
        assert_eq!(waiters.wake_one(), Some(first));
        let mut output = [None; 3];
        assert_eq!(waiters.wake_all(&mut output), 2);
        assert_eq!(output, [Some(second), Some(third), None]);
        assert!(waiters.is_empty());
    }
}
