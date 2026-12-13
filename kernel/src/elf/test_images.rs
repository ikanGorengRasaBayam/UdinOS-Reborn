// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use alloc::vec;
use alloc::vec::Vec;

const ELF_HEADER_SIZE: usize = 64;
const PROGRAM_HEADER_SIZE: usize = 56;
const PAGE_SIZE: usize = 4096;

pub(crate) fn valid() -> Vec<u8> {
    let code = [
        0xb8, 0x04, 0, 0, 0, 0x0f, 0x05, 0xb8, 0x01, 0, 0, 0, 0xbf, 0x01, 0, 0, 0, 0x48, 0x8d,
        0x35, 0xe8, 0x0f, 0, 0, 0xba, 0x0c, 0, 0, 0, 0x0f, 0x05, 0x48, 0x3d, 0x0c, 0, 0, 0, 0x75,
        0x0c, 0x8b, 0x3d, 0xd2, 0x1f, 0, 0, 0xb8, 0, 0, 0, 0, 0x0f, 0x05, 0xbf, 0x63, 0, 0, 0,
        0xb8, 0, 0, 0, 0, 0x0f, 0x05,
    ];
    let rodata = b"ELF64 valid\n";
    let mut image = Vec::with_capacity(4 * PAGE_SIZE);
    image.extend_from_slice(&elf_header(3));
    image.extend_from_slice(&program_header(
        5,
        0x1000,
        0x0040_0000,
        code.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        4,
        0x2000,
        0x0040_1000,
        rodata.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        6,
        0x3000,
        0x0040_2000,
        0,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.resize(0x1000, 0);
    image.extend_from_slice(&code);
    image.resize(0x2000, 0);
    image.extend_from_slice(rodata);
    image.resize(0x3000, 0);
    image.resize(0x4000, 0);
    image
}

pub(crate) fn invalid_pointer() -> Vec<u8> {
    let code = [
        0xb8, 0x01, 0, 0, 0, 0xbf, 0x01, 0, 0, 0, 0x48, 0xbe, 0, 0, 0, 0, 0x80, 0xff, 0xff, 0xff,
        0xba, 0x01, 0, 0, 0, 0x0f, 0x05, 0x48, 0x3d, 0xf2, 0xff, 0xff, 0xff, 0x75, 0x09, 0xb8,
        0x63, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05, 0x48, 0xb8, 0, 0, 0, 0, 0x80, 0xff, 0xff, 0xff,
        0x48, 0x8b, 0x00, 0x0f, 0x05, 0xb8, 0x62, 0, 0, 0, 0x31, 0xff, 0x0f, 0x05,
    ];
    let mut image = Vec::with_capacity(2 * PAGE_SIZE);
    image.extend_from_slice(&elf_header(1));
    image.extend_from_slice(&program_header(
        5,
        0x1000,
        0x0040_0000,
        code.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.resize(0x1000, 0);
    image.extend_from_slice(&code);
    image.resize(0x2000, 0);
    image
}

pub(crate) fn mmap() -> Vec<u8> {
    let code = [
        0xb8, 0x05, 0, 0, 0, 0xbf, 0, 0, 0, 0, 0xbe, 0, 0x10, 0, 0, 0xba, 0x03, 0, 0, 0, 0x49,
        0xc7, 0xc2, 0x03, 0, 0, 0, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x78, 0x31, 0x48, 0x89, 0x05,
        0xd7, 0x1f, 0, 0, 0xc6, 0x00, 0x5a, 0x80, 0x38, 0x5a, 0x75, 0x22, 0x48, 0x8b, 0x3d, 0xc8,
        0x1f, 0, 0, 0xbe, 0, 0x10, 0, 0, 0xb8, 0x06, 0, 0, 0, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x75,
        0x0a, 0x48, 0x8b, 0x05, 0xb0, 0x1f, 0, 0, 0xc6, 0x00, 0x5a, 0xbf, 0x63, 0, 0, 0, 0xb8, 0,
        0, 0, 0, 0x0f, 0x05,
    ];
    let mut image = Vec::with_capacity(2 * PAGE_SIZE);
    image.extend_from_slice(&elf_header(2));
    image.extend_from_slice(&program_header(
        5,
        0x1000,
        0x0040_0000,
        code.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        6,
        0x2000,
        0x0040_2000,
        0,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.resize(0x1000, 0);
    image.extend_from_slice(&code);
    image.resize(0x2000, 0);
    image.resize(0x3000, 0);
    image
}

pub(crate) fn pipe_writer() -> Vec<u8> {
    let code = [
        0xb8, 0x07, 0, 0, 0, 0x48, 0x8d, 0x3d, 0xf4, 0x1f, 0, 0, 0x0f, 0x05, 0x48, 0x85, 0xc0,
        0x78, 0x42, 0x48, 0x8b, 0x3d, 0xee, 0x1f, 0, 0, 0x48, 0x8d, 0x35, 0xdf, 0x0f, 0, 0, 0xba,
        0x06, 0, 0, 0, 0xb8, 0x01, 0, 0, 0, 0x0f, 0x05, 0x48, 0x85, 0xc0, 0x78, 0x27, 0xbf, 0xf4,
        0x01, 0, 0, 0xb8, 0x03, 0, 0, 0, 0x0f, 0x05, 0x48, 0x8b, 0x3d, 0xc3, 0x1f, 0, 0, 0xb8,
        0x09, 0, 0, 0, 0x0f, 0x05, 0xbf, 0, 0, 0, 0, 0xb8, 0, 0, 0, 0, 0x0f, 0x05, 0xbf, 0x63, 0,
        0, 0, 0xb8, 0, 0, 0, 0, 0x0f, 0x05,
    ];
    let message = b"PIPE!\n";
    let mut image = Vec::with_capacity(4 * PAGE_SIZE);
    image.extend_from_slice(&elf_header(3));
    image.extend_from_slice(&program_header(
        5,
        0x1000,
        0x0040_0000,
        code.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        4,
        0x2000,
        0x0040_1000,
        message.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        6,
        0x3000,
        0x0040_2000,
        0,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.resize(0x1000, 0);
    image.extend_from_slice(&code);
    image.resize(0x2000, 0);
    image.extend_from_slice(message);
    image.resize(0x3000, 0);
    image.resize(0x4000, 0);
    image
}

pub(crate) fn pipe_reader(writer_pid: u64) -> Vec<u8> {
    let mut code = vec![
        0xbf, 0x03, 0, 0, 0, 0x48, 0xbe, 0, 0x20, 0x40, 0, 0, 0, 0, 0, 0xba, 0x06, 0, 0, 0, 0xb8,
        0x08, 0, 0, 0, 0x0f, 0x05, 0x48, 0x3d, 0x06, 0, 0, 0, 0x75, 0x6a, 0x48, 0xbe, 0, 0x20,
        0x40, 0, 0, 0, 0, 0, 0x80, 0x3e, 0x50, 0x75, 0x5b, 0x80, 0x7e, 0x01, 0x49, 0x75, 0x55,
        0x80, 0x7e, 0x02, 0x50, 0x75, 0x4f, 0x80, 0x7e, 0x03, 0x45, 0x75, 0x49, 0x80, 0x7e, 0x04,
        0x21, 0x75, 0x43, 0x80, 0x7e, 0x05, 0x0a, 0x75, 0x3d, 0x48, 0xbf,
    ];
    code.extend_from_slice(&writer_pid.to_le_bytes());
    code.extend_from_slice(&[
        0x48, 0xbe, 0x10, 0x20, 0x40, 0, 0, 0, 0, 0, 0xb8, 0x0a, 0, 0, 0, 0x0f, 0x05, 0x48, 0x39,
        0xf8,
    ]);
    code.extend_from_slice(&[
        0x75, 0x1d, 0x83, 0x3e, 0, 0x75, 0x18, 0xbf, 0x03, 0, 0, 0, 0xb8, 0x09, 0, 0, 0, 0x0f,
        0x05, 0xbf, 0, 0, 0, 0, 0xb8, 0, 0, 0, 0, 0x0f, 0x05, 0xbf, 0x63, 0, 0, 0, 0xb8, 0, 0, 0,
        0, 0x0f, 0x05,
    ]);
    let mut image = Vec::with_capacity(3 * PAGE_SIZE);
    image.extend_from_slice(&elf_header(2));
    image.extend_from_slice(&program_header(
        5,
        0x1000,
        0x0040_0000,
        code.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        6,
        0x2000,
        0x0040_2000,
        0,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.resize(0x1000, 0);
    image.extend_from_slice(&code);
    image.resize(0x2000, 0);
    image.resize(0x3000, 0);
    image
}

pub(crate) fn vfs() -> Vec<u8> {
    let mut data = Vec::new();
    let directory = add_data(&mut data, b"/udinfs_probe");
    let file = add_data(&mut data, b"/udinfs_probe/vfs.bin");
    let zero = add_data(&mut data, b"/dev/zero");
    let null = add_data(&mut data, b"/dev/null");
    let missing = add_data(&mut data, b"/missing_vfs_test");
    let pattern = add_data(&mut data, b"VFS!");
    let data_base = 0x0040_1000u64;
    let mut code = Vec::new();
    let mut failures = Vec::new();

    mov_eax(&mut code, 13);
    movabs_rdi(&mut code, data_base + directory.0 as u64);
    mov_esi(&mut code, directory.1 as u32);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 11);
    movabs_rdi(&mut code, data_base + file.0 as u64);
    mov_esi(&mut code, file.1 as u32);
    mov_edx(&mut code, 66);
    mov_r10d(&mut code, 0);
    syscall(&mut code);
    code.extend_from_slice(&[0x48, 0x83, 0xf8, 0x03, 0x0f, 0x8c]);
    failures.push(code.len());
    code.extend_from_slice(&[0; 4]);
    code.extend_from_slice(&[0x49, 0x89, 0xc4]);

    mov_eax(&mut code, 1);
    mov_rdi_r12(&mut code);
    movabs_rsi(&mut code, data_base + pattern.0 as u64);
    mov_edx(&mut code, 4);
    syscall(&mut code);
    check_rax(&mut code, 4, &mut failures);

    mov_eax(&mut code, 12);
    mov_rdi_r12(&mut code);
    mov_esi(&mut code, 0);
    mov_edx(&mut code, 0);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 8);
    mov_rdi_r12(&mut code);
    movabs_rsi(&mut code, 0x0040_2000);
    mov_edx(&mut code, 4);
    syscall(&mut code);
    check_rax(&mut code, 4, &mut failures);
    code.extend_from_slice(&[
        0x81, 0x3c, 0x25, 0x00, 0x20, 0x40, 0x00, b'V', b'F', b'S', b'!',
    ]);
    branch_ne_fail(&mut code, &mut failures);

    mov_eax(&mut code, 9);
    mov_rdi_r12(&mut code);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 11);
    movabs_rdi(&mut code, data_base + zero.0 as u64);
    mov_esi(&mut code, zero.1 as u32);
    mov_edx(&mut code, 0);
    mov_r10d(&mut code, 0);
    syscall(&mut code);
    code.extend_from_slice(&[0x48, 0x83, 0xf8, 0x03, 0x0f, 0x8c]);
    failures.push(code.len());
    code.extend_from_slice(&[0; 4]);
    code.extend_from_slice(&[0x49, 0x89, 0xc4]);

    mov_eax(&mut code, 8);
    mov_rdi_r12(&mut code);
    movabs_rsi(&mut code, 0x0040_2008);
    mov_edx(&mut code, 8);
    syscall(&mut code);
    check_rax(&mut code, 8, &mut failures);
    code.extend_from_slice(&[0x48, 0x83, 0x3c, 0x25, 0x08, 0x20, 0x40, 0x00, 0x00]);
    branch_ne_fail(&mut code, &mut failures);

    mov_eax(&mut code, 15);
    movabs_rdi(&mut code, data_base + zero.0 as u64);
    mov_esi(&mut code, zero.1 as u32);
    movabs_rdx(&mut code, 0x0040_2010);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);
    code.extend_from_slice(&[0x81, 0x3c, 0x25, 0x24, 0x20, 0x40, 0x00, 3, 0, 0, 0]);
    branch_ne_fail(&mut code, &mut failures);

    mov_eax(&mut code, 9);
    mov_rdi_r12(&mut code);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 11);
    movabs_rdi(&mut code, data_base + null.0 as u64);
    mov_esi(&mut code, null.1 as u32);
    mov_edx(&mut code, 2);
    mov_r10d(&mut code, 0);
    syscall(&mut code);
    code.extend_from_slice(&[0x48, 0x83, 0xf8, 0x03, 0x0f, 0x8c]);
    failures.push(code.len());
    code.extend_from_slice(&[0; 4]);
    code.extend_from_slice(&[0x49, 0x89, 0xc4]);

    mov_eax(&mut code, 8);
    mov_rdi_r12(&mut code);
    movabs_rsi(&mut code, 0x0040_2018);
    mov_edx(&mut code, 4);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 1);
    mov_rdi_r12(&mut code);
    movabs_rsi(&mut code, data_base + pattern.0 as u64);
    mov_edx(&mut code, 4);
    syscall(&mut code);
    check_rax(&mut code, 4, &mut failures);
    mov_eax(&mut code, 9);
    mov_rdi_r12(&mut code);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 11);
    movabs_rdi(&mut code, data_base + missing.0 as u64);
    mov_esi(&mut code, missing.1 as u32);
    mov_edx(&mut code, 0);
    mov_r10d(&mut code, 0);
    syscall(&mut code);
    check_rax(&mut code, u32::MAX - 1, &mut failures);

    mov_eax(&mut code, 11);
    movabs_rdi(&mut code, 0xffff_8000_0000_0000);
    mov_esi(&mut code, 1);
    mov_edx(&mut code, 0);
    mov_r10d(&mut code, 0);
    syscall(&mut code);
    check_rax(&mut code, u32::MAX - 13, &mut failures);

    mov_eax(&mut code, 14);
    movabs_rdi(&mut code, data_base + file.0 as u64);
    mov_esi(&mut code, file.1 as u32);
    syscall(&mut code);
    check_rax(&mut code, 0, &mut failures);

    mov_eax(&mut code, 0);
    mov_edi(&mut code, 0);
    syscall(&mut code);
    let failure_target = code.len();
    mov_eax(&mut code, 0);
    mov_edi(&mut code, 99);
    syscall(&mut code);
    patch_branches(&mut code, &failures, failure_target);

    let mut image = Vec::with_capacity(4 * PAGE_SIZE);
    image.extend_from_slice(&elf_header(3));
    image.extend_from_slice(&program_header(
        5,
        0x1000,
        0x0040_0000,
        code.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        4,
        0x2000,
        data_base,
        data.len() as u64,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.extend_from_slice(&program_header(
        6,
        0x3000,
        0x0040_2000,
        0,
        PAGE_SIZE as u64,
        0x1000,
    ));
    image.resize(0x1000, 0);
    image.extend_from_slice(&code);
    image.resize(0x2000, 0);
    image.extend_from_slice(&data);
    image.resize(0x3000, 0);
    image.resize(0x4000, 0);
    image
}

fn add_data(data: &mut Vec<u8>, bytes: &[u8]) -> (usize, usize) {
    let offset = data.len();
    data.extend_from_slice(bytes);
    (offset, bytes.len())
}

fn mov_eax(code: &mut Vec<u8>, value: u32) {
    code.push(0xb8);
    code.extend_from_slice(&value.to_le_bytes());
}

fn mov_edi(code: &mut Vec<u8>, value: u32) {
    code.push(0xbf);
    code.extend_from_slice(&value.to_le_bytes());
}

fn mov_esi(code: &mut Vec<u8>, value: u32) {
    code.push(0xbe);
    code.extend_from_slice(&value.to_le_bytes());
}

fn mov_edx(code: &mut Vec<u8>, value: u32) {
    code.push(0xba);
    code.extend_from_slice(&value.to_le_bytes());
}

fn mov_r10d(code: &mut Vec<u8>, value: u32) {
    code.extend_from_slice(&[0x41, 0xba]);
    code.extend_from_slice(&value.to_le_bytes());
}

fn movabs_rdi(code: &mut Vec<u8>, value: u64) {
    code.extend_from_slice(&[0x48, 0xbf]);
    code.extend_from_slice(&value.to_le_bytes());
}

fn movabs_rsi(code: &mut Vec<u8>, value: u64) {
    code.extend_from_slice(&[0x48, 0xbe]);
    code.extend_from_slice(&value.to_le_bytes());
}

fn movabs_rdx(code: &mut Vec<u8>, value: u64) {
    code.extend_from_slice(&[0x48, 0xba]);
    code.extend_from_slice(&value.to_le_bytes());
}

fn mov_rdi_r12(code: &mut Vec<u8>) {
    code.extend_from_slice(&[0x4c, 0x89, 0xe7]);
}

fn syscall(code: &mut Vec<u8>) {
    code.extend_from_slice(&[0x0f, 0x05]);
}

fn check_rax(code: &mut Vec<u8>, expected: u32, failures: &mut Vec<usize>) {
    code.extend_from_slice(&[0x48, 0x3d]);
    code.extend_from_slice(&expected.to_le_bytes());
    branch_ne_fail(code, failures);
}

fn branch_ne_fail(code: &mut Vec<u8>, failures: &mut Vec<usize>) {
    code.extend_from_slice(&[0x0f, 0x85]);
    failures.push(code.len());
    code.extend_from_slice(&[0; 4]);
}

fn patch_branches(code: &mut [u8], branches: &[usize], target: usize) {
    for displacement_offset in branches {
        let next_instruction = displacement_offset + 4;
        let displacement = (target as isize - next_instruction as isize) as i32;
        code[*displacement_offset..next_instruction].copy_from_slice(&displacement.to_le_bytes());
    }
}

fn elf_header(program_header_count: u16) -> [u8; ELF_HEADER_SIZE] {
    let mut header = [0u8; ELF_HEADER_SIZE];
    header[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    write_u16(&mut header, 16, 2);
    write_u16(&mut header, 18, 62);
    write_u32(&mut header, 20, 1);
    write_u64(&mut header, 24, 0x0040_0000);
    write_u64(&mut header, 32, ELF_HEADER_SIZE as u64);
    write_u16(&mut header, 52, ELF_HEADER_SIZE as u16);
    write_u16(&mut header, 54, PROGRAM_HEADER_SIZE as u16);
    write_u16(&mut header, 56, program_header_count);
    header
}

fn program_header(
    flags: u32,
    offset: u64,
    virtual_address: u64,
    file_size: u64,
    memory_size: u64,
    align: u64,
) -> [u8; PROGRAM_HEADER_SIZE] {
    let mut header = [0u8; PROGRAM_HEADER_SIZE];
    write_u32(&mut header, 0, 1);
    write_u32(&mut header, 4, flags);
    write_u64(&mut header, 8, offset);
    write_u64(&mut header, 16, virtual_address);
    write_u64(&mut header, 24, virtual_address);
    write_u64(&mut header, 32, file_size);
    write_u64(&mut header, 40, memory_size);
    write_u64(&mut header, 48, align);
    header
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}
