//! RTMP/RTMPS publishing client.
//!
//! The client performs the TCP connection (with optional TLS), the RTMP
//! handshake, `connect`, `createStream`, and `publish`, then sends FLV video
//! and audio messages. It keeps reading server control messages (chunk size,
//! window acknowledgements, pings, status) while it publishes, because many
//! servers drop a publisher that stops acknowledging bytes.

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use thiserror::Error;

use crate::amf0::{decode_all, encode_values, AmfValue};
use crate::chunk::{
    ChunkMessage, ChunkReadError, ChunkReader, ChunkWriter, MSG_ACK, MSG_AUDIO, MSG_COMMAND_AMF0,
    MSG_COMMAND_AMF3, MSG_SET_CHUNK_SIZE, MSG_SET_PEER_BANDWIDTH, MSG_USER_CONTROL, MSG_VIDEO,
    MSG_WINDOW_ACK_SIZE,
};
use crate::destination::{DestinationError, StreamDestination};

const CLIENT_CHUNK_SIZE: u32 = 4096;
const PING_REQUEST: u16 = 6;
const PING_RESPONSE: u16 = 7;
/// During active media sending, check for server control messages at most this
/// often. The idle publish loop polls more frequently. This avoids a blocking
/// read timeout before every video and audio packet.
const SEND_POLL_INTERVAL: Duration = Duration::from_millis(50);
/// Ask macOS/BSD for a small send buffer. The OS doubles this value, leaving
/// about a quarter second of data at 4 Mbps so a slow uplink does not build a
/// multi-megabyte queue inside the kernel.
const SEND_BUFFER_BYTES: i32 = 128 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct RtmpTimeouts {
    pub connect: Duration,
    pub handshake: Duration,
    pub response: Duration,
    pub write: Duration,
    pub poll: Duration,
}

impl Default for RtmpTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            handshake: Duration::from_secs(5),
            response: Duration::from_secs(8),
            write: Duration::from_secs(3),
            poll: Duration::from_millis(2),
        }
    }
}

#[derive(Debug, Error)]
pub enum RtmpError {
    #[error("{0}")]
    InvalidDestination(#[from] DestinationError),
    #[error("Could not find the streaming server ({0}).")]
    Resolve(String),
    #[error("Could not connect to the streaming server: {0}")]
    Connect(String),
    #[error("The streaming server's certificate was rejected: {0}")]
    TlsCertificate(String),
    #[error("The secure connection to the streaming server failed: {0}")]
    Tls(String),
    #[error("The streaming server did not respond in time ({0}).")]
    Timeout(&'static str),
    #[error("The connection to the streaming server was lost ({0}).")]
    Network(String),
    #[error("The streaming server refused the stream ({code}): {description}")]
    Rejected { code: String, description: String },
    #[error("The streaming server sent a response Legend could not read ({0}).")]
    Protocol(String),
}

impl RtmpError {
    /// Terminal errors will not improve by reconnecting. Retrying a rejected
    /// stream key or a bad certificate only wastes time and can lock an account.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            RtmpError::InvalidDestination(_)
                | RtmpError::TlsCertificate(_)
                | RtmpError::Rejected { .. }
                | RtmpError::Protocol(_)
        )
    }

    pub fn category(&self) -> &'static str {
        match self {
            RtmpError::InvalidDestination(_) => "configuration",
            RtmpError::Resolve(_) | RtmpError::Connect(_) => "connection",
            RtmpError::TlsCertificate(_) => "certificate",
            RtmpError::Tls(_) => "tls",
            RtmpError::Timeout(_) => "timeout",
            RtmpError::Network(_) => "network",
            RtmpError::Rejected { .. } => "rejected",
            RtmpError::Protocol(_) => "protocol",
        }
    }
}

enum Transport {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Transport {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(stream) => stream.read(buffer),
            Transport::Tls(stream) => stream.read(buffer),
        }
    }

    fn write_all(&mut self, buffer: &[u8]) -> io::Result<()> {
        match self {
            Transport::Plain(stream) => stream.write_all(buffer),
            Transport::Tls(stream) => stream.write_all(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Transport::Plain(stream) => stream.flush(),
            Transport::Tls(stream) => stream.flush(),
        }
    }

    fn socket(&self) -> &TcpStream {
        match self {
            Transport::Plain(stream) => stream,
            Transport::Tls(stream) => &stream.sock,
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket().set_read_timeout(timeout)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.socket().set_write_timeout(timeout)
    }
}

impl Read for Transport {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        Transport::read(self, buffer)
    }
}

