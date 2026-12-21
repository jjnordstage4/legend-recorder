//! RTMP chunk stream framing (reader and writer).
//!
//! The writer emits type-0 headers for the first chunk of each message and
//! type-3 headers for continuation chunks. The reader accepts all four chunk
//! header formats, reassembles messages, and keeps partially received bytes
//! across read timeouts so a timed-out poll never corrupts a message.

use std::collections::HashMap;
use std::io::{self, Read, Write};

pub const MSG_SET_CHUNK_SIZE: u8 = 1;
pub const MSG_ABORT: u8 = 2;
pub const MSG_ACK: u8 = 3;
pub const MSG_USER_CONTROL: u8 = 4;
pub const MSG_WINDOW_ACK_SIZE: u8 = 5;
pub const MSG_SET_PEER_BANDWIDTH: u8 = 6;
pub const MSG_AUDIO: u8 = 8;
pub const MSG_VIDEO: u8 = 9;
pub const MSG_DATA_AMF0: u8 = 18;
pub const MSG_COMMAND_AMF0: u8 = 20;
pub const MSG_COMMAND_AMF3: u8 = 17;

pub const DEFAULT_CHUNK_SIZE: u32 = 128;
const EXTENDED_TIMESTAMP: u32 = 0x00FF_FFFF;
const MAX_CHUNK_SIZE: u32 = 0x7FFF_FFFF;
const MAX_MESSAGE_BYTES: usize = 0x00FF_FFFF;

#[derive(Debug)]
pub enum ChunkReadError {
    Closed,
    Io(io::Error),
    Protocol(&'static str),
}

impl From<io::Error> for ChunkReadError {
    fn from(error: io::Error) -> Self {
        ChunkReadError::Io(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkMessage {
    pub csid: u32,
    pub msg_type: u8,
    pub stream_id: u32,
    pub timestamp: u32,
    pub payload: Vec<u8>,
}

pub struct ChunkWriter {
    chunk_size: u32,
    /// Reused wire buffer so each message is one socket write instead of one
    /// syscall per chunk header and payload piece.
    scratch: Vec<u8>,
}

impl Default for ChunkWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkWriter {
    pub fn new() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
            scratch: Vec::with_capacity(64 * 1024),
        }
    }

    pub fn chunk_size(&self) -> u32 {
        self.chunk_size
    }

    pub fn set_chunk_size(&mut self, size: u32) {
        self.chunk_size = size.clamp(1, MAX_CHUNK_SIZE);
    }

    pub fn write_message<W: Write>(
        &mut self,
        writer: &mut W,
        csid: u32,
        msg_type: u8,
        msg_stream_id: u32,
        timestamp: u32,
        payload: &[u8],
    ) -> io::Result<()> {
        debug_assert!((2..=63).contains(&csid));
        if !(2..=63).contains(&csid) || payload.len() > MAX_MESSAGE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid RTMP chunk parameters",
            ));
        }

        let extended = timestamp >= EXTENDED_TIMESTAMP;
        let timestamp_field = if extended {
            EXTENDED_TIMESTAMP
        } else {
            timestamp
        };
        let length = payload.len() as u32;

        let chunk_size = self.chunk_size as usize;
        let chunks = payload.len().div_ceil(chunk_size.max(1));
        let header_extra = if extended { 4 } else { 0 };
        let capacity = 16 + header_extra + payload.len() + chunks * (1 + header_extra);
        let scratch = &mut self.scratch;
        scratch.clear();
        scratch.reserve(capacity);

        // Type 0 header: fmt=0, csid, timestamp, length, type, stream id (LE).
        scratch.push(csid as u8);
        scratch.extend_from_slice(&timestamp_field.to_be_bytes()[1..]);
        scratch.extend_from_slice(&length.to_be_bytes()[1..]);
        scratch.push(msg_type);
        scratch.extend_from_slice(&msg_stream_id.to_le_bytes());
        if extended {
            scratch.extend_from_slice(&timestamp.to_be_bytes());
        }

        if payload.is_empty() {
            return writer.write_all(scratch);
        }
        let first_len = payload.len().min(chunk_size);
        scratch.extend_from_slice(&payload[..first_len]);

        let mut offset = first_len;
        while offset < payload.len() {
            scratch.push(0xC0 | csid as u8);
            if extended {
                scratch.extend_from_slice(&timestamp.to_be_bytes());
            }
            let end = (offset + chunk_size).min(payload.len());
            scratch.extend_from_slice(&payload[offset..end]);
            offset = end;
        }
        writer.write_all(scratch)
    }
}

