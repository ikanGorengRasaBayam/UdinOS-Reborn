# UdinBoot Protocol v1

UBP v1 uses stable `#[repr(C)]` structures. `UdinBootInfo::SIZE` is 192 bytes.
`MemoryMapEntry` is 40 bytes and `FramebufferInfo` is 48 bytes.

The magic is `0x5544494e424f4f54`, version is 1.
The bootloader computes a checksum over the header excluding the checksum field.
The kernel rejects invalid magic, version, header size, memory-map metadata, or
checksum.

`memory_map_offset` is a byte offset from the beginning of `UdinBootInfo` to a
contiguous array of `MemoryMapEntry` records. The array uses the 40-byte UBP
layout, not the firmware's potentially larger descriptor stride. Its count and
entry size are provided in the header; the `memory_map` member duplicates the
first record for callers that only need the first descriptor. Each record
preserves the UEFI type, physical/virtual start, page count, and attributes.
The checksum covers the header, not the external map array; the kernel checks
the array's bounds metadata and validates each record before using it. It also
rejects the map if its first record differs from the embedded `memory_map` copy.

## Framebuffer

`FramebufferInfo` retains its 48-byte UBP v1 layout. When GOP discovery
succeeds, it describes the active mode's physical base, byte size, dimensions,
pixels per scan line, pixel format, and RGB masks. RGB-reserved and
BGR-reserved 8-bit formats use the defined UBP format identifiers; bitmask
formats require nonzero, contiguous, non-overlapping RGB masks. The bootloader
accepts only GOP mode-info version 0, rejects overlapping reserved/color
bitmasks, and does not change the active firmware mode. BLT-only, absent, or
malformed GOP modes produce an empty `FramebufferInfo` and set
`UBP_FLAG_FRAMEBUFFER_UNSUPPORTED`.

`UBP_FLAG_FRAMEBUFFER_PRESENT` must agree with `FramebufferInfo::size != 0`;
present and unsupported may not both be set. An empty framebuffer without
either flag remains valid for compatibility. The kernel revalidates the
metadata, page-rounds the physical range with checked arithmetic, and applies
UC cache attributes to both identity and HHDM aliases before reporting the
framebuffer as mapped. Invalid/out-of-range ranges and overlap with PMM-managed
RAM fail memory initialization. This handoff provides metadata and a mapping,
not a renderer or framebuffer console.

## Handoff
1. UEFI opens the fixed root path `\udin-kernel.elf` and reads the kernel ELF64.
   The file wrapper converts nonempty ASCII paths to terminated UTF-16 and
   rejects embedded NUL, non-ASCII, or paths longer than 31 code units rather
   than truncating them. The loader reads through a 16 MiB bounded buffer and
   rejects firmware byte counts larger than that buffer; protocol operations
   returning handles also reject success with a null handle. It closes the
   file and volume handles after the read and frees the staging buffer after
   loading the ELF, before querying the final memory map. The kernel is linked
   at `0xffff_ffff_8000_0000` with low physical
   `PT_LOAD` addresses beginning at `0x0010_0000`. UdinBoot validates segment
   bounds, canonical virtual addresses, non-overlap, executable entry
   membership, and W^X, allocates the physical image with UEFI
   `AllocateAddress`, then copies and zero-fills each segment.
2. Before `ExitBootServices`, UdinBoot locates GOP and copies the active,
   supported mode metadata into UBP; unsupported or unavailable modes are
   represented by the flag and empty framebuffer record described above.
3. Before handoff, UdinBoot prepares the first 512 GiB identity map and
   higher-half kernel mappings using the ELF segment permissions. Kernel
   physical aliases receive matching permissions; non-kernel identity
   mappings remain broad. NX entries are used only when supported, and
   EFER.NXE is enabled after `ExitBootServices`.
4. After other boot allocations are complete, UdinBoot queries the current
   UEFI memory-map size and descriptor stride. It reserves a contiguous
   LoaderData block for the header and a dynamically sized raw map buffer with
   32 descriptors of slack, capped at 1 MiB. If the first map retrieval still
   reports `EFI_BUFFER_TOO_SMALL`, UdinBoot frees the block, re-queries, and
   retries up to four allocations. It rejects a normalized map larger than
   UBP's 64 KiB capacity before calling `ExitBootServices`. A stale map key
   (`EFI_INVALID_PARAMETER`) is retried using a fresh map retrieval, up to
   eight exit attempts; other exit errors fail immediately. Once any exit
   attempt has occurred, no allocations or frees occur. If the refreshed map
   no longer fits, boot fails rather than resizing after an exit attempt. After
   successful exit, descriptors are converted in place to the smaller UBP
   entry layout.
5. Interrupts are disabled, the boot GDT and CR3 are activated, and execution
   jumps to the higher-half ELF entry in 64-bit mode with `UdinBootInfo*` in
   `rdi`. The HHDM is added by the kernel after entry.

`kernel_base` is `0xffff_ffff_8000_0000`; `kernel_physical_base` is the base of
the allocated physical load range, and `kernel_virtual_entry` is the validated
ELF entry address used for the jump. They are distinct addresses by design.

The raw UEFI map buffer is sized dynamically up to 1 MiB. The independent UBP
v1 normalized-map limit remains 64 KiB (at most 1,638 40-byte entries); maps
that exceed it are rejected before `ExitBootServices`.