impl Write for Transport {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Transport::Plain(stream) => stream.write(buffer),
            Transport::Tls(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Transport::flush(self)
    }
}

#[derive(Debug)]
enum Notice {
    Result {
        transaction: u32,
        values: Vec<AmfValue>,
    },
    PublishStart,
    Rejected {
        code: String,
        description: String,
    },
    Closed,
}

pub struct RtmpPublisher {
    destination: StreamDestination,
    transport: Transport,
    reader: ChunkReader,
    writer: ChunkWriter,
    timeouts: RtmpTimeouts,
    stream_id: u32,
    window_ack_size: u32,
    last_ack_at: u64,
    last_poll_at: Option<Instant>,
    messages_sent: u64,
    payload_bytes_sent: u64,
}

impl std::fmt::Debug for RtmpPublisher {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RtmpPublisher")
            .field("destination", &self.destination.redacted())
            .field("stream_id", &self.stream_id)
            .field("messages_sent", &self.messages_sent)
            .finish()
    }
}

impl RtmpPublisher {
    /// Connect, perform the handshake, and publish to the destination.
    pub fn publish(
        destination: &StreamDestination,
        timeouts: RtmpTimeouts,
    ) -> Result<Self, RtmpError> {
        Self::publish_with_tls_config(destination, timeouts, None)
    }

    /// Check that the server answers: DNS lookup, TCP connect, and for RTMPS
    /// the TLS handshake with certificate and host-name verification. This
    /// sends no RTMP command, no stream key, and no media.
    pub fn probe(destination: &StreamDestination, timeouts: RtmpTimeouts) -> Result<(), RtmpError> {
        let tcp = connect_tcp(destination, timeouts)?;
        if destination.tls {
            let config = Arc::new(default_tls_config()?);
            connect_tls(tcp, &destination.host, timeouts, config)?;
        }
        Ok(())
    }

    pub(crate) fn publish_with_tls_config(
        destination: &StreamDestination,
        timeouts: RtmpTimeouts,
        tls_config: Option<Arc<ClientConfig>>,
    ) -> Result<Self, RtmpError> {
        let tcp = connect_tcp(destination, timeouts)?;
        let transport = if destination.tls {
            let config = match tls_config {
                Some(config) => config,
                None => Arc::new(default_tls_config()?),
            };
            connect_tls(tcp, &destination.host, timeouts, config)?
        } else {
            Transport::Plain(tcp)
        };
        transport
            .set_write_timeout(Some(timeouts.write))
            .map_err(|error| RtmpError::Connect(error.to_string()))?;

        let mut publisher = Self {
            destination: destination.clone(),
            transport,
            reader: ChunkReader::new(),
            writer: ChunkWriter::new(),
            timeouts,
            stream_id: 0,
            window_ack_size: 0,
            last_ack_at: 0,
            last_poll_at: None,
            messages_sent: 0,
            payload_bytes_sent: 0,
        };

        publisher.handshake()?;

        publisher.writer.set_chunk_size(CLIENT_CHUNK_SIZE);
        publisher.send_control(2, MSG_SET_CHUNK_SIZE, 0, &CLIENT_CHUNK_SIZE.to_be_bytes())?;

        publisher.send_connect()?;
        let deadline = Instant::now() + timeouts.response;
        let values = publisher.wait_for_result(1, deadline, "connect")?;
        let _ = values;

        publisher.send_create_stream()?;
        let deadline = Instant::now() + timeouts.response;
        let values = publisher.wait_for_result(2, deadline, "createStream")?;
        let stream_id = values
            .iter()
            .find_map(AmfValue::as_f64)
            .filter(|id| *id >= 1.0 && *id <= u32::MAX as f64)
            .ok_or_else(|| RtmpError::Protocol("createStream returned no stream id".into()))?
            as u32;
        publisher.stream_id = stream_id;

        publisher.send_publish()?;
        let deadline = Instant::now() + timeouts.response;
        publisher.wait_for_publish_start(deadline)?;
        // The handshake and publish exchange just read server messages. Media
        // can flow immediately; control polling resumes at the normal interval.
        publisher.last_poll_at = Some(Instant::now());
        Ok(publisher)
    }

