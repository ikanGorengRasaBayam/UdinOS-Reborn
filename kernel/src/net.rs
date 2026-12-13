// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::arch::pci::{self, VirtioNetPciInfo, VirtioPciRegion};
use crate::memory;
use crate::sync::{InterruptSpinLock, NET_LOCK_RANK};
use core::hint::spin_loop;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicU16, AtomicU32, Ordering};
use udin_net::{
    build_dns_a_query, parse_dns_a_response, DnsResponseError, Ipv4Addr, MacAddr, NetError,
    NetStack, TcpAction, TcpConnection, TcpHeader, TcpPacketAction, TcpReceivedSegment, TcpState,
    TxAction, UdpReceivedDatagram, MAX_FRAME_LEN, TCP_MSS, TCP_RX_CAPACITY, UDP_RX_CAPACITY,
};
use udin_storage::virtio::{
    Descriptor, QueueError, SplitQueueLayout, SplitQueueState, DESC_F_WRITE,
};
use udin_udinsys::{NetConfig, NetInfo};

const PAGE_SIZE: usize = 4096;
const QUEUE_SIZE: u16 = 8;
const RX_BUFFER_COUNT: usize = QUEUE_SIZE as usize;
const TX_BUFFER_COUNT: usize = QUEUE_SIZE as usize;
const RX_QUEUE_FRAMES: usize = 3;
const TX_QUEUE_FRAMES: usize = 3;
const RX_BUFFER_START: usize = RX_QUEUE_FRAMES + TX_QUEUE_FRAMES;
const TX_BUFFER_START: usize = RX_BUFFER_START + RX_BUFFER_COUNT;
const DMA_FRAME_COUNT: usize = TX_BUFFER_START + TX_BUFFER_COUNT;
const VIRTIO_NET_HEADER_LEN: usize = 12;
const RX_BUFFER_LEN: usize = PAGE_SIZE;
const ETH_MIN_FRAME_LEN: usize = 60;
const POLL_LIMIT: usize = 1_000_000;
const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;
const VIRTIO_F_VERSION_1: u32 = 1;
const VIRTIO_NET_F_MAC: u32 = 1 << 5;
const VIRTIO_NET_F_STATUS: u32 = 1 << 16;
const DEFAULT_IP: Ipv4Addr = Ipv4Addr([10, 0, 2, 15]);
const DEFAULT_NETMASK: Ipv4Addr = Ipv4Addr([255, 255, 255, 0]);
const DEFAULT_GATEWAY: Ipv4Addr = Ipv4Addr([10, 0, 2, 2]);
const DEFAULT_DNS_SERVER: Ipv4Addr = Ipv4Addr([10, 0, 2, 3]);
const SOCKET_CAPACITY: usize = 32;
const SOCKET_RX_CAPACITY: usize = 4;
const EPHEMERAL_PORT_START: u16 = 49_152;
const DNS_CACHE_CAPACITY: usize = 8;
const DNS_NAME_CAPACITY: usize = 253;
const DNS_TTL_MS: u64 = 60_000;
const DNS_NEGATIVE_TTL_MS: u64 = 10_000;
const TCP_ACCEPT_CAPACITY: usize = 8;
const TCP_WINDOW_CAPACITY: u16 = 4096;
pub(crate) const TCP_CONNECT_TIMEOUT_MS: u64 = 10_000;
const TCP_TIME_WAIT_MS: u64 = 2_000;

static DEVICE: InterruptSpinLock<Option<VirtioNet>> =
    InterruptSpinLock::new_ranked(None, NET_LOCK_RANK);
static SOCKETS: InterruptSpinLock<SocketPool> = InterruptSpinLock::new(SocketPool::new());
static SOCKET_WAKE_PENDING: AtomicU32 = AtomicU32::new(0);
static DNS_QUERY_ID: AtomicU16 = AtomicU16::new(1);
static DNS_CACHE: InterruptSpinLock<[DnsCacheEntry; DNS_CACHE_CAPACITY]> =
    InterruptSpinLock::new([DnsCacheEntry::EMPTY; DNS_CACHE_CAPACITY]);

#[derive(Clone, Copy)]
struct DnsCacheEntry {
    name: [u8; DNS_NAME_CAPACITY],
    name_len: usize,
    address: Ipv4Addr,
    expires_at_ms: u64,
    negative: bool,
}

impl DnsCacheEntry {
    const EMPTY: Self = Self {
        name: [0; DNS_NAME_CAPACITY],
        name_len: 0,
        address: Ipv4Addr::UNSPECIFIED,
        expires_at_ms: 0,
        negative: false,
    };
}

struct SocketEntry {
    generation: u32,
    active: bool,
    references: u16,
    local_ip: Ipv4Addr,
    local_port: u16,
    remote_ip: Ipv4Addr,
    remote_port: u16,
    sock_type: u64,
    rx: [Option<UdpReceivedDatagram>; SOCKET_RX_CAPACITY],
    rx_head: usize,
    rx_len: usize,
    timeout_ms: u64,
    tcp: Option<TcpConnection>,
    listening: bool,
    backlog: usize,
    accept_queue: [Option<u64>; TCP_ACCEPT_CAPACITY],
    accept_head: usize,
    accept_len: usize,
    parent: Option<u64>,
    queued_for_accept: bool,
    terminal_error: i64,
    orphaned: bool,
    time_wait_until: u64,
}

impl SocketEntry {
    const fn new(generation: u32, sock_type: u64) -> Self {
        Self {
            generation,
            active: true,
            references: 1,
            local_ip: Ipv4Addr::UNSPECIFIED,
            local_port: 0,
            remote_ip: Ipv4Addr::UNSPECIFIED,
            remote_port: 0,
            sock_type,
            rx: [None; SOCKET_RX_CAPACITY],
            rx_head: 0,
            rx_len: 0,
            timeout_ms: 0,
            tcp: if sock_type == udin_udinsys::SOCK_STREAM {
                Some(TcpConnection::new(0))
            } else {
                None
            },
            listening: false,
            backlog: 0,
            accept_queue: [None; TCP_ACCEPT_CAPACITY],
            accept_head: 0,
            accept_len: 0,
            parent: None,
            queued_for_accept: false,
            terminal_error: 0,
            orphaned: false,
            time_wait_until: 0,
        }
    }

    fn enqueue(&mut self, datagram: UdpReceivedDatagram) {
        if self.rx_len == SOCKET_RX_CAPACITY {
            return;
        }
        let tail = (self.rx_head + self.rx_len) % SOCKET_RX_CAPACITY;
        self.rx[tail] = Some(datagram);
        self.rx_len += 1;
    }

    fn dequeue(&mut self) -> Option<UdpReceivedDatagram> {
        if self.rx_len == 0 {
            return None;
        }
        let datagram = self.rx[self.rx_head].take();
        self.rx_head = (self.rx_head + 1) % SOCKET_RX_CAPACITY;
        self.rx_len -= 1;
        datagram
    }
}

struct SocketPool {
    entries: [Option<SocketEntry>; SOCKET_CAPACITY],
    generations: [u32; SOCKET_CAPACITY],
    next_ephemeral: u16,
}

impl SocketPool {
    const fn new() -> Self {
        Self {
            entries: [const { None }; SOCKET_CAPACITY],
            generations: [0; SOCKET_CAPACITY],
            next_ephemeral: EPHEMERAL_PORT_START,
        }
    }

    fn allocate_port(&mut self) -> Option<u16> {
        for _ in 0..(u16::MAX - EPHEMERAL_PORT_START + 1) {
            let candidate = self.next_ephemeral;
            self.next_ephemeral = if candidate == u16::MAX {
                EPHEMERAL_PORT_START
            } else {
                candidate + 1
            };
            if !self
                .entries
                .iter()
                .flatten()
                .any(|entry| entry.active && entry.local_port == candidate)
            {
                return Some(candidate);
            }
        }
        None
    }

    fn index(handle: u64) -> usize {
        handle as u32 as usize
    }

    fn generation(handle: u64) -> u32 {
        (handle >> 32) as u32
    }

    fn get_mut(&mut self, handle: u64) -> Option<&mut SocketEntry> {
        self.entries
            .get_mut(Self::index(handle))
            .and_then(Option::as_mut)
            .filter(|entry| entry.active && entry.generation == Self::generation(handle))
    }
}

#[derive(Clone, Copy)]
struct QueueSetup {
    index: u16,
    notify_address: u64,
}

struct VirtioNet {
    info: VirtioNetPciInfo,
    frames: [u64; DMA_FRAME_COUNT],
    rx_queue: SplitQueueState,
    tx_queue: SplitQueueState,
    rx_notify: QueueSetup,
    tx_notify: QueueSetup,
    stack: NetStack,
    dns_server: Ipv4Addr,
    link_up: bool,
    supports_status: bool,
    tx_busy: [bool; TX_BUFFER_COUNT],
    tx_lengths: [u16; TX_BUFFER_COUNT],
    deferred: [Option<TxAction>; 4],
    tx_packets: u64,
    tx_bytes: u64,
    rx_packets: u64,
    rx_bytes: u64,
    failed: bool,
}

