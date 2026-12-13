// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use core::arch::global_asm;

global_asm!(
    r#"
.global udinos_call_on_stack
.type udinos_call_on_stack,@function
.text
.align 16
udinos_call_on_stack:
    mov rsp, rdi
    and rsp, -16
    mov rdi, rsi
    call rdx
    ud2
"#
);

unsafe extern "C" {
    fn udinos_call_on_stack(stack_top: u64, argument: u64, callback: extern "C" fn(u64) -> !) -> !;
}

/// Starts a non-returning callback on a separate mapped stack.
///
/// # Safety
/// `stack_top` must be the aligned top of a writable mapped stack, and `callback`
/// must not return. The caller must serialize execution and keep interrupts disabled.
pub(crate) unsafe fn call_on_stack(
    stack_top: u64,
    argument: u64,
    callback: extern "C" fn(u64) -> !,
) -> ! {
    // SAFETY: The caller guarantees a mapped stack and a non-returning callback.
    unsafe { udinos_call_on_stack(stack_top, argument, callback) }
}
