// Ported from libgphoto2 (LGPL-2.1-or-later): the packets of camlibs/ptp2/ptpip.c, its init
// handshake, operation requests with their data phase, data both ways, responses and events.
//
// Copyright (C) 2006 Marcus Meissner <marcus@jet.franken.de>
//
// libgphoto2 is licensed "under the terms of the GNU Lesser General Public License as published by
// the Free Software Foundation; either version 2 of the License, or (at your option) any later
// version", and LGPL-2.1 §3 lets this copy be under the GPL-3.0-or-later violetear is under.

//! PTP over TCP (PTP/IP, CIPA DC-005), which a Sony body speaks over the network for its PC Remote
//! (user decisions 2026-12-17 and 2026-12-19): a command connection carrying operations and their
//! data, and an event connection, both to port 15740, reached through the camera's SSH forward
//! (`ssh.rs`), or over channels of an SSH session on a phone (`login.rs`).
//!
//! [`crate::Camera`] frames its operations as USB containers, so this transport translates them:
//! a command waits until the next call says whether data goes out with it, which the operation
//! request has to say, and the camera's answers are framed as the containers USB would carry.

use crate::ptp::{self, Container};
use crate::{Error, Forward, Result, Transport};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// The port a camera's PTP/IP listens on.
pub const PORT: u16 = 15740;

const INIT_COMMAND_REQUEST: u32 = 1;
const INIT_COMMAND_ACK: u32 = 2;
const INIT_EVENT_REQUEST: u32 = 3;
const INIT_EVENT_ACK: u32 = 4;
const INIT_FAIL: u32 = 5;
const OPERATION_REQUEST: u32 = 6;
const OPERATION_RESPONSE: u32 = 7;
const EVENT: u32 = 8;
const START_DATA: u32 = 9;
const DATA: u32 = 10;
const END_DATA: u32 = 12;
const PROBE_REQUEST: u32 = 13;
const PROBE_RESPONSE: u32 = 14;
/// PTP/IP 1.0, its minor half first.
const VERSION: u32 = 0x0001_0000;
/// The data phase an operation request names: none or data in, and data out.
const NO_DATA_OUT: u32 = 1;
const DATA_OUT: u32 = 2;
/// How long a connection or a packet may take.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(20);
/// The most a data packet carries, as libgphoto2 sends them.
const BLOCK: usize = 65536;
/// The largest packet read, past any file a camera sends.
pub(crate) const MAX_PACKET: usize = 1 << 30;

/// A connection to the camera's PTP/IP, over TCP or a socket pair an SSH channel carries on.
pub(crate) trait Connection: Read + Write + Send {
    fn set_read_timeout(&self, wait: Option<Duration>) -> std::io::Result<()>;
}

impl Connection for TcpStream {
    fn set_read_timeout(&self, wait: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(wait)
    }
}

impl Connection for UnixStream {
    fn set_read_timeout(&self, wait: Option<Duration>) -> std::io::Result<()> {
        self.set_read_timeout(wait)
    }
}

/// A camera's PTP/IP.
pub struct PtpIp {
    command: Box<dyn Connection>,
    events: Box<dyn Connection>,
    /// The command written last, sent once the next call says whether data goes out with it.
    pending: Option<Container>,
    /// The code of the operation under way, which a USB data container carries and a PTP/IP data
    /// packet does not.
    code: u16,
    /// The camera's last answer framed as a USB container, handed out by `read` from `at`.
    answer: Vec<u8>,
    at: usize,
    /// What the event connection sent past its last whole packet.
    heard: Vec<u8>,
    /// The most bytes an answer may hold.
    limit: usize,
    /// What the connections go through, a forward or an SSH session, held so it ends after them.
    _through: Option<Box<dyn Send>>,
}

impl PtpIp {
    /// Connect to the camera's PTP/IP at `addr` as libgphoto2 does: the command connection,
    /// introduced with a GUID made for it and `name`, then the event connection with the number
    /// the camera gave the first.
    // ponytail: a GUID made afresh, which a camera that pairs (Access Authen. off) would need kept
    // in the config, to know this computer again.
    pub fn connect(addr: SocketAddr, name: &str) -> Result<PtpIp> {
        PtpIp::over(|| open(addr), name)
    }

