# UdinFS v1 Specification

## Scope and Guarantees

UdinFS v1 defines a little-endian, block-addressed on-disk format, formatter,
consistency checker, bounded block cache, and synchronous file/directory
operations. Filesystem block I/O is relative to a bounded
`PartitionSliceDevice`, never to the whole boot disk. The implementation is
not journaled and does not promise recovery from arbitrary power loss.

The logical block size is 4096 bytes (8 logical 512-byte sectors), matching a
PMM frame. All counts and block addresses in the format are filesystem blocks,
not sectors. The device sector size must divide 4096 and the partition length
must contain an integral number of filesystem blocks.

## Disk Layout

For `T = total_blocks`, define:

```text
B = ceil(T / (4096 * 8))             allocation bitmap blocks
I = ceil(inode_count / 16)            inode table blocks
bitmap_start = 1
inode_table_start = bitmap_start + B
data_start = inode_table_start + I
backup_superblock = T - 1
data_blocks = T - 1 - data_start
```

The required ordering and half-open ranges are:

| Filesystem blocks | Contents |
| --- | --- |
| `0` | Primary superblock |
| `[1, 1+B)` | Allocation bitmap; one bit per filesystem block |
| `[1+B, 1+B+I)` | Fixed inode table; 16 256-byte inodes per block |
| `[data_start, T-1)` | Data region |
| `T-1` | Backup superblock, byte-identical to block 0 |

Geometry is invalid if arithmetic overflows, the inode count is below 2,
`data_start >= T-1`, or the bitmap cannot describe every block. Bitmap bits
are little-bit-first within each byte: bit `n % 8` of byte `n / 8` describes
filesystem block `n`. All metadata blocks `[0, data_start)` and the backup
superblock bit are allocated. Unused bitmap bits beyond `T` are zero.

Inode 0 is permanently invalid. Inode 1 is the root directory `/`. Inode
numbers are array indices; valid numbers range from 1 through
`inode_count - 1`. An inode with mode zero is free. `free_inodes` excludes
reserved inode 0 and includes every unused valid inode.

## On-Disk Records

Records use explicit byte serialization and deserialization. Native structure
layout, alignment, padding, and endianness are never written directly.

### Superblock

The primary and backup superblock occupy complete 4096-byte blocks. The
following packed fields begin at byte 0; all unspecified bytes through byte
4095 are zero:

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 8 | magic `UDINFS01` |
| 8 | 4 | version (`1`) |
| 12 | 4 | block size (`4096`) |
| 16 | 8 | total blocks |
| 24 | 8 | bitmap start |
| 32 | 8 | bitmap blocks |
| 40 | 8 | inode table start |
| 48 | 8 | inode table blocks |
| 56 | 4 | inode count |
| 60 | 8 | data start |
| 68 | 8 | data blocks |
| 76 | 8 | free blocks |
| 84 | 4 | free inodes |
| 88 | 4 | root inode (`1`) |
| 92 | 16 | filesystem UUID bytes |
| 108 | 4 | CRC32 |

CRC32 is IEEE 802.3 (reflected polynomial `0xedb88320`, initial and final
XOR `0xffffffff`) over all 4096 bytes with the CRC field treated as zero.
Primary and backup records must validate independently and compare byte for
byte.

### Extent (24 bytes)

`Extent` is `{ logical_block: u64, physical_block: u64, block_count: u32,
flags: u32 }`, with fields in that order and little-endian encoding. Extents
map a contiguous logical file range to a contiguous physical data-region
range. Logical ranges in one inode must not overlap. Physical ranges may not
overlap any other extent or metadata block.

### Inode (256 bytes)

The record fields are serialized in this order:

| Offset | Size | Field |
| ---: | ---: | --- |
| 0 | 2 | mode |
| 2 | 2 | links count |
| 4 | 4 | uid |
| 8 | 4 | gid |
| 12 | 8 | size in bytes |
| 20 | 8 | creation time, nanoseconds |
| 28 | 8 | modification time, nanoseconds |
| 36 | 2 | extent count (at most 7) |
| 38 | 2 | flags |
| 40 | 168 | seven 24-byte extents |
| 208 | 32 | reserved, zero in v1 |
| 240 | 12 | reserved tail, zero in v1 |
| 252 | 4 | CRC32 |