impl VirtioNet {
    fn initialize(info: VirtioNetPciInfo) -> Result<Self, &'static str> {
        if !matches!(info.device_id, 0x1000 | 0x1041)
            || info.common.length < 56
            || info.device_config.length < 6
        {
            return Err("unsupported Virtio-Net PCI transport");
        }
        let layout = SplitQueueLayout::new(QUEUE_SIZE, PAGE_SIZE)
            .map_err(|_| "invalid Virtio-Net split queue layout")?;
        let frames = allocate_dma_frames()?;
        pci::enable_memory_and_bus_master(info.bdf);
        let mut device = Self {
            info,
            frames,
            rx_queue: SplitQueueState::new(layout),
            tx_queue: SplitQueueState::new(layout),
            rx_notify: QueueSetup {
                index: 0,
                notify_address: 0,
            },
            tx_notify: QueueSetup {
                index: 1,
                notify_address: 0,
            },
            stack: NetStack::new(
                MacAddr::default(),
                DEFAULT_IP,
                DEFAULT_NETMASK,
                DEFAULT_GATEWAY,
            ),
            dns_server: DEFAULT_DNS_SERVER,
            link_up: false,
            supports_status: false,
            tx_busy: [false; TX_BUFFER_COUNT],
            tx_lengths: [0; TX_BUFFER_COUNT],
            deferred: [None; 4],
            tx_packets: 0,
            tx_bytes: 0,
            rx_packets: 0,
            rx_bytes: 0,
            failed: false,
        };
        if let Err(error) = device.configure() {
            if device.reset().is_err() {
                return Err("Virtio-Net reset failed; DMA frames retained for device safety");
            }
            if unsafe { release_dma_frames(device.frames, DMA_FRAME_COUNT) }.is_err() {
                return Err("Virtio-Net initialization rollback could not free DMA frames");
            }
            return Err(error);
        }
        Ok(device)
    }

    fn configure(&mut self) -> Result<(), &'static str> {
        self.zero_dma_frames();
        self.write_common_u8(20, 0);
        let mut polls = 0;
        while self.read_common_u8(20) != 0 && polls < POLL_LIMIT {
            polls += 1;
            spin_loop();
        }
        if polls == POLL_LIMIT {
            return Err("Virtio-Net device did not reset");
        }
        self.write_common_u8(20, VIRTIO_STATUS_ACKNOWLEDGE);
        self.write_common_u8(20, VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER);

        self.write_common_u32(0, 0);
        let features_low = self.read_common_u32(4);
        self.write_common_u32(0, 1);
        let features_high = self.read_common_u32(4);
        if features_high & VIRTIO_F_VERSION_1 == 0 {
            return Err("Virtio-Net does not offer VERSION_1");
        }
        if features_low & VIRTIO_NET_F_MAC == 0 {
            return Err("Virtio-Net does not offer a hardware MAC address");
        }
        self.supports_status = features_low & VIRTIO_NET_F_STATUS != 0;
        if self.supports_status && self.info.device_config.length < 8 {
            return Err("Virtio-Net link status configuration is truncated");
        }
        let negotiated_low = VIRTIO_NET_F_MAC
            | if self.supports_status {
                VIRTIO_NET_F_STATUS
            } else {
                0
            };
        self.write_common_u32(8, 0);
        self.write_common_u32(12, negotiated_low);
        self.write_common_u32(8, 1);
        self.write_common_u32(12, VIRTIO_F_VERSION_1);
        self.write_common_u8(
            20,
            VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
        );
        if self.read_common_u8(20) & VIRTIO_STATUS_FEATURES_OK == 0 {
            return Err("Virtio-Net rejected negotiated features");
        }

        let mut mac = [0; 6];
        for (index, byte) in mac.iter_mut().enumerate() {
            let address = region_virtual(self.info.device_config, index as u64, 1)
                .map_err(|_| "Virtio-Net MAC configuration is out of bounds")?;
            // SAFETY: The first six device-config bytes are the negotiated MAC field.
            *byte = unsafe { read_volatile(address) };
        }
        let mac = MacAddr(mac);
        if mac.is_zero() || mac.is_broadcast() || mac.0[0] & 1 != 0 {
            return Err("Virtio-Net returned an invalid unicast MAC address");
        }
        self.stack.mac = mac;
        self.link_up = if self.supports_status {
            self.read_device_config_u16(6) & 1 != 0
        } else {
            true
        };
        self.rx_notify = self.configure_queue(0, 0)?;
        self.tx_notify = self.configure_queue(1, RX_QUEUE_FRAMES)?;
        if self.rx_notify.index != 0 || self.tx_notify.index != 1 {
            return Err("Virtio-Net queue indices do not match RX/TX roles");
        }
        self.rx_queue = SplitQueueState::new(
            SplitQueueLayout::new(QUEUE_SIZE, PAGE_SIZE)
                .map_err(|_| "invalid Virtio-Net RX queue layout")?,
        );
        self.tx_queue = SplitQueueState::new(
            SplitQueueLayout::new(QUEUE_SIZE, PAGE_SIZE)
                .map_err(|_| "invalid Virtio-Net TX queue layout")?,
        );
        for id in 0..QUEUE_SIZE {
            let descriptor = Descriptor {
                address: self.frames[RX_BUFFER_START + usize::from(id)],
                length: RX_BUFFER_LEN as u32,
                flags: DESC_F_WRITE,
                next: 0,
            };
            self.write_descriptor(0, id, descriptor);
            Self::publish_available(&self.frames, 0, &mut self.rx_queue, id)?;
        }
        self.write_common_u8(
            20,
            VIRTIO_STATUS_ACKNOWLEDGE
                | VIRTIO_STATUS_DRIVER
                | VIRTIO_STATUS_FEATURES_OK
                | VIRTIO_STATUS_DRIVER_OK,
        );
        self.notify(self.rx_notify)?;
        Ok(())
    }

    fn configure_queue(
        &mut self,
        index: u16,
        frame_offset: usize,
    ) -> Result<QueueSetup, &'static str> {
        self.write_common_u16(22, index);
        let maximum = self.read_common_u16(24);
        if maximum < QUEUE_SIZE {
            return Err("Virtio-Net RX/TX queue is smaller than the supported ring");
        }
        self.write_common_u16(24, QUEUE_SIZE);
        let notify_offset = self.read_common_u16(30);
        let notify_bytes = u64::from(notify_offset)
            .checked_mul(u64::from(self.info.notify_multiplier))
            .ok_or("Virtio-Net notify offset overflows")?;
        if notify_bytes
            .checked_add(2)
            .is_none_or(|end| end > u64::from(self.info.notify.length))
        {
            return Err("Virtio-Net queue notify register exceeds its PCI capability");
        }
        self.write_common_u64(32, self.frames[frame_offset]);
        self.write_common_u64(40, self.frames[frame_offset + 1]);
        self.write_common_u64(48, self.frames[frame_offset + 2]);
        self.write_common_u16(28, 1);
        let address = self
            .info
            .notify
            .virtual_address
            .checked_add(notify_bytes)
            .ok_or("Virtio-Net notify virtual address overflows")?;
        Ok(QueueSetup {
            index,
            notify_address: address,
        })
    }

    fn poll(&mut self, now_ms: u64) -> Result<(), NetError> {
        if self.failed {
            return Err(NetError::InvalidConfig);
        }
        self.reap_tx()?;
        self.flush_deferred()?;
        for _ in 0..QUEUE_SIZE {
            let used_index = self.read_queue_used_index(0);
            let current = self.rx_queue.last_used_index();
            if current == used_index {
                break;
            }
            fence(Ordering::Acquire);
            let elem = self.read_used_element(0, current % QUEUE_SIZE);
            if !self
                .rx_queue
                .complete(used_index, elem.0)
                .map_err(queue_error)?
            {
                break;
            }
            let id = usize::try_from(elem.0).map_err(|_| NetError::Unsupported)?;
            let byte_len = usize::try_from(elem.1).map_err(|_| NetError::Unsupported)?;
            if id >= RX_BUFFER_COUNT
                || byte_len < VIRTIO_NET_HEADER_LEN + 14
                || byte_len > RX_BUFFER_LEN
                || byte_len - VIRTIO_NET_HEADER_LEN > MAX_FRAME_LEN
            {
                self.failed = true;
                return Err(NetError::InvalidLength);
            }
            let buffer = self.dma_virtual(RX_BUFFER_START + id)?;
            // SAFETY: The used ring reports bytes written within this owned RX DMA frame.
            let packet = unsafe {
                core::slice::from_raw_parts(
                    buffer.add(VIRTIO_NET_HEADER_LEN),
                    byte_len - VIRTIO_NET_HEADER_LEN,
                )
            };
            self.rx_packets = self.rx_packets.saturating_add(1);
            self.rx_bytes = self.rx_bytes.saturating_add(packet.len() as u64);
            if let Some(action) = self.stack.rx_frame(now_ms, packet) {
                if !self.submit_tx(&action)? {
                    self.defer(action)?;
                }
            }
            for _ in 0..UDP_RX_CAPACITY {
                let Some(datagram) = self.stack.take_next_udp_datagram() else {
                    break;
                };
                deliver_udp(datagram);
            }
            for _ in 0..TCP_RX_CAPACITY {
                let Some(segment) = self.stack.take_next_tcp_segment() else {
                    break;
                };
                self.dispatch_tcp(segment, now_ms);
            }
            let descriptor = Descriptor {
                address: self.frames[RX_BUFFER_START + id],
                length: RX_BUFFER_LEN as u32,
                flags: DESC_F_WRITE,
                next: 0,
            };
            self.write_descriptor(0, id as u16, descriptor);
            Self::publish_available(&self.frames, 0, &mut self.rx_queue, id as u16)
                .map_err(|_| NetError::Unsupported)?;
        }
        self.poll_tcp_timers(now_ms);
        self.notify(self.rx_notify)
            .map_err(|_| NetError::Unsupported)?;
        Ok(())
    }

    fn dispatch_tcp(&mut self, segment: TcpReceivedSegment, now_ms: u64) {
        let header = segment.header();
        let mut response = None;
        {
            let mut sockets = SOCKETS.lock();
            let active = sockets.entries.iter().position(|entry| {
                entry.as_ref().is_some_and(|entry| {
                    entry.active
                        && entry.sock_type == udin_udinsys::SOCK_STREAM
                        && !entry.listening
                        && entry.local_port == segment.destination_port
                        && (entry.local_ip.is_unspecified()
                            || entry.local_ip == segment.destination_ip)
                        && entry.remote_ip == segment.source_ip
                        && entry.remote_port == segment.source_port
                })
            });
            if let Some(index) = active {
                let (before, after, action, handle, parent, queued_for_accept) = {
                    let entry = sockets.entries[index]
                        .as_mut()
                        .expect("located active socket");
                    let before = entry.tcp.as_ref().map(|tcp| tcp.state);
                    let action = entry
                        .tcp
                        .as_mut()
                        .and_then(|tcp| tcp.on_segment(&header, now_ms));
                    let after = entry.tcp.as_ref().map(|tcp| tcp.state);
                    let handle = (u64::from(entry.generation) << 32) | index as u64;
                    if segment.flags & TcpHeader::RST != 0 {
                        entry.terminal_error = udin_udinsys::ECONNREFUSED;
                    }
                    if after == Some(TcpState::TimeWait) && before != after {
                        entry.time_wait_until = now_ms.saturating_add(TCP_TIME_WAIT_MS);
                    }
                    (
                        before,
                        after,
                        action,
                        handle,
                        entry.parent,
                        entry.queued_for_accept,
                    )
                };
                if before == Some(TcpState::SynReceived) && after == Some(TcpState::Established) {
                    let mut queued = false;
                    let mut parent_index = None;
                    if let Some(parent) = parent {
                        if let Some(listener) = sockets.get_mut(parent) {
                            if !queued_for_accept && listener.accept_len < listener.backlog {
                                let tail = (listener.accept_head + listener.accept_len)
                                    % TCP_ACCEPT_CAPACITY;
                                listener.accept_queue[tail] = Some(handle);
                                listener.accept_len += 1;
                                queued = true;
                                parent_index = Some(SocketPool::index(parent));
                            }
                        }
                    }
                    if queued {
                        if let Some(entry) = sockets.entries[index].as_mut() {
                            entry.queued_for_accept = true;
                        }
                    }
                    if let Some(parent_index) = parent_index {
                        SOCKET_WAKE_PENDING.fetch_or(1 << parent_index, Ordering::Release);
                    }
                }
                if let Some(action) = action {
                    response = Some((
                        segment.destination_ip,
                        segment.destination_port,
                        segment.source_ip,
                        segment.source_port,
                        action,
                    ));
                }
                SOCKET_WAKE_PENDING.fetch_or(1 << index, Ordering::Release);
            } else {
                let listener_index = sockets.entries.iter().position(|entry| {
                    entry.as_ref().is_some_and(|entry| {
                        entry.active
                            && entry.listening
                            && entry.sock_type == udin_udinsys::SOCK_STREAM
                            && entry.local_port == segment.destination_port
                            && (entry.local_ip.is_unspecified()
                                || entry.local_ip == segment.destination_ip)
                    })
                });
                if segment.flags & TcpHeader::SYN != 0
                    && segment.flags & (TcpHeader::ACK | TcpHeader::RST) == 0
                {
                    if let Some(listener_index) = listener_index {
                        let parent = {
                            let listener = sockets.entries[listener_index]
                                .as_ref()
                                .expect("located listener");
                            (u64::from(listener.generation) << 32) | listener_index as u64
                        };
                        let listener = sockets.entries[listener_index]
                            .as_ref()
                            .expect("located listener");
                        let pending = sockets
                            .entries
                            .iter()
                            .flatten()
                            .filter(|entry| {
                                entry.parent == Some(parent) && !entry.queued_for_accept
                            })
                            .count();
                        if listener.accept_len + pending < listener.backlog {
                            if let Some(child_index) =
                                sockets.entries.iter().position(Option::is_none)
                            {
                                let generation =
                                    sockets.generations[child_index].wrapping_add(1).max(1);
                                sockets.generations[child_index] = generation;
                                let mut child =
                                    SocketEntry::new(generation, udin_udinsys::SOCK_STREAM);
                                child.local_ip = segment.destination_ip;
                                child.local_port = segment.destination_port;
                                child.remote_ip = segment.source_ip;
                                child.remote_port = segment.source_port;
                                child.parent = Some(parent);
                                let action = child.tcp.as_mut().and_then(|tcp| {
                                    tcp.listen().ok()?;
                                    tcp.on_segment(&header, now_ms)
                                });
                                sockets.entries[child_index] = Some(child);
                                if let Some(action) = action {
                                    response = Some((
                                        segment.destination_ip,
                                        segment.destination_port,
                                        segment.source_ip,
                                        segment.source_port,
                                        action,
                                    ));
                                }
                            }
                        }
                    } else {
                        response = Some((
                            segment.destination_ip,
                            segment.destination_port,
                            segment.source_ip,
                            segment.source_port,
                            TcpAction {
                                sequence: 0,
                                acknowledgement: segment.sequence.wrapping_add(1),
                                flags: TcpHeader::RST | TcpHeader::ACK,
                                mss: None,
                            },
                        ));
                    }
                } else if listener_index.is_none() {
                    let (sequence, acknowledgement, flags) = if segment.flags & TcpHeader::ACK != 0
                    {
                        (segment.acknowledgement, 0, TcpHeader::RST)
                    } else {
                        (
                            0,
                            segment
                                .sequence
                                .wrapping_add(segment.payload_len as u32)
                                .wrapping_add(u32::from(
                                    segment.flags & TcpHeader::SYN != 0
                                        || segment.flags & TcpHeader::FIN != 0,
                                )),
                            TcpHeader::RST | TcpHeader::ACK,
                        )
                    };
                    response = Some((
                        segment.destination_ip,
                        segment.destination_port,
                        segment.source_ip,
                        segment.source_port,
                        TcpAction {
                            sequence,
                            acknowledgement,
                            flags,
                            mss: None,
                        },
                    ));
                }
            }
        }
        if let Some((source_ip, source_port, destination_ip, destination_port, action)) = response {
            self.send_tcp_action(
                source_ip,
                source_port,
                destination_ip,
                destination_port,
                action,
                &[],
                now_ms,
            );
        }
    }

    fn send_tcp_action(
        &mut self,
        source_ip: Ipv4Addr,
        source_port: u16,
        destination_ip: Ipv4Addr,
        destination_port: u16,
        action: TcpAction,
        payload: &[u8],
        now_ms: u64,
    ) {
        let source_ip = if source_ip.is_unspecified() {
            self.stack.ip
        } else {
            source_ip
        };
        match self.stack.send_tcp(
            source_ip,
            destination_ip,
            source_port,
            destination_port,
            action,
            payload,
            TCP_WINDOW_CAPACITY,
            now_ms,
        ) {
            Ok(Some(tx)) => match self.submit_tx(&tx) {
                Ok(true) => {}
                Ok(false) => {
                    if let Err(error) = self.defer(tx) {
                        log_net_poll_error(error);
                    }
                }
                Err(error) => log_net_poll_error(error),
            },
            Ok(None) => {}
            Err(error) => log_net_poll_error(error),
        }
    }

    fn poll_tcp_timers(&mut self, now_ms: u64) {
        for index in 0..SOCKET_CAPACITY {
            let pending = {
                let mut sockets = SOCKETS.lock();
                let Some(entry) = sockets.entries[index].as_mut() else {
                    continue;
                };
                let Some(tcp) = entry.tcp.as_mut() else {
                    continue;
                };
                if entry.orphaned
                    && (tcp.state == TcpState::Closed
                        || tcp.state == TcpState::TimeWait && now_ms >= entry.time_wait_until)
                {
                    sockets.entries[index] = None;
                    continue;
                }
                if tcp.state == TcpState::TimeWait && now_ms >= entry.time_wait_until {
                    tcp.expire_time_wait();
                    SOCKET_WAKE_PENDING.fetch_or(1 << index, Ordering::Release);
                }
                let control = tcp.retransmit_due(now_ms);
                let data = tcp.retransmit_data_due(now_ms);
                let action = match (control, data) {
                    (Ok(Some(action)), _) => Some((action, [0; TCP_MSS as usize], 0)),
                    (_, Ok(Some(packet))) => {
                        Some((packet.control, packet.payload, packet.payload_len))
                    }
                    (Err(_), _) | (_, Err(_)) => {
                        entry.terminal_error = udin_udinsys::ETIMEDOUT;
                        SOCKET_WAKE_PENDING.fetch_or(1 << index, Ordering::Release);
                        None
                    }
                    _ => None,
                };
                action.map(|(action, payload, payload_len)| {
                    (
                        entry.local_ip,
                        entry.local_port,
                        entry.remote_ip,
                        entry.remote_port,
                        action,
                        payload,
                        payload_len,
                    )
                })
            };
            if let Some((
                source_ip,
                source_port,
                destination_ip,
                destination_port,
                action,
                payload,
                payload_len,
            )) = pending
            {
                self.send_tcp_action(
                    source_ip,
                    source_port,
                    destination_ip,
                    destination_port,
                    action,
                    &payload[..payload_len],
                    now_ms,
                );
            }
        }
    }

    fn send_echo(
        &mut self,
        destination: Ipv4Addr,
        identifier: u16,
        sequence: u16,
        payload_length: usize,
        now_ms: u64,
    ) -> Result<(), NetError> {
        if !self.link_up {
            return Err(NetError::Unsupported);
        }
        if let Some(action) =
            self.stack
                .send_icmp_echo(destination, identifier, sequence, payload_length, now_ms)?
        {
            if !self.submit_tx(&action)? {
                return Err(NetError::PendingFull);
            }
        }
        Ok(())
    }

    fn take_echo_reply(&mut self, identifier: u16, sequence: u16) -> Option<u64> {
        self.stack
            .take_echo_reply(identifier, sequence)
            .map(|reply| reply.received_at_ms)
    }

    fn submit_tx(&mut self, action: &TxAction) -> Result<bool, NetError> {
        if action.length == 0 || action.length > MAX_FRAME_LEN {
            return Err(NetError::InvalidLength);
        }
        self.reap_tx()?;
        let Some(id) = self.tx_busy.iter().position(|busy| !busy) else {
            return Ok(false);
        };
        let buffer = self.dma_virtual(TX_BUFFER_START + id)?;
        let payload_length = action.length.max(ETH_MIN_FRAME_LEN);
        // SAFETY: This buffer is an exclusively-owned TX DMA frame not in flight.
        unsafe {
            core::ptr::write_bytes(buffer, 0, VIRTIO_NET_HEADER_LEN + payload_length);
            core::ptr::copy_nonoverlapping(
                action.bytes.as_ptr(),
                buffer.add(VIRTIO_NET_HEADER_LEN),
                action.length,
            );
        }
        let descriptor = Descriptor {
            address: self.frames[TX_BUFFER_START + id],
            length: (VIRTIO_NET_HEADER_LEN + payload_length) as u32,
            flags: 0,
            next: 0,
        };
        self.write_descriptor(1, id as u16, descriptor);
        self.tx_busy[id] = true;
        self.tx_lengths[id] = payload_length as u16;
        Self::publish_available(&self.frames, 1, &mut self.tx_queue, id as u16)
            .map_err(|_| NetError::Unsupported)?;
        fence(Ordering::Release);
        self.notify(self.tx_notify)
            .map_err(|_| NetError::Unsupported)?;
        Ok(true)
    }

    fn defer(&mut self, action: TxAction) -> Result<(), NetError> {
        let slot = self
            .deferred
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(NetError::PendingFull)?;
        *slot = Some(action);
        Ok(())
    }

    fn flush_deferred(&mut self) -> Result<(), NetError> {
        for index in 0..self.deferred.len() {
            let Some(action) = self.deferred[index] else {
                continue;
            };
            if self.submit_tx(&action)? {
                self.deferred[index] = None;
            } else {
                break;
            }
        }
        Ok(())
    }

    fn reap_tx(&mut self) -> Result<(), NetError> {
        for _ in 0..QUEUE_SIZE {
            let used_index = self.read_queue_used_index(RX_QUEUE_FRAMES);
            let current = self.tx_queue.last_used_index();
            if current == used_index {
                break;
            }
            fence(Ordering::Acquire);
            let elem = self.read_used_element(RX_QUEUE_FRAMES, current % QUEUE_SIZE);
            if !self
                .tx_queue
                .complete(used_index, elem.0)
                .map_err(queue_error)?
            {
                break;
            }
            let id = usize::try_from(elem.0).map_err(|_| NetError::Unsupported)?;
            let Some(busy) = self.tx_busy.get_mut(id) else {
                self.failed = true;
                return Err(NetError::Unsupported);
            };
            *busy = false;
            self.tx_packets = self.tx_packets.saturating_add(1);
            self.tx_bytes = self.tx_bytes.saturating_add(u64::from(self.tx_lengths[id]));
            self.tx_lengths[id] = 0;
        }
        Ok(())
    }

    fn publish_available(
        frames: &[u64; DMA_FRAME_COUNT],
        queue_index: u16,
        queue: &mut SplitQueueState,
        descriptor_id: u16,
    ) -> Result<(), &'static str> {
        let publication = queue
            .publish(descriptor_id)
            .map_err(|_| "Virtio-Net queue publication failed")?;
        let frame_offset = if queue_index == 0 { 0 } else { RX_QUEUE_FRAMES };
        let frame = *frames
            .get(frame_offset + 1)
            .ok_or("Virtio-Net available ring frame is missing")?;
        let available = memory::paging::physical_to_virtual(frame)
            .map(|address| address as *mut u8)
            .ok_or("Virtio-Net available ring frame is outside the HHDM")?;
        // SAFETY: Slot and descriptor index are bounded by the validated queue size.
        unsafe {
            write_volatile(
                available
                    .add(4 + usize::from(publication.slot) * 2)
                    .cast::<u16>(),
                descriptor_id,
            );
            fence(Ordering::Release);
            write_volatile(available.add(2).cast::<u16>(), publication.index);
        }
        Ok(())
    }

    fn write_descriptor(&self, queue_index: u16, id: u16, descriptor: Descriptor) {
        let frame_offset = if queue_index == 0 { 0 } else { RX_QUEUE_FRAMES };
        let address = self
            .dma_virtual(frame_offset)
            .expect("validated queue DMA frame");
        // SAFETY: Descriptor index is below the fixed queue size and the DMA table is owned.
        unsafe {
            write_volatile(
                address.add(usize::from(id) * 16).cast::<Descriptor>(),
                descriptor,
            )
        };
    }

    fn read_queue_used_index(&self, frame_offset: usize) -> u16 {
        let address = self
            .dma_virtual(frame_offset + 2)
            .expect("validated used ring DMA frame");
        // SAFETY: Used index is the aligned 16-bit field at byte offset two.
        unsafe { read_volatile(address.add(2).cast()) }
    }

    fn queue_indices(&self) -> [u16; 4] {
        let rx_available = self
            .dma_virtual(1)
            .expect("validated RX available ring DMA frame");
        let tx_available = self
            .dma_virtual(RX_QUEUE_FRAMES + 1)
            .expect("validated TX available ring DMA frame");
        // SAFETY: Each avail/used index is an aligned volatile 16-bit field.
        unsafe {
            [
                read_volatile(rx_available.add(2).cast()),
                self.read_queue_used_index(0),
                read_volatile(tx_available.add(2).cast()),
                self.read_queue_used_index(RX_QUEUE_FRAMES),
            ]
        }
    }

    fn read_used_element(&self, frame_offset: usize, slot: u16) -> (u32, u32) {
        let address = self
            .dma_virtual(frame_offset + 2)
            .expect("validated used ring DMA frame");
        let offset = 4 + usize::from(slot) * 8;
        // SAFETY: The element lies within the allocated 4K used ring frame.
        unsafe {
            (
                read_volatile(address.add(offset).cast()),
                read_volatile(address.add(offset + 4).cast()),
            )
        }
    }

    fn notify(&self, queue: QueueSetup) -> Result<(), &'static str> {
        if queue.notify_address == 0 {
            return Err("Virtio-Net notify address was not configured");
        }
        // SAFETY: The PCI capability and per-queue notify offset were bounds-checked.
        unsafe {
            write_volatile(queue.notify_address as *mut u16, queue.index);
        }
        Ok(())
    }

    fn zero_dma_frames(&self) {
        for frame in self.frames {
            if let Some(address) = memory::paging::physical_to_virtual(frame) {
                // SAFETY: Every DMA frame is exclusively owned during device setup.
                unsafe { core::ptr::write_bytes(address as *mut u8, 0, PAGE_SIZE) };
            }
        }
    }

    fn dma_virtual(&self, index: usize) -> Result<*mut u8, NetError> {
        let frame = *self.frames.get(index).ok_or(NetError::Unsupported)?;
        memory::paging::physical_to_virtual(frame)
            .map(|address| address as *mut u8)
            .ok_or(NetError::Unsupported)
    }

    fn read_common_u8(&self, offset: u64) -> u8 {
        let address =
            region_virtual(self.info.common, offset, 1).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { read_volatile(address) }
    }

    fn read_common_u16(&self, offset: u64) -> u16 {
        let address =
            region_virtual(self.info.common, offset, 2).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { read_volatile(address.cast()) }
    }

    fn read_common_u32(&self, offset: u64) -> u32 {
        let address =
            region_virtual(self.info.common, offset, 4).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { read_volatile(address.cast()) }
    }

    fn write_common_u8(&self, offset: u64, value: u8) {
        let address =
            region_virtual(self.info.common, offset, 1).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { write_volatile(address, value) };
    }

    fn write_common_u16(&self, offset: u64, value: u16) {
        let address =
            region_virtual(self.info.common, offset, 2).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { write_volatile(address.cast(), value) };
    }

    fn write_common_u32(&self, offset: u64, value: u32) {
        let address =
            region_virtual(self.info.common, offset, 4).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { write_volatile(address.cast(), value) };
    }

    fn write_common_u64(&self, offset: u64, value: u64) {
        let address =
            region_virtual(self.info.common, offset, 8).expect("validated common register");
        // SAFETY: The common configuration register was range-checked.
        unsafe { write_volatile(address.cast(), value) };
    }

    fn read_device_config_u16(&self, offset: u64) -> u16 {
        let address =
            region_virtual(self.info.device_config, offset, 2).expect("validated device config");
        // SAFETY: Device config range was validated and the value is read volatile.
        unsafe { read_volatile(address.cast()) }
    }

    fn reset(&self) -> Result<(), &'static str> {
        self.write_common_u8(20, 0);
        let mut polls = 0;
        while self.read_common_u8(20) != 0 && polls < POLL_LIMIT {
            polls += 1;
            spin_loop();
        }
        if self.read_common_u8(20) != 0 {
            return Err("Virtio-Net did not acknowledge reset");
        }
        Ok(())
    }
}

