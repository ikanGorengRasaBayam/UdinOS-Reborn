// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Udin OS Contributors

use crate::{Ipv4Addr, NetError};

pub const UDP_HEADER_LEN: usize = 8;
pub const UDP_PAYLOAD_CAPACITY: usize = 1472;
pub const UDP_RX_CAPACITY: usize = 16;
pub const TCP_HEADER_MIN_LEN: usize = 20;
pub const TCP_MSS: u16 = 1460;
pub const TCP_RX_CAPACITY: usize = 16;
pub const DHCP_MAGIC_COOKIE: u32 = 0x6382_5363;
pub const DHCP_CLIENT_PORT: u16 = 68;
pub const DHCP_SERVER_PORT: u16 = 67;
pub const DNS_PORT: u16 = 53;
pub const DNS_ADDRESS_CAPACITY: usize = 8;
pub const SNTP_PORT: u16 = 123;
pub const SNTP_PACKET_LEN: usize = 48;
pub const NTP_UNIX_EPOCH_OFFSET: u64 = 2_208_988_800;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UdpDatagram<'a> {
    pub source_port: u16,
    pub destination_port: u16,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UdpReceivedDatagram {
    pub source_ip: Ipv4Addr,
    pub source_port: u16,
    pub destination_ip: Ipv4Addr,
    pub destination_port: u16,
    pub length: usize,
    pub payload: [u8; UDP_PAYLOAD_CAPACITY],
}

impl UdpReceivedDatagram {
    pub const fn empty() -> Self {
        Self {
            source_ip: Ipv4Addr::UNSPECIFIED,
            source_port: 0,
            destination_ip: Ipv4Addr::UNSPECIFIED,
            destination_port: 0,
            length: 0,
            payload: [0; UDP_PAYLOAD_CAPACITY],
        }
    }

    pub fn payload(&self) -> &[u8] {
        &self.payload[..self.length]
    }
}

impl<'a> UdpDatagram<'a> {
    pub fn parse(
        bytes: &'a [u8],
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
    ) -> Result<Self, NetError> {
        if bytes.len() < UDP_HEADER_LEN {
            return Err(NetError::Truncated);
        }
        let length = usize::from(read_u16(bytes, 4)?);
        if length < UDP_HEADER_LEN || length != bytes.len() {
            return Err(NetError::InvalidLength);
        }
        let checksum = read_u16(bytes, 6)?;
        if checksum != 0 && !valid_transport_checksum(source_ip, destination_ip, 17, bytes) {
            return Err(NetError::BadChecksum);
        }
        Ok(Self {
            source_port: read_u16(bytes, 0)?,
            destination_port: read_u16(bytes, 2)?,
            payload: &bytes[UDP_HEADER_LEN..],
        })
    }

    pub fn encode(
        source_port: u16,
        destination_port: u16,
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
        payload: &[u8],
        output: &mut [u8],
    ) -> Result<usize, NetError> {
        let length = UDP_HEADER_LEN
            .checked_add(payload.len())
            .filter(|length| *length <= u16::MAX as usize && *length <= output.len())
            .ok_or(NetError::BufferTooSmall)?;
        output[..length].fill(0);
        put_u16(output, 0, source_port)?;
        put_u16(output, 2, destination_port)?;
        put_u16(output, 4, length as u16)?;
        output[UDP_HEADER_LEN..length].copy_from_slice(payload);
        let checksum = transport_checksum(source_ip, destination_ip, 17, &output[..length]);
        put_u16(output, 6, if checksum == 0 { u16::MAX } else { checksum })?;
        Ok(length)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TcpHeader<'a> {
    pub source_port: u16,
    pub destination_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u16,
    pub window: u16,
    pub mss: Option<u16>,
    pub payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpReceivedSegment {
    pub source_ip: Ipv4Addr,
    pub destination_ip: Ipv4Addr,
    pub source_port: u16,
    pub destination_port: u16,
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u16,
    pub window: u16,
    pub mss: Option<u16>,
    pub payload: [u8; TCP_MSS as usize],
    pub payload_len: usize,
}

impl TcpReceivedSegment {
    pub fn header(&self) -> TcpHeader<'_> {
        TcpHeader {
            source_port: self.source_port,
            destination_port: self.destination_port,
            sequence: self.sequence,
            acknowledgement: self.acknowledgement,
            flags: self.flags,
            window: self.window,
            mss: self.mss,
            payload: &self.payload[..self.payload_len],
        }
    }

    fn from_header(
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
        header: &TcpHeader<'_>,
    ) -> Result<Self, NetError> {
        if header.payload.len() > TCP_MSS as usize {
            return Err(NetError::InvalidLength);
        }
        let mut segment = Self {
            source_ip,
            destination_ip,
            source_port: header.source_port,
            destination_port: header.destination_port,
            sequence: header.sequence,
            acknowledgement: header.acknowledgement,
            flags: header.flags,
            window: header.window,
            mss: header.mss,
            payload: [0; TCP_MSS as usize],
            payload_len: header.payload.len(),
        };
        segment.payload[..header.payload.len()].copy_from_slice(header.payload);
        Ok(segment)
    }
}

impl<'a> TcpHeader<'a> {
    pub const FIN: u16 = 0x001;
    pub const SYN: u16 = 0x002;
    pub const RST: u16 = 0x004;
    pub const PSH: u16 = 0x008;
    pub const ACK: u16 = 0x010;

    pub fn parse(
        bytes: &'a [u8],
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
    ) -> Result<Self, NetError> {
        if bytes.len() < TCP_HEADER_MIN_LEN {
            return Err(NetError::Truncated);
        }
        if !valid_transport_checksum(source_ip, destination_ip, 6, bytes) {
            return Err(NetError::BadChecksum);
        }
        let header_len = usize::from(bytes[12] >> 4) * 4;
        if header_len < TCP_HEADER_MIN_LEN || header_len > bytes.len() {
            return Err(NetError::InvalidLength);
        }
        let mut mss = None;
        let mut offset = 20;
        while offset < header_len {
            match bytes[offset] {
                0 => break,
                1 => offset += 1,
                kind => {
                    let option_len = *bytes.get(offset + 1).ok_or(NetError::Truncated)? as usize;
                    if option_len < 2 || offset + option_len > header_len {
                        return Err(NetError::InvalidLength);
                    }
                    if kind == 2 {
                        if option_len != 4 {
                            return Err(NetError::InvalidLength);
                        }
                        mss = Some(read_u16(bytes, offset + 2)?);
                    }
                    offset += option_len;
                }
            }
        }
        Ok(Self {
            source_port: read_u16(bytes, 0)?,
            destination_port: read_u16(bytes, 2)?,
            sequence: read_u32(bytes, 4)?,
            acknowledgement: read_u32(bytes, 8)?,
            flags: u16::from(bytes[13]),
            window: read_u16(bytes, 14)?,
            mss,
            payload: &bytes[header_len..],
        })
    }

