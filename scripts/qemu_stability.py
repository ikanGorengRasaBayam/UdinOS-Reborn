#!/usr/bin/env python3
"""Exercise boot and interactive kernel paths under QEMU/OVMF."""

import argparse
import json
import os
import re
import select
import signal
import socket
import subprocess
import tempfile
import threading
import time
from collections import Counter

PIT_INPUT_FREQUENCY_HZ = 1_193_182
PIT_TICK_DIVISOR = PIT_INPUT_FREQUENCY_HZ // 100


def uptime_samples(data):
    return [
        (int(milliseconds), int(ticks))
        for milliseconds, ticks in re.findall(
            rb"Uptime: ([0-9]+) ms \(([0-9]+) PIT ticks\)", data
        )
    ]


def wait_for_uptime_samples(serial, count, timeout=5):
    deadline = time.monotonic() + timeout
    while len(uptime_samples(serial.data)) < count and time.monotonic() < deadline:
        serial.drain()
        time.sleep(0.04)
    if len(uptime_samples(serial.data)) < count:
        raise AssertionError(f"uptime built-in did not produce {count} complete sample(s)")


def expected_uptime_milliseconds(ticks):
    return ticks * PIT_TICK_DIVISOR * 1000 // PIT_INPUT_FREQUENCY_HZ


class QmpClient:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.connect(path)
        self.socket.settimeout(5)
        self.buffer = bytearray()
        self.request_id = 0
        self._read_message()
        self.execute("qmp_capabilities")

    def _read_message(self, timeout=5):
        deadline = time.monotonic() + timeout
        while b"\n" not in self.buffer:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("timed out waiting for QMP response")
            self.socket.settimeout(remaining)
            data = self.socket.recv(4096)
            if not data:
                raise RuntimeError("QMP disconnected")
            self.buffer.extend(data)
        line, _, rest = self.buffer.partition(b"\n")
        self.buffer[:] = rest
        return json.loads(line)

    def execute(self, command, arguments=None, timeout=5):
        self.request_id += 1
        request_id = self.request_id
        request = {"execute": command, "id": request_id}
        if arguments is not None:
            request["arguments"] = arguments
        self.socket.sendall(json.dumps(request).encode() + b"\r\n")
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            response = self._read_message(max(0.1, deadline - time.monotonic()))
            if response.get("id") != request_id:
                continue
            if "error" in response:
                raise RuntimeError(f"QMP {command} failed: {response['error']}")
            return response.get("return")
        raise TimeoutError(f"timed out waiting for QMP {command}")

    def hmp(self, command):
        return self.execute(
            "human-monitor-command", {"command-line": command}
        )

    def close(self):
        self.socket.close()


class SerialCapture:
    def __init__(self, path):
        self.socket = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.socket.connect(path)
        self.socket.setblocking(False)
        self.data = bytearray()

    def drain(self):
        while select.select([self.socket], [], [], 0)[0]:
            chunk = self.socket.recv(8192)
            if not chunk:
                break
            self.data.extend(chunk)

    def wait_for(self, marker, count=1, timeout=5):
        expected = marker.encode()
        deadline = time.monotonic() + timeout
        while self.data.count(expected) < count and time.monotonic() < deadline:
            self.drain()
            time.sleep(0.04)
        if self.data.count(expected) < count:
            tail = self.data[-2000:].decode(errors="replace")
            raise AssertionError(
                f"missing serial marker {marker!r}; recent output:\n{tail}"
            )

    def close(self):
        self.socket.close()


def wait_for_socket(path, process, timeout=10):
    deadline = time.monotonic() + timeout
    while not os.path.exists(path) and time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"QEMU exited early with status {process.returncode}")
        time.sleep(0.05)
    if not os.path.exists(path):
        raise TimeoutError(f"QEMU socket was not created: {path}")


def key(qmp, serial, name, delay=0.07):
    qmp.hmp(f"sendkey {name} 10")
    time.sleep(delay)
    serial.drain()


def type_text(qmp, serial, text):
    key_names = {
        " ": "spc",
        ".": "dot",
        "-": "minus",
        "/": "slash",
        ">": "shift-dot",
        "<": "shift-comma",
        "|": "shift-backslash",
        "&": "shift-7",
        "$": "shift-4",
        "?": "shift-slash",
        '"': "shift-apostrophe",
        "'": "apostrophe",
        "_": "shift-minus",
        "=": "equal",
        ":": "shift-semicolon",
    }
    for character in text:
        marker = f"text=0x{ord(character):02x}"
        previous_count = serial.data.count(marker.encode())
        key(qmp, serial, key_names.get(character, character), delay=0.05)
        serial.wait_for(marker, count=previous_count + 1, timeout=2)


def submit_line(qmp, serial, text):
    type_text(qmp, serial, text)
    key(qmp, serial, "ret")