pub(crate) fn initialize() -> Result<bool, &'static str> {
    let Some(info) = pci::virtio_net_info() else {
        crate::serial::write_raw("Virtio-Net PCI: device unavailable\n");
        return Ok(false);
    };
    let device = VirtioNet::initialize(info)?;
    let mac = device.stack.mac;
    let link = device.link_up;
    *DEVICE.lock() = Some(device);
    crate::serial::write_raw("Virtio-Net PCI: modern transport configured, MAC=");
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (index, byte) in mac.0.iter().enumerate() {
        if index != 0 {
            crate::serial::write_raw(":");
        }
        let encoded = [HEX[usize::from(byte >> 4)], HEX[usize::from(byte & 0x0f)]];
        // SAFETY: Each byte is selected from the static ASCII hexadecimal table.
        crate::serial::write_bytes(&encoded);
    }
    crate::serial::write_raw(if link { ", link=up\n" } else { ", link=down\n" });
    Ok(true)
}

fn deliver_udp(datagram: UdpReceivedDatagram) {
    let mut sockets = SOCKETS.lock();
    let mut wake_index = None;
    for (index, entry) in sockets.entries.iter_mut().enumerate() {
        let Some(entry) = entry.as_mut() else {
            continue;
        };
        if entry.active
            && entry.sock_type == udin_udinsys::SOCK_DGRAM
            && entry.local_port == datagram.destination_port
            && (entry.local_ip.is_unspecified()
                || entry.local_ip == datagram.destination_ip
                || datagram.destination_ip == Ipv4Addr([255; 4]))
            && (entry.remote_port == 0
                || (entry.remote_port == datagram.source_port
                    && entry.remote_ip == datagram.source_ip))
        {
            entry.enqueue(datagram);
            wake_index = Some(index);
            break;
        }
    }
    drop(sockets);
    if let Some(index) = wake_index {
        SOCKET_WAKE_PENDING.fetch_or(1 << index, Ordering::Release);
    }
}

