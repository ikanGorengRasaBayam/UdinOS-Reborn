# Storage Architecture

## Status and Scope

Milestone 8.1 establishes a host-testable block contract, a GPT validator, a
strict partition slice, and a synchronous Virtio block driver for QEMU.
Milestone 8.2 adds the UdinFS v1 on-disk contract, formatter, consistency
checker, and bounded block cache. Milestone 8.3 adds mount, file/directory
operations, and a QEMU persistence/remount probe. Stage 9 mounts UdinFS through
the kernel VFS and exposes basic Ring 3 file syscalls; journaling and crash
recovery remain future work.

The kernel currently performs block operations on the BSP. APs remain parked;
the driver does not enable MSI/MSI-X or publish a shared multi-CPU request
queue.

## BlockDevice Contract

The `udin-storage` `no_std` crate defines `BlockDevice: Send + Sync`:

- `sector_size()` returns the logical sector size in bytes.
- `sector_count()` returns the number of addressable sectors as `u64`.
- `read_sectors(lba, count, buf)` and `write_sectors(...)` use 64-bit starting
  LBAs. `buf.len()` must be exactly `count * sector_size`, with checked
  arithmetic; a partial sector is invalid.
- `flush()` asks the device to persist prior writes. A backend without flush
  support returns `BlockError::Unsupported`.
- `read_block` / `write_block` address 4096-byte filesystem blocks (not
  sectors) and transfer exactly 4096 bytes when the logical sector size divides
  4096. They checked-multiply the block number by sectors per block before
  invoking the sector-level operation.

Operations are synchronous and return explicit bounds, buffer, device, I/O,
unsupported-operation, or timeout errors. Drivers may use bounce buffers when
the caller's buffer is not DMA suitable; the generic contract does not require
the caller to provide a physically contiguous or DMA-aligned buffer.

`PartitionSliceDevice<D>` owns a `BlockDevice` and restricts all relative LBAs
to `[start_lba, end_lba)`. Construction rejects an empty or out-of-disk range.
Every request checks the byte length, count conversion, LBA addition, and
partition boundary before translating the LBA to the underlying device.
Callers should pass a validated GPT partition range rather than the whole disk
when performing filesystem I/O.

## GPT and UdinFS Partition Type

The parser consumes the 512-byte Protective MBR, primary GPT header sector,
and exact partition-entry array bytes. It checks the MBR signature and one
protective `0xEE` entry; GPT signature `EFI PART`; revision 1.0; reserved field;
header size (92..512 bytes); IEEE CRC32 with the header CRC field zeroed;
primary/backup LBA metadata; usable-LBA bounds; entry count/size and array
location; entry-array CRC32; every non-empty partition range; and pairwise
partition overlap. The current bounded parser accepts up to 128 entries with
entry sizes of at least 128 bytes and divisible by 8. It validates the primary
table and its declared backup location; it does not yet compare the backup GPT
header/entry copy.

The UdinFS partition type is a project-assigned GUID, not an external
standardized GUID:

- Canonical GUID: `8e3a4d7d-614b-524f-a891-5544494e4653`
- On-disk GPT bytes: `7d 4d 3a 8e 4b 61 4f 52 a8 91 55 44 49 4e 46 53`

GUID matching compares the 16 on-disk bytes. `GptTable::partition(index)` also
supports lookup by entry index; `find_type()` finds the first matching type
GUID. A future formatter must assign a unique partition GUID and keep the
partition inside the usable-LBA range.

## Virtio PCI Block Driver

PCI enumeration recognizes vendor `0x1af4` and block device IDs `0x1001`
(transitional) and `0x1042` (modern). The active transport requires modern
Virtio PCI common/notify/device capabilities; a transitional device is usable
when it exposes those modern capabilities. Legacy-only I/O-port transport is
not implemented. QEMU test profiles force the modern device ID with:

```text
-drive if=none,id=udin-storage,format=raw,file=build/udin-storage.img
-device virtio-blk-pci,drive=udin-storage,disable-legacy=on
```

The driver validates capability BAR indices/ranges, maps ordinary BARs UC,
and maps assigned BARs above the 512 GiB HHDM limit in a dedicated UC MMIO
arena. It enables PCI memory decoding and bus mastering, negotiates
`VIRTIO_F_VERSION_1` and `VIRTIO_BLK_F_FLUSH` when available, and configures a
split request queue. Descriptor, available, used, request-header/status, and
data bounce storage each use a page-aligned PMM frame accessed through the HHDM.
One queue request is outstanding at a time; transfers are chunked to at most
one 4 KiB bounce page. Read, write, and flush completion use bounded polling
and return `Timeout` rather than waiting indefinitely. The bound is an
iteration limit, not a calibrated wall-clock duration.

The host tests cover queue layout, descriptor direction/shape, bounded queue
index handling, GPT CRC/range/overlap rejection, UdinFS record serialization,
fragmented extent resolution, full format/mount/write/remount/read/cleanup
cycles, invalid paths, extent limits, disk-full handling, metadata-flush fault
injection, checker corruption cases, ordered cache flushes, block-helper
translation, and partition isolation. `make qemu-test` attaches a separate
32 MiB GPT disk and checks Virtio discovery, GPT validation, UdinFS formatting
when the partition is blank, multi-block persistence across unmount/remount,
cleanup plus consistency check, out-of-partition rejection, and no transient
PMM frame leak across APIC/NX, SMP 4/8, PIC/no-NX, and KVM SMP 4 when available.
The complete matrix passed with all five profiles in the current environment.

## UdinFS v1 (Milestones 8.2-8.3)

The full on-disk contract, record offsets, CRC32 rules, bitmap conventions,
and no-journal durability guarantees are in [UDINFS.md](./UDINFS.md). All
filesystem addresses are 4096-byte block indices relative to a
`PartitionSliceDevice`; the filesystem does not access the whole disk.

`format_udinfs` initializes the bitmap, fixed inode table, empty root inode,
and identical primary/backup superblocks. `check_udinfs` independently
validates both superblocks and checks inode CRCs, extent bounds and overlaps,
bitmap ownership, and free counts. `BlockCache` is exactly 64 blocks and
flushes dirty Data, Metadata, then Superblock classes, issuing a device flush
between classes. Dirty data is never evicted to make room.

The formatter, checker, cache, and filesystem operations are host-tested
against in-memory `BlockDevice` implementations. The kernel probe mounts the
bounded GPT partition, creates and writes a file larger than 8 KiB, unmounts,
remounts and validates the data, removes the test directory, and checks
consistency. The kernel now mounts UdinFS at VFS root `/` and exposes
`/dev/null`, `/dev/zero`, `/dev/console`, and `/dev/tty`. Ring 3 syscalls access
the VFS through per-process descriptors; details and current limitations are
in [VFS.md](./VFS.md).

## Planned Physical Backends

The same `BlockDevice` contract is intended for future NVMe and AHCI/SATA
drivers. xHCI with USB Mass Storage Class (USB-MSC) is also planned for
removable block media. These are roadmap items, not implemented hardware
support. Filesystem code should depend on `BlockDevice` or a bounded partition
slice rather than PCI, BAR, DMA, or Virtio details.
