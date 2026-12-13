# UdinOS Networking

## Current scope

The networking stack provides a hardware-independent `no_std` Ethernet/ARP/IPv4/ICMP/UDP/TCP/SNTP implementation in
`shared/net`, a polling Virtio-Net driver, and the `/bin/ip`, `/bin/ping`,
`/bin/dhcp`, `/bin/nslookup`, `/bin/ntpdate`, `/bin/nc`, and `/bin/sync` applets. The kernel
provides a 32-slot generation-checked IPv4 socket pool, per-process FD/refcount
integration, UDP datagram queues, TCP connection/listener state, port
demultiplexing, ephemeral ports, and `SO_RCVTIMEO`. TCP supports active and
passive handshakes, ordered bounded stream receive, MSS/window-bounded
stop-and-wait transmit with exponential-backoff retransmission, FIN/RST
handling, and `SHUT_WR`. `udin-init` attempts DHCP when the NIC link is up and
applies the QEMU static fallback when no lease is obtained. DNS A answers and
NXDOMAIN are resolved through the configured server with a bounded cache.
IPv6 is unsupported.

The CMOS RTC initializes `CLOCK_REALTIME`; PIT ticks provide
`CLOCK_MONOTONIC`. `/bin/ntpdate [server[:port]]` sends a bounded SNTPv4
request over UDP port 123 (the optional port is useful for local test servers),
validates the reply's server mode, version, stratum, and originate timestamp,
then updates realtime from the NTP transmit timestamp.

The driver uses the modern Virtio PCI common, notify, and device configuration
capabilities. It recognizes transitional and modern Virtio-Net PCI IDs
(`1af4:1000` and `1af4:1041`) only when the device offers `VIRTIO_F_VERSION_1`;
legacy-only I/O transport is not supported. It negotiates the hardware MAC,
link status when available, and VERSION_1. With VERSION_1, the network header
is 12 bytes (`virtio_net_hdr_v1`, including `num_buffers`) even when
`VIRTIO_NET_F_MRG_RXBUF` is not negotiated. The legacy non-VERSION_1 header is
10 bytes. TX zeroes all 12 bytes before the Ethernet frame; RX removes all 12
bytes before parsing the frame.

RX and TX use separate split virtqueues backed by page-aligned PMM DMA frames.
The driver uses one page (4096 bytes) per RX descriptor and 2048-byte bounded
Ethernet packet buffers, submits RX buffers as device-writable descriptors,
and polls the queues from the BSP and while waiting for ICMP replies. Initial
and recycled RX buffers publish `avail.idx` with a release fence and notify
queue 0; queue 0 (RX) and queue 1 (TX) are enabled before `DRIVER_OK`. The
bounded driver state avoids allocating memory while holding the network lock.
PCI Memory Space Enable and Bus Master Enable are set before device setup/DMA.

`ip addr` reports completion counters and current ARP-cache entries. TX packet
and byte counters advance when the device completes a descriptor; TX bytes
count the Ethernet frame submitted to the device (including minimum-frame
padding, excluding the Virtio header). RX counters advance for each completed
valid RX descriptor; RX bytes count the Ethernet frame after removing its
Virtio header. ARP entries count live cache entries at the monotonic time of
the query; expired entries are removed during counting.

## Protocol contract

`shared/net` is independent of hardware and supplies parsers/builders for:

- Ethernet II with 14-byte headers and ARP (`0x0806`) / IPv4 (`0x0800`)
  ethertypes. The stack accepts frames addressed to its unicast MAC or the
  Ethernet broadcast address.
- Ethernet/IPv4 ARP request/reply packets. The neighbor cache holds at most 32
  entries with a 60-second monotonic expiry; up to four packets may wait for a
  next-hop resolution. Requests for the local IPv4 address receive an
  automatic reply.
- IPv4 without options (20-byte header), with version/IHL/length checks and
  RFC 1071 Internet checksum validation. Routing selects the destination on
  the configured subnet or the configured default gateway.
- ICMP Echo Request/Reply, including checksum verification and reply matching
  by process-derived identifier and sequence number.

The configured QEMU user-mode network defaults are guest `10.0.2.15/24`,
gateway `10.0.2.2`, and DNS server `10.0.2.3`. These are QEMU test defaults,
used as the fallback when the DHCP client does not obtain a lease.
`ip config` changes the static guest configuration, including the DNS server
value shown by `ip addr`.

## Transport protocol primitives (Milestone 13.2 complete)

`shared/net::UdpDatagram` parses/builds the 8-byte UDP header, checks the
IPv4 pseudo-header checksum when present (IPv4 zero-checksum datagrams remain
accepted), and rejects invalid datagram lengths. `shared/net::TcpHeader`
parses/builds TCP headers, verifies the IPv4 pseudo-header checksum, extracts
MSS options, and emits MSS options for SYN use. The bounded `TcpConnection`
primitive drives active/passive handshakes, wrap-safe ACK comparisons,
in-order receive buffering, FIN/RST transitions, and bounded retransmission.
`NetStack` transmits TCP/UDP through IPv4 and ARP and keeps fixed-capacity RX
queues (16 segments/datagrams). The kernel drains them into sockets by address
and port, creates child sockets for listener SYNs, and returns TCP RST for
unmatched ports. UDP socket receive queues hold at most four datagrams each;
excess unmatched datagrams are dropped. UDP sockets currently do not produce
ICMP Port Unreachable responses.