pub(crate) fn socket_create(sock_type: u64) -> Result<u64, i64> {
    if sock_type != udin_udinsys::SOCK_DGRAM && sock_type != udin_udinsys::SOCK_STREAM {
        return Err(udin_udinsys::EPROTONOSUPPORT);
    }
    let mut sockets = SOCKETS.lock();
    let index = sockets
        .entries
        .iter()
        .position(Option::is_none)
        .ok_or(udin_udinsys::ENFILE)?;
    let generation = sockets.generations[index].wrapping_add(1).max(1);
    sockets.generations[index] = generation;
    sockets.entries[index] = Some(SocketEntry::new(generation, sock_type));
    Ok((u64::from(generation) << 32) | index as u64)
}

pub(crate) fn socket_pool_self_test() -> Result<(), &'static str> {
    let baseline_pages = unsafe { crate::memory::available_pages() };
    let mut previous = [0; SOCKET_CAPACITY];
    let mut current = [0; SOCKET_CAPACITY];
    for sock_type in [udin_udinsys::SOCK_DGRAM, udin_udinsys::SOCK_STREAM] {
        for handle in &mut previous {
            *handle = match socket_create(sock_type) {
                Ok(handle) => handle,
                Err(_) => {
                    for allocated in previous.iter().copied().filter(|handle| *handle != 0) {
                        socket_close(allocated);
                    }
                    return Err("socket pool filled before its 32-slot capacity");
                }
            };
        }
        let overflow = socket_create(sock_type);
        if overflow != Err(udin_udinsys::ENFILE) {
            if let Ok(extra) = overflow {
                socket_close(extra);
            }
            for handle in previous.iter().copied() {
                socket_close(handle);
            }
            return Err("socket pool did not enforce its 32-slot capacity");
        }
        for handle in previous.iter().copied() {
            socket_close(handle);
        }
        for (index, handle) in current.iter_mut().enumerate() {
            *handle = match socket_create(sock_type) {
                Ok(handle) => handle,
                Err(_) => {
                    for allocated in current.iter().copied().filter(|handle| *handle != 0) {
                        socket_close(allocated);
                    }
                    return Err("socket pool did not recover after close");
                }
            };
            if SocketPool::generation(*handle) == SocketPool::generation(previous[index]) {
                for allocated in current.iter().copied().filter(|handle| *handle != 0) {
                    socket_close(allocated);
                }
                return Err("socket pool reused a stale generation");
            }
        }
        for handle in current.iter().copied() {
            socket_close(handle);
        }
    }
    if unsafe { crate::memory::available_pages() } != baseline_pages {
        return Err("socket pool test changed PMM available-frame baseline");
    }
    Ok(())
}

