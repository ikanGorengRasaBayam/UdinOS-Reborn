// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::arch::global_asm;

global_asm!(
    r#"
.global udinos_switch_context
.type udinos_switch_context,@function
.text
.align 16
udinos_switch_context:
    pushfq
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov [rdi], rsp
    mov rsp, rsi
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    popfq
    ret
"#
);

unsafe extern "C" {
    fn udinos_switch_context(previous_rsp: *mut u64, next_rsp: u64);
}

/// Switches to a context whose stack contains the frame expected by the
/// assembly routine. Interrupt state and ownership must be prepared by caller.
///
/// # Safety
/// Both stack pointers must reference valid mapped kernel stacks, and the
/// previous stack must remain allocated until it is no longer current.
pub(crate) unsafe fn switch_context(previous_rsp: *mut u64, next_rsp: u64) {
    // SAFETY: The caller guarantees both saved stack contexts remain valid.
    unsafe { udinos_switch_context(previous_rsp, next_rsp) };
}