TCP output is deliberately bounded rather than a full congestion-controlled
sliding window: at most one data segment is outstanding per connection. A
write may therefore be partial and callers should retry the unwritten suffix.
The advertised receive window is fixed at 4096 bytes. TimeWait and orphaned
connection cleanup are driven from the network poll path.

`DhcpLease` builds DHCPDISCOVER and DHCPREQUEST BOOTP payloads and parses
DHCPOFFER/DHCPACK option fields for message type, offered address, subnet,
router, DNS server, server identifier, and lease time. `/bin/dhcp` performs the
UDP exchange and applies the lease through `SYS_NET_CONFIG`.
`build_dns_a_query` and `parse_dns_a_response` handle bounded DNS A queries,
IPv4 answers, compressed-name pointers, and NXDOMAIN reporting. Kernel
`SYS_DNS_RESOLVE` sends A queries to the configured resolver and caches up to
eight answers for 60 seconds and negative answers for 10 seconds. SNTP request
building and response parsing, including NTP-to-Unix epoch conversion and the
2036 seconds-field rollover, are bounded `no_std` helpers with host tests.

## UdinSys and utilities

The network syscalls are documented in [`UDINSYS_ABI.md`](./UDINSYS_ABI.md):

- `SYS_NET_INFO` copies link state, MAC, IPv4/netmask/gateway, and TX/RX
  counters plus live ARP-cache entry count to a validated writable `NetInfo`.
- `SYS_NET_CONFIG` copies and validates a readable `NetConfig` before applying
  its static address, netmask, and gateway.
- `SYS_ICMP_PING` sends one echo request and returns elapsed milliseconds or a
  negative errno, including `-ETIMEDOUT`.
- `SYS_SOCKET`, `SYS_BIND`, `SYS_LISTEN`, `SYS_ACCEPT`, `SYS_CONNECT`,
  `SYS_SENDTO`, `SYS_RECVFROM`, `SYS_SETSOCKOPT`, and `SYS_SHUTDOWN` implement
  the documented IPv4 UDP/TCP contract in [`UDINSYS_ABI.md`](./UDINSYS_ABI.md).
  `SYS_DNS_RESOLVE` performs DNS A resolution.
- `SYS_CLOCK_GETTIME` exposes realtime and monotonic `Timespec` values;
  `SYS_CLOCK_SETTIME` updates realtime; `SYS_GETRANDOM` returns up to 256 bytes.
  Their pointers are validated before access. RDRAND is CPUID-gated; the
  non-RDRAND timing/RTC fallback is best-effort, not a CSPRNG guarantee.

`ip addr` displays interface information; `ip config <ip> <mask> <gateway>
[dns]` sets static values (the QEMU DNS default is `10.0.2.3`). `ping [-c
count] <ipv4>` sends echo requests and prints RTT/loss results. `dhcp` obtains
and applies a lease; `nslookup <hostname>` prints an A record or a resolver
error. `nc <host> <port>` and `nc -l <port>` provide TCP client and one-client
echo-server modes; `nc -u <host> <port>` and `nc -u -l <port>` exchange one UDP
datagram/reply per invocation. TCP client mode sends stdin, half-closes its
write side, then prints the peer stream through EOF. `ntpdate [server[:port]]`
updates and prints UTC realtime, defaulting to `pool.ntp.org:123`. Successful VFS `mkdir`,
`unlink`, and `rmdir`
operations synchronize automatically; `sync` requests an explicit VFS flush.

## Verification

Host tests cover Ethernet and ARP encoding/parsing, IPv4/ICMP and UDP/TCP
checksums, TCP control handshake/data/FIN and retransmission behavior, DHCP
message building/lease parsing, compressed DNS answers and NXDOMAIN, malformed
and truncated data, bounded ARP-cache expiry/pending behavior, and automatic
ARP/ICMP replies. `make test` validates the host-testable protocol stack;
`make build` validates kernel and user-space integration.
`make qemu-test` exercises SLIRP DHCP, DNS, gateway traffic, TCP client and
listen/accept server transfers through host forwarding, UDP client and listener
datagrams, graceful FIN, closed-port RST, RTC/realtime and monotonic reads,
`getrandom` pointer/length validation and nonconstant output, plus SNTP sync
against a local UDP server. The verified matrix includes
APIC/NX 1-vCPU, APIC SMP 4/8, PIC/no-NX, and KVM SMP 4. Each profile checks the
DHCP lease values, DNS A/NXDOMAIN, gateway ping, socket pointer validation,
UDP receive and TCP accept timeouts, FD exhaustion/recovery, and a kernel
socket-pool self-test that exhausts/reuses all 32 UDP/TCP slots while verifying
the PMM available-frame count returns exactly to its pre-test baseline. The
user selftest also cycles socket creation/close and checks descriptor recovery.
The harness waits for each injected PS/2 character to be consumed before
submitting the next one, preventing command and payload truncation from
invalidating end-to-end checks. The ABI does not expose a general PMM counter;
the exact comparison is a kernel-side boot self-test. QEMU verifies supported
configurations only; the matrix and remaining protocol limitations are recorded in
[`ROADMAP.md`](../ROADMAP.md).