    pub fn messages_sent(&self) -> u64 {
        self.messages_sent
    }

    pub fn payload_bytes_sent(&self) -> u64 {
        self.payload_bytes_sent
    }

    fn handshake(&mut self) -> Result<(), RtmpError> {
        let mut c1 = [0u8; 1536];
        fill_random(&mut c1[8..]);
        let mut outgoing = Vec::with_capacity(1 + 1536);
        outgoing.push(3u8);
        outgoing.extend_from_slice(&c1);
        self.transport
            .write_all(&outgoing)
            .and_then(|_| self.transport.flush())
            .map_err(|error| network_error("sending the handshake", error))?;

        let deadline = Instant::now() + self.timeouts.handshake;
        let mut version = [0u8; 1];
        self.read_exact_deadline(&mut version, deadline, "handshake")?;
        if version[0] != 3 {
            return Err(RtmpError::Protocol(format!(
                "unsupported RTMP version {}",
                version[0]
            )));
        }
        let mut s1 = [0u8; 1536];
        let mut s2 = [0u8; 1536];
        self.read_exact_deadline(&mut s1, deadline, "handshake")?;
        self.read_exact_deadline(&mut s2, deadline, "handshake")?;
        let _ = s2;
        // C2 echoes S1.
        self.transport
            .write_all(&s1)
            .and_then(|_| self.transport.flush())
            .map_err(|error| network_error("finishing the handshake", error))?;
        Ok(())
    }