    /// The same over the connections `open` makes, one each time it is called.
    pub(crate) fn over<C: Connection + 'static>(
        open: impl Fn() -> Result<C>,
        name: &str,
    ) -> Result<PtpIp> {
        let mut command = open()?;
        let guid = crate::random::<16>().map_err(link)?;
        let request = init_request(&guid, name);
        write_packet(&mut command, INIT_COMMAND_REQUEST, &request)?;
        let (kind, ack) = read_packet(&mut command)?;
        let number = match (kind, number(&ack, 0)) {
            (INIT_COMMAND_ACK, Some(number)) => number,
            (INIT_FAIL, reason) => {
                let code = reason.unwrap_or_default() as u16;
                return Err(Error::Refused {
                    what: "take the connection",
                    code,
                });
            }
            _ => return Err(Error::Garbled("its answer to the connection")),
        };
        // libgphoto2 tries again twice where a Ricoh Theta was not ready yet.
        let mut events = open();
        for _ in 0..2 {
            match events {
                Err(Error::Link(_)) => {
                    std::thread::sleep(Duration::from_millis(100));
                    events = open();
                }
                _ => break,
            }
        }
        let mut events = events?;
        write_packet(&mut events, INIT_EVENT_REQUEST, &number.to_le_bytes())?;
        if read_packet(&mut events)?.0 != INIT_EVENT_ACK {
            return Err(Error::Garbled("its answer to the event connection"));
        }
        Ok(PtpIp {
            command: Box::new(command),
            events: Box::new(events),
            pending: None,
            code: 0,
            answer: Vec::new(),
            at: 0,
            heard: Vec::new(),
            limit: MAX_PACKET,
            _through: None,
        })
    }

    /// Connect to the camera's PTP/IP through `forward`, which ends as the connection is dropped.
    pub fn through(forward: Forward, name: &str) -> Result<PtpIp> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, forward.port));
        Ok(PtpIp::connect(addr, name)?.holding(forward))
    }

    /// This holding `through`, which ends as the connection is dropped.
    pub(crate) fn holding(self, through: impl Send + 'static) -> PtpIp {
        PtpIp {
            _through: Some(Box::new(through)),
            ..self
        }
    }

    /// Send the command waiting, where one waits, as having no data going out.
    fn flush(&mut self) -> Result<()> {
        match self.pending.take() {
            Some(command) => self.request(&command, NO_DATA_OUT),
            None => Ok(()),
        }
    }

    /// Send `command` as an operation request with the data phase `phase`.
    fn request(&mut self, command: &Container, phase: u32) -> Result<()> {
        self.code = command.code;
        let mut payload = phase.to_le_bytes().to_vec();
        payload.extend(command.code.to_le_bytes());
        payload.extend(command.tid.to_le_bytes());
        payload.extend(&command.payload);
        write_packet(&mut self.command, OPERATION_REQUEST, &payload)
    }

    /// The camera's next answer on the command connection, its data or its response, framed as a
    /// USB container.
    fn receive(&mut self) -> Result<Vec<u8>> {
        let mut data: Option<(u32, Vec<u8>)> = None;
        loop {
            // A response's code and transaction take 6 bytes, more than what data has before it.
            let (kind, payload) = read_packet_within(&mut self.command, 6 + self.limit)?;
            match kind {
                START_DATA => {
                    let tid = number(&payload, 0).ok_or(Error::Garbled("a data packet"))?;
                    data = Some((tid, Vec::new()));
                }
                DATA | END_DATA => {
                    let (tid, bytes) = data.as_mut().ok_or(Error::Garbled("data out of turn"))?;
                    bytes.extend(payload.get(4..).ok_or(Error::Garbled("a data packet"))?);
                    if bytes.len() > self.limit {
                        return Err(crate::too_long());
                    }
                    if kind == END_DATA {
                        return Ok(ptp::data(self.code, *tid, bytes));
                    }
                }
                OPERATION_RESPONSE if payload.len() >= 6 => {
                    let code = u16::from_le_bytes([payload[0], payload[1]]);
                    let tid = number(&payload, 2).unwrap_or_default();
                    return Ok(ptp::container(ptp::RESPONSE, code, tid, &payload[6..]));
                }
                PROBE_REQUEST => write_packet(&mut self.command, PROBE_RESPONSE, &[])?,
                kind => tracing::debug!("skipped a PTP/IP packet of type {kind}"),
            }
        }
    }
}

