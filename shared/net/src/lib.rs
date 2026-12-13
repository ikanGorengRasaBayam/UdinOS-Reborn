// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

#![no_std]

mod transport;

pub use transport::{
    build_dns_a_query, build_sntp_request, ntp_timestamp_from_unix, ntp_timestamp_to_unix,
    parse_dns_a_response, parse_sntp_response, DhcpLease, DhcpMessageType, DnsAnswerSet,
    DnsResponseError, SntpTimestamp, TcpAction, TcpConnection, TcpHeader, TcpPacketAction,
    TcpReceivedSegment, TcpState, UdpDatagram, UdpReceivedDatagram, DHCP_CLIENT_PORT,
    DHCP_MAGIC_COOKIE, DHCP_SERVER_PORT, DNS_ADDRESS_CAPACITY, DNS_PORT, NTP_UNIX_EPOCH_OFFSET,
    SNTP_PACKET_LEN, SNTP_PORT, TCP_HEADER_MIN_LEN, TCP_MSS, TCP_RX_CAPACITY, UDP_HEADER_LEN,
    UDP_PAYLOAD_CAPACITY, UDP_RX_CAPACITY,
};

pub const ETHERNET_HEADER_LEN: usize = 14;
pub const ARP_PACKET_LEN: usize = 28;
pub const IPV4_HEADER_LEN: usize = 20;
pub const ETHERNET_MTU: usize = 1500;
pub const MAX_FRAME_LEN: usize = 2048;
const ARP_CACHE_CAPACITY: usize = 32;
const ARP_TTL_MS: u64 = 60_000;
const PENDING_CAPACITY: usize = 4;
const ECHO_REPLY_CAPACITY: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MacAddr(pub [u8; 6]);

impl MacAddr {
    pub const BROADCAST: Self = Self([0xff; 6]);

    pub fn is_broadcast(self) -> bool {
        self.0 == Self::BROADCAST.0
    }

