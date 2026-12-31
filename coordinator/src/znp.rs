use crate::config::{Command, Ieee, Network, valid_ieee};
use std::{
    collections::VecDeque,
    io::{Read, Write},
    time::{Duration, Instant},
};

pub const ENDPOINT: u8 = 1;
pub const ON_OFF: u16 = 6;
const MAX_PAYLOAD: usize = 250;
const MAX_EVENTS: usize = 128;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    pub kind: u8,
    pub command: u8,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn new(kind: u8, command: u8, data: impl Into<Vec<u8>>) -> Self {
        Self {
            kind,
            command,
            data: data.into(),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        if self.data.len() > MAX_PAYLOAD {
            return Err("MT payload too large".into());
        }
        let mut bytes = vec![0xfe, self.data.len() as u8, self.kind, self.command];
        bytes.extend_from_slice(&self.data);
        bytes.push(checksum(&bytes[1..]));
        Ok(bytes)
    }

    pub fn is(&self, kind: u8, command: u8) -> bool {
        (self.kind, self.command) == (kind, command)
    }
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |sum, byte| sum ^ byte)
}

#[derive(Default)]
pub struct Decoder(Vec<u8>);

impl Decoder {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Frame> {
        self.0.extend_from_slice(bytes);
        let mut frames = Vec::new();
        let mut offset = 0;
        while let Some(marker) = self.0[offset..].iter().position(|&byte| byte == 0xfe) {
            offset += marker;
            let packet = &self.0[offset..];
            let Some(&length) = packet.get(1) else { break };
            let length = usize::from(length);
            if length > MAX_PAYLOAD {
                offset += 1;
                continue;
            }
            let Some(packet) = packet.get(..length + 5) else {
                break;
            };
            if checksum(&packet[1..]) == 0 {
                frames.push(Frame::new(packet[2], packet[3], &packet[4..4 + length]));
                offset += packet.len();
            } else {
                offset += 1;
            }
        }
        if !self.0[offset..].contains(&0xfe) {
            self.0.clear();
        } else {
            self.0.drain(..offset);
        }
        frames
    }
}

pub struct Session<T> {
    wire: T,
    decoder: Decoder,
    events: VecDeque<(u64, Instant, Frame)>,
    sequence: u64,
    timeout: Duration,
}

impl<T: Read + Write> Session<T> {
    pub fn new(wire: T, timeout: Duration) -> Self {
        Self {
            wire,
            decoder: Decoder::default(),
            events: VecDeque::new(),
            sequence: 0,
            timeout,
        }
    }

    pub fn watermark(&self) -> u64 {
        self.sequence
    }

    pub fn poll(&mut self) -> Result<(), String> {
        let mut buffer = [0; 256];
        let length = self
            .wire
            .read(&mut buffer)
            .map_err(|error| format!("serial read: {error}"))?;
        for frame in self.decoder.feed(&buffer[..length]) {
            if frame.is(0x41, 0x80) {
                return Err("dongle reset during the session".into());
            }
            if self.events.len() == MAX_EVENTS {
                return Err("dongle event queue overflow".into());
            }
            self.sequence += 1;
            self.events
                .push_back((self.sequence, Instant::now(), frame));
        }
        Ok(())
    }

    pub fn clear(&mut self) {
        self.events.clear();
    }

    pub fn serial(&mut self) -> &mut T {
        &mut self.wire
    }

    pub fn next_event(&mut self, max_age: Duration) -> Option<Frame> {
        self.next_sequenced_event(max_age).map(|(_, frame)| frame)
    }

    pub fn next_sequenced_event(&mut self, max_age: Duration) -> Option<(u64, Frame)> {
        while let Some((sequence, at, frame)) = self.events.pop_front() {
            if at.elapsed() <= max_age {
                return Some((sequence, frame));
            }
        }
        None
    }