The 12-byte reserved tail is required because the requested fields including
`reserved[32]` otherwise total 244 bytes. The CRC uses the same IEEE CRC32
algorithm over all 256 bytes with bytes 252..255 zeroed. Every active inode
(nonzero mode) must pass its checksum; inode 0 is all-zero and invalid.

Mode `0x4000` denotes a directory and `0x8000` a regular file. Other mode bits
are reserved in v1. The root inode is an empty directory with two links and no
extents immediately after formatting.

### Directory Entry (64 bytes)

`DirEntry` is `{ inode: u32, file_type: u8, name_len: u8, name: [u8; 58] }`.
The name is raw UTF-8 bytes without a terminating NUL. `name_len` must be
1..=58; unused name bytes are zero. Path resolution rejects empty components,
NUL, slashes within a component, and names longer than 58 bytes. Directories
contain `.` and `..`; unused entries have inode number zero.

## Block Cache and Durability

`BlockCache` has exactly 64 slots of 4096 bytes each (256 KiB). Each slot is
`Invalid`, `Clean`, or `Dirty`; clean slots can be evicted using bounded
least-recently-used selection. Dirty slots are not silently evicted: if every
slot is dirty and no invalid slot exists, an insertion returns `CacheFull`.
Dirty entries are associated with one of three ordered classes: `Data`,
`Metadata` (bitmap, inodes, and directory entry blocks), and `Superblock`.

The required commit sequence is:

1. Write all new data blocks and flush the device.
2. Write changed allocation bitmap and inode-table blocks and flush the device.
3. Write the primary superblock, and the backup superblock when geometry or
   free counts changed, then flush the device.

The cache flushes each class in this order and does not advance to the next
class unless all writes and that class's device flush succeed. Failed writes
remain dirty for retry. This ordering prevents newly published metadata from
preceding the data it references, but it does not make multi-block metadata
updates atomic. Without journaling, a power loss can leave a filesystem that
the checker rejects; v1 makes no recovery guarantee.

## Mount and File Operations

`UdinFs::mount` runs the consistency checker before accepting operations.
`sync` and `unmount` flush dirty cache entries in durability-class order.
The implementation supports `stat`/`open`, `readdir`, `mkdir`, `rmdir`,
`create_file`, arbitrary-offset `read_at` and `write_at`, `append`, `truncate`,
and `unlink`. Files use up to seven inline extents; allocation failure or
fragmentation requiring an eighth extent returns an explicit error. Directory
entries use fixed 64-byte slots, and regular file reads stop at EOF.

Writes allocate and initialize new data before publishing bitmap/inode and
superblock updates. Replacements to already allocated file data are in-place;
without copy-on-write or journaling, a crash during an overwrite can leave
partially updated file contents. Metadata batches are also not atomic at the
device level. The host fault-injection test verifies a failed metadata flush
does not publish the tested directory update when the mock device discards the
failed flush batch; this is not a general power-loss recovery guarantee.

The QEMU probe formats only an all-zero test partition, then creates a
multi-block file, syncs and remounts, validates the bytes, removes the test
tree, and runs `check_udinfs`. The test disk's UdinFS partition is aligned to
whole 4096-byte blocks; unused trailing GPT-usable sectors remain outside the
partition.

## Geometry Validation and Consistency Checking

Opening/checking validates magic, version, block size, CRC, exact primary/
backup equality, root inode number, all checked region arithmetic, contiguous
non-overlapping region order, bitmap coverage, and device capacity. Device
capacity and partition length must be whole 4096-byte blocks.

`check_udinfs` verifies every active inode checksum, extent count, logical
range non-overlap, and physical extent bounds within `[data_start, T-1)`.
It constructs the expected allocation set from all metadata blocks and
referenced extents. Duplicate references, missing allocation bits, allocated
unreferenced data blocks, nonzero out-of-volume bitmap bits, and free-count
mismatches are consistency errors.