    fn read_exact_deadline(
        &mut self,
        buffer: &mut [u8],
        deadline: Instant,
        phase: &'static str,
    ) -> Result<(), RtmpError> {
        let mut filled = 0;
        while filled < buffer.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RtmpError::Timeout(phase));
            }
            self.transport
                .set_read_timeout(Some(remaining.min(Duration::from_millis(250))))
                .map_err(|error| network_error("configuring the socket", error))?;
            match self.transport.read(&mut buffer[filled..]) {
                Ok(0) => {
                    return Err(RtmpError::Network(format!(
                        "the server closed the connection during {phase}"
                    )))
                }
                Ok(count) => filled += count,
                Err(error) if is_timeout(&error) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(network_error(phase, error)),
            }
        }
        Ok(())
    }

    fn send_control(
        &mut self,
        csid: u32,
        msg_type: u8,
        timestamp: u32,
        payload: &[u8],
    ) -> Result<(), RtmpError> {
        self.write_message(csid, msg_type, 0, timestamp, payload)
    }

    fn write_message(
        &mut self,
        csid: u32,
        msg_type: u8,
        stream_id: u32,
        timestamp: u32,
        payload: &[u8],
    ) -> Result<(), RtmpError> {
        let written = self
            .writer
            .write_message(
                &mut self.transport,
                csid,
                msg_type,
                stream_id,
                timestamp,
                payload,
            )
            .and_then(|_| self.transport.flush());
        match written {
            Ok(()) => Ok(()),
            Err(error) => Err(network_error("sending data", error)),
        }
    }

    fn send_command(
        &mut self,
        csid: u32,
        stream_id: u32,
        name: &str,
        transaction: f64,
        values: &[AmfValue],
    ) -> Result<(), RtmpError> {
        let mut all = Vec::with_capacity(values.len() + 2);
        all.push(AmfValue::string(name));
        all.push(AmfValue::Number(transaction));
        all.extend_from_slice(values);
        let payload = encode_values(&all);
        self.write_message(csid, MSG_COMMAND_AMF0, stream_id, 0, &payload)
    }

    fn send_connect(&mut self) -> Result<(), RtmpError> {
        let object = AmfValue::object([
            ("app", AmfValue::string(self.destination.app.clone())),
            ("type", AmfValue::string("nonprivate")),
            (
                "flashVer",
                AmfValue::string("FMLE/3.0 (compatible; FMSc/1.0)"),
            ),
            ("tcUrl", AmfValue::string(self.destination.tc_url())),
            ("fpad", AmfValue::Boolean(false)),
            ("capabilities", AmfValue::Number(15.0)),
            ("audioCodecs", AmfValue::Number(4071.0)),
            ("videoCodecs", AmfValue::Number(252.0)),
            ("videoFunction", AmfValue::Number(1.0)),
        ]);
        self.send_command(3, 0, "connect", 1.0, &[object])
    }

    fn send_create_stream(&mut self) -> Result<(), RtmpError> {
        self.send_command(3, 0, "createStream", 2.0, &[AmfValue::Null])
    }

    fn send_publish(&mut self) -> Result<(), RtmpError> {
        let stream_id = self.stream_id;
        self.send_command(
            8,
            stream_id,
            "publish",
            0.0,
            &[
                AmfValue::Null,
                AmfValue::string(self.destination.stream_key.clone()),
                AmfValue::string("live"),
            ],
        )
    }

    /// Read one message, blocking until `deadline`. Control messages are
    /// handled; status and command responses are returned as notices.
    fn read_until(&mut self, deadline: Instant, phase: &'static str) -> Result<Notice, RtmpError> {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RtmpError::Timeout(phase));
            }
            self.transport
                .set_read_timeout(Some(remaining.min(Duration::from_millis(250))))
                .map_err(|error| network_error("configuring the socket", error))?;
            match self.reader.read_next(&mut self.transport) {
                Ok(Some(message)) => {
                    if let Some(notice) = self.process_message(message)? {
                        return Ok(notice);
                    }
                }
                Ok(None) => {}
                Err(ChunkReadError::Closed) => {
                    return Ok(Notice::Closed);
                }
                Err(ChunkReadError::Io(error)) if is_timeout(&error) => {}
                Err(ChunkReadError::Io(error)) => {
                    return Err(network_error("reading from the server", error))
                }
                Err(ChunkReadError::Protocol(detail)) => {
                    return Err(RtmpError::Protocol(detail.to_string()))
                }
            }
        }
    }

    fn wait_for_result(
        &mut self,
        transaction: u32,
        deadline: Instant,
        phase: &'static str,
    ) -> Result<Vec<AmfValue>, RtmpError> {
        loop {
            match self.read_until(deadline, phase)? {
                Notice::Result {
                    transaction: got,
                    values,
                } if got == transaction => return Ok(values),
                Notice::Rejected { code, description } => {
                    return Err(RtmpError::Rejected { code, description })
                }
                Notice::Closed => {
                    return Err(RtmpError::Network(format!(
                        "the server closed the connection during {phase}"
                    )))
                }
                _ => {}
            }
        }
    }

    fn wait_for_publish_start(&mut self, deadline: Instant) -> Result<(), RtmpError> {
        loop {
            match self.read_until(deadline, "publish")? {
                Notice::PublishStart => return Ok(()),
                Notice::Rejected { code, description } => {
                    return Err(RtmpError::Rejected { code, description })
                }
                Notice::Closed => {
                    return Err(RtmpError::Network(
                        "the server closed the connection during publish".into(),
                    ))
                }
                _ => {}
            }
        }
    }

    /// Check for server messages without blocking. Call before sending media
    /// and while idle so a server disconnect is noticed promptly.
    pub fn poll(&mut self) -> Result<(), RtmpError> {
        self.last_poll_at = Some(Instant::now());
        let deadline = Instant::now() + self.timeouts.poll;
        loop {
            self.transport
                .set_read_timeout(Some(self.timeouts.poll))
                .map_err(|error| network_error("configuring the socket", error))?;
            match self.reader.read_next(&mut self.transport) {
                Ok(Some(message)) => {
                    if let Some(notice) = self.process_message(message)? {
                        match notice {
                            Notice::Rejected { code, description } => {
                                return Err(RtmpError::Rejected { code, description })
                            }
                            Notice::Closed => {
                                return Err(RtmpError::Network(
                                    "the server closed the connection".into(),
                                ))
                            }
                            _ => {}
                        }
                    }
                }
                Ok(None) => break,
                Err(ChunkReadError::Closed) => {
                    return Err(RtmpError::Network(
                        "the server closed the connection".into(),
                    ))
                }
                Err(ChunkReadError::Io(error)) if is_timeout(&error) => break,
                Err(ChunkReadError::Io(error)) => {
                    return Err(network_error("reading from the server", error))
                }
                Err(ChunkReadError::Protocol(detail)) => {
                    return Err(RtmpError::Protocol(detail.to_string()))
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        self.maybe_ack()?;
        Ok(())
    }

    fn maybe_ack(&mut self) -> Result<(), RtmpError> {
        if self.window_ack_size == 0 {
            return Ok(());
        }
        let received = self.reader.bytes_read();
        if received.saturating_sub(self.last_ack_at) < self.window_ack_size as u64 {
            return Ok(());
        }
        let sequence = (received & 0x7FFF_FFFF) as u32;
        self.last_ack_at = received;
        self.send_control(2, MSG_ACK, 0, &sequence.to_be_bytes())
    }

    fn process_message(&mut self, message: ChunkMessage) -> Result<Option<Notice>, RtmpError> {
        match message.msg_type {
            MSG_SET_CHUNK_SIZE => {
                if message.payload.len() >= 4 {
                    let size = u32::from_be_bytes([
                        message.payload[0],
                        message.payload[1],
                        message.payload[2],
                        message.payload[3],
                    ]) & 0x7FFF_FFFF;
                    if size > 0 {
                        self.reader.set_chunk_size(size);
                    }
                }
            }
            MSG_WINDOW_ACK_SIZE => {
                if message.payload.len() >= 4 {
                    self.window_ack_size = u32::from_be_bytes([
                        message.payload[0],
                        message.payload[1],
                        message.payload[2],
                        message.payload[3],
                    ]);
                }
            }
            MSG_SET_PEER_BANDWIDTH => {
                // The peer bandwidth limit only guides how aggressively to
                // send; Legend's encoder already produces a bounded rate.
            }
            MSG_ACK => {}
            MSG_USER_CONTROL => {
                if message.payload.len() >= 6 {
                    let event = u16::from_be_bytes([message.payload[0], message.payload[1]]);
                    if event == PING_REQUEST {
                        let mut response = Vec::with_capacity(6);
                        response.extend_from_slice(&PING_RESPONSE.to_be_bytes());
                        response.extend_from_slice(&message.payload[2..6]);
                        self.send_control(2, MSG_USER_CONTROL, 0, &response)?;
                    }
                }
            }
            MSG_COMMAND_AMF0 | MSG_COMMAND_AMF3 => {
                let payload = if message.msg_type == MSG_COMMAND_AMF3 {
                    message.payload.get(1..).unwrap_or(&[])
                } else {
                    &message.payload
                };
                return self.process_command(payload).map(Some);
            }
            _ => {}
        }
        self.maybe_ack()?;
        Ok(None)
    }

    fn process_command(&mut self, payload: &[u8]) -> Result<Notice, RtmpError> {
        let values = decode_all(payload)
            .map_err(|error| RtmpError::Protocol(format!("AMF command: {error}")))?;
        let Some(name) = values.first().and_then(AmfValue::as_str) else {
            return Err(RtmpError::Protocol("command without a name".into()));
        };
        let transaction = values.get(1).and_then(AmfValue::as_f64).unwrap_or(0.0) as u32;

        match name {
            "_result" => Ok(Notice::Result {
                transaction,
                values: values.into_iter().skip(2).collect(),
            }),
            "_error" => {
                let (code, description) = describe_status(&values[2.min(values.len())..]);
                Ok(Notice::Rejected {
                    code: self.sanitize(&code, 80, "error"),
                    description: self.sanitize(&description, 200, "The server returned an error."),
                })
            }
            "onStatus" => {
                let (code, description) = describe_status(&values[2.min(values.len())..]);
                let code = self.sanitize(&code, 80, "unknown");
                let description = self.sanitize(&description, 200, "");
                if code == "NetStream.Publish.Start" {
                    Ok(Notice::PublishStart)
                } else if code == "NetStream.Publish.Stop"
                    || code == "NetStream.Unpublish.Success"
                    || code == "NetConnection.Connect.Closed"
                {
                    Ok(Notice::Closed)
                } else if code.contains("BadName")
                    || code.contains("Denied")
                    || code.contains("Rejected")
                    || code.contains("Failed")
                    || code.contains("Unauthorized")
                    || code.contains("Invalid")
                    || code.ends_with(".Error")
                {
                    Ok(Notice::Rejected { code, description })
                } else {
                    Ok(Notice::Result {
                        transaction,
                        values: Vec::new(),
                    })
                }
            }
            "close" => Ok(Notice::Closed),
            _ => Ok(Notice::Result {
                transaction,
                values: Vec::new(),
            }),
        }
    }

    fn sanitize(&self, text: &str, limit: usize, fallback: &str) -> String {
        let cleaned: String = self
            .destination
            .sanitize(text)
            .chars()
            .filter(|c| !c.is_control())
            .take(limit)
            .collect();
        let cleaned = cleaned.trim().to_string();
        if cleaned.is_empty() {
            fallback.to_string()
        } else {
            cleaned
        }
    }

    /// Read server control messages when the send-poll interval elapsed. In
    /// particular, answer pings and detect a closed connection without a
    /// blocking read before every media packet.
    fn poll_before_send(&mut self) -> Result<(), RtmpError> {
        if self
            .last_poll_at
            .is_some_and(|at| at.elapsed() < SEND_POLL_INTERVAL)
        {
            return Ok(());
        }
        self.poll()
    }

    /// Send one FLV video tag body as an RTMP video message.
    pub fn send_video(&mut self, timestamp_ms: u32, tag: &[u8]) -> Result<(), RtmpError> {
        self.poll_before_send()?;
        self.write_media(6, MSG_VIDEO, timestamp_ms, tag)
    }

    /// Send one FLV audio tag body as an RTMP audio message.
    pub fn send_audio(&mut self, timestamp_ms: u32, tag: &[u8]) -> Result<(), RtmpError> {
        self.poll_before_send()?;
        self.write_media(4, MSG_AUDIO, timestamp_ms, tag)
    }

    fn write_media(
        &mut self,
        csid: u32,
        msg_type: u8,
        timestamp_ms: u32,
        tag: &[u8],
    ) -> Result<(), RtmpError> {
        let stream_id = self.stream_id;
        self.write_message(csid, msg_type, stream_id, timestamp_ms, tag)?;
        self.messages_sent += 1;
        self.payload_bytes_sent += tag.len() as u64;
        Ok(())
    }

    /// Best-effort polite teardown: tell the server to delete the stream, then
    /// close the socket. Errors are ignored because the connection is ending.
    pub fn close(mut self) {
        let _ = self
            .transport
            .set_write_timeout(Some(Duration::from_millis(500)));
        let _ = self
            .transport
            .set_read_timeout(Some(Duration::from_millis(100)));
        let stream_id = self.stream_id;
        if stream_id != 0 {
            let _ = self.send_command(
                3,
                0,
                "deleteStream",
                0.0,
                &[AmfValue::Null, AmfValue::Number(stream_id as f64)],
            );
        }
        let _ = self.transport.socket().shutdown(std::net::Shutdown::Both);
    }
}

fn describe_status(values: &[AmfValue]) -> (String, String) {
    for value in values {
        if let Some(code) = value.get("code").and_then(AmfValue::as_str) {
            let description = value
                .get("description")
                .and_then(AmfValue::as_str)
                .unwrap_or("")
                .to_string();
            return (code.to_string(), description);
        }
        if let Some(code) = value.as_str() {
            if code.contains('.') {
                return (code.to_string(), String::new());
            }
        }
    }
    ("unknown".to_string(), String::new())
}

/// Check server reachability without sending an RTMP command, the stream key,
/// or any media. RTMPS also verifies the certificate and host name.
pub fn probe_destination(
    destination: &StreamDestination,
    timeouts: RtmpTimeouts,
) -> Result<(), RtmpError> {
    RtmpPublisher::probe(destination, timeouts)
}

fn connect_tcp(
    destination: &StreamDestination,
    timeouts: RtmpTimeouts,
) -> Result<TcpStream, RtmpError> {
    let addresses: Vec<SocketAddr> = (destination.host.as_str(), destination.port)
        .to_socket_addrs()
        .map_err(|error| RtmpError::Resolve(error.to_string()))?
        .collect();
    if addresses.is_empty() {
        return Err(RtmpError::Resolve("no addresses found".into()));
    }

    let mut last_error: Option<io::Error> = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, timeouts.connect) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                limit_send_buffer(&stream, SEND_BUFFER_BYTES);
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }
    let error = last_error
        .map(|error| error.to_string())
        .unwrap_or_default();
    if error.to_ascii_lowercase().contains("timed out") {
        Err(RtmpError::Timeout("connect"))
    } else {
        Err(RtmpError::Connect(error))
    }
}