    pub fn wait(
        &mut self,
        after: u64,
        timeout: Duration,
        running: &impl Fn() -> bool,
        matches: impl Fn(&Frame) -> bool,
    ) -> Result<Option<Frame>, String> {
        let start = Instant::now();
        loop {
            if !running() {
                return Err("radio session interrupted".into());
            }
            if let Some(index) = self
                .events
                .iter()
                .position(|(seq, _, frame)| *seq > after && matches(frame))
            {
                return Ok(self.events.remove(index).map(|(_, _, frame)| frame));
            }
            if start.elapsed() >= timeout {
                return Ok(None);
            }
            self.poll()?;
        }
    }

    pub fn request(
        &mut self,
        subsystem: u8,
        command: u8,
        payload: &[u8],
        running: &impl Fn() -> bool,
    ) -> Result<Vec<u8>, String> {
        self.request_with_timeout(subsystem, command, payload, self.timeout, running)
    }

    pub fn request_with_timeout(
        &mut self,
        subsystem: u8,
        command: u8,
        payload: &[u8],
        timeout: Duration,
        running: &impl Fn() -> bool,
    ) -> Result<Vec<u8>, String> {
        if !running() {
            return Err("radio session interrupted".into());
        }
        let after = self.watermark();
        let packet = Frame::new(0x20 | subsystem, command, payload).encode()?;
        self.wire
            .write_all(&packet)
            .map_err(|error| format!("serial write: {error}"))?;
        let response = self
            .wait(after, timeout, running, |frame| {
                frame.is(0x60 | subsystem, command) || frame.is(0x60, 0)
            })?
            .ok_or_else(|| format!("MT {subsystem:02x}/{command:02x} response timed out"))?;
        if response.is(0x60, 0) {
            return Err(format!(
                "MT {subsystem:02x}/{command:02x} rejected: {:02x?}",
                response.data
            ));
        }
        Ok(response.data)
    }
}

pub fn le16(bytes: &[u8]) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?))
}

pub fn ieee(bytes: &[u8]) -> Option<Ieee> {
    let value = Ieee(u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?));
    valid_ieee(value).then_some(value)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkState {
    pub active: bool,
    pub pan_id: u16,
    pub extended_pan_id: Ieee,
    pub channel: u8,
}

impl NetworkState {
    pub fn parse(data: &[u8]) -> Option<Self> {
        Some(Self {
            active: *data.get(2)? == 9 && le16(data)? == 0,
            pan_id: le16(data.get(3..)?)?,
            extended_pan_id: ieee(data.get(7..)?)?,
            channel: *data.get(23)?,
        })
    }