pub(crate) fn socket_duplicate(handle: u64) -> Result<(), i64> {
    let mut sockets = SOCKETS.lock();
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    entry.references = entry
        .references
        .checked_add(1)
        .ok_or(udin_udinsys::ENFILE)?;
    Ok(())
}

pub(crate) fn socket_close(handle: u64) {
    let now = crate::time::monotonic_snapshot().milliseconds;
    let mut pending = [None; SOCKET_CAPACITY];
    let mut pending_count = 0;
    let closing = {
        let mut sockets = SOCKETS.lock();
        let index = SocketPool::index(handle);
        let Some(entry) = sockets.get_mut(handle) else {
            return;
        };
        entry.references = entry.references.saturating_sub(1);
        if entry.references != 0 {
            return;
        }
        if entry.listening {
            sockets.entries[index] = None;
            for child_index in 0..SOCKET_CAPACITY {
                let Some(child) = sockets.entries[child_index].as_mut() else {
                    continue;
                };
                if child.parent != Some(handle) {
                    continue;
                }
                if let Some(tcp) = child.tcp.as_mut() {
                    if tcp.state != TcpState::Closed {
                        pending[pending_count] = Some((
                            child.local_ip,
                            child.local_port,
                            child.remote_ip,
                            child.remote_port,
                            tcp.reset(),
                        ));
                        pending_count += 1;
                    }
                }
                sockets.entries[child_index] = None;
            }
            None
        } else {
            let Some(entry) = sockets.entries[index].as_mut() else {
                return;
            };
            let action = entry.tcp.as_mut().and_then(|tcp| {
                if tcp.receive_available() != 0 {
                    Some(tcp.reset())
                } else {
                    tcp.close(now).ok()
                }
            });
            if action.is_none() {
                if entry
                    .tcp
                    .as_ref()
                    .is_some_and(|tcp| tcp.state != TcpState::Closed)
                {
                    entry.orphaned = true;
                    return;
                }
                sockets.entries[index] = None;
                return;
            }
            let Some(entry) = sockets.entries[index].as_mut() else {
                return;
            };
            entry.orphaned = true;
            let Some(action) = action else {
                return;
            };
            Some((
                entry.local_ip,
                entry.local_port,
                entry.remote_ip,
                entry.remote_port,
                action,
            ))
        }
    };
    if let Some((source_ip, source_port, destination_ip, destination_port, action)) = closing {
        if let Err(errno) = transmit_tcp(
            source_ip,
            source_port,
            destination_ip,
            destination_port,
            action,
            &[],
        ) {
            log_socket_close_error(errno);
        }
    }
    for (source_ip, source_port, destination_ip, destination_port, action) in
        pending[..pending_count].iter().flatten().copied()
    {
        if let Err(errno) = transmit_tcp(
            source_ip,
            source_port,
            destination_ip,
            destination_port,
            action,
            &[],
        ) {
            log_socket_close_error(errno);
        }
    }
}