    pub fn encode(
        &self,
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
        output: &mut [u8],
    ) -> Result<usize, NetError> {
        let option_len = usize::from(self.mss.is_some()) * 4;
        let header_len = TCP_HEADER_MIN_LEN + option_len;
        let length = header_len
            .checked_add(self.payload.len())
            .filter(|length| *length <= u16::MAX as usize && *length <= output.len())
            .ok_or(NetError::BufferTooSmall)?;
        output[..length].fill(0);
        put_u16(output, 0, self.source_port)?;
        put_u16(output, 2, self.destination_port)?;
        put_u32(output, 4, self.sequence)?;
        put_u32(output, 8, self.acknowledgement)?;
        output[12] = ((header_len / 4) as u8) << 4;
        output[13] = self.flags as u8;
        put_u16(output, 14, self.window)?;
        if let Some(mss) = self.mss {
            output[20..24].copy_from_slice(&[2, 4, (mss >> 8) as u8, mss as u8]);
        }
        output[header_len..length].copy_from_slice(self.payload);
        let checksum = transport_checksum(source_ip, destination_ip, 6, &output[..length]);
        put_u16(output, 16, checksum)?;
        Ok(length)
    }

    pub fn copy_received(
        &self,
        source_ip: Ipv4Addr,
        destination_ip: Ipv4Addr,
    ) -> Result<TcpReceivedSegment, NetError> {
        TcpReceivedSegment::from_header(source_ip, destination_ip, self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TcpState {
    #[default]
    Closed,
    SynSent,
    Listen,
    SynReceived,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    LastAck,
    TimeWait,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpAction {
    pub sequence: u32,
    pub acknowledgement: u32,
    pub flags: u16,
    pub mss: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TcpPacketAction {
    pub control: TcpAction,
    pub payload: [u8; TCP_MSS as usize],
    pub payload_len: usize,
}

pub struct TcpConnection {
    pub state: TcpState,
    initial_sequence: u32,
    send_unacknowledged: u32,
    send_next: u32,
    receive_next: u32,
    peer_mss: u16,
    retransmission: Option<TcpAction>,
    retransmit_at_ms: u64,
    retransmit_delay_ms: u64,
    retransmit_count: u8,
    peer_window: u16,
    tx_payload: [u8; TCP_MSS as usize],
    tx_sequence: u32,
    tx_length: usize,
    tx_retransmit_at_ms: u64,
    tx_retransmit_delay_ms: u64,
    tx_retransmit_count: u8,
    receive_buffer: [u8; 4096],
    receive_head: usize,
    receive_len: usize,
}

impl TcpConnection {
    pub const MAX_RETRANSMISSIONS: u8 = 5;

    pub const fn new(initial_sequence: u32) -> Self {
        Self {
            state: TcpState::Closed,
            initial_sequence,
            send_unacknowledged: initial_sequence,
            send_next: initial_sequence,
            receive_next: 0,
            peer_mss: TCP_MSS,
            retransmission: None,
            retransmit_at_ms: 0,
            retransmit_delay_ms: 250,
            retransmit_count: 0,
            peer_window: u16::MAX,
            tx_payload: [0; TCP_MSS as usize],
            tx_sequence: initial_sequence,
            tx_length: 0,
            tx_retransmit_at_ms: 0,
            tx_retransmit_delay_ms: 250,
            tx_retransmit_count: 0,
            receive_buffer: [0; 4096],
            receive_head: 0,
            receive_len: 0,
        }
    }

    pub fn listen(&mut self) -> Result<(), NetError> {
        if self.state != TcpState::Closed {
            return Err(NetError::InvalidConfig);
        }
        self.state = TcpState::Listen;
        Ok(())
    }

    pub fn connect(&mut self, now_ms: u64) -> Result<TcpAction, NetError> {
        if self.state != TcpState::Closed {
            return Err(NetError::InvalidConfig);
        }
        self.state = TcpState::SynSent;
        self.send_unacknowledged = self.initial_sequence;
        self.send_next = self.initial_sequence.wrapping_add(1);
        let syn = TcpAction {
            sequence: self.initial_sequence,
            acknowledgement: 0,
            flags: TcpHeader::SYN,
            mss: Some(TCP_MSS),
        };
        self.arm_retransmission(syn, now_ms);
        Ok(syn)
    }

    pub fn on_segment(&mut self, segment: &TcpHeader<'_>, now_ms: u64) -> Option<TcpAction> {
        if segment.flags & TcpHeader::RST != 0 {
            self.state = TcpState::Closed;
            self.retransmission = None;
            return None;
        }
        match self.state {
            TcpState::Listen if segment.flags & TcpHeader::SYN != 0 => {
                self.receive_next = segment.sequence.wrapping_add(1);
                self.peer_mss = segment.mss.unwrap_or(TCP_MSS).clamp(536, TCP_MSS);
                self.peer_window = segment.window;
                self.send_next = self.initial_sequence.wrapping_add(1);
                self.state = TcpState::SynReceived;
                let syn_ack = TcpAction {
                    sequence: self.initial_sequence,
                    acknowledgement: self.receive_next,
                    flags: TcpHeader::SYN | TcpHeader::ACK,
                    mss: Some(TCP_MSS),
                };
                self.arm_retransmission(syn_ack, now_ms);
                Some(syn_ack)
            }
            TcpState::SynSent
                if segment.flags & (TcpHeader::SYN | TcpHeader::ACK)
                    == (TcpHeader::SYN | TcpHeader::ACK)
                    && segment.acknowledgement == self.send_next =>
            {
                self.send_unacknowledged = segment.acknowledgement;
                self.receive_next = segment.sequence.wrapping_add(1);
                self.peer_mss = segment.mss.unwrap_or(TCP_MSS).clamp(536, TCP_MSS);
                self.peer_window = segment.window;
                self.state = TcpState::Established;
                self.retransmission = None;
                self.retransmit_count = 0;
                self.retransmit_delay_ms = 250;
                Some(TcpAction {
                    sequence: self.send_next,
                    acknowledgement: self.receive_next,
                    flags: TcpHeader::ACK,
                    mss: None,
                })
            }
            TcpState::SynReceived
                if segment.flags & TcpHeader::ACK != 0
                    && segment.acknowledgement == self.send_next =>
            {
                self.send_unacknowledged = segment.acknowledgement;
                self.state = TcpState::Established;
                self.retransmission = None;
                self.retransmit_count = 0;
                self.retransmit_delay_ms = 250;
                None
            }
            TcpState::Established
            | TcpState::FinWait1
            | TcpState::FinWait2
            | TcpState::CloseWait
            | TcpState::LastAck => self.on_connected_segment(segment),
            TcpState::TimeWait
            | TcpState::Closed
            | TcpState::SynSent
            | TcpState::Listen
            | TcpState::SynReceived => None,
        }
    }

    pub fn close(&mut self, now_ms: u64) -> Result<TcpAction, NetError> {
        let flags = match self.state {
            TcpState::Established => {
                self.state = TcpState::FinWait1;
                TcpHeader::FIN | TcpHeader::ACK
            }
            TcpState::CloseWait => {
                self.state = TcpState::LastAck;
                TcpHeader::FIN | TcpHeader::ACK
            }
            _ => return Err(NetError::InvalidConfig),
        };
        let fin = TcpAction {
            sequence: self.send_next,
            acknowledgement: self.receive_next,
            flags,
            mss: None,
        };
        self.send_next = self.send_next.wrapping_add(1);
        self.arm_retransmission(fin, now_ms);
        Ok(fin)
    }

    pub fn reset(&mut self) -> TcpAction {
        self.state = TcpState::Closed;
        self.retransmission = None;
        self.tx_length = 0;
        TcpAction {
            sequence: self.send_next,
            acknowledgement: self.receive_next,
            flags: TcpHeader::RST | TcpHeader::ACK,
            mss: None,
        }
    }

    pub fn retransmit_due(&mut self, now_ms: u64) -> Result<Option<TcpAction>, NetError> {
        if now_ms < self.retransmit_at_ms {
            return Ok(None);
        }
        let Some(segment) = self.retransmission else {
            return Ok(None);
        };
        if self.retransmit_count >= Self::MAX_RETRANSMISSIONS {
            self.state = TcpState::Closed;
            self.retransmission = None;
            return Err(NetError::Timeout);
        }
        self.retransmit_count += 1;
        self.retransmit_delay_ms = self.retransmit_delay_ms.saturating_mul(2).min(8_000);
        self.retransmit_at_ms = now_ms.saturating_add(self.retransmit_delay_ms);
        Ok(Some(segment))
    }

    pub fn send_data(&mut self, payload: &[u8], now_ms: u64) -> Result<TcpPacketAction, NetError> {
        if !matches!(self.state, TcpState::Established | TcpState::CloseWait)
            || self.tx_length != 0
            || payload.is_empty()
            || payload.len() > usize::from(self.peer_mss)
            || payload.len() > usize::from(self.peer_window)
        {
            return Err(NetError::InvalidConfig);
        }
        self.tx_payload[..payload.len()].copy_from_slice(payload);
        self.tx_sequence = self.send_next;
        self.tx_length = payload.len();
        self.send_next = self.send_next.wrapping_add(payload.len() as u32);
        self.tx_retransmit_delay_ms = 250;
        self.tx_retransmit_count = 0;
        self.tx_retransmit_at_ms = now_ms.saturating_add(self.tx_retransmit_delay_ms);
        let control = TcpAction {
            sequence: self.tx_sequence,
            acknowledgement: self.receive_next,
            flags: TcpHeader::ACK | TcpHeader::PSH,
            mss: None,
        };
        let mut bytes = [0; TCP_MSS as usize];
        bytes[..payload.len()].copy_from_slice(payload);
        Ok(TcpPacketAction {
            control,
            payload: bytes,
            payload_len: payload.len(),
        })
    }

    pub fn retransmit_data_due(
        &mut self,
        now_ms: u64,
    ) -> Result<Option<TcpPacketAction>, NetError> {
        if self.tx_length == 0 || now_ms < self.tx_retransmit_at_ms {
            return Ok(None);
        }
        if self.tx_retransmit_count >= Self::MAX_RETRANSMISSIONS {
            self.state = TcpState::Closed;
            self.tx_length = 0;
            return Err(NetError::Timeout);
        }
        self.tx_retransmit_count += 1;
        self.tx_retransmit_delay_ms = self.tx_retransmit_delay_ms.saturating_mul(2).min(8_000);
        self.tx_retransmit_at_ms = now_ms.saturating_add(self.tx_retransmit_delay_ms);
        Ok(Some(TcpPacketAction {
            control: TcpAction {
                sequence: self.tx_sequence,
                acknowledgement: self.receive_next,
                flags: TcpHeader::ACK | TcpHeader::PSH,
                mss: None,
            },
            payload: self.tx_payload,
            payload_len: self.tx_length,
        }))
    }

    pub const fn has_unacknowledged_data(&self) -> bool {
        self.tx_length != 0
    }

    pub const fn receive_available(&self) -> usize {
        self.receive_len
    }

    pub const fn read_eof(&self) -> bool {
        self.receive_len == 0
            && matches!(
                self.state,
                TcpState::CloseWait | TcpState::FinWait2 | TcpState::TimeWait | TcpState::Closed
            )
    }

    pub fn receive(&mut self, output: &mut [u8]) -> usize {
        let count = output.len().min(self.receive_len);
        let first = count.min(self.receive_buffer.len() - self.receive_head);
        output[..first]
            .copy_from_slice(&self.receive_buffer[self.receive_head..self.receive_head + first]);
        let second = count - first;
        output[first..count].copy_from_slice(&self.receive_buffer[..second]);
        self.receive_head = (self.receive_head + count) % self.receive_buffer.len();
        self.receive_len -= count;
        count
    }

    pub const fn peer_mss(&self) -> u16 {
        self.peer_mss
    }

    pub fn send_capacity(&self) -> usize {
        let window = self.peer_window as usize;
        if self.tx_length == 0 && matches!(self.state, TcpState::Established | TcpState::CloseWait)
        {
            if window < self.peer_mss as usize {
                window
            } else {
                self.peer_mss as usize
            }
        } else {
            0
        }
    }

    pub fn expire_time_wait(&mut self) {
        if self.state == TcpState::TimeWait {
            self.state = TcpState::Closed;
        }
    }

    fn on_connected_segment(&mut self, segment: &TcpHeader<'_>) -> Option<TcpAction> {
        self.peer_window = segment.window;
        if segment.flags & TcpHeader::ACK != 0 {
            if seq_after_or_equal(segment.acknowledgement, self.send_unacknowledged)
                && seq_before_or_equal(segment.acknowledgement, self.send_next)
            {
                self.send_unacknowledged = segment.acknowledgement;
                self.peer_window = segment.window;
                if self.tx_length != 0
                    && seq_after_or_equal(
                        segment.acknowledgement,
                        self.tx_sequence.wrapping_add(self.tx_length as u32),
                    )
                {
                    self.tx_length = 0;
                    self.tx_retransmit_count = 0;
                    self.tx_retransmit_delay_ms = 250;
                }
                if self.retransmission.is_some_and(|pending| {
                    seq_after_or_equal(
                        segment.acknowledgement,
                        pending.sequence.wrapping_add(u32::from(
                            pending.flags & TcpHeader::SYN != 0
                                || pending.flags & TcpHeader::FIN != 0,
                        )),
                    )
                }) {
                    self.retransmission = None;
                    self.retransmit_count = 0;
                    self.retransmit_delay_ms = 250;
                }
                if self.state == TcpState::FinWait1 && segment.acknowledgement == self.send_next {
                    self.state = TcpState::FinWait2;
                } else if self.state == TcpState::LastAck
                    && segment.acknowledgement == self.send_next
                {
                    self.state = TcpState::Closed;
                }
            }
        }
        if segment.sequence != self.receive_next {
            return Some(TcpAction {
                sequence: self.send_next,
                acknowledgement: self.receive_next,
                flags: TcpHeader::ACK,
                mss: None,
            });
        }
        let mut consumed = 0u32;
        for byte in segment.payload {
            if self.receive_len == self.receive_buffer.len() {
                break;
            }
            let tail = (self.receive_head + self.receive_len) % self.receive_buffer.len();
            self.receive_buffer[tail] = *byte;
            self.receive_len += 1;
            consumed += 1;
        }
        self.receive_next = self.receive_next.wrapping_add(consumed);
        if consumed as usize != segment.payload.len() {
            return Some(TcpAction {
                sequence: self.send_next,
                acknowledgement: self.receive_next,
                flags: TcpHeader::ACK,
                mss: None,
            });
        }
        if segment.flags & TcpHeader::FIN != 0 {
            self.receive_next = self.receive_next.wrapping_add(1);
            self.state = match self.state {
                TcpState::Established => TcpState::CloseWait,
                TcpState::FinWait1 => TcpState::TimeWait,
                TcpState::FinWait2 => TcpState::TimeWait,
                state => state,
            };
        }
        (consumed != 0 || segment.flags & TcpHeader::FIN != 0).then_some(TcpAction {
            sequence: self.send_next,
            acknowledgement: self.receive_next,
            flags: TcpHeader::ACK,
            mss: None,
        })
    }

    fn arm_retransmission(&mut self, action: TcpAction, now_ms: u64) {
        self.retransmission = Some(action);
        self.retransmit_at_ms = now_ms.saturating_add(self.retransmit_delay_ms);
        self.retransmit_count = 0;
    }
}

fn seq_before_or_equal(left: u32, right: u32) -> bool {
    left == right || (left.wrapping_sub(right) as i32) < 0
}

fn seq_after_or_equal(left: u32, right: u32) -> bool {
    left == right || (left.wrapping_sub(right) as i32) > 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum DhcpMessageType {
    Discover = 1,
    Offer = 2,
    Request = 3,
    Ack = 5,
    Nak = 6,
}

impl TryFrom<u8> for DhcpMessageType {
    type Error = NetError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Discover),
            2 => Ok(Self::Offer),
            3 => Ok(Self::Request),
            5 => Ok(Self::Ack),
            6 => Ok(Self::Nak),
            _ => Err(NetError::Unsupported),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DhcpLease {
    pub message_type: Option<DhcpMessageType>,
    pub transaction_id: u32,
    pub offered_ip: Ipv4Addr,
    pub subnet_mask: Option<Ipv4Addr>,
    pub gateway: Option<Ipv4Addr>,
    pub dns_server: Option<Ipv4Addr>,
    pub server_id: Option<Ipv4Addr>,
    pub lease_seconds: Option<u32>,
}

impl DhcpLease {
    pub fn build_discover(
        transaction_id: u32,
        client_mac: [u8; 6],
        output: &mut [u8],
    ) -> Result<usize, NetError> {
        build_dhcp_request(
            transaction_id,
            client_mac,
            DhcpMessageType::Discover,
            None,
            None,
            output,
        )
    }

    pub fn build_request(
        transaction_id: u32,
        client_mac: [u8; 6],
        requested_ip: Ipv4Addr,
        server_id: Ipv4Addr,
        output: &mut [u8],
    ) -> Result<usize, NetError> {
        build_dhcp_request(
            transaction_id,
            client_mac,
            DhcpMessageType::Request,
            Some(requested_ip),
            Some(server_id),
            output,
        )
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, NetError> {
        if bytes.len() < 240 || bytes[0] != 2 || read_u32(bytes, 236)? != DHCP_MAGIC_COOKIE {
            return Err(NetError::Truncated);
        }
        let mut lease = Self {
            transaction_id: read_u32(bytes, 4)?,
            offered_ip: Ipv4Addr(bytes[16..20].try_into().map_err(|_| NetError::Truncated)?),
            ..Self::default()
        };
        let mut offset = 240;
        while offset < bytes.len() {
            let kind = bytes[offset];
            offset += 1;
            match kind {
                0 => continue,
                255 => break,
                _ => {}
            }
            let length = usize::from(*bytes.get(offset).ok_or(NetError::Truncated)?);
            offset += 1;
            let value = bytes
                .get(offset..offset + length)
                .ok_or(NetError::Truncated)?;
            offset += length;
            match kind {
                1 if length == 4 => lease.subnet_mask = Some(Ipv4Addr(value.try_into().unwrap())),
                3 if length >= 4 => lease.gateway = Some(Ipv4Addr(value[..4].try_into().unwrap())),
                6 if length >= 4 => {
                    lease.dns_server = Some(Ipv4Addr(value[..4].try_into().unwrap()))
                }
                51 if length == 4 => {
                    lease.lease_seconds = Some(u32::from_be_bytes(value.try_into().unwrap()))
                }
                53 if length == 1 => lease.message_type = Some(value[0].try_into()?),
                54 if length == 4 => lease.server_id = Some(Ipv4Addr(value.try_into().unwrap())),
                _ => {}
            }
        }
        if lease.message_type.is_none() {
            return Err(NetError::InvalidLength);
        }
        Ok(lease)
    }
}

fn build_dhcp_request(
    transaction_id: u32,
    client_mac: [u8; 6],
    message_type: DhcpMessageType,
    requested_ip: Option<Ipv4Addr>,
    server_id: Option<Ipv4Addr>,
    output: &mut [u8],
) -> Result<usize, NetError> {
    const BASE_LEN: usize = 240;
    if output.len() < BASE_LEN + 16 {
        return Err(NetError::BufferTooSmall);
    }
    output[..BASE_LEN].fill(0);
    output[0] = 1;
    output[1] = 1;
    output[2] = 6;
    put_u32(output, 4, transaction_id)?;
    output[10..12].copy_from_slice(&0x8000u16.to_be_bytes());
    output[28..34].copy_from_slice(&client_mac);
    put_u32(output, 236, DHCP_MAGIC_COOKIE)?;
    let mut offset = BASE_LEN;
    append_option(output, &mut offset, 53, &[message_type as u8])?;
    if let Some(address) = requested_ip {
        append_option(output, &mut offset, 50, &address.0)?;
    }
    if let Some(server) = server_id {
        append_option(output, &mut offset, 54, &server.0)?;
    }
    if matches!(
        message_type,
        DhcpMessageType::Discover | DhcpMessageType::Request
    ) {
        append_option(output, &mut offset, 55, &[1, 3, 6, 51, 54])?;
    }
    *output.get_mut(offset).ok_or(NetError::BufferTooSmall)? = 255;
    Ok(offset + 1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsResponseError {
    Malformed,
    MismatchedId,
    NotResponse,
    NameError,
    NoAddress,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DnsAnswerSet {
    pub addresses: [Option<Ipv4Addr>; DNS_ADDRESS_CAPACITY],
    pub count: usize,
}

pub fn build_dns_a_query(id: u16, hostname: &str, output: &mut [u8]) -> Result<usize, NetError> {
    if output.len() < 17 || hostname.is_empty() {
        return Err(NetError::BufferTooSmall);
    }
    output[..12].fill(0);
    put_u16(output, 0, id)?;
    put_u16(output, 2, 0x0100)?;
    put_u16(output, 4, 1)?;
    let mut offset = 12;
    let name = hostname.strip_suffix('.').unwrap_or(hostname);
    for label in name.split('.') {
        if label.is_empty() || label.len() > 63 || !label.is_ascii() {
            return Err(NetError::InvalidConfig);
        }
        let required = offset + 1 + label.len() + 1 + 4;
        if required > output.len() || required > 512 {
            return Err(NetError::BufferTooSmall);
        }
        output[offset] = label.len() as u8;
        offset += 1;
        output[offset..offset + label.len()].copy_from_slice(label.as_bytes());
        offset += label.len();
    }
    if offset + 1 - 12 > 255 {
        return Err(NetError::InvalidLength);
    }
    output[offset] = 0;
    offset += 1;
    put_u16(output, offset, 1)?;
    put_u16(output, offset + 2, 1)?;
    Ok(offset + 4)
}

pub fn parse_dns_a_response(id: u16, bytes: &[u8]) -> Result<DnsAnswerSet, DnsResponseError> {
    if bytes.len() < 12 {
        return Err(DnsResponseError::Malformed);
    }
    if read_u16(bytes, 0).map_err(|_| DnsResponseError::Malformed)? != id {
        return Err(DnsResponseError::MismatchedId);
    }
    let flags = read_u16(bytes, 2).map_err(|_| DnsResponseError::Malformed)?;
    if flags & 0x8000 == 0 {
        return Err(DnsResponseError::NotResponse);
    }
    match flags & 0x000f {
        0 => {}
        3 => return Err(DnsResponseError::NameError),
        _ => return Err(DnsResponseError::Malformed),
    }
    let questions = usize::from(read_u16(bytes, 4).map_err(|_| DnsResponseError::Malformed)?);
    let answers = usize::from(read_u16(bytes, 6).map_err(|_| DnsResponseError::Malformed)?);
    let mut offset = 12;
    for _ in 0..questions {
        offset = skip_dns_name(bytes, offset)?;
        offset = offset
            .checked_add(4)
            .filter(|end| *end <= bytes.len())
            .ok_or(DnsResponseError::Malformed)?;
    }
    let mut found = DnsAnswerSet {
        addresses: [None; DNS_ADDRESS_CAPACITY],
        count: 0,
    };
    for _ in 0..answers {
        offset = skip_dns_name(bytes, offset)?;
        if offset + 10 > bytes.len() {
            return Err(DnsResponseError::Malformed);
        }
        let record_type = read_u16(bytes, offset).map_err(|_| DnsResponseError::Malformed)?;
        let class = read_u16(bytes, offset + 2).map_err(|_| DnsResponseError::Malformed)?;
        let data_len =
            usize::from(read_u16(bytes, offset + 8).map_err(|_| DnsResponseError::Malformed)?);
        offset += 10;
        let data_end = offset
            .checked_add(data_len)
            .filter(|end| *end <= bytes.len())
            .ok_or(DnsResponseError::Malformed)?;
        if record_type == 1 && class == 1 && data_len == 4 && found.count < DNS_ADDRESS_CAPACITY {
            found.addresses[found.count] = Some(Ipv4Addr(
                bytes[offset..data_end]
                    .try_into()
                    .map_err(|_| DnsResponseError::Malformed)?,
            ));
            found.count += 1;
        }
        offset = data_end;
    }
    if found.count == 0 {
        Err(DnsResponseError::NoAddress)
    } else {
        Ok(found)
    }
}

fn skip_dns_name(bytes: &[u8], start: usize) -> Result<usize, DnsResponseError> {
    let mut cursor = start;
    let mut return_offset = None;
    let mut visited = [usize::MAX; 16];
    let mut visited_count = 0;
    loop {
        let length = *bytes.get(cursor).ok_or(DnsResponseError::Malformed)?;
        if length & 0xc0 == 0xc0 {
            let second = *bytes.get(cursor + 1).ok_or(DnsResponseError::Malformed)?;
            let pointer = (usize::from(length & 0x3f) << 8) | usize::from(second);
            if pointer >= bytes.len() {
                return Err(DnsResponseError::Malformed);
            }
            if visited_count == visited.len() || visited[..visited_count].contains(&pointer) {
                return Err(DnsResponseError::Malformed);
            }
            visited[visited_count] = pointer;
            visited_count += 1;
            return_offset.get_or_insert(cursor + 2);
            cursor = pointer;
        } else if length & 0xc0 != 0 {
            return Err(DnsResponseError::Malformed);
        } else {
            cursor += 1;
            if length == 0 {
                return Ok(return_offset.unwrap_or(cursor));
            }
            cursor = cursor
                .checked_add(usize::from(length))
                .filter(|end| *end <= bytes.len())
                .ok_or(DnsResponseError::Malformed)?;
        }
    }
}

fn append_option(
    output: &mut [u8],
    offset: &mut usize,
    kind: u8,
    value: &[u8],
) -> Result<(), NetError> {
    let length = u8::try_from(value.len()).map_err(|_| NetError::InvalidLength)?;
    let end = offset
        .checked_add(2 + value.len())
        .ok_or(NetError::BufferTooSmall)?;
    let target = output
        .get_mut(*offset..end)
        .ok_or(NetError::BufferTooSmall)?;
    target[0] = kind;
    target[1] = length;
    target[2..].copy_from_slice(value);
    *offset = end;
    Ok(())
}

fn transport_checksum(source: Ipv4Addr, destination: Ipv4Addr, protocol: u8, packet: &[u8]) -> u16 {
    let mut sum = u32::from(u16::from_be_bytes([source.0[0], source.0[1]]))
        + u32::from(u16::from_be_bytes([source.0[2], source.0[3]]))
        + u32::from(u16::from_be_bytes([destination.0[0], destination.0[1]]))
        + u32::from(u16::from_be_bytes([destination.0[2], destination.0[3]]))
        + u32::from(protocol)
        + packet.len() as u32;
    for pair in packet.chunks(2) {
        sum += if pair.len() == 2 {
            u32::from(u16::from_be_bytes([pair[0], pair[1]]))
        } else {
            u32::from(pair[0]) << 8
        };
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

fn valid_transport_checksum(
    source: Ipv4Addr,
    destination: Ipv4Addr,
    protocol: u8,
    packet: &[u8],
) -> bool {
    transport_checksum(source, destination, protocol, packet) == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SntpTimestamp {
    pub unix_seconds: u64,
    pub nanoseconds: u32,
}

pub fn ntp_timestamp_from_unix(unix_seconds: u64, nanoseconds: u32) -> Result<u64, NetError> {
    if nanoseconds >= 1_000_000_000 {
        return Err(NetError::InvalidConfig);
    }
    let ntp_seconds = unix_seconds
        .checked_add(NTP_UNIX_EPOCH_OFFSET)
        .ok_or(NetError::InvalidConfig)? as u32;
    let fraction = (u128::from(nanoseconds) << 32) / 1_000_000_000;
    Ok((u64::from(ntp_seconds) << 32) | fraction as u32 as u64)
}

pub fn ntp_timestamp_to_unix(timestamp: u64) -> Result<SntpTimestamp, NetError> {
    let raw_seconds = u64::from((timestamp >> 32) as u32);
    let era_seconds = if raw_seconds < NTP_UNIX_EPOCH_OFFSET {
        raw_seconds + (1u64 << 32)
    } else {
        raw_seconds
    };
    let unix_seconds = era_seconds
        .checked_sub(NTP_UNIX_EPOCH_OFFSET)
        .ok_or(NetError::InvalidConfig)?;
    let fraction = u128::from(timestamp as u32);
    let nanoseconds = ((fraction * 1_000_000_000) >> 32) as u32;
    Ok(SntpTimestamp {
        unix_seconds,
        nanoseconds,
    })
}

pub fn build_sntp_request(transmit_timestamp: u64, output: &mut [u8]) -> Result<usize, NetError> {
    if output.len() < SNTP_PACKET_LEN {
        return Err(NetError::BufferTooSmall);
    }
    output[..SNTP_PACKET_LEN].fill(0);
    output[0] = (4 << 3) | 3;
    output[40..48].copy_from_slice(&transmit_timestamp.to_be_bytes());
    Ok(SNTP_PACKET_LEN)
}

pub fn parse_sntp_response(
    packet: &[u8],
    expected_originate_timestamp: u64,
) -> Result<SntpTimestamp, NetError> {
    if packet.len() < SNTP_PACKET_LEN {
        return Err(NetError::Truncated);
    }
    let leap = packet[0] >> 6;
    let version = (packet[0] >> 3) & 7;
    let mode = packet[0] & 7;
    if leap == 3 || !(3..=4).contains(&version) || mode != 4 {
        return Err(NetError::Unsupported);
    }
    if !(1..=15).contains(&packet[1]) {
        return Err(NetError::InvalidConfig);
    }
    let originate = u64::from_be_bytes(packet[24..32].try_into().map_err(|_| NetError::Truncated)?);
    if originate != expected_originate_timestamp {
        return Err(NetError::InvalidConfig);
    }
    let transmit = u64::from_be_bytes(packet[40..48].try_into().map_err(|_| NetError::Truncated)?);
    if transmit == 0 {
        return Err(NetError::InvalidConfig);
    }
    ntp_timestamp_to_unix(transmit)
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16, NetError> {
    let part = bytes.get(offset..offset + 2).ok_or(NetError::Truncated)?;
    Ok(u16::from_be_bytes(
        part.try_into().map_err(|_| NetError::Truncated)?,
    ))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, NetError> {
    let part = bytes.get(offset..offset + 4).ok_or(NetError::Truncated)?;
    Ok(u32::from_be_bytes(
        part.try_into().map_err(|_| NetError::Truncated)?,
    ))
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) -> Result<(), NetError> {
    let output = bytes
        .get_mut(offset..offset + 2)
        .ok_or(NetError::BufferTooSmall)?;
    output.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) -> Result<(), NetError> {
    let output = bytes
        .get_mut(offset..offset + 4)
        .ok_or(NetError::BufferTooSmall)?;
    output.copy_from_slice(&value.to_be_bytes());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: Ipv4Addr = Ipv4Addr([10, 0, 2, 15]);
    const REMOTE: Ipv4Addr = Ipv4Addr([10, 0, 2, 2]);

    #[test]
    fn udp_roundtrip_verifies_ipv4_pseudo_header_checksum() {
        let mut packet = [0; 128];
        let length = UdpDatagram::encode(49152, 53, LOCAL, REMOTE, b"query", &mut packet).unwrap();
        let parsed = UdpDatagram::parse(&packet[..length], LOCAL, REMOTE).unwrap();
        assert_eq!(
            (parsed.source_port, parsed.destination_port, parsed.payload),
            (49152, 53, &b"query"[..])
        );
        packet[8] ^= 1;
        assert_eq!(
            UdpDatagram::parse(&packet[..length], LOCAL, REMOTE),
            Err(NetError::BadChecksum)
        );
        assert_eq!(
            UdpDatagram::parse(&packet[..7], LOCAL, REMOTE),
            Err(NetError::Truncated)
        );
    }

    #[test]
    fn tcp_header_roundtrip_preserves_mss_sequence_and_payload() {
        let mut packet = [0; 128];
        let header = TcpHeader {
            source_port: 1234,
            destination_port: 80,
            sequence: u32::MAX,
            acknowledgement: 17,
            flags: TcpHeader::SYN | TcpHeader::ACK,
            window: 4096,
            mss: Some(TCP_MSS),
            payload: b"data",
        };
        let length = header.encode(LOCAL, REMOTE, &mut packet).unwrap();
        let parsed = TcpHeader::parse(&packet[..length], LOCAL, REMOTE).unwrap();
        assert_eq!(parsed.source_port, header.source_port);
        assert_eq!(parsed.sequence, u32::MAX);
        assert_eq!(parsed.mss, Some(TCP_MSS));
        assert_eq!(parsed.payload, b"data");
        packet[24] ^= 1;
        assert_eq!(
            TcpHeader::parse(&packet[..length], LOCAL, REMOTE),
            Err(NetError::BadChecksum)
        );
    }

    #[test]
    fn tcp_state_machine_handles_handshake_data_retransmit_and_fin() {
        let mut client = TcpConnection::new(u32::MAX);
        let syn = client.connect(100).unwrap();
        assert_eq!(client.state, TcpState::SynSent);
        assert_eq!(client.retransmit_due(349).unwrap(), None);
        assert_eq!(client.retransmit_due(350).unwrap(), Some(syn));
        assert_eq!(client.retransmit_due(849).unwrap(), None);
        assert_eq!(client.retransmit_due(850).unwrap(), Some(syn));

        let syn_ack = TcpHeader {
            sequence: 700,
            acknowledgement: 0,
            flags: TcpHeader::SYN | TcpHeader::ACK,
            mss: Some(1200),
            ..TcpHeader::default()
        };
        let ack = client.on_segment(&syn_ack, 900).unwrap();
        assert_eq!(client.state, TcpState::Established);
        assert_eq!(ack.flags, TcpHeader::ACK);
        assert_eq!(ack.sequence, 0);
        assert_eq!(ack.acknowledgement, 701);
        assert_eq!(client.peer_mss(), 1200);

        let data = TcpHeader {
            sequence: 701,
            acknowledgement: 0,
            flags: TcpHeader::ACK | TcpHeader::PSH,
            payload: b"hello",
            ..TcpHeader::default()
        };
        let data_ack = client.on_segment(&data, 901).unwrap();
        assert_eq!(data_ack.acknowledgement, 706);
        let mut received = [0; 8];
        assert_eq!(client.receive(&mut received), 5);
        assert_eq!(&received[..5], b"hello");

        let fin = TcpHeader {
            sequence: 706,
            flags: TcpHeader::FIN | TcpHeader::ACK,
            ..TcpHeader::default()
        };
        assert_eq!(client.on_segment(&fin, 902).unwrap().acknowledgement, 707);
        assert_eq!(client.state, TcpState::CloseWait);
        let local_fin = client.close(903).unwrap();
        assert_eq!(local_fin.flags, TcpHeader::FIN | TcpHeader::ACK);
        assert_eq!(client.state, TcpState::LastAck);
        assert_eq!(client.retransmit_due(1153).unwrap(), Some(local_fin));
        let fin_ack = TcpHeader {
            acknowledgement: local_fin.sequence.wrapping_add(1),
            flags: TcpHeader::ACK,
            ..TcpHeader::default()
        };
        client.on_segment(&fin_ack, 904);
        assert_eq!(client.state, TcpState::Closed);
    }

    #[test]
    fn tcp_stream_send_is_bounded_retransmitted_and_released_by_ack() {
        let mut client = TcpConnection::new(100);
        client.connect(0).unwrap();
        let syn_ack = TcpHeader {
            sequence: 700,
            acknowledgement: 101,
            flags: TcpHeader::SYN | TcpHeader::ACK,
            window: 16,
            ..TcpHeader::default()
        };
        client.on_segment(&syn_ack, 1).unwrap();
        let packet = client.send_data(b"payload", 2).unwrap();
        assert_eq!(&packet.payload[..packet.payload_len], b"payload");
        assert_eq!(client.send_capacity(), 0);
        assert_eq!(client.retransmit_data_due(252).unwrap().unwrap(), packet);

        let acknowledgement = TcpHeader {
            sequence: 701,
            acknowledgement: packet.control.sequence + packet.payload_len as u32,
            flags: TcpHeader::ACK,
            window: 16,
            ..TcpHeader::default()
        };
        assert_eq!(client.on_segment(&acknowledgement, 252), None);
        assert!(!client.has_unacknowledged_data());
        assert_eq!(client.send_capacity(), 16);
    }

    #[test]
    fn tcp_listener_and_retransmission_exhaustion_are_bounded() {
        let mut listener = TcpConnection::new(900);
        listener.listen().unwrap();
        let syn = TcpHeader {
            sequence: u32::MAX,
            flags: TcpHeader::SYN,
            mss: Some(1460),
            ..TcpHeader::default()
        };
        let syn_ack = listener.on_segment(&syn, 0).unwrap();
        assert_eq!(listener.state, TcpState::SynReceived);
        assert_eq!(syn_ack.acknowledgement, 0);
        let ack = TcpHeader {
            acknowledgement: 901,
            flags: TcpHeader::ACK,
            ..TcpHeader::default()
        };
        listener.on_segment(&ack, 1);
        assert_eq!(listener.state, TcpState::Established);

        let mut retrying = TcpConnection::new(5);
        retrying.connect(0).unwrap();
        let mut now = 250;
        for _ in 0..TcpConnection::MAX_RETRANSMISSIONS {
            assert!(retrying.retransmit_due(now).unwrap().is_some());
            now += 8_000;
        }
        assert_eq!(retrying.retransmit_due(now), Err(NetError::Timeout));
        assert_eq!(retrying.state, TcpState::Closed);
    }

    #[test]
    fn dhcp_discover_request_and_offer_ack_fields_roundtrip() {
        let mut packet = [0; 576];
        let discover =
            DhcpLease::build_discover(0x1234_5678, [2, 1, 2, 3, 4, 5], &mut packet).unwrap();
        assert_eq!(
            u32::from_be_bytes(packet[236..240].try_into().unwrap()),
            DHCP_MAGIC_COOKIE
        );
        assert_eq!(packet[240..243], [53, 1, 1]);
        assert!(discover > 240);
        let request =
            DhcpLease::build_request(4, [2, 1, 2, 3, 4, 5], LOCAL, REMOTE, &mut packet).unwrap();
        assert!(packet[..request]
            .windows(6)
            .any(|window| window == [50, 4, 10, 0, 2, 15]));
        assert!(packet[..request]
            .windows(6)
            .any(|window| window == [54, 4, 10, 0, 2, 2]));

        packet[..240].fill(0);
        packet[0] = 2;
        packet[4..8].copy_from_slice(&9u32.to_be_bytes());
        packet[16..20].copy_from_slice(&LOCAL.0);
        packet[236..240].copy_from_slice(&DHCP_MAGIC_COOKIE.to_be_bytes());
        let mut offset = 240;
        append_option(&mut packet, &mut offset, 53, &[2]).unwrap();
        append_option(&mut packet, &mut offset, 1, &[255, 255, 255, 0]).unwrap();
        append_option(&mut packet, &mut offset, 3, &[10, 0, 2, 2]).unwrap();
        append_option(&mut packet, &mut offset, 6, &[10, 0, 2, 3]).unwrap();
        append_option(&mut packet, &mut offset, 51, &[0, 0, 0x0e, 0x10]).unwrap();
        append_option(&mut packet, &mut offset, 54, &[10, 0, 2, 1]).unwrap();
        packet[offset] = 255;
        let lease = DhcpLease::parse(&packet[..offset + 1]).unwrap();
        assert_eq!(lease.offered_ip, LOCAL);
        assert_eq!(lease.subnet_mask, Some(Ipv4Addr([255, 255, 255, 0])));
        assert_eq!(lease.gateway, Some(REMOTE));
        assert_eq!(lease.dns_server, Some(Ipv4Addr([10, 0, 2, 3])));
        assert_eq!(lease.lease_seconds, Some(3600));
    }

    #[test]
    fn dns_query_and_compressed_answer_are_parsed_and_nxdomain_is_reported() {
        let mut query = [0; 128];
        let length = build_dns_a_query(0x4321, "example.com", &mut query).unwrap();
        assert_eq!(&query[..2], &[0x43, 0x21]);
        assert_eq!(read_u16(&query, length - 4), Ok(1));
        assert_eq!(read_u16(&query, length - 2), Ok(1));

        let mut response = [0; 64];
        response[..12].copy_from_slice(&[0x43, 0x21, 0x81, 0x80, 0, 1, 0, 1, 0, 0, 0, 0]);
        response[12..25].copy_from_slice(&[
            7, b'e', b'x', b'a', b'm', b'p', b'l', b'e', 3, b'c', b'o', b'm', 0,
        ]);
        response[25..29].copy_from_slice(&[0, 1, 0, 1]);
        response[29..45]
            .copy_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]);
        let parsed = parse_dns_a_response(0x4321, &response[..45]).unwrap();
        assert_eq!(parsed.count, 1);
        assert_eq!(parsed.addresses[0], Some(Ipv4Addr([93, 184, 216, 34])));
        response[29..31].copy_from_slice(&[0xc0, 0x1d]);
        assert_eq!(
            parse_dns_a_response(0x4321, &response[..45]),
            Err(DnsResponseError::Malformed)
        );
        response[29..31].copy_from_slice(&[0xc0, 0x0c]);
        response[3] = 0x83;
        assert_eq!(
            parse_dns_a_response(0x4321, &response[..45]),
            Err(DnsResponseError::NameError)
        );
    }

    #[test]
    fn sntp_request_and_response_roundtrip_convert_ntp_epoch() {
        let client_timestamp = ntp_timestamp_from_unix(1_735_689_600, 125_000_000).unwrap();
        let mut request = [0; SNTP_PACKET_LEN];
        assert_eq!(
            build_sntp_request(client_timestamp, &mut request),
            Ok(SNTP_PACKET_LEN)
        );
        assert_eq!(request[0], 0x23);
        assert_eq!(&request[40..48], &client_timestamp.to_be_bytes());

        let server_timestamp = ntp_timestamp_from_unix(1_735_689_601, 750_000_000).unwrap();
        let mut response = [0; SNTP_PACKET_LEN];
        response[0] = 0x24;
        response[1] = 2;
        response[24..32].copy_from_slice(&client_timestamp.to_be_bytes());
        response[32..40].copy_from_slice(&server_timestamp.to_be_bytes());
        response[40..48].copy_from_slice(&server_timestamp.to_be_bytes());
        let parsed = parse_sntp_response(&response, client_timestamp).unwrap();
        assert_eq!(parsed.unix_seconds, 1_735_689_601);
        assert!((parsed.nanoseconds as i64 - 750_000_000).abs() <= 1);
    }

    #[test]
    fn sntp_timestamp_conversion_handles_the_2036_era_rollover() {
        let timestamp = ntp_timestamp_from_unix(2_085_978_496, 0).unwrap();
        assert_eq!(timestamp >> 32, 0);
        assert_eq!(
            ntp_timestamp_to_unix(timestamp),
            Ok(SntpTimestamp {
                unix_seconds: 2_085_978_496,
                nanoseconds: 0,
            })
        );
    }

    #[test]
    fn sntp_rejects_short_unsynchronized_mismatched_and_kiss_responses() {
        let expected = ntp_timestamp_from_unix(1_735_689_600, 0).unwrap();
        let mut response = [0; SNTP_PACKET_LEN];
        response[0] = 0x24;
        response[1] = 2;
        response[24..32].copy_from_slice(&expected.to_be_bytes());
        response[40..48].copy_from_slice(&expected.to_be_bytes());
        assert_eq!(
            parse_sntp_response(&response[..47], expected),
            Err(NetError::Truncated)
        );
        assert_eq!(
            parse_sntp_response(&response, expected ^ 1),
            Err(NetError::InvalidConfig)
        );
        response[0] |= 0xc0;
        assert_eq!(
            parse_sntp_response(&response, expected),
            Err(NetError::Unsupported)
        );
        response[0] = 0x24;
        response[1] = 0;
        assert_eq!(
            parse_sntp_response(&response, expected),
            Err(NetError::InvalidConfig)
        );
    }

    #[test]
    fn sntp_builder_checks_output_and_timestamp_ranges() {
        let timestamp = ntp_timestamp_from_unix(1_735_689_600, 0).unwrap();
        assert_eq!(
            build_sntp_request(timestamp, &mut [0; SNTP_PACKET_LEN - 1]),
            Err(NetError::BufferTooSmall)
        );
        assert_eq!(
            ntp_timestamp_from_unix(1_735_689_600, 1_000_000_000),
            Err(NetError::InvalidConfig)
        );
    }
}
