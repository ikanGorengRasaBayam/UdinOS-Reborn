// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

pub const STACK_SLOT_CAPACITY: usize = 64;
pub const MAX_GUARDED_STACK_PAGES: usize = 16;
const UNOWNED_CPU: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackSlotToken {
    slot: usize,
    generation: u64,
}

impl StackSlotToken {
    pub const fn slot(&self) -> usize {
        self.slot
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackSlotError {
    InvalidSlot,
    CapacityExceeded,
    AlreadyInUse,
    AlreadyAllocated,
    GenerationExhausted,
    StaleHandle,
    AlreadyReleased,
    InvalidPageCount,
    FrameOutOfMemory,
    MappingFailed,
    RollbackFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StackBacking {
    token: StackSlotToken,
    frames: [u64; MAX_GUARDED_STACK_PAGES],
    page_count: usize,
}

pub struct StackSlotAllocator {
    active: [bool; STACK_SLOT_CAPACITY],
    allocation_started: [bool; STACK_SLOT_CAPACITY],
    generations: [u64; STACK_SLOT_CAPACITY],
    owners: [u32; STACK_SLOT_CAPACITY],
    provisional_owners: [bool; STACK_SLOT_CAPACITY],
}

impl StackSlotAllocator {
    pub const fn new() -> Self {
        Self {
            active: [false; STACK_SLOT_CAPACITY],
            allocation_started: [false; STACK_SLOT_CAPACITY],
            generations: [0; STACK_SLOT_CAPACITY],
            owners: [UNOWNED_CPU; STACK_SLOT_CAPACITY],
            provisional_owners: [false; STACK_SLOT_CAPACITY],
        }
    }

    pub fn active_count(&self) -> usize {
        self.active.iter().filter(|active| **active).count()
    }

    pub fn reserve(&mut self, requested: Option<usize>) -> Result<StackSlotToken, StackSlotError> {
        self.reserve_matching(requested, None)
    }

    pub fn reserve_for_cpu(&mut self, cpu: u32) -> Result<StackSlotToken, StackSlotError> {
        self.reserve_matching(None, Some(cpu))
    }

    fn reserve_matching(
        &mut self,
        requested: Option<usize>,
        cpu: Option<u32>,
    ) -> Result<StackSlotToken, StackSlotError> {
        let slot = if let Some(slot) = requested {
            if slot >= STACK_SLOT_CAPACITY {
                return Err(StackSlotError::InvalidSlot);
            }
            if self.active[slot] {
                return Err(StackSlotError::AlreadyInUse);
            }
            if cpu.is_some_and(|cpu| self.owners[slot] != UNOWNED_CPU && self.owners[slot] != cpu) {
                return Err(StackSlotError::AlreadyInUse);
            }
            slot
        } else {
            self.active
                .iter()
                .enumerate()
                .position(|(slot, active)| {
                    !active
                        && self.generations[slot] < u64::MAX
                        && cpu.map_or(true, |cpu| {
                            self.owners[slot] == UNOWNED_CPU || self.owners[slot] == cpu
                        })
                })
                .ok_or(StackSlotError::CapacityExceeded)?
        };
        let generation = self.generations[slot]
            .checked_add(1)
            .ok_or(StackSlotError::GenerationExhausted)?;
        let newly_owned = cpu.is_some_and(|_| self.owners[slot] == UNOWNED_CPU);
        if let Some(cpu) = cpu {
            self.owners[slot] = cpu;
        }
        self.provisional_owners[slot] = newly_owned;
        self.generations[slot] = generation;
        self.active[slot] = true;
        self.allocation_started[slot] = false;
        Ok(StackSlotToken { slot, generation })
    }

    pub fn cancel(&mut self, token: StackSlotToken) -> Result<(), StackSlotError> {
        self.validate_active(token)?;
        if self.allocation_started[token.slot] {
            return Err(StackSlotError::AlreadyAllocated);
        }
        self.deactivate_unmapped_reservation(token.slot);
        Ok(())
    }

    pub fn allocate_pages<E>(
        &mut self,
        token: StackSlotToken,
        page_count: usize,
        mut allocate_frame: impl FnMut() -> Option<u64>,
        mut map_frame: impl FnMut(usize, u64) -> Result<(), E>,
        mut cleanup_mapped: impl FnMut(usize, u64) -> Result<(), E>,
        mut free_unmapped: impl FnMut(u64) -> Result<(), E>,
    ) -> Result<StackBacking, StackSlotError> {
        self.validate_active(token)?;
        self.allocation_started[token.slot] = true;
        if page_count == 0 || page_count > MAX_GUARDED_STACK_PAGES {
            self.deactivate_unmapped_reservation(token.slot);
            return Err(StackSlotError::InvalidPageCount);
        }

        let mut frames = [0; MAX_GUARDED_STACK_PAGES];
        let mut mapped = 0;
        while mapped < page_count {
            let Some(frame) = allocate_frame() else {
                if !rollback_mapped(mapped, &frames, &mut cleanup_mapped) {
                    return Err(StackSlotError::RollbackFailed);
                }
                self.deactivate_unmapped_reservation(token.slot);
                return Err(StackSlotError::FrameOutOfMemory);
            };
            if map_frame(mapped, frame).is_err() {
                let failed_frame_freed = free_unmapped(frame).is_ok();
                let previous_mappings_freed = rollback_mapped(mapped, &frames, &mut cleanup_mapped);
                if !failed_frame_freed || !previous_mappings_freed {
                    return Err(StackSlotError::RollbackFailed);
                }
                self.deactivate_unmapped_reservation(token.slot);
                return Err(StackSlotError::MappingFailed);
            }
            frames[mapped] = frame;
            mapped += 1;
        }

        self.provisional_owners[token.slot] = false;
        Ok(StackBacking {
            token,
            frames,
            page_count,
        })
    }

    pub fn release<E>(
        &mut self,
        backing: StackBacking,
        mut cleanup_mapped: impl FnMut(usize, u64) -> Result<(), E>,
        release_guard: impl FnOnce() -> Result<(), E>,
    ) -> Result<(), StackSlotError> {
        self.validate_active(backing.token)?;
        if backing.page_count == 0 || backing.page_count > MAX_GUARDED_STACK_PAGES {
            return Err(StackSlotError::StaleHandle);
        }
        for index in (0..backing.page_count).rev() {
            if cleanup_mapped(index, backing.frames[index]).is_err() {
                return Err(StackSlotError::RollbackFailed);
            }
        }
        if release_guard().is_err() {
            return Err(StackSlotError::RollbackFailed);
        }
        self.active[backing.token.slot] = false;
        Ok(())
    }

    fn validate_active(&self, token: StackSlotToken) -> Result<(), StackSlotError> {
        if token.slot >= STACK_SLOT_CAPACITY {
            return Err(StackSlotError::InvalidSlot);
        }
        if !self.active[token.slot] {
            return Err(StackSlotError::AlreadyReleased);
        }
        if self.generations[token.slot] != token.generation {
            return Err(StackSlotError::StaleHandle);
        }
        Ok(())
    }

    fn deactivate_unmapped_reservation(&mut self, slot: usize) {
        self.active[slot] = false;
        self.allocation_started[slot] = false;
        if self.provisional_owners[slot] {
            self.owners[slot] = UNOWNED_CPU;
            self.provisional_owners[slot] = false;
        }
    }
}

impl Default for StackSlotAllocator {
    fn default() -> Self {
        Self::new()
    }
}

fn rollback_mapped<E>(
    count: usize,
    frames: &[u64; MAX_GUARDED_STACK_PAGES],
    cleanup_mapped: &mut impl FnMut(usize, u64) -> Result<(), E>,
) -> bool {
    let mut success = true;
    for index in (0..count).rev() {
        success &= cleanup_mapped(index, frames[index]).is_ok();
    }
    success
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    fn simulated_stack(
        allocator: &mut StackSlotAllocator,
        frame_limit: usize,
        fail_map_at: Option<usize>,
    ) -> (Result<StackBacking, StackSlotError>, usize, usize) {
        let token = allocator.reserve(None).unwrap();
        let allocated_frames = Cell::new(0);
        let mapped_frames = Cell::new(0);
        let result = allocator.allocate_pages(
            token,
            4,
            || {
                if allocated_frames.get() == frame_limit {
                    return None;
                }
                allocated_frames.set(allocated_frames.get() + 1);
                Some(allocated_frames.get() as u64)
            },
            |index, _| {
                if fail_map_at == Some(index) {
                    Err(())
                } else {
                    mapped_frames.set(mapped_frames.get() + 1);
                    Ok(())
                }
            },
            |_, _| {
                mapped_frames.set(mapped_frames.get() - 1);
                allocated_frames.set(allocated_frames.get() - 1);
                Ok(())
            },
            |_| {
                allocated_frames.set(allocated_frames.get() - 1);
                Ok(())
            },
        );
        (result, allocated_frames.get(), mapped_frames.get())
    }

    #[test]
    fn active_count_tracks_reserved_stack_slots() {
        let mut allocator = StackSlotAllocator::new();
        assert_eq!(allocator.active_count(), 0);
        let token = allocator.reserve(None).unwrap();
        assert_eq!(allocator.active_count(), 1);
        allocator.cancel(token).unwrap();
        assert_eq!(allocator.active_count(), 0);
    }

    #[test]
    fn allocates_and_releases_slots_and_detects_double_free() {
        let mut allocator = StackSlotAllocator::new();
        let token = allocator.reserve(Some(3)).unwrap();
        let backing = allocator
            .allocate_pages(
                token,
                2,
                || Some(0x1000),
                |_, _| Ok::<_, ()>(()),
                |_, _| Ok::<_, ()>(()),
                |_| Ok::<_, ()>(()),
            )
            .unwrap();
        assert_eq!(
            allocator.cancel(backing.token),
            Err(StackSlotError::AlreadyAllocated)
        );
        allocator
            .release(backing, |_, _| Ok::<_, ()>(()), || Ok::<_, ()>(()))
            .unwrap();
        assert_eq!(
            allocator.release(backing, |_, _| Ok::<_, ()>(()), || Ok::<_, ()>(())),
            Err(StackSlotError::AlreadyReleased)
        );
        let reused = allocator.reserve(Some(3)).unwrap();
        assert_ne!(token, reused);
        assert_eq!(
            allocator.release(backing, |_, _| Ok::<_, ()>(()), || Ok::<_, ()>(())),
            Err(StackSlotError::StaleHandle)
        );
    }

    #[test]
    fn rolls_back_allocated_frames_when_pmm_runs_out() {
        let mut allocator = StackSlotAllocator::new();
        let (result, frames, mappings) = simulated_stack(&mut allocator, 2, None);
        assert_eq!(result, Err(StackSlotError::FrameOutOfMemory));
        assert_eq!((frames, mappings), (0, 0));
        assert_eq!(allocator.reserve(Some(0)).unwrap().slot(), 0);
    }

    #[test]
    fn rolls_back_partial_mappings_when_vmm_fails() {
        let mut allocator = StackSlotAllocator::new();
        let (result, frames, mappings) = simulated_stack(&mut allocator, 4, Some(2));
        assert_eq!(result, Err(StackSlotError::MappingFailed));
        assert_eq!((frames, mappings), (0, 0));
    }

    #[test]
    fn enforces_the_fixed_arena_capacity() {
        let mut allocator = StackSlotAllocator::new();
        let tokens: [_; STACK_SLOT_CAPACITY] =
            core::array::from_fn(|_| allocator.reserve(None).unwrap());
        assert_eq!(
            allocator.reserve(None),
            Err(StackSlotError::CapacityExceeded)
        );
        for token in tokens {
            allocator.cancel(token).unwrap();
        }
        assert_eq!(allocator.reserve(None).unwrap().slot(), 0);
    }

    #[test]
    fn keeps_successfully_used_dynamic_slots_bound_to_their_cpu() {
        let mut allocator = StackSlotAllocator::new();
        let first = allocator.reserve_for_cpu(2).unwrap();
        let backing = allocator
            .allocate_pages(
                first,
                1,
                || Some(0x1000),
                |_, _| Ok::<_, ()>(()),
                |_, _| Ok::<_, ()>(()),
                |_| Ok::<_, ()>(()),
            )
            .unwrap();
        allocator
            .release(backing, |_, _| Ok::<_, ()>(()), || Ok::<_, ()>(()))
            .unwrap();

        let other_cpu = allocator.reserve_for_cpu(3).unwrap();
        assert_ne!(other_cpu.slot(), first.slot());

        let same_cpu = allocator.reserve_for_cpu(2).unwrap();
        assert_eq!(same_cpu.slot(), first.slot());
    }

    #[test]
    fn failed_dynamic_reservations_do_not_pin_empty_slots() {
        let mut allocator = StackSlotAllocator::new();
        let cancelled = allocator.reserve_for_cpu(2).unwrap();
        allocator.cancel(cancelled).unwrap();
        let other_cpu = allocator.reserve_for_cpu(3).unwrap();
        assert_eq!(other_cpu.slot(), cancelled.slot());

        for fail_mapping in [false, true] {
            let mut allocator = StackSlotAllocator::new();
            let token = allocator.reserve_for_cpu(2).unwrap();
            let result = allocator.allocate_pages(
                token,
                1,
                || fail_mapping.then_some(0x1000),
                |_, _| Err::<(), _>(()),
                |_, _| Ok::<_, ()>(()),
                |_| Ok::<_, ()>(()),
            );
            assert_eq!(
                result,
                Err(if fail_mapping {
                    StackSlotError::MappingFailed
                } else {
                    StackSlotError::FrameOutOfMemory
                })
            );
            let reassigned = allocator.reserve_for_cpu(3).unwrap();
            assert_eq!(reassigned.slot(), token.slot());
        }
    }

    #[test]
    fn rollback_failure_keeps_dynamic_slot_reserved() {
        let mut allocator = StackSlotAllocator::new();
        let token = allocator.reserve_for_cpu(2).unwrap();
        let allocated_frames = Cell::new(0);
        let result = allocator.allocate_pages(
            token,
            2,
            || {
                if allocated_frames.get() == 1 {
                    None
                } else {
                    allocated_frames.set(1);
                    Some(0x1000)
                }
            },
            |_, _| Ok::<_, ()>(()),
            |_, _| Err(()),
            |_| Ok::<_, ()>(()),
        );
        assert_eq!(result, Err(StackSlotError::RollbackFailed));
        assert_eq!(
            allocator.cancel(token),
            Err(StackSlotError::AlreadyAllocated)
        );
        let other_cpu = allocator.reserve_for_cpu(3).unwrap();
        assert_ne!(other_cpu.slot(), token.slot());
    }

    #[test]
    fn failed_page_cleanup_keeps_releasing_slot_reserved() {
        let mut allocator = StackSlotAllocator::new();
        let token = allocator.reserve_for_cpu(2).unwrap();
        let backing = allocator
            .allocate_pages(
                token,
                2,
                || Some(0x1000),
                |_, _| Ok::<_, ()>(()),
                |_, _| Ok::<_, ()>(()),
                |_| Ok::<_, ()>(()),
            )
            .unwrap();
        let cleaned_pages = Cell::new(0);
        let result = allocator.release(
            backing,
            |index, _| {
                if index == 0 {
                    Err(())
                } else {
                    cleaned_pages.set(cleaned_pages.get() + 1);
                    Ok(())
                }
            },
            || Ok::<_, ()>(()),
        );
        assert_eq!(result, Err(StackSlotError::RollbackFailed));
        assert_eq!(cleaned_pages.get(), 1);
        assert_eq!(
            allocator.reserve(Some(token.slot())),
            Err(StackSlotError::AlreadyInUse)
        );
        assert_eq!(
            allocator.cancel(token),
            Err(StackSlotError::AlreadyAllocated)
        );
    }

    #[test]
    fn failed_guard_release_keeps_stack_slot_reserved() {
        let mut allocator = StackSlotAllocator::new();
        let token = allocator.reserve_for_cpu(2).unwrap();
        let backing = allocator
            .allocate_pages(
                token,
                1,
                || Some(0x1000),
                |_, _| Ok::<_, ()>(()),
                |_, _| Ok::<_, ()>(()),
                |_| Ok::<_, ()>(()),
            )
            .unwrap();
        let cleaned_pages = Cell::new(0);
        let result = allocator.release(
            backing,
            |_, _| {
                cleaned_pages.set(cleaned_pages.get() + 1);
                Ok::<_, ()>(())
            },
            || Err(()),
        );
        assert_eq!(result, Err(StackSlotError::RollbackFailed));
        assert_eq!(cleaned_pages.get(), 1);
        assert_eq!(
            allocator.reserve(Some(token.slot())),
            Err(StackSlotError::AlreadyInUse)
        );
        assert_eq!(
            allocator.cancel(token),
            Err(StackSlotError::AlreadyAllocated)
        );
    }

    #[test]
    fn exhausted_generation_never_wraps_or_pins_slot() {
        let mut allocator = StackSlotAllocator::new();
        allocator.generations[0] = u64::MAX;
        assert_eq!(
            allocator.reserve(Some(0)),
            Err(StackSlotError::GenerationExhausted)
        );
        assert_eq!(allocator.owners[0], UNOWNED_CPU);
        assert!(!allocator.active[0]);

        let next = allocator.reserve_for_cpu(3).unwrap();
        assert_eq!(next.slot(), 1);
    }
}
