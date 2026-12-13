#!/usr/bin/env python3
"""Create a deterministic GPT disk image with one UdinFS test partition."""

import argparse
import os
import subprocess
import struct
import zlib

SECTOR_SIZE = 512
SECTOR_COUNT = 65536
ENTRY_COUNT = 128
ENTRY_SIZE = 128
UDINFS_TYPE_GUID = bytes(
    [
        0x7D,
        0x4D,
        0x3A,
        0x8E,
        0x4B,
        0x61,
        0x4F,
        0x52,
        0xA8,
        0x91,
        0x55,
        0x44,
        0x49,
        0x4E,
        0x46,
        0x53,
    ]
)


def build_header(current_lba, backup_lba, entries_lba, first_usable, last_usable, entries_crc):
    header = bytearray(SECTOR_SIZE)
    header[:8] = b"EFI PART"
    struct.pack_into(
        "<IIIIQQQQ",
        header,
        8,
        0x00010000,
        92,
        0,
        0,
        current_lba,
        backup_lba,
        first_usable,
        last_usable,
    )
    header[56:72] = bytes.fromhex("2143658709ab4cde8f0123456789abcd")
    struct.pack_into("<QIII", header, 72, entries_lba, ENTRY_COUNT, ENTRY_SIZE, entries_crc)
    struct.pack_into("<I", header, 16, zlib.crc32(header[:92]) & 0xFFFFFFFF)
    return header


def create_image(path, init_binary, shell_binary, utility_binary):
    entry_sectors = (ENTRY_COUNT * ENTRY_SIZE + SECTOR_SIZE - 1) // SECTOR_SIZE
    backup_entries_lba = SECTOR_COUNT - entry_sectors - 1
    first_usable = 2 + entry_sectors
    last_usable = backup_entries_lba - 1
    partition_start = 2048
    partition_sectors = ((last_usable + 1 - partition_start) // 8) * 8
    partition_last = partition_start + partition_sectors - 1

    entries = bytearray(ENTRY_COUNT * ENTRY_SIZE)
    partition = memoryview(entries)[:ENTRY_SIZE]
    partition[:16] = UDINFS_TYPE_GUID
    partition[16:32] = bytes.fromhex("00112233445546778899aabbccddeeff")
    struct.pack_into("<QQQ", partition, 32, partition_start, partition_last, 0)
    partition[56:68] = "UdinFS".encode("utf-16le")
    entries_crc = zlib.crc32(entries) & 0xFFFFFFFF

    mbr = bytearray(SECTOR_SIZE)
    mbr[446 + 4] = 0xEE
    struct.pack_into("<II", mbr, 446 + 8, 1, min(SECTOR_COUNT - 1, 0xFFFFFFFF))
    mbr[510:512] = b"\x55\xaa"

    primary = build_header(1, SECTOR_COUNT - 1, 2, first_usable, last_usable, entries_crc)
    backup = build_header(
        SECTOR_COUNT - 1,
        1,
        backup_entries_lba,
        first_usable,
        last_usable,
        entries_crc,
    )
    os.makedirs(os.path.dirname(path) or ".", exist_ok=True)
    with open(path, "wb") as image:
        image.truncate(SECTOR_COUNT * SECTOR_SIZE)
        image.seek(0)
        image.write(mbr)
        image.write(primary)
        image.write(entries)
        image.seek(backup_entries_lba * SECTOR_SIZE)
        image.write(entries)
        image.write(backup)
    subprocess.run(
        [
            "cargo",
            "run",
            "--quiet",
            "--release",
            "-p",
            "udin-storage-image",
            "--",
            path,
            init_binary,
            shell_binary,
            utility_binary,
        ],
        check=True,
        cwd=os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", required=True)
    parser.add_argument("--init-binary", required=True)
    parser.add_argument("--shell-binary", required=True)
    parser.add_argument("--utility-binary", required=True)
    arguments = parser.parse_args()
    create_image(
        arguments.output,
        arguments.init_binary,
        arguments.shell_binary,
        arguments.utility_binary,
    )


if __name__ == "__main__":
    main()