    pub fn is_zero(self) -> bool {
        self.0 == [0; 6]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ipv4Addr(pub [u8; 4]);

impl Ipv4Addr {
    pub const UNSPECIFIED: Self = Self([0; 4]);

    pub const fn from_u32(value: u32) -> Self {
        Self(value.to_be_bytes())
    }

    pub const fn to_u32(self) -> u32 {
        u32::from_be_bytes(self.0)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut octets = [0; 4];
        let mut parts = text.split('.');
        for octet in &mut octets {
            let part = parts.next()?;
            if part.is_empty() || part.len() > 3 || !part.bytes().all(|byte| byte.is_ascii_digit())
            {
                return None;
            }
            *octet = part.parse().ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        Some(Self(octets))
    }

    pub fn is_unspecified(self) -> bool {
        self.0 == [0; 4]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EthernetFrame<'a> {
    pub destination: MacAddr,
    pub source: MacAddr,
    pub ethertype: u16,
    pub payload: &'a [u8],
}

impl<'a> EthernetFrame<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, NetError> {
        if bytes.len() < ETHERNET_HEADER_LEN {
            return Err(NetError::Truncated);
        }
        Ok(Self {
            destination: MacAddr(bytes[0..6].try_into().map_err(|_| NetError::Truncated)?),
            source: MacAddr(bytes[6..12].try_into().map_err(|_| NetError::Truncated)?),
            ethertype: read_u16(bytes, 12)?,
            payload: &bytes[ETHERNET_HEADER_LEN..],
        })
    }

    pub fn encode(
        destination: MacAddr,
        source: MacAddr,
        ethertype: u16,
        payload: &[u8],
        output: &mut [u8],
    ) -> Result<usize, NetError> {
        let length = ETHERNET_HEADER_LEN
            .checked_add(payload.len())
            .filter(|length| *length <= output.len())
            .ok_or(NetError::BufferTooSmall)?;
        output[..6].copy_from_slice(&destination.0);
        output[6..12].copy_from_slice(&source.0);
        write_u16(output, 12, ethertype)?;
        output[ETHERNET_HEADER_LEN..length].copy_from_slice(payload);
        Ok(length)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArpPacket {
    pub operation: u16,
    pub sender_mac: MacAddr,
    pub sender_ip: Ipv4Addr,
    pub target_mac: MacAddr,
    pub target_ip: Ipv4Addr,
}

impl ArpPacket {
    pub fn parse(bytes: &[u8]) -> Result<Self, NetError> {
        if bytes.len() < ARP_PACKET_LEN {
            return Err(NetError::Truncated);
        }
        if read_u16(bytes, 0)? != 1
            || read_u16(bytes, 2)? != 0x0800
            || bytes[4] != 6
            || bytes[5] != 4
        {
            return Err(NetError::Unsupported);
        }
        let operation = read_u16(bytes, 6)?;
        if operation != 1 && operation != 2 {
            return Err(NetError::Unsupported);
        }
        Ok(Self {
            operation,
            sender_mac: MacAddr(bytes[8..14].try_into().map_err(|_| NetError::Truncated)?),
            sender_ip: Ipv4Addr(bytes[14..18].try_into().map_err(|_| NetError::Truncated)?),
            target_mac: MacAddr(bytes[18..24].try_into().map_err(|_| NetError::Truncated)?),
            target_ip: Ipv4Addr(bytes[24..28].try_into().map_err(|_| NetError::Truncated)?),
        })
    }

    pub fn encode(self, output: &mut [u8]) -> Result<usize, NetError> {
        if output.len() < ARP_PACKET_LEN {
            return Err(NetError::BufferTooSmall);
        }
        write_u16(output, 0, 1)?;
        write_u16(output, 2, 0x0800)?;
        output[4] = 6;
        output[5] = 4;
        write_u16(output, 6, self.operation)?;
        output[8..14].copy_from_slice(&self.sender_mac.0);
        output[14..18].copy_from_slice(&self.sender_ip.0);
        output[18..24].copy_from_slice(&self.target_mac.0);
        output[24..28].copy_from_slice(&self.target_ip.0);
        Ok(ARP_PACKET_LEN)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ipv4Header {
    pub total_length: u16,
    pub identification: u16,
    pub flags_fragment: u16,
    pub ttl: u8,
    pub protocol: u8,
    pub source: Ipv4Addr,
    pub destination: Ipv4Addr,
}

impl Ipv4Header {
    pub fn parse(bytes: &[u8]) -> Result<(Self, &[u8]), NetError> {
        if bytes.len() < IPV4_HEADER_LEN {
            return Err(NetError::Truncated);
        }
        if bytes[0] >> 4 != 4 || bytes[0] & 0x0f != 5 {
            return Err(NetError::Unsupported);
        }
        let total_length = read_u16(bytes, 2)?;
        let length = usize::from(total_length);
        if length < IPV4_HEADER_LEN || length > bytes.len() {
            return Err(NetError::Truncated);
        }
        if checksum_ipv4(&bytes[..IPV4_HEADER_LEN]) != 0 {
            return Err(NetError::BadChecksum);
        }
        Ok((
            Self {
                total_length,
                identification: read_u16(bytes, 4)?,
                flags_fragment: read_u16(bytes, 6)?,
                ttl: bytes[8],
                protocol: bytes[9],
                source: Ipv4Addr(bytes[12..16].try_into().map_err(|_| NetError::Truncated)?),
                destination: Ipv4Addr(bytes[16..20].try_into().map_err(|_| NetError::Truncated)?),
            },
            &bytes[IPV4_HEADER_LEN..length],
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IcmpPacket<'a> {
    pub kind: u8,
    pub code: u8,
    pub identifier: u16,
    pub sequence: u16,
    pub payload: &'a [u8],
}

impl<'a> IcmpPacket<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, NetError> {
        if bytes.len() < 8 {
            return Err(NetError::Truncated);
        }
        if checksum_ipv4(bytes) != 0 {
            return Err(NetError::BadChecksum);
        }
        Ok(Self {
            kind: bytes[0],
            code: bytes[1],
            identifier: read_u16(bytes, 4)?,
            sequence: read_u16(bytes, 6)?,
            payload: &bytes[8..],
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetError {
    Truncated,
    BufferTooSmall,
    Unsupported,
    BadChecksum,
    CacheFull,
    PendingFull,
    InvalidLength,
    InvalidConfig,
    Timeout,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxAction {
    pub bytes: [u8; MAX_FRAME_LEN],
    pub length: usize,
}

impl TxAction {
    fn empty() -> Self {
        Self {
            bytes: [0; MAX_FRAME_LEN],
            length: 0,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

#[derive(Clone, Copy)]
struct ArpEntry {
    ip: Ipv4Addr,
    mac: MacAddr,
    updated_at: u64,
}

#[derive(Clone, Copy)]
struct PendingPacket {
    next_hop: Ipv4Addr,
    length: usize,
    bytes: [u8; ETHERNET_MTU],
}

pub struct ArpCache {
    entries: [Option<ArpEntry>; ARP_CACHE_CAPACITY],
    pending: [Option<PendingPacket>; PENDING_CAPACITY],
}

impl ArpCache {
    pub const fn new() -> Self {
        Self {
            entries: [None; ARP_CACHE_CAPACITY],
            pending: [None; PENDING_CAPACITY],
        }
    }

    pub fn lookup(&mut self, ip: Ipv4Addr, now_ms: u64) -> Option<MacAddr> {
        for slot in &mut self.entries {
            if let Some(entry) = slot {
                if entry.ip == ip {
                    if now_ms.saturating_sub(entry.updated_at) >= ARP_TTL_MS {
                        *slot = None;
                        return None;
                    }
                    return Some(entry.mac);
                }
            }
        }
        None
    }

    pub fn live_entries(&mut self, now_ms: u64) -> u16 {
        let mut count = 0u16;
        for entry in &mut self.entries {
            if entry.is_some_and(|entry| now_ms.saturating_sub(entry.updated_at) >= ARP_TTL_MS) {
                *entry = None;
            }
            if entry.is_some() {
                count += 1;
            }
        }
        count
    }

    pub fn insert(&mut self, ip: Ipv4Addr, mac: MacAddr, now_ms: u64) -> Result<(), NetError> {
        if ip.is_unspecified() || mac.is_zero() || mac.is_broadcast() {
            return Err(NetError::Unsupported);
        }
        let index = self
            .entries
            .iter()
            .position(|entry| entry.is_none_or(|entry| entry.ip == ip))
            .or_else(|| {
                self.entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, entry)| entry.map_or(0, |entry| entry.updated_at))
                    .map(|(index, _)| index)
            })
            .ok_or(NetError::CacheFull)?;
        self.entries[index] = Some(ArpEntry {
            ip,
            mac,
            updated_at: now_ms,
        });
        Ok(())
    }

    fn queue(&mut self, next_hop: Ipv4Addr, bytes: &[u8]) -> Result<(), NetError> {
        if bytes.len() > ETHERNET_MTU {
            return Err(NetError::InvalidLength);
        }
        let slot = self
            .pending
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(NetError::PendingFull)?;
        let mut packet = PendingPacket {
            next_hop,
            length: bytes.len(),
            bytes: [0; ETHERNET_MTU],
        };
        packet.bytes[..bytes.len()].copy_from_slice(bytes);
        *slot = Some(packet);
        Ok(())
    }

    fn take_pending(&mut self, next_hop: Ipv4Addr) -> Option<PendingPacket> {
        let slot = self
            .pending
            .iter_mut()
            .find(|slot| slot.is_some_and(|packet| packet.next_hop == next_hop))?;
        slot.take()
    }
}

impl Default for ArpCache {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EchoReply {
    pub source: Ipv4Addr,
    pub identifier: u16,
    pub sequence: u16,
    pub received_at_ms: u64,
}

pub struct NetStack {
    pub mac: MacAddr,
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub gateway: Ipv4Addr,
    arp: ArpCache,
    echo_replies: [Option<EchoReply>; ECHO_REPLY_CAPACITY],
    udp_datagrams: [Option<UdpReceivedDatagram>; UDP_RX_CAPACITY],
    tcp_segments: [Option<TcpReceivedSegment>; TCP_RX_CAPACITY],
    next_identification: u16,
}

impl NetStack {
    pub const fn new(mac: MacAddr, ip: Ipv4Addr, netmask: Ipv4Addr, gateway: Ipv4Addr) -> Self {
        Self {
            mac,
            ip,
            netmask,
            gateway,
            arp: ArpCache::new(),
            echo_replies: [None; ECHO_REPLY_CAPACITY],
            udp_datagrams: [None; UDP_RX_CAPACITY],
            tcp_segments: [None; TCP_RX_CAPACITY],
            next_identification: 0,
        }
    }

    pub fn configure(&mut self, ip: Ipv4Addr, netmask: Ipv4Addr, gateway: Ipv4Addr) {
        self.ip = ip;
        self.netmask = netmask;
        self.gateway = gateway;
        self.arp = ArpCache::new();
    }

    pub fn arp_lookup(&mut self, ip: Ipv4Addr, now_ms: u64) -> Option<MacAddr> {
        self.arp.lookup(ip, now_ms)
    }

    pub fn arp_entries(&mut self, now_ms: u64) -> u16 {
        self.arp.live_entries(now_ms)
    }

    pub fn take_udp_datagram(&mut self, destination_port: u16) -> Option<UdpReceivedDatagram> {
        let slot = self.udp_datagrams.iter_mut().find(|slot| {
            slot.is_some_and(|datagram| datagram.destination_port == destination_port)
        })?;
        slot.take()
    }

    pub fn take_next_udp_datagram(&mut self) -> Option<UdpReceivedDatagram> {
        self.udp_datagrams.iter_mut().find_map(Option::take)
    }

    pub fn take_next_tcp_segment(&mut self) -> Option<TcpReceivedSegment> {
        self.tcp_segments.iter_mut().find_map(Option::take)
    }

    pub fn send_udp(
        &mut self,
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
        source_port: u16,
        destination_port: u16,
        payload: &[u8],
        now_ms: u64,
    ) -> Result<Option<TxAction>, NetError> {
        if payload.len() > UDP_PAYLOAD_CAPACITY {
            return Err(NetError::InvalidLength);
        }
        let mut udp = [0; ETHERNET_MTU];
        let udp_length = UdpDatagram::encode(
            source_port,
            destination_port,
            source_ip,
            destination_ip,
            payload,
            &mut udp,
        )?;
        let mut ip_packet = [0; ETHERNET_MTU];
        let ip_length = build_ipv4_packet(
            source_ip,
            destination_ip,
            17,
            self.next_identification,
            &udp[..udp_length],
            &mut ip_packet,
        )?;
        self.next_identification = self.next_identification.wrapping_add(1);
        if destination_ip == Ipv4Addr([255; 4]) {
            return Ok(Some(build_ethernet_action(
                self.mac,
                MacAddr::BROADCAST,
                0x0800,
                &ip_packet[..ip_length],
            )?));
        }
        let next_hop = if on_subnet(destination_ip, self.ip, self.netmask) {
            destination_ip
        } else {
            self.gateway
        };
        if let Some(mac) = self.arp.lookup(next_hop, now_ms) {
            return Ok(Some(build_ethernet_action(
                self.mac,
                mac,
                0x0800,
                &ip_packet[..ip_length],
            )?));
        }
        self.arp.queue(next_hop, &ip_packet[..ip_length])?;
        Ok(Some(build_arp_request(self.mac, self.ip, next_hop)?))
    }

    pub fn send_tcp(
        &mut self,
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
        source_port: u16,
        destination_port: u16,
        action: TcpAction,
        payload: &[u8],
        window: u16,
        now_ms: u64,
    ) -> Result<Option<TxAction>, NetError> {
        if destination_ip.is_unspecified()
            || destination_port == 0
            || payload.len() > TCP_MSS as usize
        {
            return Err(NetError::InvalidLength);
        }
        let header = TcpHeader {
            source_port,
            destination_port,
            sequence: action.sequence,
            acknowledgement: action.acknowledgement,
            flags: action.flags,
            window,
            mss: action.mss,
            payload,
        };
        let mut tcp = [0; ETHERNET_MTU];
        let tcp_length = header.encode(source_ip, destination_ip, &mut tcp)?;
        let mut ip_packet = [0; ETHERNET_MTU];
        let ip_length = build_ipv4_packet(
            source_ip,
            destination_ip,
            6,
            self.next_identification,
            &tcp[..tcp_length],
            &mut ip_packet,
        )?;
        self.next_identification = self.next_identification.wrapping_add(1);
        let next_hop = if on_subnet(destination_ip, self.ip, self.netmask) {
            destination_ip
        } else {
            self.gateway
        };
        if let Some(mac) = self.arp.lookup(next_hop, now_ms) {
            return Ok(Some(build_ethernet_action(
                self.mac,
                mac,
                0x0800,
                &ip_packet[..ip_length],
            )?));
        }
        self.arp.queue(next_hop, &ip_packet[..ip_length])?;
        Ok(Some(build_arp_request(self.mac, self.ip, next_hop)?))
    }

    pub fn rx_frame(&mut self, now_ms: u64, bytes: &[u8]) -> Option<TxAction> {
        let frame = EthernetFrame::parse(bytes).ok()?;
        if frame.destination != self.mac && !frame.destination.is_broadcast() {
            return None;
        }
        match frame.ethertype {
            0x0806 => self.receive_arp(now_ms, frame.payload),
            0x0800 => {
                if let Ok((header, _)) = Ipv4Header::parse(frame.payload) {
                    if !header.source.is_unspecified() {
                        let _ = self.arp.insert(header.source, frame.source, now_ms);
                    }
                }
                self.receive_ipv4(now_ms, frame.payload)
            }
            _ => None,
        }
    }

    pub fn send_icmp_echo(
        &mut self,
        destination: Ipv4Addr,
        identifier: u16,
        sequence: u16,
        payload_length: usize,
        now_ms: u64,
    ) -> Result<Option<TxAction>, NetError> {
        let packet_length = 8usize
            .checked_add(payload_length)
            .filter(|length| length + IPV4_HEADER_LEN <= ETHERNET_MTU)
            .ok_or(NetError::InvalidLength)?;
        let mut icmp = [0; ETHERNET_MTU];
        icmp[0] = 8;
        write_u16(&mut icmp, 4, identifier)?;
        write_u16(&mut icmp, 6, sequence)?;
        for (index, byte) in icmp[8..packet_length].iter_mut().enumerate() {
            *byte = index as u8;
        }
        let checksum = checksum_ipv4(&icmp[..packet_length]);
        write_u16(&mut icmp, 2, checksum)?;
        let mut ip_packet = [0; ETHERNET_MTU];
        let ip_length = build_ipv4_packet(
            self.ip,
            destination,
            1,
            self.next_identification,
            &icmp[..packet_length],
            &mut ip_packet,
        )?;
        self.next_identification = self.next_identification.wrapping_add(1);
        let next_hop = if on_subnet(destination, self.ip, self.netmask) {
            destination
        } else {
            self.gateway
        };
        if let Some(mac) = self.arp.lookup(next_hop, now_ms) {
            return Ok(Some(build_ethernet_action(
                self.mac,
                mac,
                0x0800,
                &ip_packet[..ip_length],
            )?));
        }
        self.arp.queue(next_hop, &ip_packet[..ip_length])?;
        Ok(Some(build_arp_request(self.mac, self.ip, next_hop)?))
    }

    pub fn take_echo_reply(&mut self, identifier: u16, sequence: u16) -> Option<EchoReply> {
        let slot = self.echo_replies.iter_mut().find(|slot| {
            slot.is_some_and(|reply| reply.identifier == identifier && reply.sequence == sequence)
        })?;
        slot.take()
    }

    fn receive_arp(&mut self, now_ms: u64, payload: &[u8]) -> Option<TxAction> {
        let arp = ArpPacket::parse(payload).ok()?;
        if arp.sender_mac.is_zero() || arp.sender_mac.is_broadcast() {
            return None;
        }
        let _ = self.arp.insert(arp.sender_ip, arp.sender_mac, now_ms);
        if arp.operation == 1 && arp.target_ip == self.ip {
            return build_arp_reply(self.mac, self.ip, arp.sender_mac, arp.sender_ip).ok();
        }
        if arp.operation == 2 && arp.target_ip == self.ip {
            let packet = self.arp.take_pending(arp.sender_ip)?;
            let mut action = TxAction::empty();
            action.length = EthernetFrame::encode(
                arp.sender_mac,
                self.mac,
                0x0800,
                &packet.bytes[..packet.length],
                &mut action.bytes,
            )
            .ok()?;
            return Some(action);
        }
        None
    }

    fn receive_ipv4(&mut self, now_ms: u64, packet: &[u8]) -> Option<TxAction> {
        let (header, payload) = Ipv4Header::parse(packet).ok()?;
        if header.ttl == 0 || header.flags_fragment & 0x3fff != 0 {
            return None;
        }
        if header.protocol == 6 {
            if header.destination != self.ip {
                return None;
            }
            let segment = TcpHeader::parse(payload, header.source, header.destination).ok()?;
            let received = segment
                .copy_received(header.source, header.destination)
                .ok()?;
            let index = self.tcp_segments.iter().position(Option::is_none)?;
            self.tcp_segments[index] = Some(received);
            return None;
        }
        if header.protocol == 17 {
            if header.destination != self.ip && header.destination != Ipv4Addr([255; 4]) {
                return None;
            }
            let datagram = UdpDatagram::parse(payload, header.source, header.destination).ok()?;
            if datagram.payload.len() > UDP_PAYLOAD_CAPACITY {
                return None;
            }
            let slot_index = self.udp_datagrams.iter().position(Option::is_none)?;
            let mut received = UdpReceivedDatagram::empty();
            received.source_ip = header.source;
            received.source_port = datagram.source_port;
            received.destination_ip = header.destination;
            received.destination_port = datagram.destination_port;
            received.length = datagram.payload.len();
            received.payload[..received.length].copy_from_slice(datagram.payload);
            self.udp_datagrams[slot_index] = Some(received);
            return None;
        }
        if header.destination != self.ip || header.protocol != 1 {
            return None;
        }
        let icmp = IcmpPacket::parse(payload).ok()?;
        if icmp.code != 0 {
            return None;
        }
        if icmp.kind == 0 {
            let slot_index = self
                .echo_replies
                .iter()
                .position(Option::is_none)
                .unwrap_or_else(|| {
                    self.echo_replies
                        .iter()
                        .enumerate()
                        .min_by_key(|(_, slot)| slot.map_or(0, |reply| reply.received_at_ms))
                        .map_or(0, |(index, _)| index)
                });
            let slot = &mut self.echo_replies[slot_index];
            *slot = Some(EchoReply {
                source: header.source,
                identifier: icmp.identifier,
                sequence: icmp.sequence,
                received_at_ms: now_ms,
            });
            return None;
        }
        if icmp.kind != 8 {
            return None;
        }
        let mut reply = [0; ETHERNET_MTU];
        reply[..payload.len()].copy_from_slice(payload);
        reply[0] = 0;
        reply[2..4].fill(0);
        let checksum = checksum_ipv4(&reply[..payload.len()]);
        write_u16(&mut reply, 2, checksum).ok()?;
        let mut ip_packet = [0; ETHERNET_MTU];
        let ip_length = build_ipv4_packet(
            self.ip,
            header.source,
            1,
            self.next_identification,
            &reply[..payload.len()],
            &mut ip_packet,
        )
        .ok()?;
        self.next_identification = self.next_identification.wrapping_add(1);
        let destination_mac = self.arp.lookup(header.source, now_ms)?;
        build_ethernet_action(self.mac, destination_mac, 0x0800, &ip_packet[..ip_length]).ok()
    }
}

pub fn checksum_ipv4(bytes: &[u8]) -> u16 {
    let mut sum = 0u32;
    let mut chunks = bytes.chunks_exact(2);
    for pair in &mut chunks {
        sum += u32::from(u16::from_be_bytes([pair[0], pair[1]]));
    }
    if let Some(byte) = chunks.remainder().first() {
        sum += u32::from(*byte) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

pub fn build_ipv4_packet(
    source: Ipv4Addr,
    destination: Ipv4Addr,
    protocol: u8,
    identification: u16,
    payload: &[u8],
    output: &mut [u8],
) -> Result<usize, NetError> {
    let total_length = IPV4_HEADER_LEN
        .checked_add(payload.len())
        .filter(|length| *length <= ETHERNET_MTU && *length <= output.len())
        .ok_or(NetError::BufferTooSmall)?;
    output[..IPV4_HEADER_LEN].fill(0);
    output[0] = 0x45;
    write_u16(output, 2, total_length as u16)?;
    write_u16(output, 4, identification)?;
    write_u16(output, 6, 0x4000)?;
    output[8] = 64;
    output[9] = protocol;
    output[12..16].copy_from_slice(&source.0);
    output[16..20].copy_from_slice(&destination.0);
    let checksum = checksum_ipv4(&output[..IPV4_HEADER_LEN]);
    write_u16(output, 10, checksum)?;
    output[IPV4_HEADER_LEN..total_length].copy_from_slice(payload);
    Ok(total_length)
}

fn build_arp_request(mac: MacAddr, ip: Ipv4Addr, target: Ipv4Addr) -> Result<TxAction, NetError> {
    let arp = ArpPacket {
        operation: 1,
        sender_mac: mac,
        sender_ip: ip,
        target_mac: MacAddr::default(),
        target_ip: target,
    };
    build_arp_action(MacAddr::BROADCAST, mac, arp)
}

fn build_arp_reply(
    mac: MacAddr,
    ip: Ipv4Addr,
    target_mac: MacAddr,
    target_ip: Ipv4Addr,
) -> Result<TxAction, NetError> {
    build_arp_action(
        target_mac,
        mac,
        ArpPacket {
            operation: 2,
            sender_mac: mac,
            sender_ip: ip,
            target_mac,
            target_ip,
        },
    )
}

fn build_arp_action(
    destination: MacAddr,
    source: MacAddr,
    packet: ArpPacket,
) -> Result<TxAction, NetError> {
    let mut action = TxAction::empty();
    let mut arp = [0; ARP_PACKET_LEN];
    packet.encode(&mut arp)?;
    action.length = EthernetFrame::encode(destination, source, 0x0806, &arp, &mut action.bytes)?;
    Ok(action)
}

fn build_ethernet_action(
    source: MacAddr,
    destination: MacAddr,
    ethertype: u16,
    payload: &[u8],
) -> Result<TxAction, NetError> {
    let mut action = TxAction::empty();
    action.length =
        EthernetFrame::encode(destination, source, ethertype, payload, &mut action.bytes)?;
    Ok(action)
}

const fn on_subnet(address: Ipv4Addr, local: Ipv4Addr, netmask: Ipv4Addr) -> bool {
    address.to_u32() & netmask.to_u32() == local.to_u32() & netmask.to_u32()
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, NetError> {
    let value = bytes.get(offset..offset + 2).ok_or(NetError::Truncated)?;
    Ok(u16::from_be_bytes(
        value.try_into().map_err(|_| NetError::Truncated)?,
    ))
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) -> Result<(), NetError> {
    let output = bytes
        .get_mut(offset..offset + 2)
        .ok_or(NetError::BufferTooSmall)?;
    output.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL_MAC: MacAddr = MacAddr([0x52, 0x54, 0, 0x12, 0x34, 0x56]);
    const PEER_MAC: MacAddr = MacAddr([0x52, 0x54, 0, 0xab, 0xcd, 0xef]);
    const LOCAL_IP: Ipv4Addr = Ipv4Addr([10, 0, 2, 15]);
    const PEER_IP: Ipv4Addr = Ipv4Addr([10, 0, 2, 2]);

    #[test]
    fn ethernet_and_arp_roundtrip_and_reject_truncation() {
        let arp = ArpPacket {
            operation: 1,
            sender_mac: LOCAL_MAC,
            sender_ip: LOCAL_IP,
            target_mac: MacAddr::default(),
            target_ip: PEER_IP,
        };
        let mut payload = [0; ARP_PACKET_LEN];
        arp.encode(&mut payload).unwrap();
        assert_eq!(ArpPacket::parse(&payload), Ok(arp));
        assert_eq!(ArpPacket::parse(&payload[..27]), Err(NetError::Truncated));

        let mut frame = [0; 128];
        let length =
            EthernetFrame::encode(MacAddr::BROADCAST, LOCAL_MAC, 0x0806, &payload, &mut frame)
                .unwrap();
        let parsed = EthernetFrame::parse(&frame[..length]).unwrap();
        assert_eq!(parsed.destination, MacAddr::BROADCAST);
        assert_eq!(parsed.source, LOCAL_MAC);
        assert_eq!(parsed.ethertype, 0x0806);
        assert_eq!(parsed.payload, &payload);
    }

    #[test]
    fn ipv4_text_parser_rejects_malformed_and_overflowing_octets() {
        assert_eq!(Ipv4Addr::parse("10.0.2.15"), Some(LOCAL_IP));
        assert_eq!(
            Ipv4Addr::parse("255.255.255.0"),
            Some(Ipv4Addr([255, 255, 255, 0]))
        );
        assert_eq!(Ipv4Addr::parse("1.2.3"), None);
        assert_eq!(Ipv4Addr::parse("1.2.3.4.5"), None);
        assert_eq!(Ipv4Addr::parse("256.0.0.1"), None);
        assert_eq!(Ipv4Addr::parse("1..3.4"), None);
    }

    #[test]
    fn ipv4_and_icmp_checksums_roundtrip_and_detect_corruption() {
        let mut icmp = [0; 12];
        icmp[0] = 8;
        icmp[4..6].copy_from_slice(&7u16.to_be_bytes());
        icmp[6..8].copy_from_slice(&3u16.to_be_bytes());
        icmp[8..].copy_from_slice(b"test");
        let sum = checksum_ipv4(&icmp);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(checksum_ipv4(&icmp), 0);
        let parsed_icmp = IcmpPacket::parse(&icmp).unwrap();
        assert_eq!(
            (
                parsed_icmp.kind,
                parsed_icmp.identifier,
                parsed_icmp.sequence
            ),
            (8, 7, 3)
        );

        let mut packet = [0; 64];
        let length = build_ipv4_packet(LOCAL_IP, PEER_IP, 1, 4, &icmp, &mut packet).unwrap();
        let (header, data) = Ipv4Header::parse(&packet[..length]).unwrap();
        assert_eq!(header.source, LOCAL_IP);
        assert_eq!(header.destination, PEER_IP);
        assert_eq!(data, &icmp);
        packet[8] ^= 1;
        assert_eq!(
            Ipv4Header::parse(&packet[..length]),
            Err(NetError::BadChecksum)
        );
        icmp[8] ^= 1;
        assert_eq!(IcmpPacket::parse(&icmp), Err(NetError::BadChecksum));
    }

    #[test]
    fn arp_cache_updates_expires_and_holds_bounded_pending_packets() {
        let mut cache = ArpCache::new();
        assert_eq!(cache.lookup(PEER_IP, 0), None);
        cache.insert(PEER_IP, PEER_MAC, 10).unwrap();
        assert_eq!(cache.lookup(PEER_IP, 11), Some(PEER_MAC));
        cache.insert(PEER_IP, LOCAL_MAC, 20).unwrap();
        assert_eq!(cache.lookup(PEER_IP, 21), Some(LOCAL_MAC));
        assert_eq!(cache.live_entries(21), 1);
        assert_eq!(cache.live_entries(60_020), 0);
        assert_eq!(cache.lookup(PEER_IP, 60_020), None);

        cache.queue(PEER_IP, b"packet").unwrap();
        assert_eq!(cache.take_pending(PEER_IP).unwrap().bytes[..6], *b"packet");
        for _ in 0..PENDING_CAPACITY {
            cache.queue(PEER_IP, b"x").unwrap();
        }
        assert_eq!(
            cache.queue(PEER_IP, b"overflow"),
            Err(NetError::PendingFull)
        );
    }

    #[test]
    fn stack_replies_to_arp_and_echo_and_sends_echo_after_resolution() {
        let mut stack = NetStack::new(LOCAL_MAC, LOCAL_IP, Ipv4Addr([255, 255, 255, 0]), PEER_IP);
        let mut arp = [0; ARP_PACKET_LEN];
        ArpPacket {
            operation: 1,
            sender_mac: PEER_MAC,
            sender_ip: PEER_IP,
            target_mac: MacAddr::default(),
            target_ip: LOCAL_IP,
        }
        .encode(&mut arp)
        .unwrap();
        let mut frame = [0; MAX_FRAME_LEN];
        let length =
            EthernetFrame::encode(MacAddr::BROADCAST, PEER_MAC, 0x0806, &arp, &mut frame).unwrap();
        let reply = stack.rx_frame(1, &frame[..length]).unwrap();
        let arp_reply = EthernetFrame::parse(reply.as_bytes()).unwrap();
        assert_eq!(arp_reply.destination, PEER_MAC);
        assert_eq!(ArpPacket::parse(arp_reply.payload).unwrap().operation, 2);

        stack.configure(LOCAL_IP, Ipv4Addr([255, 255, 255, 0]), PEER_IP);
        let pending = stack.send_icmp_echo(PEER_IP, 4, 1, 8, 2).unwrap().unwrap();
        assert_eq!(
            EthernetFrame::parse(pending.as_bytes()).unwrap().ethertype,
            0x0806
        );
        let arp_reply = ArpPacket {
            operation: 2,
            sender_mac: PEER_MAC,
            sender_ip: PEER_IP,
            target_mac: LOCAL_MAC,
            target_ip: LOCAL_IP,
        };
        arp_reply.encode(&mut arp).unwrap();
        let length = EthernetFrame::encode(LOCAL_MAC, PEER_MAC, 0x0806, &arp, &mut frame).unwrap();
        let queued = stack.rx_frame(3, &frame[..length]).unwrap();
        assert_eq!(
            EthernetFrame::parse(queued.as_bytes()).unwrap().ethertype,
            0x0800
        );

        let mut echo = [0; 32];
        echo[0] = 8;
        echo[4..6].copy_from_slice(&9u16.to_be_bytes());
        echo[6..8].copy_from_slice(&2u16.to_be_bytes());
        echo[8..12].copy_from_slice(b"ping");
        let checksum = checksum_ipv4(&echo[..12]);
        echo[2..4].copy_from_slice(&checksum.to_be_bytes());
        let mut ip = [0; ETHERNET_MTU];
        let ip_length = build_ipv4_packet(PEER_IP, LOCAL_IP, 1, 10, &echo[..12], &mut ip).unwrap();
        let length =
            EthernetFrame::encode(LOCAL_MAC, PEER_MAC, 0x0800, &ip[..ip_length], &mut frame)
                .unwrap();
        let echo_reply = stack.rx_frame(4, &frame[..length]).unwrap();
        let ipv4 = EthernetFrame::parse(echo_reply.as_bytes()).unwrap();
        let (_, icmp_bytes) = Ipv4Header::parse(ipv4.payload).unwrap();
        let icmp_reply = IcmpPacket::parse(icmp_bytes).unwrap();
        assert_eq!(icmp_reply.kind, 0);
        assert_eq!(icmp_reply.payload, b"ping");
    }

    #[test]
    fn stack_transmits_and_receives_udp_after_arp_resolution() {
        let mut sender = NetStack::new(LOCAL_MAC, LOCAL_IP, Ipv4Addr([255, 255, 255, 0]), PEER_IP);
        let peer = MacAddr([0x52, 0x54, 0, 0, 0, 2]);
        let mut receiver = NetStack::new(peer, PEER_IP, Ipv4Addr([255, 255, 255, 0]), LOCAL_IP);

        let request = sender
            .send_udp(LOCAL_IP, PEER_IP, 49152, 8080, b"udp payload", 10)
            .unwrap()
            .unwrap();
        let arp_reply = receiver.rx_frame(11, request.as_bytes()).unwrap();
        let packet = sender.rx_frame(12, arp_reply.as_bytes()).unwrap();
        assert_eq!(
            EthernetFrame::parse(packet.as_bytes()).unwrap().ethertype,
            0x0800
        );
        receiver.rx_frame(13, packet.as_bytes());
        let datagram = receiver.take_udp_datagram(8080).unwrap();
        assert_eq!(datagram.source_ip, LOCAL_IP);
        assert_eq!(datagram.source_port, 49152);
        assert_eq!(datagram.payload(), b"udp payload");
        assert_eq!(receiver.take_udp_datagram(8081), None);

        let discover = sender
            .send_udp(
                Ipv4Addr::UNSPECIFIED,
                Ipv4Addr([255; 4]),
                68,
                67,
                b"DHCPDISCOVER",
                14,
            )
            .unwrap()
            .unwrap();
        receiver.rx_frame(15, discover.as_bytes());
        let broadcast = receiver.take_udp_datagram(67).unwrap();
        assert_eq!(broadcast.source_ip, Ipv4Addr::UNSPECIFIED);
        assert_eq!(broadcast.destination_ip, Ipv4Addr([255; 4]));
        assert_eq!(broadcast.payload(), b"DHCPDISCOVER");
    }

    #[test]
    fn stack_transmits_and_queues_tcp_segments() {
        let mut stack = NetStack::new(LOCAL_MAC, LOCAL_IP, Ipv4Addr([255, 255, 255, 0]), PEER_IP);
        stack.arp.insert(PEER_IP, PEER_MAC, 1).unwrap();
        let syn = TcpAction {
            sequence: 10,
            acknowledgement: 0,
            flags: TcpHeader::SYN,
            mss: Some(TCP_MSS),
        };
        let outbound = stack
            .send_tcp(LOCAL_IP, PEER_IP, 49152, 80, syn, &[], 4096, 2)
            .unwrap()
            .unwrap();
        let ethernet = EthernetFrame::parse(outbound.as_bytes()).unwrap();
        let (ip, segment) = Ipv4Header::parse(ethernet.payload).unwrap();
        assert_eq!(ip.protocol, 6);
        assert_eq!(ip.destination, PEER_IP);
        let tcp = TcpHeader::parse(segment, LOCAL_IP, PEER_IP).unwrap();
        assert_eq!(tcp.flags, TcpHeader::SYN);
        assert_eq!(tcp.source_port, 49152);

        let inbound_header = TcpHeader {
            source_port: 80,
            destination_port: 49152,
            sequence: 900,
            acknowledgement: 11,
            flags: TcpHeader::SYN | TcpHeader::ACK,
            window: 4096,
            mss: Some(TCP_MSS),
            payload: b"hello",
        };
        let mut tcp_bytes = [0; ETHERNET_MTU];
        let tcp_length = inbound_header
            .encode(PEER_IP, LOCAL_IP, &mut tcp_bytes)
            .unwrap();
        let mut ip_bytes = [0; ETHERNET_MTU];
        let ip_length = build_ipv4_packet(
            PEER_IP,
            LOCAL_IP,
            6,
            3,
            &tcp_bytes[..tcp_length],
            &mut ip_bytes,
        )
        .unwrap();
        let mut frame = [0; MAX_FRAME_LEN];
        let frame_length = EthernetFrame::encode(
            LOCAL_MAC,
            PEER_MAC,
            0x0800,
            &ip_bytes[..ip_length],
            &mut frame,
        )
        .unwrap();
        assert_eq!(stack.rx_frame(4, &frame[..frame_length]), None);
        let received = stack.take_next_tcp_segment().unwrap();
        assert_eq!(received.source_port, 80);
        assert_eq!(received.destination_port, 49152);
        assert_eq!(&received.payload[..received.payload_len], b"hello");
        assert_eq!(stack.take_next_tcp_segment(), None);
    }
}