#[cfg(unix)]
fn limit_send_buffer(stream: &TcpStream, bytes: i32) {
    use std::os::unix::io::AsRawFd;
    let fd = stream.as_raw_fd();
    let size = bytes.max(16 * 1024);
    // Best effort: failing to change the socket buffer must not stop streaming.
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            &size as *const libc::c_int as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

#[cfg(not(unix))]
fn limit_send_buffer(_stream: &TcpStream, _bytes: i32) {}

#[allow(deprecated)] // ring is the pinned provider; its default_provider call is only marked deprecated in favor of post-quantum providers.
fn default_tls_config() -> Result<ClientConfig, RtmpError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| RtmpError::Tls(error.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(config)
}

fn connect_tls(
    tcp: TcpStream,
    host: &str,
    timeouts: RtmpTimeouts,
    config: Arc<ClientConfig>,
) -> Result<Transport, RtmpError> {
    let server_name = ServerName::try_from(host.to_string())
        .map_err(|_| RtmpError::Resolve(format!("invalid host name for TLS: {host}")))?;
    let connection = ClientConnection::new(config, server_name)
        .map_err(|error| RtmpError::Tls(error.to_string()))?;
    let mut stream = StreamOwned::new(connection, tcp);
    let deadline = Instant::now() + timeouts.handshake;

    while stream.conn.is_handshaking() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(RtmpError::Timeout("secure handshake"));
        }
        stream
            .sock
            .set_read_timeout(Some(remaining.min(Duration::from_millis(250))))
            .map_err(|error| RtmpError::Connect(error.to_string()))?;
        if let Err(error) = stream.conn.complete_io(&mut stream.sock) {
            if is_timeout(&error) {
                continue;
            }
            return Err(classify_tls_io_error(&error));
        }
    }
    Ok(Transport::Tls(Box::new(stream)))
}