def screen_dump(qmp, path):
    qmp.hmp(f"screendump {path}")
    with open(path, "rb") as dump:
        data = dump.read()
    position = 0
    tokens = []
    while len(tokens) < 4:
        while position < len(data):
            if data[position] in b" \t\r\n":
                position += 1
            elif data[position] == ord("#"):
                newline = data.find(b"\n", position)
                position = len(data) if newline < 0 else newline + 1
            else:
                break
        start = position
        while position < len(data) and data[position] not in b" \t\r\n#":
            position += 1
        tokens.append(data[start:position])
    magic, width, height, maximum = tokens
    if magic != b"P6" or maximum != b"255":
        raise ValueError("QEMU screendump is not an 8-bit PPM image")
    if data[position : position + 2] == b"\r\n":
        position += 2
    else:
        position += 1
    pixels = data[position:]
    pixel_count = int(width) * int(height)
    if len(pixels) != pixel_count * 3:
        raise ValueError("QEMU screendump has an invalid pixel payload")
    return int(width), int(height), pixels


def stable_screen_dump(qmp, path):
    previous = screen_dump(qmp, path)
    for _ in range(8):
        time.sleep(0.05)
        current = screen_dump(qmp, path)
        if current == previous:
            return current
        previous = current
    raise AssertionError("framebuffer screendump did not stabilize")


def start_tcp_echo_server():
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    listener.bind(("0.0.0.0", 0))
    listener.listen(1)
    listener.settimeout(8)
    received = bytearray()
    errors = []

    def serve():
        try:
            connection, _ = listener.accept()
            with connection:
                connection.settimeout(8)
                while True:
                    chunk = connection.recv(4096)
                    if not chunk:
                        break
                    received.extend(chunk)
                connection.sendall(received)
        except Exception as error:  # noqa: BLE001
            errors.append(error)
        finally:
            listener.close()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return listener.getsockname()[1], received, errors, thread


def start_udp_echo_server():
    endpoint = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    endpoint.bind(("0.0.0.0", 0))
    endpoint.settimeout(8)
    received = bytearray()
    errors = []

    def serve():
        try:
            payload, peer = endpoint.recvfrom(2048)
            received.extend(payload)
            endpoint.sendto(payload, peer)
        except Exception as error:  # noqa: BLE001
            errors.append(error)
        finally:
            endpoint.close()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return endpoint.getsockname()[1], received, errors, thread


def start_sntp_server():
    endpoint = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    endpoint.bind(("0.0.0.0", 0))
    endpoint.settimeout(8)
    server_unix_seconds = int(time.time()) + 60
    requests = []
    errors = []

    def serve():
        try:
            request, peer = endpoint.recvfrom(512)
            requests.append(request)
            if len(request) < 48 or request[0] & 7 != 3:
                raise AssertionError(f"invalid SNTP client request: {request!r}")
            ntp_seconds = (server_unix_seconds + 2_208_988_800) & 0xFFFFFFFF
            timestamp = ntp_seconds.to_bytes(4, "big") + bytes(4)
            response = bytearray(48)
            response[0] = 0x24
            response[1] = 2
            response[24:32] = request[40:48]
            response[32:40] = timestamp
            response[40:48] = timestamp
            endpoint.sendto(response, peer)
        except Exception as error:  # noqa: BLE001
            errors.append(error)
        finally:
            endpoint.close()

    thread = threading.Thread(target=serve, daemon=True)
    thread.start()
    return endpoint.getsockname()[1], server_unix_seconds, requests, errors, thread


def tcp_forward_roundtrip(port, payload):
    deadline = time.monotonic() + 8
    last_error = None
    while time.monotonic() < deadline:
        connection = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        connection.settimeout(3)
        try:
            connection.connect(("127.0.0.1", port))
            connection.sendall(payload)
            connection.shutdown(socket.SHUT_WR)
            response = bytearray()
            while True:
                chunk = connection.recv(4096)
                if not chunk:
                    return bytes(response)
                response.extend(chunk)
        except OSError as error:
            last_error = error
            time.sleep(0.05)
        finally:
            connection.close()
    raise TimeoutError(f"TCP host-forward connect/echo did not complete: {last_error}")


def udp_forward_roundtrip(port, payload):
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as endpoint:
        endpoint.settimeout(0.2)
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            endpoint.sendto(payload, ("127.0.0.1", port))
            try:
                response, _ = endpoint.recvfrom(2048)
                return response
            except TimeoutError:
                continue
        raise TimeoutError("UDP host-forward echo did not complete")


def screen_non_background_pixels(qmp, path):
    width, height, pixels = screen_dump(qmp, path)
    pixel_count = width * height
    colors = Counter(
        pixels[offset : offset + 3] for offset in range(0, len(pixels), 3)
    )
    return pixel_count - colors.most_common(1)[0][1]