struct ChunkState {
    timestamp: u32,
    delta: u32,
    length: usize,
    msg_type: u8,
    stream_id: u32,
    extended: bool,
    buffer: Vec<u8>,
}

/// Reassembles RTMP messages from a byte stream. `read_next` returns `Ok(None)`
/// when the read timed out before a full message arrived; partial data is kept
/// for the next call.
pub struct ChunkReader {
    chunk_size: u32,
    raw: Vec<u8>,
    position: usize,
    states: HashMap<u32, ChunkState>,
    max_message_bytes: usize,
    bytes_read: u64,
}

impl Default for ChunkReader {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkReader {
    pub fn new() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
            raw: Vec::new(),
            position: 0,
            states: HashMap::new(),
            max_message_bytes: 8 * 1024 * 1024,
            bytes_read: 0,
        }
    }

    pub fn chunk_size(&self) -> u32 {
        self.chunk_size
    }

    /// Total bytes accepted from the underlying reader so far.
    pub fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    pub fn set_chunk_size(&mut self, size: u32) {
        self.chunk_size = size.clamp(1, MAX_CHUNK_SIZE);
    }

    pub fn read_next<R: Read>(
        &mut self,
        reader: &mut R,
    ) -> Result<Option<ChunkMessage>, ChunkReadError> {
        loop {
            let remaining_before = self.raw.len() - self.position;
            if let Some(message) = self.try_parse()? {
                return Ok(Some(message));
            }
            // A chunk may have been consumed even though the message is still
            // incomplete. Keep parsing buffered chunks before asking for more
            // bytes, otherwise a fully buffered message can look like EOF.
            if self.raw.len() - self.position < remaining_before {
                continue;
            }

            if self.position > 0 && (self.position == self.raw.len() || self.position > 16 * 1024) {
                self.raw.drain(..self.position);
                self.position = 0;
            }

            let mut buffer = [0u8; 16 * 1024];
            match reader.read(&mut buffer) {
                Ok(0) => return Err(ChunkReadError::Closed),
                Ok(count) => {
                    self.bytes_read += count as u64;
                    self.raw.extend_from_slice(&buffer[..count]);
                }
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.kind() == io::ErrorKind::TimedOut =>
                {
                    return Ok(None);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(ChunkReadError::Io(error)),
            }
        }
    }

    fn try_parse(&mut self) -> Result<Option<ChunkMessage>, ChunkReadError> {
        let buffer = &self.raw[self.position..];
        if buffer.is_empty() {
            return Ok(None);
        }

        let first_byte = buffer[0];
        let format = first_byte >> 6;
        let mut index = 1usize;
        let mut csid = (first_byte & 0x3F) as u32;
        if csid == 0 {
            if buffer.len() < 2 {
                return Ok(None);
            }
            csid = 64 + buffer[1] as u32;
            index = 2;
        } else if csid == 1 {
            if buffer.len() < 3 {
                return Ok(None);
            }
            csid = 64 + buffer[1] as u32 + (buffer[2] as u32) * 256;
            index = 3;
        }
        if csid < 2 {
            return Err(ChunkReadError::Protocol("invalid chunk stream id"));
        }

        let header_length = match format {
            0 => 11,
            1 => 7,
            2 => 3,
            _ => 0,
        };
        if buffer.len() < index + header_length {
            return Ok(None);
        }

        let mut p = index;
        let read_u24 = |slice: &[u8]| -> u32 {
            ((slice[0] as u32) << 16) | ((slice[1] as u32) << 8) | slice[2] as u32
        };
        let mut timestamp_field = 0u32;
        let mut delta_field = 0u32;
        let mut message_length = 0usize;
        let mut message_type = 0u8;
        let mut stream_id = 0u32;
        match format {
            0 => {
                timestamp_field = read_u24(&buffer[p..p + 3]);
                message_length = read_u24(&buffer[p + 3..p + 6]) as usize;
                message_type = buffer[p + 6];
                stream_id = u32::from_le_bytes([
                    buffer[p + 7],
                    buffer[p + 8],
                    buffer[p + 9],
                    buffer[p + 10],
                ]);
                p += 11;
            }
            1 => {
                delta_field = read_u24(&buffer[p..p + 3]);
                message_length = read_u24(&buffer[p + 3..p + 6]) as usize;
                message_type = buffer[p + 6];
                p += 7;
            }
            2 => {
                delta_field = read_u24(&buffer[p..p + 3]);
                p += 3;
            }
            _ => {}
        }

        let previous = self.states.get(&csid);
        let extended = match format {
            0..=2 => timestamp_field == EXTENDED_TIMESTAMP || delta_field == EXTENDED_TIMESTAMP,
            _ => previous.map(|state| state.extended).unwrap_or(false),
        };
        let mut extended_value = 0u32;
        if extended {
            if buffer.len() < p + 4 {
                return Ok(None);
            }
            extended_value =
                u32::from_be_bytes([buffer[p], buffer[p + 1], buffer[p + 2], buffer[p + 3]]);
            p += 4;
        }

        // Work out the message this chunk belongs to without changing state.
        let continues = format == 3
            && previous
                .map(|state| !state.buffer.is_empty())
                .unwrap_or(false);
        if format == 3 && previous.is_none() {
            return Err(ChunkReadError::Protocol(
                "chunk continues an unknown stream",
            ));
        }
        if format != 3
            && previous
                .map(|state| !state.buffer.is_empty())
                .unwrap_or(false)
        {
            return Err(ChunkReadError::Protocol(
                "new chunk started before the previous message ended",
            ));
        }

        let (timestamp, delta, length, msg_type, msg_stream_id) = if continues {
            let state = previous.expect("checked above");
            (
                state.timestamp,
                state.delta,
                state.length,
                state.msg_type,
                state.stream_id,
            )
        } else {
            match format {
                0 => {
                    let ts = if timestamp_field == EXTENDED_TIMESTAMP {
                        extended_value
                    } else {
                        timestamp_field
                    };
                    (ts, 0, message_length, message_type, stream_id)
                }
                1 => {
                    let state = previous.ok_or(ChunkReadError::Protocol(
                        "chunk uses a previous header that does not exist",
                    ))?;
                    let delta = if delta_field == EXTENDED_TIMESTAMP {
                        extended_value
                    } else {
                        delta_field
                    };
                    (
                        state.timestamp.wrapping_add(delta),
                        delta,
                        message_length,
                        message_type,
                        state.stream_id,
                    )
                }
                2 => {
                    let state = previous.ok_or(ChunkReadError::Protocol(
                        "chunk uses a previous header that does not exist",
                    ))?;
                    let delta = if delta_field == EXTENDED_TIMESTAMP {
                        extended_value
                    } else {
                        delta_field
                    };
                    (
                        state.timestamp.wrapping_add(delta),
                        delta,
                        state.length,
                        state.msg_type,
                        state.stream_id,
                    )
                }
                _ => {
                    let state = previous.ok_or(ChunkReadError::Protocol(
                        "chunk uses a previous header that does not exist",
                    ))?;
                    let delta = state.delta;
                    (
                        state.timestamp.wrapping_add(delta),
                        delta,
                        state.length,
                        state.msg_type,
                        state.stream_id,
                    )
                }
            }
        };

        if length > self.max_message_bytes {
            return Err(ChunkReadError::Protocol("RTMP message is too large"));
        }

        let already = if continues {
            previous.map(|state| state.buffer.len()).unwrap_or(0)
        } else {
            0
        };
        if already > length {
            return Err(ChunkReadError::Protocol("RTMP message length changed"));
        }
        let remaining = length - already;
        let take = remaining.min(self.chunk_size as usize);
        if buffer.len() < p + take {
            return Ok(None);
        }
        let payload_chunk = buffer[p..p + take].to_vec();
        let consumed = p + take;

        // Commit: all bytes for this chunk are present.
        let state = self.states.entry(csid).or_insert_with(|| ChunkState {
            timestamp: 0,
            delta: 0,
            length: 0,
            msg_type: 0,
            stream_id: 0,
            extended: false,
            buffer: Vec::new(),
        });
        if !continues {
            state.timestamp = timestamp;
            state.delta = delta;
            state.length = length;
            state.msg_type = msg_type;
            state.stream_id = msg_stream_id;
            state.extended = extended;
            state.buffer.clear();
        }
        state.buffer.extend_from_slice(&payload_chunk);
        self.position += consumed;

        if state.buffer.len() == state.length {
            let payload = std::mem::take(&mut state.buffer);
            return Ok(Some(ChunkMessage {
                csid,
                msg_type: state.msg_type,
                stream_id: state.stream_id,
                timestamp: state.timestamp,
                payload,
            }));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trips_small_and_multi_chunk_messages() {
        let mut writer = ChunkWriter::new();
        let mut wire = Vec::new();

        let small = b"hello".to_vec();
        writer
            .write_message(&mut wire, 3, MSG_COMMAND_AMF0, 0, 0, &small)
            .unwrap();

        let large: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        writer
            .write_message(&mut wire, 6, MSG_VIDEO, 1, 1234, &large)
            .unwrap();

        // Default chunk size 128: 1000 bytes = 7 full chunks + 104 bytes.
        let mut reader = ChunkReader::new();
        let mut cursor = Cursor::new(wire);
        let first = reader.read_next(&mut cursor).unwrap().unwrap();
        assert_eq!(first.payload, small);
        assert_eq!(first.msg_type, MSG_COMMAND_AMF0);
        assert_eq!(first.stream_id, 0);
        assert_eq!(first.timestamp, 0);

        let second = reader.read_next(&mut cursor).unwrap().unwrap();
        assert_eq!(second.payload, large);
        assert_eq!(second.csid, 6);
        assert_eq!(second.msg_type, MSG_VIDEO);
        assert_eq!(second.stream_id, 1);
        assert_eq!(second.timestamp, 1234);
    }

    #[test]
    fn round_trips_extended_timestamps() {
        let mut writer = ChunkWriter::new();
        writer.set_chunk_size(64);
        let mut wire = Vec::new();
        let payload: Vec<u8> = (0..200u32).map(|i| i as u8).collect();
        let timestamp = 0x0123_4567;
        writer
            .write_message(&mut wire, 4, MSG_AUDIO, 7, timestamp, &payload)
            .unwrap();

        let mut reader = ChunkReader::new();
        reader.set_chunk_size(64);
        let message = reader.read_next(&mut Cursor::new(wire)).unwrap().unwrap();
        assert_eq!(message.timestamp, timestamp);
        assert_eq!(message.payload, payload);
    }

    #[test]
    fn timeout_mid_message_keeps_partial_data() {
        struct ChunkedReader {
            data: Vec<u8>,
            position: usize,
            limit: usize,
        }
        impl Read for ChunkedReader {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                if self.position >= self.data.len() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "no data"));
                }
                let end = (self.position + self.limit).min(self.data.len());
                let count = (end - self.position).min(buffer.len());
                buffer[..count].copy_from_slice(&self.data[self.position..self.position + count]);
                self.position += count;
                Ok(count)
            }
        }

        let mut writer = ChunkWriter::new();
        let mut wire = Vec::new();
        let payload: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        writer
            .write_message(&mut wire, 6, MSG_VIDEO, 1, 50, &payload)
            .unwrap();

        let mut reader = ChunkReader::new();
        let mut source = ChunkedReader {
            data: wire,
            position: 0,
            limit: 17,
        };
        let mut collected = None;
        for _ in 0..100 {
            if let Some(message) = reader.read_next(&mut source).unwrap() {
                collected = Some(message);
                break;
            }
        }
        let message = collected.expect("message reassembled across timeouts");
        assert_eq!(message.payload, payload);
        assert_eq!(message.timestamp, 50);
    }

    #[test]
    fn parses_type_one_and_two_headers_with_deltas() {
        // Hand-build: type 0 message "a", then type 1 with delta 33 and length 2,
        // then type 2 with delta 10 reusing the type-1 header.
        let mut wire = Vec::new();
        wire.push(4);
        wire.extend_from_slice(&[0, 0, 10]);
        wire.extend_from_slice(&[0, 0, 1]);
        wire.push(MSG_AUDIO);
        wire.extend_from_slice(&1u32.to_le_bytes());
        wire.push(b'a');

        wire.push(0x40 | 4); // fmt 1, csid 4
        wire.extend_from_slice(&[0, 0, 33]);
        wire.extend_from_slice(&[0, 0, 2]);
        wire.push(MSG_VIDEO);
        wire.extend_from_slice(b"bc");

        wire.push(0x80 | 4); // fmt 2, csid 4
        wire.extend_from_slice(&[0, 0, 10]);
        wire.extend_from_slice(b"de");

        let mut reader = ChunkReader::new();
        let mut cursor = Cursor::new(wire);
        let first = reader.read_next(&mut cursor).unwrap().unwrap();
        assert_eq!((first.timestamp, first.payload.as_slice()), (10, &b"a"[..]));
        let second = reader.read_next(&mut cursor).unwrap().unwrap();
        assert_eq!(
            (second.timestamp, second.msg_type, second.payload.as_slice()),
            (43, MSG_VIDEO, &b"bc"[..])
        );
        let third = reader.read_next(&mut cursor).unwrap().unwrap();
        assert_eq!(
            (third.timestamp, third.payload.as_slice()),
            (53, &b"de"[..])
        );
    }
}