fn classify_tls_io_error(error: &io::Error) -> RtmpError {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        return classify_rustls_error(inner);
    }
    RtmpError::Network(format!("secure connection: {error}"))
}

fn classify_rustls_error(error: &rustls::Error) -> RtmpError {
    use rustls::AlertDescription as Alert;
    use rustls::Error as TlsError;
    let certificate = match error {
        TlsError::InvalidCertificate(_) | TlsError::NoCertificatesPresented => true,
        TlsError::AlertReceived(alert) => matches!(
            alert,
            Alert::UnknownCA
                | Alert::BadCertificate
                | Alert::CertificateExpired
                | Alert::CertificateRevoked
                | Alert::CertificateUnknown
                | Alert::AccessDenied
        ),
        _ => false,
    };
    if certificate {
        RtmpError::TlsCertificate(error.to_string())
    } else {
        RtmpError::Tls(error.to_string())
    }
}

fn network_error(phase: &str, error: io::Error) -> RtmpError {
    if is_timeout(&error) {
        RtmpError::Network(format!("{phase}: the connection timed out"))
    } else {
        RtmpError::Network(format!("{phase}: {error}"))
    }
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

fn fill_random(target: &mut [u8]) {
    let mut state = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15)
        ^ ((std::process::id() as u64) << 32);
    if state == 0 {
        state = 0x9E37_79B9_7F4A_7C15;
    }
    for byte in target {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = (state & 0xFF) as u8;
    }
}
