//! Local RTMP ingest server for testing Legend Live.
//!
//! Accepts RTMP publish sessions and saves the received media to one FLV
//! file. `--drop-first-after-video N` closes the first publish connection
//! after N video tags so reconnect behavior can be tested end to end. The
//! process exits when the publisher sends `deleteStream` or the timeout
//! expires. This is a test tool, not a production server. Plain RTMP only.
//!
//! Usage: cargo run -p legend-live --example rtmp_ingest -- \
//!          --port 19350 --out /tmp/legend-ingest.flv --seconds 30

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

use legend_live::amf0::{decode_all, encode_values, AmfValue};
use legend_live::chunk::{ChunkReader, ChunkWriter, MSG_COMMAND_AMF0};

struct Options {
    port: u16,
    out: String,
    seconds: u64,
    drop_first_after_video: Option<usize>,
}

#[derive(Default)]
struct Counters {
    video_tags: u64,
    keyframes: u64,
    audio_tags: u64,
    sequence_headers: u64,
}

struct ConnectionResult {
    counters: Counters,
    delete_requested: bool,
}

fn main() -> io::Result<()> {
    let options = parse_options();
    let listener = TcpListener::bind(("127.0.0.1", options.port))?;
    let address = listener.local_addr()?;
    println!("ingest: ready on rtmp://{address}/live/<key>");
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(options.seconds);

    let mut file = BufWriter::new(File::create(&options.out)?);
    file.write_all(&[
        b'F', b'L', b'V', 0x01, 0x01, 0x00, 0x00, 0x00, 0x09, 0, 0, 0, 0,
    ])?;

    let mut totals = Counters::default();
    let mut connection_index = 0usize;
    let mut saw_publish = false;

    loop {
        let stream = match accept_until(&listener, deadline) {
            Some(stream) => stream,
            None => {
                eprintln!(
                    "ingest: timed out (published={saw_publish}); wrote {} video tags, {} keyframes, {} audio tags to {}",
                    totals.video_tags, totals.keyframes, totals.audio_tags, options.out
                );
                file.flush()?;
                std::process::exit(if saw_publish { 0 } else { 1 });
            }
        };
        connection_index += 1;
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_millis(200)))?;
        stream.set_write_timeout(Some(Duration::from_secs(4)))?;

        let drop_after = if connection_index == 1 {
            options.drop_first_after_video
        } else {
            None
        };
        let result = match serve_connection(stream, &mut file, deadline, drop_after) {
            Ok(result) => result,
            Err(error) => {
                eprintln!("ingest: connection {connection_index} failed: {error}");
                ConnectionResult {
                    counters: Counters::default(),
                    delete_requested: false,
                }
            }
        };
        if result.counters.video_tags > 0 {
            saw_publish = true;
        }
        totals.video_tags += result.counters.video_tags;
        totals.keyframes += result.counters.keyframes;
        totals.audio_tags += result.counters.audio_tags;
        totals.sequence_headers += result.counters.sequence_headers;
        if result.delete_requested {
            break;
        }
        if connection_index >= 8 {
            eprintln!("ingest: too many connections; stopping");
            break;
        }
    }

    file.flush()?;
    println!(
        "ingest: wrote {} video tags ({} keyframes, {} sequence headers), {} audio tags across {} connections to {}",
        totals.video_tags,
        totals.keyframes,
        totals.sequence_headers,
        totals.audio_tags,
        connection_index,
        options.out
    );
    Ok(())
}

fn parse_options() -> Options {
    let mut options = Options {
        port: 19350,
        out: String::from("/tmp/legend-ingest.flv"),
        seconds: 30,
        drop_first_after_video: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--port" => {
                options.port = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(options.port);
            }
            "--out" => {
                options.out = args.next().unwrap_or(options.out);
            }
            "--seconds" => {
                options.seconds = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(options.seconds);
            }
            "--drop-first-after-video" => {
                options.drop_first_after_video = args.next().and_then(|value| value.parse().ok());
            }
            other => {
                eprintln!("ingest: unknown option {other}");
                std::process::exit(2);
            }
        }
    }
    options
}