    pub fn matches(self, expected: Network) -> bool {
        self.extended_pan_id == expected.extended_pan_id
            && (!self.active
                || (self.pan_id == expected.pan_id && self.channel == expected.channel))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceAddress {
    Short(u16),
    Extended(Ieee),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Incoming {
    pub address: SourceAddress,
    pub endpoint: u8,
    pub sequence: u8,
    pub command: Command,
}

fn short_source(data: &[u8]) -> Option<SourceAddress> {
    device_short_address(data).map(SourceAddress::Short)
}

impl Incoming {
    pub fn parse(frame: &Frame) -> Option<Self> {
        let received = ApplicationMessage::parse(frame)?;
        let &[control, sequence, command] = received.zcl else {
            return None;
        };
        if control & !0x10 != 1 {
            return None;
        }
        Some(Self {
            address: received.address,
            endpoint: received.endpoint,
            sequence,
            command: Command::from_id(command)?,
        })
    }
}

pub struct ApplicationMessage<'a> {
    pub address: SourceAddress,
    pub endpoint: u8,
    zcl: &'a [u8],
}

impl<'a> ApplicationMessage<'a> {
    pub fn parse(frame: &'a Frame) -> Option<Self> {
        let data = &frame.data;
        if le16(data)? != 0 || le16(data.get(2..)?)? != ON_OFF {
            return None;
        }
        let (address, endpoint, destination, broadcast, length, zcl) =
            match (frame.kind, frame.command) {
                (0x44, 0x81) => (
                    short_source(data.get(4..)?)?,
                    *data.get(6)?,
                    *data.get(7)?,
                    *data.get(8)?,
                    usize::from(*data.get(16)?),
                    data.get(17..)?,
                ),
                (0x44, 0x82) => (
                    match *data.get(4)? {
                        2 => short_source(data.get(5..)?)?,
                        3 => SourceAddress::Extended(ieee(data.get(5..)?)?),
                        _ => return None,
                    },
                    *data.get(13)?,
                    *data.get(16)?,
                    *data.get(17)?,
                    usize::from(le16(data.get(25..)?)?),
                    data.get(27..)?,
                ),
                _ => return None,
            };
        // Z-Stack 3 firmware appends the MAC source address and radius.
        if !matches!(zcl.len().checked_sub(length), Some(0 | 3))
            || destination != ENDPOINT
            || broadcast != 0
            || !(1..=240).contains(&endpoint)
        {
            return None;
        }
        Some(Self {
            address,
            endpoint,
            zcl: &zcl[..length],
        })
    }

    pub fn on_off_report(&self) -> Option<bool> {
        match *self.zcl {
            [control, _, 0x0a, 0, 0, 0x10, value @ 0..=1] if control & !0x10 == 0x08 => {
                Some(value != 0)
            }
            _ => None,
        }
    }

    pub fn on_off_read(&self, sequence: u8) -> Option<bool> {
        match *self.zcl {
            [control, id, 0x01, 0, 0, 0, 0x10, value @ 0..=1]
                if control & !0x10 == 0x08 && id == sequence =>
            {
                Some(value != 0)
            }
            _ => None,
        }
    }
}

// HA endpoint descriptor matches Configurator's registered endpoint.
pub const REGISTER: &[u8] = &[
    ENDPOINT, 0x04, 0x01, 0x05, 0, 0, 0, 4, 0, 0, 1, 0, 3, 0, 6, 0, 4, 0, 0, 3, 0, 4, 0, 6, 0,
];

pub fn supports_on_off(data: &[u8]) -> bool {
    let check = || {
        let [0, 0, 0, 0, 0, length, body @ ..] = data else {
            return None;
        };
        let [ENDPOINT, 0x04, 0x01, _, _, _, counts @ ..] = body else {
            return None;
        };
        if usize::from(*length) != body.len() {
            return None;
        }
        let take = |list: &[u8]| {
            let (&count, clusters) = list.split_first()?;
            let size = usize::from(count) * 2;
            Some((
                clusters.get(..size)?.as_chunks::<2>().0.contains(&[6, 0]),
                size + 1,
            ))
        };
        let (input, used) = take(counts)?;
        let (output, used_output) = take(counts.get(used..)?)?;
        Some(input && output && used + used_output == counts.len())
    };
    check().unwrap_or(false)
}

pub fn network_address_request(target: Ieee) -> [u8; 10] {
    let mut bytes = [0; 10];
    bytes[..8].copy_from_slice(&target.0.to_le_bytes());
    bytes
}

pub fn device_short_address(data: &[u8]) -> Option<u16> {
    let address = le16(data)?;
    (address != 0 && address < 0xfff8).then_some(address)
}

// The network-address and IEEE-address replies have the same payload layout.
pub fn network_address_response(data: &[u8], target: Ieee) -> Option<u16> {
    let [0, body @ ..] = data else { return None };
    if ieee(body)? != target {
        return None;
    }
    device_short_address(body.get(8..)?)
}

pub fn data_request(address: u16, endpoint: u8, id: u8, command: Command) -> [u8; 13] {
    let [low, high] = address.to_le_bytes();
    // APS acknowledgment, standard radius, cluster-specific client-to-server ZCL.
    [
        low,
        high,
        endpoint,
        ENDPOINT,
        6,
        0,
        id,
        0x10,
        30,
        3,
        0x11,
        id,
        command as u8,
    ]
}

pub fn on_off_read_request(address: u16, endpoint: u8, id: u8) -> [u8; 15] {
    let [low, high] = address.to_le_bytes();
    [
        low, high, endpoint, ENDPOINT, 6, 0, id, 0x10, 30, 5, 0x10, id, 0, 0, 0,
    ]
}