pub(crate) fn socket_bind(handle: u64, address: Ipv4Addr, port: u16) -> Result<u16, i64> {
    let mut sockets = SOCKETS.lock();
    let sock_type = sockets
        .get_mut(handle)
        .ok_or(udin_udinsys::EBADF)?
        .sock_type;
    let actual_port =
        if port == 0 {
            sockets.allocate_port().ok_or(udin_udinsys::ENFILE)?
        } else {
            if sockets.entries.iter().flatten().any(|entry| {
                entry.active && entry.sock_type == sock_type && entry.local_port == port
            }) {
                return Err(udin_udinsys::EADDRINUSE);
            }
            port
        };
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    if entry.local_port != 0 {
        return Err(udin_udinsys::EINVAL);
    }
    entry.local_ip = address;
    entry.local_port = actual_port;
    Ok(actual_port)
}

pub(crate) fn socket_connect(handle: u64, address: Ipv4Addr, port: u16) -> Result<(), i64> {
    if address.is_unspecified() || port == 0 {
        return Err(udin_udinsys::EINVAL);
    }
    let mut sockets = SOCKETS.lock();
    if sockets
        .get_mut(handle)
        .ok_or(udin_udinsys::EBADF)?
        .sock_type
        != udin_udinsys::SOCK_DGRAM
    {
        return Err(udin_udinsys::EPROTONOSUPPORT);
    }
    let local_port = if sockets
        .get_mut(handle)
        .ok_or(udin_udinsys::EBADF)?
        .local_port
        == 0
    {
        sockets.allocate_port().ok_or(udin_udinsys::ENFILE)?
    } else {
        sockets
            .get_mut(handle)
            .ok_or(udin_udinsys::EBADF)?
            .local_port
    };
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    entry.local_port = local_port;
    entry.remote_ip = address;
    entry.remote_port = port;
    Ok(())
}

pub(crate) fn socket_tcp_connect_begin(
    handle: u64,
    address: Ipv4Addr,
    port: u16,
    now_ms: u64,
) -> Result<TcpAction, i64> {
    if address.is_unspecified() || port == 0 {
        return Err(udin_udinsys::EINVAL);
    }
    let mut sockets = SOCKETS.lock();
    let local_port = if sockets
        .get_mut(handle)
        .ok_or(udin_udinsys::EBADF)?
        .local_port
        == 0
    {
        sockets.allocate_port().ok_or(udin_udinsys::ENFILE)?
    } else {
        sockets
            .get_mut(handle)
            .ok_or(udin_udinsys::EBADF)?
            .local_port
    };
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    if entry.sock_type != udin_udinsys::SOCK_STREAM || entry.listening {
        return Err(udin_udinsys::EPROTONOSUPPORT);
    }
    if entry
        .tcp
        .as_ref()
        .is_none_or(|tcp| tcp.state != TcpState::Closed)
    {
        return Err(udin_udinsys::EBUSY);
    }
    entry.local_port = local_port;
    entry.remote_ip = address;
    entry.remote_port = port;
    entry.terminal_error = 0;
    entry
        .tcp
        .as_mut()
        .ok_or(udin_udinsys::EPROTONOSUPPORT)?
        .connect(now_ms)
        .map_err(net_errno)
}

pub(crate) fn socket_tcp_connect_start(
    handle: u64,
    address: Ipv4Addr,
    port: u16,
) -> Result<(), i64> {
    let action = socket_tcp_connect_begin(
        handle,
        address,
        port,
        crate::time::monotonic_snapshot().milliseconds,
    )?;
    let (source_ip, source_port) = {
        let sockets = SOCKETS.lock();
        let entry = sockets
            .entries
            .get(SocketPool::index(handle))
            .and_then(Option::as_ref)
            .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
            .ok_or(udin_udinsys::EBADF)?;
        (entry.local_ip, entry.local_port)
    };
    transmit_tcp(source_ip, source_port, address, port, action, &[])
}

pub(crate) fn socket_tcp_abort(handle: u64) {
    let packet = {
        let mut sockets = SOCKETS.lock();
        let Some(entry) = sockets.get_mut(handle) else {
            return;
        };
        let Some(tcp) = entry.tcp.as_mut() else {
            return;
        };
        let action = tcp.reset();
        (
            entry.local_ip,
            entry.local_port,
            entry.remote_ip,
            entry.remote_port,
            action,
        )
    };
    let _ = transmit_tcp(packet.0, packet.1, packet.2, packet.3, packet.4, &[]);
}

pub(crate) fn socket_tcp_shutdown_write(handle: u64) -> Result<(), i64> {
    let now = crate::time::monotonic_snapshot().milliseconds;
    let packet = {
        let mut sockets = SOCKETS.lock();
        let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
        let tcp = entry.tcp.as_mut().ok_or(udin_udinsys::EPROTONOSUPPORT)?;
        let action = tcp.close(now).map_err(net_errno)?;
        (
            entry.local_ip,
            entry.local_port,
            entry.remote_ip,
            entry.remote_port,
            action,
        )
    };
    transmit_tcp(packet.0, packet.1, packet.2, packet.3, packet.4, &[])
}

pub(crate) fn socket_listen(handle: u64, backlog: usize) -> Result<(), i64> {
    if backlog == 0 || backlog > TCP_ACCEPT_CAPACITY {
        return Err(udin_udinsys::EINVAL);
    }
    let mut sockets = SOCKETS.lock();
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    if entry.sock_type != udin_udinsys::SOCK_STREAM || entry.local_port == 0 {
        return Err(udin_udinsys::EPROTONOSUPPORT);
    }
    entry
        .tcp
        .as_mut()
        .ok_or(udin_udinsys::EPROTONOSUPPORT)?
        .listen()
        .map_err(net_errno)?;
    entry.listening = true;
    entry.backlog = backlog;
    Ok(())
}

pub(crate) fn socket_accept(handle: u64) -> Result<Option<u64>, i64> {
    let mut sockets = SOCKETS.lock();
    let child = {
        let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
        if !entry.listening {
            return Err(udin_udinsys::EINVAL);
        }
        if entry.accept_len == 0 {
            return Ok(None);
        }
        let child = entry.accept_queue[entry.accept_head]
            .take()
            .ok_or(udin_udinsys::EIO)?;
        entry.accept_head = (entry.accept_head + 1) % TCP_ACCEPT_CAPACITY;
        entry.accept_len -= 1;
        child
    };
    if let Some(child_entry) = sockets.get_mut(child) {
        child_entry.parent = None;
    }
    Ok(Some(child))
}

pub(crate) fn socket_tcp_status(handle: u64) -> Result<(TcpState, i64, u64), i64> {
    let sockets = SOCKETS.lock();
    let entry = sockets
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
        .ok_or(udin_udinsys::EBADF)?;
    let state = entry
        .tcp
        .as_ref()
        .ok_or(udin_udinsys::EPROTONOSUPPORT)?
        .state;
    Ok((state, entry.terminal_error, entry.timeout_ms))
}

pub(crate) fn socket_tcp_read(handle: u64, output: &mut [u8]) -> Result<(usize, bool), i64> {
    let mut sockets = SOCKETS.lock();
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    let tcp = entry.tcp.as_mut().ok_or(udin_udinsys::EPROTONOSUPPORT)?;
    let count = tcp.receive(output);
    Ok((count, tcp.read_eof()))
}

pub(crate) fn socket_tcp_send(
    handle: u64,
    payload: &[u8],
    now_ms: u64,
) -> Result<TcpPacketAction, i64> {
    let mut sockets = SOCKETS.lock();
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    entry
        .tcp
        .as_mut()
        .ok_or(udin_udinsys::EPROTONOSUPPORT)?
        .send_data(payload, now_ms)
        .map_err(net_errno)
}

pub(crate) fn socket_tcp_send_capacity(handle: u64) -> Result<usize, i64> {
    let sockets = SOCKETS.lock();
    let entry = sockets
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
        .ok_or(udin_udinsys::EBADF)?;
    Ok(entry
        .tcp
        .as_ref()
        .ok_or(udin_udinsys::EPROTONOSUPPORT)?
        .send_capacity())
}

pub(crate) fn socket_tcp_send_and_transmit(handle: u64, payload: &[u8]) -> Result<usize, i64> {
    let packet = socket_tcp_send(
        handle,
        payload,
        crate::time::monotonic_snapshot().milliseconds,
    )?;
    let (source_ip, source_port, destination_ip, destination_port) = {
        let sockets = SOCKETS.lock();
        let entry = sockets
            .entries
            .get(SocketPool::index(handle))
            .and_then(Option::as_ref)
            .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
            .ok_or(udin_udinsys::EBADF)?;
        (
            entry.local_ip,
            entry.local_port,
            entry.remote_ip,
            entry.remote_port,
        )
    };
    transmit_tcp(
        source_ip,
        source_port,
        destination_ip,
        destination_port,
        packet.control,
        &packet.payload[..packet.payload_len],
    )?;
    Ok(packet.payload_len)
}