impl Transport for PtpIp {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        // The end of a USB transfer that filled its last packet, which TCP does not need.
        if bytes.is_empty() {
            return Ok(());
        }
        let container = Container::parse(bytes).ok_or(Error::Garbled("a container"))?;
        match container.kind {
            ptp::COMMAND => {
                self.flush()?;
                self.pending = Some(container);
                Ok(())
            }
            ptp::DATA => {
                let command = (self.pending.take())
                    .filter(|c| c.tid == container.tid)
                    .ok_or(Error::Garbled("data with no command"))?;
                self.request(&command, DATA_OUT)?;
                send_data(&mut self.command, container.tid, &container.payload)
            }
            _ => Err(Error::Garbled("a container a computer never sends")),
        }
    }

    fn read(&mut self, max: usize) -> Result<Vec<u8>> {
        self.flush()?;
        if self.at == self.answer.len() {
            (self.answer, self.at) = (self.receive()?, 0);
        }
        let n = max.min(self.answer.len() - self.at);
        self.at += n;
        Ok(self.answer[self.at - n..self.at].to_vec())
    }

    fn event(&mut self, wait: Duration) -> Result<Option<Vec<u8>>> {
        let until = Instant::now() + wait;
        loop {
            if let Some((kind, payload)) = take_packet(&mut self.heard) {
                match kind {
                    EVENT if payload.len() >= 6 => {
                        let code = u16::from_le_bytes([payload[0], payload[1]]);
                        let tid = number(&payload, 2).unwrap_or_default();
                        let event = ptp::container(ptp::EVENT, code, tid, &payload[6..]);
                        return Ok(Some(event));
                    }
                    PROBE_REQUEST => write_packet(&mut self.events, PROBE_RESPONSE, &[])?,
                    kind => tracing::debug!("skipped a PTP/IP event packet of type {kind}"),
                }
                continue;
            }
            // A timeout of zero is refused, so a look that waits for nothing waits a millisecond.
            let left = until.saturating_duration_since(Instant::now());
            let left = left.max(Duration::from_millis(1));
            self.events.set_read_timeout(Some(left)).map_err(link)?;
            let mut chunk = [0; 4096];
            match self.events.read(&mut chunk) {
                Ok(0) => return Err(Error::Link("the camera closed the connection".into())),
                Ok(n) => self.heard.extend_from_slice(&chunk[..n]),
                Err(e) if timed_out(&e) => return Ok(None),
                Err(e) => return Err(link(e)),
            }
        }
    }

    /// Any size, as nothing is cut into packets on TCP.
    fn packet(&self) -> usize {
        512
    }

    fn limit(&mut self, max: usize) {
        self.limit = max;
    }
}

/// The init command request's payload: `guid`, `name` in UTF-16 with its closing NUL, and the
/// version, as libgphoto2 lays them out.
fn init_request(guid: &[u8; 16], name: &str) -> Vec<u8> {
    let mut request = guid.to_vec();
    request.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    request.extend(VERSION.to_le_bytes());
    request
}

fn open(addr: SocketAddr) -> Result<TcpStream> {
    let stream = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(link)?;
    stream.set_nodelay(true).map_err(link)?;
    stream.set_read_timeout(Some(TIMEOUT)).map_err(link)?;
    stream.set_write_timeout(Some(TIMEOUT)).map_err(link)?;
    Ok(stream)
}

/// The data phase of transaction `tid`: its start with the length, then `payload` in packets of
/// [`BLOCK`] at most, the last one ending it.
fn send_data(stream: &mut impl Write, tid: u32, payload: &[u8]) -> Result<()> {
    let mut start = tid.to_le_bytes().to_vec();
    start.extend((payload.len() as u64).to_le_bytes());
    write_packet(stream, START_DATA, &start)?;
    let mut chunks = payload.chunks(BLOCK).peekable();
    loop {
        let chunk = chunks.next().unwrap_or_default();
        let kind = if chunks.peek().is_some() {
            DATA
        } else {
            END_DATA
        };
        let mut packet = tid.to_le_bytes().to_vec();
        packet.extend(chunk);
        write_packet(stream, kind, &packet)?;
        if kind == END_DATA {
            return Ok(());
        }
    }
}

/// Send one packet: its length and type, then `payload`.
fn write_packet(stream: &mut impl Write, kind: u32, payload: &[u8]) -> Result<()> {
    let mut packet = Vec::with_capacity(8 + payload.len());
    packet.extend(((8 + payload.len()) as u32).to_le_bytes());
    packet.extend(kind.to_le_bytes());
    packet.extend(payload);
    stream.write_all(&packet).map_err(link)
}

/// Receive one packet: its type and payload.
fn read_packet(stream: &mut impl Read) -> Result<(u32, Vec<u8>)> {
    read_packet_within(stream, MAX_PACKET)
}

/// Receive one packet whose payload takes `max` bytes at most.
fn read_packet_within(stream: &mut impl Read, max: usize) -> Result<(u32, Vec<u8>)> {
    let mut header = [0; 8];
    stream.read_exact(&mut header).map_err(link)?;
    let len = number(&header, 0).unwrap_or_default() as usize;
    if len < 8 {
        return Err(Error::Garbled("a packet"));
    }
    if len - 8 > max {
        return Err(crate::too_long());
    }
    let mut payload = vec![0; len - 8];
    stream.read_exact(&mut payload).map_err(link)?;
    Ok((number(&header, 4).unwrap_or_default(), payload))
}

/// The first whole packet in `bytes`, taken out of it.
fn take_packet(bytes: &mut Vec<u8>) -> Option<(u32, Vec<u8>)> {
    let len = number(bytes, 0)? as usize;
    if len < 8 || bytes.len() < len {
        return None;
    }
    let packet: Vec<u8> = bytes.drain(..len).collect();
    Some((number(&packet, 4)?, packet[8..].to_vec()))
}