def sampled_screen_non_background_pixels(qmp, path):
    samples = []
    for _ in range(5):
        samples.append(screen_non_background_pixels(qmp, path))
        time.sleep(0.1)
    samples.sort()
    return samples[len(samples) // 2]


def run_profile(name, image, storage_image, ovmf_code, ovmf_vars):
    with tempfile.TemporaryDirectory(prefix=f"udin-{name}-") as directory:
        port_probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        port_probe.bind(("127.0.0.1", 0))
        forwarded_tcp_port = port_probe.getsockname()[1]
        port_probe.close()
        udp_port_probe = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        udp_port_probe.bind(("127.0.0.1", 0))
        forwarded_udp_port = udp_port_probe.getsockname()[1]
        udp_port_probe.close()
        qmp_path = os.path.join(directory, "qmp.sock")
        serial_path = os.path.join(directory, "serial.sock")
        command = [
            "qemu-system-x86_64",
            "-machine",
            "q35",
            "-m",
            "256M",
        ]
        if name == "pic-no-nx":
            command.extend(["-cpu", "qemu64,-apic,-nx"])
        elif name == "apic-kvm-multi":
            command.extend(["-enable-kvm", "-cpu", "host", "-smp", "4"])
        elif name in ("apic-multi", "apic-max-smp"):
            command.extend(["-smp", "4" if name == "apic-multi" else "8"])
        if name != "pic-no-nx":
            command.extend(
                [
                    "-device",
                    "pcie-root-port,id=udin-root-port,bus=pcie.0,addr=3.0,chassis=3,slot=3",
                ]
            )
        command.extend(
            [
                "-drive",
                f"if=pflash,format=raw,readonly=on,file={ovmf_code}",
                "-drive",
                f"if=pflash,format=raw,readonly=on,file={ovmf_vars}",
                "-drive",
                f"format=raw,file={image},if=ide",
                "-drive",
                f"if=none,id=udin-storage,format=raw,file={storage_image}",
                "-device",
                "virtio-blk-pci,drive=udin-storage,disable-legacy=on",
                "-netdev",
                "user,id=net0,ipv4=on,net=10.0.2.0/24,host=10.0.2.2,dhcpstart=10.0.2.15,"
                f"hostfwd=tcp:127.0.0.1:{forwarded_tcp_port}-:23456,"
                f"hostfwd=udp:127.0.0.1:{forwarded_udp_port}-:23457",
                "-device",
                "virtio-net-pci,netdev=net0,disable-legacy=on",
                "-display",
                "none",
                "-no-reboot",
                "-serial",
                f"unix:{serial_path},server=on,wait=off",
                "-qmp",
                f"unix:{qmp_path},server=on,wait=off",
            ]
        )
        process = None
        qmp = None
        serial = None
        try:
            process = subprocess.Popen(
                command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
            )
            wait_for_socket(qmp_path, process)
            wait_for_socket(serial_path, process)
            qmp = QmpClient(qmp_path)
            serial = SerialCapture(serial_path)

            serial.wait_for("UBP v1 validated", timeout=30)
            serial.wait_for(
                "Dynamic KernelStack: guard #PF, bottom/top access, and aligned top verified",
                timeout=5,
            )
            serial.wait_for(
                "Kernel heap self-test: slab, alignment, guard page, fragmentation, OOM, double-free, alloc collections verified",
                timeout=5,
            )
            serial.wait_for("PCI scan:", timeout=5)
            serial.wait_for("PCI capabilities:", timeout=5)
            capability_match = re.search(
                rb"PCI capabilities: ([0-9]+) lists, ([0-9]+) MSI-capable functions, "
                rb"([0-9]+) MSI-X-capable functions, ([0-9]+) entries, "
                rb"([0-9]+) malformed capability metadata; read-only, "
                rb"kernel does not enable interrupts",
                serial.data,
            )
            function_match = re.search(rb"PCI scan: ([0-9]+) functions", serial.data)
            if capability_match is None or function_match is None:
                raise AssertionError("PCI capability summary marker is malformed")
            lists, msi_functions, msix_functions, entries, malformed = map(int, capability_match.groups())
            functions = int(function_match.group(1))
            if (
                lists > functions
                or msi_functions > lists
                or msix_functions > lists
                or entries > lists * 48
                or malformed != 0
            ):
                raise AssertionError("PCI capability enumeration violated its bounds")
            serial.wait_for("PCIe extended capabilities:", timeout=5)
            extended_match = re.search(
                rb"PCIe extended capabilities: ([0-9]+) MCFG allocations, "
                rb"([0-9]+) ECAM pages, ([0-9]+) PCIe functions, "
                rb"([0-9]+) entries, ([0-9]+) malformed lists, "
                rb"([0-9]+) unavailable functions; read-only",
                serial.data,
            )
            if extended_match is None:
                raise AssertionError("PCIe ECAM summary marker is malformed")
            mcfg_allocations, ecam_pages, pcie_functions, ext_entries, ext_malformed, ecam_unavailable = map(
                int, extended_match.groups()
            )
            if (
                mcfg_allocations == 0
                or (name != "pic-no-nx" and ecam_pages == 0)
                or (name != "pic-no-nx" and ext_entries != 2)
                or (name == "pic-no-nx" and ecam_pages != 0)
                or pcie_functions != ecam_pages
                or ext_malformed != 0
                or ecam_unavailable != 0
                or ext_entries > pcie_functions * 960
            ):
                ecam_diagnostics = b"; ".join(
                    line
                    for line in serial.data.splitlines()
                    if line.startswith(
                        (b"PCIe ECAM unavailable", b"PCIe ECAM UEFI descriptor:")
                    )
                )
                raise AssertionError(
                    "PCIe ECAM/extended-capability scan failed its bounds: "
                    f"MCFG={mcfg_allocations}, pages={ecam_pages}, "
                    f"PCIe functions={pcie_functions}, entries={ext_entries}, "
                    f"malformed={ext_malformed}, unavailable={ecam_unavailable}; "
                    f"diagnostics={ecam_diagnostics.decode(errors='replace')}"
                )
            extended_records = re.findall(
                rb"PCIe extended capability [0-9a-f]{2}:[0-9a-f]{2}\.[0-7]: "
                rb"id=0x([0-9a-f]{16}), version=([0-9]+), "
                rb"offset=0x([0-9a-f]{16})",
                serial.data,
            )
            if len(extended_records) != ext_entries:
                raise AssertionError(
                    "PCIe extended-capability detail count does not match the inventory"
                )
            for capability_id_raw, version_raw, offset_raw in extended_records:
                capability_id = int(capability_id_raw, 16)
                version = int(version_raw)
                offset = int(offset_raw, 16)
                if (
                    not 1 <= capability_id < 0xffff
                    or not 1 <= version <= 15
                    or not 0x100 <= offset <= 0xffc
                    or offset % 4 != 0
                ):
                    raise AssertionError("PCIe extended-capability detail is malformed")
            msi_records = re.findall(
                rb"PCI MSI [0-9a-f]{2}:[0-9a-f]{2}\.[0-7]: enabled=(?:yes|no), "
                rb"max-messages=([0-9]+), enabled-messages=([0-9]+), "
                rb"address-bits=(32|64), per-vector-masking=(?:yes|no)",
                serial.data,
            )
            if len(msi_records) != msi_functions:
                raise AssertionError("PCI MSI metadata count does not match the inventory")
            for max_messages_raw, enabled_messages_raw, _ in msi_records:
                max_messages = int(max_messages_raw)
                enabled_messages = int(enabled_messages_raw)
                if (
                    max_messages not in (1, 2, 4, 8, 16, 32)
                    or enabled_messages not in (1, 2, 4, 8, 16, 32)
                    or enabled_messages > max_messages
                ):
                    raise AssertionError("PCI MSI message counts are malformed")
            msix_records = re.findall(
                rb"PCI MSI-X [0-9a-f]{2}:[0-9a-f]{2}\.[0-7]: "
                rb"enabled=(?:yes|no), function-masked=(?:yes|no), "
                rb"table-entries=([0-9]+), table-bar=([0-9]+), "
                rb"table-offset=0x([0-9a-f]{16}), pba-bar=([0-9]+), "
                rb"pba-offset=0x([0-9a-f]{16})",
                serial.data,
            )
            if len(msix_records) != msix_functions:
                raise AssertionError("PCI MSI-X metadata count does not match the inventory")
            for table_entries_raw, table_bar_raw, table_offset_raw, pba_bar_raw, pba_offset_raw in msix_records:
                table_entries = int(table_entries_raw)
                table_bar = int(table_bar_raw)
                table_offset = int(table_offset_raw, 16)
                pba_bar = int(pba_bar_raw)
                pba_offset = int(pba_offset_raw, 16)
                if (
                    not 1 <= table_entries <= 2048
                    or not 0 <= table_bar <= 5
                    or not 0 <= pba_bar <= 5
                    or table_offset % 8 != 0
                    or pba_offset % 8 != 0
                ):
                    raise AssertionError("PCI MSI-X metadata is malformed")
            serial.wait_for("Framebuffer boot splash: rendered", timeout=5)
            serial.wait_for(
                "Socket pool self-test: 32 UDP/TCP slots, generations, close recovery, PMM baseline verified",
                timeout=5,
            )
            serial.wait_for(
                "Framebuffer shadow buffer: WB PMM backing, dirty 64-bit flush verified",
                timeout=5,
            )
            serial.wait_for("Kernel idle loop: running on allocated stack", timeout=5)
            serial.wait_for(
                "Cooperative scheduler BSP: 3 kernel threads yielded, exited, and were reaped; registers/stacks/heap verified",
                timeout=10,
            )
            serial.wait_for(
                "Preemptive scheduler BSP: CPU-bound threads shared timer slices; sleep/wait queues passed; resources reaped",
                timeout=10,
            )
            serial.wait_for(
                "Process lifecycle BSP: repeated spawn/preempt/sleep/panic-exit/join cycles reaped all resources",
                timeout=20,
            )
            serial.wait_for("UdinOS: launched /sbin/init as PID 1", timeout=20)
            serial.wait_for("udin-init: VFS file roundtrip passed", timeout=20)
            serial.wait_for("udin-init: spawn/waitpid passed", timeout=20)
            serial.wait_for("udin-init: waitpid(-1) and orphan reparent passed", timeout=20)
            serial.wait_for("udin-init: spawn negative cases passed", timeout=20)
            serial.wait_for("udin-init: waiting for canonical TTY input", timeout=20)
            time.sleep(0.3)
            serial.drain()
            if b"udin-init: blocking TTY probe passed" in serial.data:
                raise AssertionError("blocking TTY read returned before canonical input")
            type_text(qmp, serial, "input")
            key(qmp, serial, "ret")
            serial.wait_for("udin-init: blocking TTY probe passed", timeout=10)
            serial.wait_for("udin-init: startup checks complete", timeout=10)
            serial.wait_for("udin-init: DHCP configuration applied", timeout=10)
            serial.wait_for("udin-init: launched /bin/udsh as PID", timeout=10)
            serial.wait_for("UdinSys ABI v1: SYSCALL MSRs configured", timeout=5)
            serial.wait_for(
                "ELF64 valid",
                timeout=10,
            )
            serial.wait_for(
                "User exception: vector=14",
                timeout=10,
            )
            serial.wait_for(
                "Ring 3 ELF64 v1: valid load, user write, fault isolation, and teardown verified",
                timeout=15,
            )
            serial.wait_for(
                "Ring 3 mmap/munmap: anonymous RW mapping, post-unmap fault, and teardown verified",
                timeout=15,
            )
            serial.wait_for(
                "Ring 3 pipe/waitpid: cross-process IPC and process synchronization verified",
                timeout=15,
            )
            serial.wait_for(
                "Ring 3 VFS: mkdir/open/write/lseek/read/stat, /dev devices, errno validation, unlink, descriptor cleanup, and consistency verified",
                timeout=15,
            )
            serial.wait_for(
                "Virtio block GPT: UdinFS persistence/remount, consistency, and slice bounds verified",
                timeout=15,
            )
            if name == "pic-no-nx":
                serial.wait_for("User stack NX: unsupported by CPU", timeout=5)
            else:
                serial.wait_for("User stack NX: enforced", timeout=5)
            serial.wait_for(
                "Process panic hook: 4 thread panics routed to controlled abort",
                timeout=5,
            )
            serial.wait_for("RTC periodic IRQ8 delivered 4 ticks", timeout=10)
            for marker in (
                "UEFI reserved-memory cache policy:",
                "UEFI ACPI cache policy:",
                "UEFI runtime-memory cache policy:",
                "Synthetic cache policy transition: PMM frame WB->UC->WB verified on both aliases",
                "VMM unusable-range alias removal/restoration: verified",
                "CR0.WP fault: verified",
                "Higher-half .text/.rodata read-only: verified",
                "Higher-half .data writable: verified",
                "VMM 1 GiB/2 MiB split: verified",
                "VMM 4 KiB mapping: verified",
                "VMM page-table allocation rollback: verified",
                "VMM mapping collision rollback: verified",
                "VMM guard-page reservation/fault: verified",
                "TSS RSP0/IST1-5 guarded stacks: installed; PF IST guard: verified",
                "Bootstrap CPU-local GS base/range checks: verified",
                "Framebuffer initial UC aliases: verified",
                "Framebuffer text console: ready",
                "Identity map removed; HHDM/VMM access and non-present fault verified",
                "IRQ spinlock IF/RAII probe: verified",
                "Memory lock hierarchy KStack->VFS->TTY->Net->Heap->VMM->PMM: verified",
            ):
                serial.wait_for(marker)
            if name != "pic-no-nx":
                serial.wait_for("Local APIC processor identity validation: verified")
                serial.wait_for("Local APIC topology: ", timeout=5)
                topology_match = re.search(
                    rb"Local APIC topology: ([0-9]+) enabled, BSP APIC ID: ([0-9]+)",
                    serial.data,
                )
                expected_processors = {
                    "apic-nx": 1,
                    "apic-multi": 4,
                    "apic-max-smp": 8,
                    "apic-kvm-multi": 4,
                }[name]
                if topology_match is None:
                    raise AssertionError("local APIC topology marker is malformed")
                enabled_processors, bsp_apic_id = map(int, topology_match.groups())
                if enabled_processors != expected_processors or bsp_apic_id > 255:
                    raise AssertionError(
                        "MADT processor inventory does not match the QEMU profile"
                    )
                if name in ("apic-multi", "apic-max-smp", "apic-kvm-multi"):
                    serial.wait_for(
                        f"SMP: {expected_processors} CPUs online; cross-CPU IPI verified",
                        timeout=10,
                    )
                    serial.wait_for("SMP memory allocator stress:", timeout=10)
                    serial.wait_for(
                        "SMP VMM mutation gate: stack changes require KStack lock; unguarded changes rejected",
                        timeout=5,
                    )
                    serial.wait_for(
                        f"SMP lock contention: {expected_processors} CPUs passed blocked lock acquisition; "
                        f"counter {expected_processors}: PASS",
                        timeout=5,
                    )
                    stress_match = re.search(
                        rb"SMP memory allocator stress: ([0-9]+) APs passed "
                        rb"([0-9]+) concurrent Box/Vec/KernelStack cycles",
                        serial.data,
                    )
                    if stress_match is None or tuple(map(int, stress_match.groups())) != (
                        expected_processors - 1,
                        32,
                    ):
                        raise AssertionError("AP memory allocator stress marker is invalid")
                    online_aps = serial.data.count(b"SMP AP startup: AP online")
                    expected_aps = expected_processors - 1
                    if online_aps != expected_aps:
                        raise AssertionError(
                            f"expected {expected_aps} APs online, observed {online_aps}"
                        )
                else:
                    serial.wait_for("SMP startup: skipped (no enabled APs)")
            else:
                serial.wait_for("SMP startup: skipped (APIC unavailable)")
            serial.wait_for("Monotonic PIT clock: ", timeout=10)
            clock_match = re.search(
                rb"Monotonic PIT clock: ([0-9]+) ticks, uptime ([0-9]+) ms",
                serial.data,
            )
            if clock_match is None:
                raise AssertionError("monotonic PIT boot marker is malformed")
            boot_ticks, boot_uptime = map(int, clock_match.groups())
            if (
                boot_ticks < 100
                or boot_uptime != expected_uptime_milliseconds(boot_ticks)
            ):
                raise AssertionError("monotonic PIT boot time conversion is incorrect")
            if name != "pic-no-nx":
                serial.wait_for("Local APIC self-IPI: delivered exactly once")
                serial.wait_for("NX instruction fault: verified")
                serial.wait_for("Local APIC/IOAPIC MMIO UC aliases verified")
                serial.wait_for("Local APIC timer reached 100 periodic ticks", timeout=10)
                serial.wait_for("IOAPIC timer IRQ0 delivered")
                serial.wait_for("NXE: enabled")
            else:
                serial.wait_for("Local APIC self-IPI: skipped (PIC fallback)")
                serial.wait_for("APIC unavailable; using legacy PIC:")
                serial.wait_for("PIC timer IRQ0 delivered")
                serial.wait_for("NXE: unsupported")
                serial.wait_for("NX instruction fault: unsupported")
            serial.wait_for("PS/2 mouse IRQ12 enabled")
            serial.wait_for("Virtio-Net PCI: modern transport configured, MAC=", timeout=10)
            if not re.search(
                rb"Virtio-Net PCI: modern transport configured, "
                rb"MAC=(?:[0-9a-f]{2}:){5}[0-9a-f]{2}, link=up",
                serial.data,
            ):
                raise AssertionError("Virtio-Net boot diagnostic has no valid MAC/up link")
            print(f"[{name}] boot, memory, PCI, framebuffer, timers: PASS")
            print(
                f"[{name}] PCI capabilities: {lists} lists, {entries} entries, "
                f"MSI {msi_functions}, MSI-X {msix_functions}, malformed {malformed}: PASS"
            )
            print(
                f"[{name}] PCIe extended capabilities: {mcfg_allocations} MCFG, "
                f"{ecam_pages} ECAM pages, {ext_entries} entries: PASS"
            )

            serial.socket.sendall(b"\x5a")
            serial.wait_for("COM1 RX: 0x000000000000005a")
            print(f"[{name}] COM1 RX IRQ: PASS")

            key(qmp, serial, "shift-a")
            serial.wait_for("text=0x41")
            key(qmp, serial, "backspace")
            key(qmp, serial, "caps_lock")
            key(qmp, serial, "a")
            serial.wait_for("caps=true num=false] text=0x41")
            key(qmp, serial, "backspace")
            key(qmp, serial, "caps_lock")
            key(qmp, serial, "shift-1")
            serial.wait_for("text=0x21")
            key(qmp, serial, "backspace")

            width, height, console_pixels = screen_dump(
                qmp, os.path.join(directory, "console-colors.ppm")
            )
            if (width, height) != (1280, 800):
                raise AssertionError("framebuffer screendump dimensions changed")

            def pixel_at(x, y):
                offset = (y * width + x) * 3
                return tuple(console_pixels[offset : offset + 3])

            sampled_pixels = (
                pixel_at(0, 0),
                pixel_at(10, 34),
                pixel_at(1279, 40),
            )
            if sampled_pixels != (
                (20, 34, 55),
                (48, 210, 190),
                (10, 17, 31),
            ):
                raise AssertionError(
                    f"shadow flush screendump console pixels are incorrect: {sampled_pixels}"
                )

            qmp.hmp("mouse_move 24 12 0")
            qmp.hmp("mouse_button 1")
            time.sleep(0.2)
            qmp.hmp("mouse_button 0")
            serial.wait_for("PS/2 mouse packet:", timeout=3)

            def run_shell_command(command, output_marker=None):
                serial.drain()
                prompt_count = serial.data.count(b"udin:")
                output_start = len(serial.data)
                submit_line(qmp, serial, command)
                serial.wait_for("udin:", count=prompt_count + 1, timeout=10)
                if output_marker is not None:
                    command_output = serial.data[output_start:]
                    if output_marker.encode() not in command_output:
                        key_events = re.findall(
                            rb"PS/2 key event: [^\r\n]*", command_output
                        )
                        raise AssertionError(
                            f"{command!r} did not emit {output_marker!r}: "
                            f"output={command_output[-1200:]!r}; "
                            f"keys={key_events!r}"
                        )
                return bytes(serial.data[output_start:])

            dhcp_output = run_shell_command(
                "dhcp", "DHCP lease: address 10.0.2.15 netmask 255.255.255.0 gateway 10.0.2.2 dns 10.0.2.3"
            )
            network_info = run_shell_command("ip addr")
            for expected in (
                "inet 10.0.2.15",
                "netmask 255.255.255.0",
                "gateway 10.0.2.2",
                "dns 10.0.2.3",
            ):
                if expected.encode() not in network_info:
                    raise AssertionError(
                        f"DHCP config omitted {expected!r}: {network_info[-1000:]!r}"
                    )
            if b"DHCP lease: address 10.0.2.15" not in dhcp_output:
                raise AssertionError(f"DHCP command did not report expected lease: {dhcp_output[-1000:]!r}")
            run_shell_command("nslookup example.com", "example.com ->")
            run_shell_command(
                "nslookup definitely-not-a-real-udin-domain.invalid",
                "resolver failed",
            )
            run_shell_command("echo $?", "1\r\n")
            sntp_port, sntp_time, sntp_requests, sntp_errors, sntp_thread = (
                start_sntp_server()
            )
            ntp_output = run_shell_command(
                f"ntpdate 10.0.2.2:{sntp_port}",
                "ntpdate: synchronized",
            )
            sntp_thread.join(timeout=9)
            expected_utc = time.strftime(
                "%Y-%m-%d %H:%M:%S", time.gmtime(sntp_time)
            )
            if (
                sntp_thread.is_alive()
                or sntp_errors
                or len(sntp_requests) != 1
                or sntp_requests[0][0] != 0x23
                or f"{expected_utc} UTC".encode() not in ntp_output
            ):
                raise AssertionError(
                    "SNTP synchronization failed: "
                    f"errors={sntp_errors!r}, requests={sntp_requests!r}, "
                    f"expected={expected_utc!r}, output={ntp_output[-1000:]!r}"
                )
            run_shell_command(
                "/bin/udbox clock selftest",
                "wall-clock and entropy syscall tests passed",
            )
            for command, output_marker in (
                ("ip config 10.0.2.15 255.255.255.0 10.0.2.2", "configuration updated"),
                ("ip selftest", "network syscall negative tests passed"),
            ):
                run_shell_command(command, output_marker)
            gateway_ping = run_shell_command("ping -c 3 10.0.2.2")
            expected_ping = "3 packets transmitted, 3 received, 0% packet loss"
            if expected_ping.encode() not in gateway_ping:
                counters = run_shell_command("ip addr")
                raise AssertionError(
                    "gateway ping did not receive all ICMP replies; "
                    f"ping={gateway_ping[-1200:]!r}; interface={counters[-800:]!r}"
                )
            network_info = run_shell_command("ip addr")
            counters_match = re.search(
                rb"arp ([1-9][0-9]*) entries.*tx ([1-9][0-9]*) packets/([1-9][0-9]*) bytes "
                rb"rx ([1-9][0-9]*) packets/([1-9][0-9]*) bytes",
                network_info,
                re.S,
            )
            if counters_match is None:
                raise AssertionError(
                    "successful gateway ping did not update ARP/RX/TX statistics: "
                    f"{network_info[-800:]!r}"
                )
            arp_entries, tx_packets, tx_bytes, rx_packets, rx_bytes = map(
                int, counters_match.groups()
            )
            if (
                arp_entries == 0
                or tx_packets < 4
                or tx_bytes == 0
                or rx_packets < 4
                or rx_bytes == 0
            ):
                raise AssertionError(
                    "gateway ping statistics are incomplete: "
                    f"arp={arp_entries}, tx={tx_packets}/{tx_bytes}, "
                    f"rx={rx_packets}/{rx_bytes}"
                )
            print(
                f"[{name}] Virtio-Net SLIRP: ARP={arp_entries}, "
                f"TX={tx_packets} packets/{tx_bytes} bytes, "
                f"RX={rx_packets} packets/{rx_bytes} bytes: PASS"
            )
            tcp_port, tcp_received, tcp_errors, tcp_thread = start_tcp_echo_server()
            fixture_output = run_shell_command("echo payload > /nctcpinput")
            tcp_input = run_shell_command("cat /nctcpinput")
            if b"payload\r\n" not in tcp_input:
                raise AssertionError(
                    "TCP input fixture was corrupted before transmission: "
                    f"creation={fixture_output[-1200:]!r}, readback={tcp_input[-800:]!r}"
                )
            tcp_output = run_shell_command(
                f"nc 10.0.2.2 {tcp_port} < /nctcpinput",
            )
            run_shell_command("rm /nctcpinput")
            tcp_thread.join(timeout=9)
            if (
                tcp_thread.is_alive()
                or tcp_errors
                or tcp_received != b"payload\n"
                or b"payload" not in tcp_output
            ):
                expected_tcp = b"payload\n"
                raise AssertionError(
                    "TCP stream transfer or graceful FIN failed: "
                    f"length={len(tcp_received)}, prefix={bytes(tcp_received[:64])!r}, "
                    f"expected={expected_tcp!r}, errors={tcp_errors!r}, "
                    f"output={tcp_output[-800:]!r}"
                )
            server_payload = b"tcplistenacceptpayload\n"
            server_response = []
            server_errors = []

            def connect_to_guest_server():
                try:
                    server_response.append(
                        tcp_forward_roundtrip(forwarded_tcp_port, server_payload)
                    )
                except Exception as error:  # noqa: BLE001
                    server_errors.append(error)

            server_thread = threading.Thread(target=connect_to_guest_server, daemon=True)
            server_thread.start()
            server_output = run_shell_command(
                "nc -l 23456",
                "tcplistenacceptpayload",
            )
            server_thread.join(timeout=9)
            if server_thread.is_alive() or server_errors or not server_response:
                raise AssertionError(
                    "TCP host-forward client did not finish: "
                    f"errors={server_errors!r}, output={server_output[-800:]!r}"
                )
            server_response = server_response[0]
            if server_response != server_payload:
                raise AssertionError(
                    "TCP listen/accept server did not echo the complete stream: "
                    f"received={server_response!r}"
                )
            udp_port, udp_received, udp_errors, udp_thread = start_udp_echo_server()
            run_shell_command("echo udpe2epayload > /udpinput")
            udp_output = run_shell_command(
                f"nc -u 10.0.2.2 {udp_port} < /udpinput",
                "udpe2epayload",
            )
            run_shell_command("rm /udpinput")
            udp_thread.join(timeout=9)
            if udp_thread.is_alive() or udp_errors or udp_received != b"udpe2epayload\n":
                raise AssertionError(
                    "UDP datagram transfer failed: "
                    f"received={bytes(udp_received)!r}, errors={udp_errors!r}, "
                    f"output={udp_output[-800:]!r}"
                )
            udp_server_payload = b"udplistenerpayload"
            udp_server_response = []
            udp_server_errors = []

            def send_to_guest_udp_server():
                try:
                    udp_server_response.append(
                        udp_forward_roundtrip(forwarded_udp_port, udp_server_payload)
                    )
                except Exception as error:  # noqa: BLE001
                    udp_server_errors.append(error)

            udp_server_thread = threading.Thread(
                target=send_to_guest_udp_server, daemon=True
            )
            udp_server_thread.start()
            udp_server_output = run_shell_command(
                "nc -u -l 23457",
                "udplistenerpayload",
            )
            udp_server_thread.join(timeout=9)
            if (
                udp_server_thread.is_alive()
                or udp_server_errors
                or not udp_server_response
            ):
                raise AssertionError(
                    "UDP host-forward client did not finish: "
                    f"errors={udp_server_errors!r}, "
                    f"output={udp_server_output[-800:]!r}"
                )
            udp_server_response = udp_server_response[0]
            if udp_server_response != udp_server_payload:
                raise AssertionError(
                    "UDP listener did not echo the complete datagram: "
                    f"received={udp_server_response!r}"
                )
            closed_probe = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            closed_probe.bind(("0.0.0.0", 0))
            closed_port = closed_probe.getsockname()[1]
            closed_probe.close()
            closed_output = run_shell_command(
                f"echo x | nc 10.0.2.2 {closed_port}",
                "nc: connect failed (errno 111)",
            )
            print(
                f"[{name}] TCP connect/listen/accept/FIN, UDP datagram, and closed-port RST: PASS"
            )
            for command, output_marker in (
                ("ping -c 1 198.51.100.1", "request failed"),
                ("echo $?", "1\r\n"),
                (
                    "ping -c 1 10.0.2.2",
                    "1 packets transmitted, 1 received, 0% packet loss",
                ),
                ("sync", "synced"),
                ("pwd", "/"),
                ("mkdir /work", None),
                ("cd /work", None),
                ('echo "halo udin" > note.txt', None),
                ("cat note.txt", "halo udin"),
                ("ls -l", "note.txt"),
                ("cp note.txt copy.txt", None),
                ("cat copy.txt | grep udin", "halo udin"),
                ("wc -l copy.txt", "copy.txt"),
                ("stat note.txt", "type=file"),
                ("rm note.txt copy.txt", None),
                ("cd /", None),
                ("rmdir /work", None),
                ("uptime", "uptime:"),
            ):
                run_shell_command(command, output_marker)
            run_shell_command("cat /missing-udsh-file", "cannot open input file")
            run_shell_command("echo $?", "1\r\n")
            run_shell_command("cd /work")
            run_shell_command("notacommand", "command not found")
            run_shell_command("echo $?", "127\r\n")
            run_shell_command("cd /")
            print(f"[{name}] udsh built-ins, redirection, pipeline, and /bin utilities: PASS")

            submit_line(qmp, serial, "exit 7")
            serial.wait_for("udin-init: /bin/udsh exited with 7; restarting", timeout=10)
            serial.wait_for("udin-init: launched /bin/udsh as PID", timeout=10)
            print(f"[{name}] PID 1 shell respawn: PASS")

            serial.drain()
            panic_lines = [line for line in serial.data.splitlines() if b"PANIC:" in line]
            if (
                len(panic_lines) != 4
                or b"Unhandled interrupt vector:" in serial.data
            ):
                raise AssertionError(
                    "thread-abort probe panic count is invalid or an unhandled interrupt occurred: "
                    f"{len(panic_lines)} panic lines; records={panic_lines!r}"
                )
            print(f"[{name}] mouse IRQ12: PASS")
        finally:
            if qmp is not None:
                try:
                    qmp.execute("quit", timeout=2)
                except (OSError, RuntimeError, TimeoutError):
                    pass
                qmp.close()
            if process is not None and process.poll() is None:
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.kill(process.pid, signal.SIGTERM)
                    process.wait(timeout=5)
            if serial is not None:
                serial.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True)
    parser.add_argument("--storage-image", required=True)
    parser.add_argument("--ovmf-code", required=True)
    parser.add_argument("--ovmf-vars", required=True)
    arguments = parser.parse_args()
    profiles = ["apic-nx", "apic-multi", "apic-max-smp", "pic-no-nx"]
    if os.access("/dev/kvm", os.R_OK | os.W_OK):
        profiles.append("apic-kvm-multi")
    for profile in profiles:
        run_profile(
            profile,
            arguments.image,
            arguments.storage_image,
            arguments.ovmf_code,
            arguments.ovmf_vars,
        )
    print("QEMU stability matrix: PASS")


if __name__ == "__main__":
    main()