fn transmit_tcp(
    source_ip: Ipv4Addr,
    source_port: u16,
    destination_ip: Ipv4Addr,
    destination_port: u16,
    action: TcpAction,
    payload: &[u8],
) -> Result<(), i64> {
    let now = crate::time::monotonic_snapshot().milliseconds;
    let mut device = DEVICE.lock();
    let device = device.as_mut().ok_or(udin_udinsys::ENODEV)?;
    let source_ip = if source_ip.is_unspecified() {
        device.stack.ip
    } else {
        source_ip
    };
    if let Some(tx) = device
        .stack
        .send_tcp(
            source_ip,
            destination_ip,
            source_port,
            destination_port,
            action,
            payload,
            TCP_WINDOW_CAPACITY,
            now,
        )
        .map_err(net_errno)?
    {
        if !device.submit_tx(&tx).map_err(net_errno)? {
            device.defer(tx).map_err(net_errno)?;
        }
    }
    Ok(())
}

pub(crate) fn socket_tcp_read_empty(handle: u64) -> bool {
    SOCKETS
        .lock()
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .and_then(|entry| entry.tcp.as_ref())
        .is_none_or(|tcp| tcp.receive_available() == 0 && !tcp.read_eof())
}

pub(crate) fn socket_accept_empty(handle: u64) -> bool {
    SOCKETS
        .lock()
        .get_mut(handle)
        .is_none_or(|entry| entry.accept_len == 0)
}

pub(crate) fn socket_type(handle: u64) -> Result<u64, i64> {
    let sockets = SOCKETS.lock();
    let entry = sockets
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
        .ok_or(udin_udinsys::EBADF)?;
    Ok(entry.sock_type)
}

pub(crate) fn socket_peer(handle: u64) -> Result<(Ipv4Addr, u16), i64> {
    let sockets = SOCKETS.lock();
    let entry = sockets
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
        .ok_or(udin_udinsys::EBADF)?;
    if entry.remote_ip.is_unspecified() || entry.remote_port == 0 {
        return Err(udin_udinsys::ENOTCONN);
    }
    Ok((entry.remote_ip, entry.remote_port))
}

pub(crate) fn socket_set_timeout(handle: u64, timeout_ms: u64) -> Result<(), i64> {
    let mut sockets = SOCKETS.lock();
    let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
    entry.timeout_ms = timeout_ms;
    Ok(())
}

pub(crate) fn socket_timeout(handle: u64) -> Result<u64, i64> {
    let sockets = SOCKETS.lock();
    let entry = sockets
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .filter(|entry| entry.active && entry.generation == SocketPool::generation(handle))
        .ok_or(udin_udinsys::EBADF)?;
    Ok(entry.timeout_ms)
}

pub(crate) fn socket_sendto(
    handle: u64,
    destination: Ipv4Addr,
    destination_port: u16,
    payload: &[u8],
) -> Result<usize, i64> {
    if destination.is_unspecified() || destination_port == 0 {
        return Err(udin_udinsys::EINVAL);
    }
    if payload.len() > udin_net::UDP_PAYLOAD_CAPACITY {
        return Err(udin_udinsys::EINVAL);
    }
    let (source_ip, source_port) = {
        let mut sockets = SOCKETS.lock();
        if sockets
            .get_mut(handle)
            .ok_or(udin_udinsys::EBADF)?
            .sock_type
            != udin_udinsys::SOCK_DGRAM
        {
            return Err(udin_udinsys::EPROTONOSUPPORT);
        }
        let local_port = if sockets
            .get_mut(handle)
            .ok_or(udin_udinsys::EBADF)?
            .local_port
            == 0
        {
            sockets.allocate_port().ok_or(udin_udinsys::ENFILE)?
        } else {
            sockets
                .get_mut(handle)
                .ok_or(udin_udinsys::EBADF)?
                .local_port
        };
        let entry = sockets.get_mut(handle).ok_or(udin_udinsys::EBADF)?;
        entry.local_port = local_port;
        let local = entry.local_ip;
        (local, local_port)
    };
    let now = crate::time::monotonic_snapshot().milliseconds;
    let mut device = DEVICE.lock();
    let device = device.as_mut().ok_or(udin_udinsys::ENODEV)?;
    let source_ip = if source_ip.is_unspecified()
        && !(source_port == udin_net::DHCP_CLIENT_PORT
            && destination == Ipv4Addr([255; 4])
            && destination_port == udin_net::DHCP_SERVER_PORT)
    {
        device.stack.ip
    } else {
        source_ip
    };
    let action = device
        .stack
        .send_udp(
            source_ip,
            destination,
            source_port,
            destination_port,
            payload,
            now,
        )
        .map_err(|error| net_errno(error))?
        .ok_or(udin_udinsys::ENETUNREACH)?;
    if !device.submit_tx(&action).map_err(net_errno)? {
        device.defer(action).map_err(net_errno)?;
    }
    Ok(payload.len())
}

pub(crate) fn socket_receive(handle: u64) -> Result<Option<UdpReceivedDatagram>, i64> {
    SOCKETS
        .lock()
        .get_mut(handle)
        .map(|entry| entry.dequeue())
        .ok_or(udin_udinsys::EBADF)
}

pub(crate) fn socket_empty(handle: u64) -> bool {
    SOCKETS
        .lock()
        .entries
        .get(SocketPool::index(handle))
        .and_then(Option::as_ref)
        .is_none_or(|entry| {
            !entry.active || entry.generation != SocketPool::generation(handle) || entry.rx_len == 0
        })
}

pub(crate) fn dns_resolve(hostname: &str) -> Result<Ipv4Addr, i64> {
    let name = hostname.as_bytes();
    if name.is_empty() || name.len() > DNS_NAME_CAPACITY || !hostname.is_ascii() {
        return Err(udin_udinsys::EINVAL);
    }
    let now = crate::time::monotonic_snapshot().milliseconds;
    let mut normalized = [0; DNS_NAME_CAPACITY];
    for (slot, byte) in normalized.iter_mut().zip(name) {
        *slot = byte.to_ascii_lowercase();
    }
    {
        let mut cache = DNS_CACHE.lock();
        for entry in cache.iter_mut() {
            if entry.name_len != 0 && now >= entry.expires_at_ms {
                *entry = DnsCacheEntry::EMPTY;
            }
            if entry.name_len == name.len()
                && entry.name[..entry.name_len] == normalized[..name.len()]
            {
                return if entry.negative {
                    Err(udin_udinsys::ENOENT)
                } else {
                    Ok(entry.address)
                };
            }
        }
    }

    let dns_server = Ipv4Addr(crate::net::info().map_err(net_errno)?.dns_server);
    if dns_server.is_unspecified() {
        return Err(udin_udinsys::ENODEV);
    }
    let handle = socket_create(udin_udinsys::SOCK_DGRAM)?;
    let result = (|| {
        socket_bind(handle, Ipv4Addr::UNSPECIFIED, 0)?;
        let id = DNS_QUERY_ID.fetch_add(1, Ordering::Relaxed);
        let mut query = [0; 512];
        let query_length =
            build_dns_a_query(id, hostname, &mut query).map_err(|error| net_errno(error))?;
        for _ in 0..3 {
            socket_sendto(
                handle,
                dns_server,
                udin_net::DNS_PORT,
                &query[..query_length],
            )?;
            let deadline = crate::time::monotonic_snapshot()
                .milliseconds
                .saturating_add(1_000);
            while crate::time::monotonic_snapshot().milliseconds < deadline {
                if let Some(response) = socket_receive(handle)? {
                    if response.source_ip != dns_server
                        || response.source_port != udin_net::DNS_PORT
                    {
                        continue;
                    }
                    match parse_dns_a_response(id, response.payload()) {
                        Ok(answer) => {
                            let Some(address) = answer.addresses.iter().flatten().next().copied()
                            else {
                                cache_dns_answer(
                                    &normalized[..name.len()],
                                    Ipv4Addr::UNSPECIFIED,
                                    true,
                                );
                                return Err(udin_udinsys::ENOENT);
                            };
                            cache_dns_answer(&normalized[..name.len()], address, false);
                            return Ok(address);
                        }
                        Err(DnsResponseError::NameError | DnsResponseError::NoAddress) => {
                            cache_dns_answer(
                                &normalized[..name.len()],
                                Ipv4Addr::UNSPECIFIED,
                                true,
                            );
                            return Err(udin_udinsys::ENOENT);
                        }
                        Err(DnsResponseError::MismatchedId) => continue,
                        Err(DnsResponseError::Malformed | DnsResponseError::NotResponse) => {
                            continue
                        }
                    }
                }
                crate::scheduler::sleep_ms(10);
            }
        }
        Err(udin_udinsys::ETIMEDOUT)
    })();
    socket_close(handle);
    result
}