/// The 32-bit number at `at` in `bytes`.
fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn timed_out(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    )
}

/// `e` as the link's end, in words of the camera's where the system's say nothing of one.
fn link(e: std::io::Error) -> Error {
    use std::io::ErrorKind::{BrokenPipe, ConnectionReset, UnexpectedEof};
    Error::Link(match e.kind() {
        _ if timed_out(&e) => "the camera does not answer".into(),
        UnexpectedEof | BrokenPipe | ConnectionReset => "the camera closed the connection".into(),
        _ => e.to_string(),
    })
}

/// A PTP/IP responder on localhost in front of `fake`, for the tests and the drills: it takes one
/// session, hands each operation to the fake as the USB containers it takes, and sends its answers
/// and events back as PTP/IP packets. Answers its address.
#[cfg(any(test, feature = "fake"))]
pub fn serve(fake: crate::Fake) -> std::io::Result<SocketAddr> {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    std::thread::spawn(move || {
        if let Err(e) = respond(&listener, fake) {
            tracing::debug!("the fake PTP/IP responder stopped: {e}");
        }
    });
    Ok(addr)
}

#[cfg(any(test, feature = "fake"))]
fn respond(listener: &std::net::TcpListener, mut fake: crate::Fake) -> Result<()> {
    let (mut command, _) = listener.accept().map_err(link)?;
    command.set_nodelay(true).map_err(link)?;
    let (kind, request) = read_packet(&mut command)?;
    if kind != INIT_COMMAND_REQUEST || !request.ends_with(&VERSION.to_le_bytes()) {
        return write_packet(&mut command, INIT_FAIL, &1u32.to_le_bytes());
    }
    let mut ack = 1u32.to_le_bytes().to_vec();
    ack.extend(init_request(&[0x11; 16], "ILCE-7CM2"));
    ack.truncate(ack.len() - 4);
    write_packet(&mut command, INIT_COMMAND_ACK, &ack)?;
    let (mut events, _) = listener.accept().map_err(link)?;
    if read_packet(&mut events)? != (INIT_EVENT_REQUEST, 1u32.to_le_bytes().to_vec()) {
        return Err(Error::Garbled("an event connection of another session"));
    }
    write_packet(&mut events, INIT_EVENT_ACK, &[])?;
    let mut news = fake.clone();
    std::thread::spawn(move || {
        while let Ok(event) = news.event(Duration::from_millis(10)) {
            let Some(event) = event.as_deref().and_then(Container::parse) else {
                continue;
            };
            let mut payload = event.code.to_le_bytes().to_vec();
            payload.extend(event.tid.to_le_bytes());
            payload.extend(&event.payload);
            if write_packet(&mut events, EVENT, &payload).is_err() {
                return;
            }
        }
    });
    loop {
        // Until the computer closes the connection.
        let Ok((kind, request)) = read_packet(&mut command) else {
            return Ok(());
        };
        let (Some(phase), true) = (number(&request, 0), kind == OPERATION_REQUEST) else {
            continue;
        };
        let code = u16::from_le_bytes([request[4], request[5]]);
        let tid = number(&request, 6).unwrap_or_default();
        fake.write(&ptp::container(ptp::COMMAND, code, tid, &request[10..]))?;
        if phase == DATA_OUT {
            let mut out = Vec::new();
            loop {
                let (kind, packet) = read_packet(&mut command)?;
                out.extend(
                    packet
                        .get(4..)
                        .filter(|_| kind != START_DATA)
                        .unwrap_or_default(),
                );
                if kind == END_DATA {
                    break;
                }
            }
            fake.write(&ptp::data(code, tid, &out))?;
        }
        // Its data where it sends some, then its response.
        loop {
            let mut answer = Vec::new();
            while number(&answer, 0).is_none_or(|len| answer.len() < len as usize) {
                answer.extend(fake.read(1 << 20)?);
            }
            let answer = Container::parse(&answer).ok_or(Error::Garbled("the fake's answer"))?;
            if answer.kind == ptp::DATA {
                send_data(&mut command, answer.tid, &answer.payload)?;
                continue;
            }
            let mut payload = answer.code.to_le_bytes().to_vec();
            payload.extend(answer.tid.to_le_bytes());
            payload.extend(&answer.payload);
            write_packet(&mut command, OPERATION_RESPONSE, &payload)?;
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_init_request_is_laid_out_as_libgphoto2_lays_it_out() {
        let request = init_request(&[0xab; 16], "violetear");
        let mut expected = vec![0xab; 16];
        expected.extend(b"v\0i\0o\0l\0e\0t\0e\0a\0r\0\0\0");
        expected.extend([0, 0, 1, 0]);
        assert_eq!(request, expected);
    }
}