fn accept_until(listener: &TcpListener, deadline: Instant) -> Option<TcpStream> {
    loop {
        if Instant::now() >= deadline {
            return None;
        }
        match listener.accept() {
            Ok((stream, _)) => return Some(stream),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
}

fn serve_connection(
    mut stream: TcpStream,
    file: &mut BufWriter<File>,
    deadline: Instant,
    drop_after_video: Option<usize>,
) -> io::Result<ConnectionResult> {
    let mut counters = Counters::default();
    let mut reader = ChunkReader::new();
    let mut writer = ChunkWriter::new();
    if !handshake(&mut stream, deadline) {
        return Ok(ConnectionResult {
            counters,
            delete_requested: false,
        });
    }
    println!("ingest: handshake complete");

    let mut published = false;
    let mut connection_video_tags = 0usize;

    loop {
        if Instant::now() >= deadline {
            return Ok(ConnectionResult {
                counters,
                delete_requested: false,
            });
        }
        match reader.read_next(&mut stream) {
            Ok(Some(message)) => match message.msg_type {
                1 if message.payload.len() >= 4 => {
                    let size = u32::from_be_bytes([
                        message.payload[0],
                        message.payload[1],
                        message.payload[2],
                        message.payload[3],
                    ]) & 0x7FFF_FFFF;
                    if size > 0 {
                        reader.set_chunk_size(size);
                    }
                }
                MSG_COMMAND_AMF0 => {
                    let Ok(values) = decode_all(&message.payload) else {
                        eprintln!("ingest: unreadable AMF command");
                        return Ok(ConnectionResult {
                            counters,
                            delete_requested: false,
                        });
                    };
                    let name = values.first().and_then(AmfValue::as_str).unwrap_or("");
                    match name {
                        "connect" => {
                            reply(
                                &mut writer,
                                &mut stream,
                                2,
                                5,
                                0,
                                &2_500_000u32.to_be_bytes(),
                            )?;
                            reply(&mut writer, &mut stream, 2, 1, 0, &4096u32.to_be_bytes())?;
                            writer.set_chunk_size(4096);
                            let payload = encode_values(&[
                                AmfValue::string("_result"),
                                AmfValue::Number(1.0),
                                AmfValue::object([
                                    ("fmsVer", AmfValue::string("FMS/3,0,1,123")),
                                    ("capabilities", AmfValue::Number(31.0)),
                                ]),
                                AmfValue::object([
                                    ("level", AmfValue::string("status")),
                                    ("code", AmfValue::string("NetConnection.Connect.Success")),
                                    ("description", AmfValue::string("Connection succeeded.")),
                                    ("objectEncoding", AmfValue::Number(0.0)),
                                ]),
                            ]);
                            reply(&mut writer, &mut stream, 3, MSG_COMMAND_AMF0, 0, &payload)?;
                        }
                        "createStream" => {
                            let payload = encode_values(&[
                                AmfValue::string("_result"),
                                AmfValue::Number(2.0),
                                AmfValue::Null,
                                AmfValue::Number(1.0),
                            ]);
                            reply(&mut writer, &mut stream, 3, MSG_COMMAND_AMF0, 0, &payload)?;
                        }
                        "publish" => {
                            println!("ingest: publish started (stream key hidden)");
                            let payload = encode_values(&[
                                AmfValue::string("onStatus"),
                                AmfValue::Number(0.0),
                                AmfValue::Null,
                                AmfValue::object([
                                    ("level", AmfValue::string("status")),
                                    ("code", AmfValue::string("NetStream.Publish.Start")),
                                    ("description", AmfValue::string("Publishing")),
                                ]),
                            ]);
                            reply(&mut writer, &mut stream, 5, MSG_COMMAND_AMF0, 1, &payload)?;
                            published = true;
                        }
                        "deleteStream" => {
                            return Ok(ConnectionResult {
                                counters,
                                delete_requested: true,
                            });
                        }
                        _ => {}
                    }
                }
                8 | 9 => {
                    if !published {
                        continue;
                    }
                    let tag_type = message.msg_type;
                    let length = message.payload.len() as u32;
                    file.write_all(&[tag_type])?;
                    file.write_all(&length.to_be_bytes()[1..])?;
                    file.write_all(&message.timestamp.to_be_bytes()[1..])?;
                    file.write_all(&[0u8])?;
                    file.write_all(&[0, 0, 0])?;
                    file.write_all(&message.payload)?;
                    file.write_all(&(11 + length).to_be_bytes())?;
                    if tag_type == 9 {
                        counters.video_tags += 1;
                        let sequence_header = message.payload.get(1) == Some(&0);
                        if sequence_header {
                            counters.sequence_headers += 1;
                        } else if message
                            .payload
                            .first()
                            .map(|b| (b >> 4) == 1)
                            .unwrap_or(false)
                        {
                            counters.keyframes += 1;
                        }
                        connection_video_tags += 1;
                        if drop_after_video
                            .map(|limit| connection_video_tags >= limit)
                            .unwrap_or(false)
                        {
                            println!(
                                "ingest: dropping connection after {connection_video_tags} video tags"
                            );
                            file.flush()?;
                            return Ok(ConnectionResult {
                                counters,
                                delete_requested: false,
                            });
                        }
                    } else {
                        counters.audio_tags += 1;
                    }
                }
                _ => {}
            },
            Ok(None) => {}
            Err(error) => {
                eprintln!("ingest: connection ended: {error:?}");
                return Ok(ConnectionResult {
                    counters,
                    delete_requested: false,
                });
            }
        }
    }
}

fn reply(
    writer: &mut ChunkWriter,
    stream: &mut TcpStream,
    csid: u32,
    msg_type: u8,
    stream_id: u32,
    payload: &[u8],
) -> io::Result<()> {
    writer.write_message(stream, csid, msg_type, stream_id, 0, payload)?;
    stream.flush()
}

fn handshake(stream: &mut TcpStream, deadline: Instant) -> bool {
    let mut c0c1 = [0u8; 1537];
    if !read_exact(stream, &mut c0c1, deadline) || c0c1[0] != 3 {
        return false;
    }
    let mut response = Vec::with_capacity(1 + 1536 * 2);
    response.push(3);
    response.extend_from_slice(&[0u8; 1536]);
    response.extend_from_slice(&c0c1[1..]);
    if stream.write_all(&response).is_err() || stream.flush().is_err() {
        return false;
    }
    let mut c2 = [0u8; 1536];
    read_exact(stream, &mut c2, deadline)
}

fn read_exact(stream: &mut TcpStream, buffer: &mut [u8], deadline: Instant) -> bool {
    let mut filled = 0;
    while filled < buffer.len() {
        if Instant::now() >= deadline {
            return false;
        }
        match stream.read(&mut buffer[filled..]) {
            Ok(0) => return false,
            Ok(count) => filled += count,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => return false,
        }
    }
    true
}