fn cache_dns_answer(name: &[u8], address: Ipv4Addr, negative: bool) {
    let now = crate::time::monotonic_snapshot().milliseconds;
    let mut cache = DNS_CACHE.lock();
    let index = cache
        .iter_mut()
        .position(|entry| entry.name_len == 0 || now >= entry.expires_at_ms)
        .unwrap_or(0);
    let mut cached_name = [0; DNS_NAME_CAPACITY];
    cached_name[..name.len()].copy_from_slice(name);
    cache[index] = DnsCacheEntry {
        name: cached_name,
        name_len: name.len(),
        address,
        expires_at_ms: now.saturating_add(if negative {
            DNS_NEGATIVE_TTL_MS
        } else {
            DNS_TTL_MS
        }),
        negative,
    };
}

fn net_errno(error: NetError) -> i64 {
    match error {
        NetError::Timeout => udin_udinsys::ETIMEDOUT,
        NetError::InvalidLength | NetError::InvalidConfig => udin_udinsys::EINVAL,
        NetError::PendingFull => udin_udinsys::EAGAIN,
        NetError::Unsupported => udin_udinsys::ENODEV,
        NetError::Truncated
        | NetError::BufferTooSmall
        | NetError::BadChecksum
        | NetError::CacheFull => udin_udinsys::EIO,
    }
}

fn log_net_poll_error(error: NetError) {
    crate::serial::write_raw("TCP network action failed: ");
    crate::serial::write_raw(net_error_message(error));
    crate::serial::write_raw("\n");
}

fn log_socket_close_error(errno: i64) {
    crate::serial::write_raw("TCP socket close transmission failed, errno ");
    crate::write_decimal(errno as u64);
    crate::serial::write_raw("\n");
}

pub(crate) fn poll() {
    let now = crate::time::monotonic_snapshot().milliseconds;
    {
        if let Some(device) = DEVICE.lock().as_mut() {
            if let Err(error) = device.poll(now) {
                crate::serial::write_raw("Virtio-Net polling failed: ");
                crate::serial::write_raw(net_error_message(error));
                crate::serial::write_raw("\n");
            }
        }
    }
    wake_pending_socket_readers();
}

fn wake_pending_socket_readers() {
    let mut pending = SOCKET_WAKE_PENDING.swap(0, Ordering::AcqRel);
    while pending != 0 {
        let index = pending.trailing_zeros() as usize;
        pending &= pending - 1;
        crate::syscall::wake_socket_reader(index);
    }
}

pub(crate) fn info() -> Result<NetInfo, NetError> {
    let now_ms = crate::time::monotonic_snapshot().milliseconds;
    let mut device = DEVICE.lock();
    let device = device.as_mut().ok_or(NetError::Unsupported)?;
    let arp_entries = device.stack.arp_entries(now_ms);
    Ok(NetInfo {
        link_up: u32::from(device.link_up),
        mac: device.stack.mac.0,
        arp_entries,
        ipv4: device.stack.ip.to_u32(),
        netmask: device.stack.netmask.to_u32(),
        gateway: device.stack.gateway.to_u32(),
        dns_server: device.dns_server.0,
        tx_packets: device.tx_packets,
        tx_bytes: device.tx_bytes,
        rx_packets: device.rx_packets,
        rx_bytes: device.rx_bytes,
    })
}

pub(crate) fn configure(config: NetConfig) -> Result<(), NetError> {
    let ip = Ipv4Addr::from_u32(config.ipv4);
    let netmask = Ipv4Addr::from_u32(config.netmask);
    let gateway = Ipv4Addr::from_u32(config.gateway);
    let dns_server = Ipv4Addr(config.dns_server);
    let mask = netmask.to_u32();
    let inverted_mask = !mask;
    if ip.is_unspecified()
        || mask == 0
        || inverted_mask & inverted_mask.wrapping_add(1) != 0
        || (!gateway.is_unspecified() && (gateway.to_u32() & mask) != (ip.to_u32() & mask))
    {
        return Err(NetError::InvalidConfig);
    }
    let mut device = DEVICE.lock();
    let device = device.as_mut().ok_or(NetError::Unsupported)?;
    device.stack.configure(ip, netmask, gateway);
    device.dns_server = dns_server;
    Ok(())
}

pub(crate) fn ping(
    destination: u32,
    identifier: u16,
    sequence: u16,
    payload_length: usize,
    timeout_ms: u64,
) -> Result<u64, NetError> {
    if timeout_ms == 0 || timeout_ms > 60_000 || payload_length > 1400 {
        return Err(NetError::InvalidLength);
    }
    let destination = Ipv4Addr::from_u32(destination);
    if destination.is_unspecified() {
        return Err(NetError::InvalidConfig);
    }
    let started = crate::time::monotonic_snapshot().milliseconds;
    {
        let mut device = DEVICE.lock();
        let device = device.as_mut().ok_or(NetError::Unsupported)?;
        device.send_echo(destination, identifier, sequence, payload_length, started)?;
    }
    let deadline = started.saturating_add(timeout_ms);
    loop {
        let now = crate::time::monotonic_snapshot().milliseconds;
        let received = {
            let mut device = DEVICE.lock();
            let device = device.as_mut().ok_or(NetError::Unsupported)?;
            device.poll(now)?;
            device.take_echo_reply(identifier, sequence)
        };
        wake_pending_socket_readers();
        if let Some(received) = received {
            return Ok(received.saturating_sub(started));
        }
        if now >= deadline {
            if let Some(device) = DEVICE.lock().as_ref() {
                let [rx_avail, rx_used, tx_avail, tx_used] = device.queue_indices();
                crate::serial::write_raw("Virtio-Net queue indices RX ");
                crate::write_decimal(u64::from(rx_avail));
                crate::serial::write_raw("/");
                crate::write_decimal(u64::from(rx_used));
                crate::serial::write_raw(" TX ");
                crate::write_decimal(u64::from(tx_avail));
                crate::serial::write_raw("/");
                crate::write_decimal(u64::from(tx_used));
                crate::serial::write_raw("\n");
            }
            return Err(NetError::Timeout);
        }
        crate::scheduler::sleep_ms(10);
    }
}

fn allocate_dma_frames() -> Result<[u64; DMA_FRAME_COUNT], &'static str> {
    let mut frames = [0; DMA_FRAME_COUNT];
    let mut allocated = 0;
    while allocated < frames.len() {
        // SAFETY: PMM is initialized and successfully allocated frames remain owned by this driver.
        let Some(frame) = (unsafe { memory::allocate_frame() }) else {
            // SAFETY: These frames have not been exposed to a device.
            if unsafe { release_dma_frames(frames, allocated) }.is_err() {
                return Err("Virtio-Net PMM allocation rollback was incomplete");
            }
            return Err("PMM could not allocate Virtio-Net DMA frames");
        };
        if frame & (PAGE_SIZE as u64 - 1) != 0
            || memory::paging::physical_to_virtual(frame).is_none()
        {
            // SAFETY: All frames in the array are locally owned and no device is configured.
            let mut release = frames;
            release[allocated] = frame;
            if unsafe { release_dma_frames(release, allocated + 1) }.is_err() {
                return Err("Virtio-Net DMA validation rollback was incomplete");
            }
            return Err("Virtio-Net DMA frame is not aligned or HHDM mapped");
        }
        frames[allocated] = frame;
        allocated += 1;
    }
    Ok(frames)
}

unsafe fn release_dma_frames(frames: [u64; DMA_FRAME_COUNT], count: usize) -> Result<(), ()> {
    let mut failed = false;
    for frame in frames[..count].iter().rev() {
        // SAFETY: The caller guarantees frames are detached from Virtio DMA ownership.
        if unsafe { memory::free_frame(*frame) }.is_err() {
            failed = true;
        }
    }
    if failed {
        Err(())
    } else {
        Ok(())
    }
}

fn region_virtual(region: VirtioPciRegion, offset: u64, width: usize) -> Result<*mut u8, ()> {
    let end = offset
        .checked_add(u64::try_from(width).map_err(|_| ())?)
        .ok_or(())?;
    if end > u64::from(region.length) {
        return Err(());
    }
    let address = region.virtual_address.checked_add(offset).ok_or(())?;
    Ok(address as *mut u8)
}

fn queue_error(error: QueueError) -> NetError {
    match error {
        QueueError::InvalidSize
        | QueueError::InvalidHead
        | QueueError::InvalidUsedDelta
        | QueueError::UnexpectedUsedId => NetError::Unsupported,
    }
}

fn net_error_message(error: NetError) -> &'static str {
    match error {
        NetError::Truncated => "truncated receive frame",
        NetError::BufferTooSmall => "transmit buffer capacity exceeded",
        NetError::Unsupported => "queue or packet state invalid",
        NetError::BadChecksum => "packet checksum invalid",
        NetError::CacheFull => "ARP cache full",
        NetError::PendingFull => "pending packet queue full",
        NetError::InvalidLength => "packet length invalid",
        NetError::InvalidConfig => "network configuration invalid",
        NetError::Timeout => "ICMP echo timeout",
    }
}
