//! Test-only local RTMP/RTMPS ingest server.
//!
//! The server accepts publish sessions, records every media message, and can
//! drop the connection after a set number of video messages or reject the
//! publish. It tracks the number of simultaneous publishers so tests can prove
//! that reconnects never overlap.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::amf0::{decode_all, encode_values, AmfValue};
use crate::chunk::{ChunkReader, ChunkWriter, MSG_COMMAND_AMF0};

#[derive(Clone, Debug)]
pub struct ReceivedMessage {
    pub connection: u64,
    pub msg_type: u8,
    pub timestamp: u32,
    pub payload: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct ServerOptions {
    pub reject_publish: bool,
    pub reject_connect: bool,
    pub drop_after_video_messages: Option<usize>,
    pub echo_stream_name_in_error: bool,
    pub tls: bool,
}

pub struct TestTls {
    pub server_config: Arc<ServerConfig>,
    pub ca_der: CertificateDer<'static>,
}

#[allow(deprecated)] // ring is the pinned provider; see rtmp.rs.
pub fn test_tls() -> TestTls {
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, KeyPair};

    let mut ca_params = CertificateParams::new(Vec::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "Legend Live Test CA");
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();

    let mut params = CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    params
        .distinguished_name
        .push(DnType::CommonName, "localhost");
    let key = KeyPair::generate().unwrap();
    let cert = params.signed_by(&key, &ca_cert, &ca_key).unwrap();

    let cert_der: CertificateDer<'static> = cert.der().clone();
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .unwrap();

    TestTls {
        server_config: Arc::new(config),
        ca_der: ca_cert.der().clone(),
    }
}

#[allow(deprecated)] // ring is the pinned provider; see rtmp.rs.
pub fn client_config_trusting(certificate: CertificateDer<'static>) -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(certificate).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

pub struct ServerState {
    pub messages: Mutex<Vec<ReceivedMessage>>,
    pub published_names: Mutex<Vec<String>>,
    pub connections: AtomicU64,
    pub active_publishers: AtomicUsize,
    pub max_active_publishers: AtomicUsize,
    pub closed_connections: AtomicU64,
}

impl ServerState {
    pub fn messages(&self) -> Vec<ReceivedMessage> {
        self.messages.lock().unwrap().clone()
    }

    pub fn video_messages(&self) -> Vec<ReceivedMessage> {
        self.messages()
            .into_iter()
            .filter(|message| message.msg_type == 9)
            .collect()
    }

    pub fn audio_messages(&self) -> Vec<ReceivedMessage> {
        self.messages()
            .into_iter()
            .filter(|message| message.msg_type == 8)
            .collect()
    }
}

pub struct TestServer {
    pub url: String,
    pub state: Arc<ServerState>,
    /// The test CA certificate when TLS is enabled, for client trust tests.
    pub ca_der: Option<CertificateDer<'static>>,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    workers: Arc<Mutex<Vec<JoinHandle<()>>>>,
}

impl TestServer {
    pub fn start(options: ServerOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let tls = if options.tls { Some(test_tls()) } else { None };
        let ca_der = tls.as_ref().map(|tls| tls.ca_der.clone());
        let state = Arc::new(ServerState {
            messages: Mutex::new(Vec::new()),
            published_names: Mutex::new(Vec::new()),
            connections: AtomicU64::new(0),
            active_publishers: AtomicUsize::new(0),
            max_active_publishers: AtomicUsize::new(0),
            closed_connections: AtomicU64::new(0),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let workers: Arc<Mutex<Vec<JoinHandle<()>>>> = Arc::new(Mutex::new(Vec::new()));

        let accept_state = Arc::clone(&state);
        let accept_stop = Arc::clone(&stop);
        let accept_workers = Arc::clone(&workers);
        let server_config = tls.as_ref().map(|tls| Arc::clone(&tls.server_config));
        let accept_thread = thread::spawn(move || {
            while !accept_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let connection_id =
                            accept_state.connections.fetch_add(1, Ordering::SeqCst) + 1;
                        let worker_state = Arc::clone(&accept_state);
                        let worker_options = options.clone();
                        let worker_tls = server_config.clone();
                        let handle = thread::spawn(move || {
                            handle_connection(
                                stream,
                                connection_id,
                                worker_state,
                                worker_options,
                                worker_tls,
                            );
                        });
                        accept_workers.lock().unwrap().push(handle);
                    }
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            url: format!("rtmp://127.0.0.1:{}/live/test-key", address.port()),
            state,
            ca_der,
            stop,
            accept_thread: Some(accept_thread),
            workers,
        }
    }

    pub fn tls_url(&self, host: &str) -> String {
        let port = self
            .url
            .split(':')
            .nth(2)
            .unwrap()
            .split('/')
            .next()
            .unwrap();
        format!("rtmps://{host}:{port}/live/test-key")
    }

    pub fn messages(&self) -> Vec<ReceivedMessage> {
        self.state.messages()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.accept_thread.take() {
            let _ = thread.join();
        }
        let handles: Vec<JoinHandle<()>> = self.workers.lock().unwrap().drain(..).collect();
        for handle in handles {
            let _ = handle.join();
        }
    }
}

enum ServerTransport {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ServerConnection, TcpStream>>),
}

impl Read for ServerTransport {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            ServerTransport::Plain(stream) => stream.read(buffer),
            ServerTransport::Tls(stream) => stream.read(buffer),
        }
    }
}

impl Write for ServerTransport {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            ServerTransport::Plain(stream) => stream.write(buffer),
            ServerTransport::Tls(stream) => stream.write(buffer),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            ServerTransport::Plain(stream) => stream.flush(),
            ServerTransport::Tls(stream) => stream.flush(),
        }
    }
}

fn handle_connection(
    stream: TcpStream,
    connection_id: u64,
    state: Arc<ServerState>,
    options: ServerOptions,
    tls: Option<Arc<ServerConfig>>,
) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));

    let mut transport = match tls {
        Some(config) => {
            let connection = match ServerConnection::new(config) {
                Ok(connection) => connection,
                Err(_) => return,
            };
            let mut stream = StreamOwned::new(connection, stream);
            let deadline = Instant::now() + Duration::from_secs(4);
            while stream.conn.is_handshaking() {
                if Instant::now() >= deadline {
                    return;
                }
                if let Err(error) = stream.conn.complete_io(&mut stream.sock) {
                    if error.kind() == io::ErrorKind::WouldBlock
                        || error.kind() == io::ErrorKind::TimedOut
                    {
                        continue;
                    }
                    return;
                }
            }
            ServerTransport::Tls(Box::new(stream))
        }
        None => ServerTransport::Plain(stream),
    };

    if !server_handshake(&mut transport) {
        state.closed_connections.fetch_add(1, Ordering::SeqCst);
        return;
    }

    let mut reader = ChunkReader::new();
    let mut writer = ChunkWriter::new();
    let mut published = false;
    let mut video_count = 0usize;

    loop {
        match reader.read_next(&mut transport) {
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
                    let values = match decode_all(&message.payload) {
                        Ok(values) => values,
                        Err(_) => break,
                    };
                    let name = values.first().and_then(AmfValue::as_str).unwrap_or("");
                    match name {
                        "connect" => {
                            if options.reject_connect {
                                let _ = writer.write_message(
                                    &mut transport,
                                    3,
                                    MSG_COMMAND_AMF0,
                                    0,
                                    0,
                                    &encode_values(&[
                                        AmfValue::string("_error"),
                                        AmfValue::Number(1.0),
                                        AmfValue::Null,
                                        AmfValue::object([
                                            ("level", AmfValue::string("error")),
                                            (
                                                "code",
                                                AmfValue::string("NetConnection.Connect.Rejected"),
                                            ),
                                            (
                                                "description",
                                                AmfValue::string("Connection rejected"),
                                            ),
                                        ]),
                                    ]),
                                );
                                let _ = transport.flush();
                                break;
                            }
                            let _ = writer.write_message(
                                &mut transport,
                                2,
                                5,
                                0,
                                0,
                                &2_500_000u32.to_be_bytes(),
                            );
                            let _ = writer.write_message(
                                &mut transport,
                                2,
                                1,
                                0,
                                0,
                                &4096u32.to_be_bytes(),
                            );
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
                            let _ = writer.write_message(
                                &mut transport,
                                3,
                                MSG_COMMAND_AMF0,
                                0,
                                0,
                                &payload,
                            );
                            let _ = transport.flush();
                        }
                        "createStream" => {
                            let payload = encode_values(&[
                                AmfValue::string("_result"),
                                AmfValue::Number(2.0),
                                AmfValue::Null,
                                AmfValue::Number(1.0),
                            ]);
                            let _ = writer.write_message(
                                &mut transport,
                                3,
                                MSG_COMMAND_AMF0,
                                0,
                                0,
                                &payload,
                            );
                            let _ = transport.flush();
                        }
                        "publish" => {
                            let stream_name = values
                                .get(3)
                                .and_then(AmfValue::as_str)
                                .unwrap_or("")
                                .to_string();
                            state
                                .published_names
                                .lock()
                                .unwrap()
                                .push(stream_name.clone());
                            if options.reject_publish {
                                let description = if options.echo_stream_name_in_error {
                                    format!("Bad name {stream_name}")
                                } else {
                                    "Bad name".to_string()
                                };
                                let payload = encode_values(&[
                                    AmfValue::string("onStatus"),
                                    AmfValue::Number(0.0),
                                    AmfValue::Null,
                                    AmfValue::object([
                                        ("level", AmfValue::string("error")),
                                        ("code", AmfValue::string("NetStream.Publish.BadName")),
                                        ("description", AmfValue::string(description)),
                                    ]),
                                ]);
                                let _ = writer.write_message(
                                    &mut transport,
                                    5,
                                    MSG_COMMAND_AMF0,
                                    1,
                                    0,
                                    &payload,
                                );
                                let _ = transport.flush();
                                continue;
                            }
                            let active = state.active_publishers.fetch_add(1, Ordering::SeqCst) + 1;
                            state
                                .max_active_publishers
                                .fetch_max(active, Ordering::SeqCst);
                            published = true;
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
                            let _ = writer.write_message(
                                &mut transport,
                                5,
                                MSG_COMMAND_AMF0,
                                1,
                                0,
                                &payload,
                            );
                            let _ = transport.flush();
                        }
                        "deleteStream" if published => {
                            published = false;
                            state.active_publishers.fetch_sub(1, Ordering::SeqCst);
                        }
                        _ => {}
                    }
                }
                8 | 9 => {
                    state.messages.lock().unwrap().push(ReceivedMessage {
                        connection: connection_id,
                        msg_type: message.msg_type,
                        timestamp: message.timestamp,
                        payload: message.payload.clone(),
                    });
                    if message.msg_type == 9 && connection_id == 1 {
                        video_count += 1;
                        if options
                            .drop_after_video_messages
                            .map(|limit| video_count >= limit)
                            .unwrap_or(false)
                        {
                            // Simulate a dropped connection on the first
                            // publish session only.
                            break;
                        }
                    }
                }
                _ => {}
            },
            Ok(None) => {}
            Err(_) => break,
        }
    }

    if published {
        state.active_publishers.fetch_sub(1, Ordering::SeqCst);
    }
    state.closed_connections.fetch_add(1, Ordering::SeqCst);
    let _ = transport.flush();
}

fn server_handshake(transport: &mut ServerTransport) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut c0c1 = [0u8; 1537];
    match read_exact_deadline(transport, &mut c0c1, deadline) {
        Ok(true) => {}
        _ => return false,
    }
    if c0c1[0] != 3 {
        return false;
    }
    let mut s0s1s2 = Vec::with_capacity(1 + 1536 * 2);
    s0s1s2.push(3u8);
    s0s1s2.extend_from_slice(&[0u8; 1536]);
    s0s1s2.extend_from_slice(&c0c1[1..]);
    if transport.write_all(&s0s1s2).is_err() || transport.flush().is_err() {
        return false;
    }
    let mut c2 = [0u8; 1536];
    matches!(read_exact_deadline(transport, &mut c2, deadline), Ok(true))
}

fn read_exact_deadline(
    transport: &mut ServerTransport,
    buffer: &mut [u8],
    deadline: Instant,
) -> io::Result<bool> {
    let mut filled = 0;
    while filled < buffer.len() {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        match transport.read(&mut buffer[filled..]) {
            Ok(0) => return Ok(false),
            Ok(count) => filled += count,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::destination::StreamDestination;
    use crate::flv;
    use crate::rtmp::{RtmpError, RtmpPublisher, RtmpTimeouts};
    use crate::session::{LiveConfig, LiveSession, LiveState, ReconnectPolicy};
    use crate::tap::{EncodedKind, EncodedSample, StreamTap};

    const SPS: &[u8] = &[0x67, 0x42, 0xC0, 0x1F, 0xDA, 0x01, 0x40, 0x16];
    const PPS: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];

    fn fast_timeouts() -> RtmpTimeouts {
        RtmpTimeouts {
            connect: Duration::from_millis(800),
            handshake: Duration::from_millis(800),
            response: Duration::from_millis(1200),
            write: Duration::from_millis(1200),
            poll: Duration::from_millis(2),
        }
    }

    fn sample_keyframe(pts_us: i64) -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::Video {
                data: vec![0, 0, 0, 2, 0x65, 0x88],
                keyframe: true,
            },
            pts_us,
            dts_us: pts_us,
        }
    }

    fn sample_inter(pts_us: i64) -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::Video {
                data: vec![0, 0, 0, 2, 0x41, 0x9A],
                keyframe: false,
            },
            pts_us,
            dts_us: pts_us,
        }
    }

    fn sample_config() -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::VideoConfig {
                sps: SPS.to_vec(),
                pps: PPS.to_vec(),
            },
            pts_us: 0,
            dts_us: 0,
        }
    }

    fn sample_audio_config() -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::AudioConfig {
                config: vec![0x11, 0x90],
            },
            pts_us: 0,
            dts_us: 0,
        }
    }

    fn sample_audio(pts_us: i64) -> EncodedSample {
        EncodedSample {
            kind: EncodedKind::Audio {
                data: vec![1, 2, 3],
            },
            pts_us,
            dts_us: pts_us,
        }
    }

    #[test]
    fn publishes_flv_config_and_media_over_rtmp() {
        let server = TestServer::start(ServerOptions::default());
        let destination = StreamDestination::parse(&server.url).unwrap();
        let mut publisher = RtmpPublisher::publish(&destination, fast_timeouts()).unwrap();

        let header = flv::avc_sequence_header(SPS, PPS).unwrap();
        let key = flv::avc_video_tag(&[0, 0, 0, 2, 0x65, 0x88], true, 0).unwrap();
        let inter = flv::avc_video_tag(&[0, 0, 0, 2, 0x41, 0x9A], false, 0).unwrap();
        publisher.send_video(0, &header).unwrap();
        publisher.send_video(0, &key).unwrap();
        publisher.send_video(33, &inter).unwrap();
        publisher
            .send_audio(50, &flv::aac_sequence_header(&[0x11, 0x90]))
            .unwrap();
        publisher
            .send_audio(50, &flv::aac_audio_tag(&[1, 2, 3]))
            .unwrap();
        publisher.poll().unwrap();
        publisher.close();

        let deadline = Instant::now() + Duration::from_secs(2);
        while server.state.closed_connections.load(Ordering::SeqCst) < 1
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            server.state.published_names.lock().unwrap().as_slice(),
            &["test-key".to_string()]
        );
        let videos = server.state.video_messages();
        assert_eq!(videos.len(), 3);
        assert_eq!(videos[0].payload, header);
        assert_eq!(videos[1].payload, key);
        assert_eq!(videos[2].timestamp, 33);
        let audios = server.state.audio_messages();
        assert_eq!(audios.len(), 2);
        assert_eq!(audios[1].payload, flv::aac_audio_tag(&[1, 2, 3]));
        assert_eq!(audios[1].timestamp, 50);
        assert_eq!(server.state.max_active_publishers.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn rejected_publish_is_terminal_and_redacts_the_stream_key() {
        let server = TestServer::start(ServerOptions {
            reject_publish: true,
            echo_stream_name_in_error: true,
            ..ServerOptions::default()
        });
        let destination = StreamDestination::parse(&server.url).unwrap();
        let error = RtmpPublisher::publish(&destination, fast_timeouts()).unwrap_err();
        assert!(error.is_terminal(), "{error:?}");
        match &error {
            RtmpError::Rejected { code, .. } => assert_eq!(code, "NetStream.Publish.BadName"),
            other => panic!("unexpected error: {other:?}"),
        }
        let text = error.to_string();
        assert!(!text.contains("test-key"), "{text}");
        assert!(text.contains("***"), "{text}");
        assert!(text.contains("BadName"));
    }

    #[test]
    fn rejected_connect_is_terminal() {
        let server = TestServer::start(ServerOptions {
            reject_connect: true,
            ..ServerOptions::default()
        });
        let destination = StreamDestination::parse(&server.url).unwrap();
        let error = RtmpPublisher::publish(&destination, fast_timeouts()).unwrap_err();
        assert!(error.is_terminal(), "{error:?}");
        assert!(matches!(error, RtmpError::Rejected { .. }));
    }

    #[test]
    fn rtmps_rejects_an_untrusted_certificate() {
        let server = TestServer::start(ServerOptions {
            tls: true,
            ..ServerOptions::default()
        });
        let destination = StreamDestination::parse(&server.tls_url("localhost")).unwrap();
        let error = RtmpPublisher::publish(&destination, fast_timeouts()).unwrap_err();
        assert!(
            matches!(error, RtmpError::TlsCertificate(_)),
            "expected certificate rejection, got {error:?}"
        );
        assert!(error.is_terminal());
        assert!(!error.to_string().contains("test-key"));
    }

    #[test]
    fn rtmps_publishes_with_a_verified_certificate_and_rejects_a_wrong_host() {
        let server = TestServer::start(ServerOptions {
            tls: true,
            ..ServerOptions::default()
        });
        let trusted = client_config_trusting(server.ca_der.clone().unwrap());

        // Certificate is valid for "localhost" only; 127.0.0.1 must fail.
        let wrong_host = StreamDestination::parse(&server.tls_url("127.0.0.1")).unwrap();
        let error = RtmpPublisher::publish_with_tls_config(
            &wrong_host,
            fast_timeouts(),
            Some(Arc::clone(&trusted)),
        )
        .unwrap_err();
        assert!(
            matches!(error, RtmpError::TlsCertificate(_)),
            "expected hostname/certificate rejection, got {error:?}"
        );

        let destination = StreamDestination::parse(&server.tls_url("localhost")).unwrap();
        let mut publisher =
            RtmpPublisher::publish_with_tls_config(&destination, fast_timeouts(), Some(trusted))
                .unwrap();
        let header = flv::avc_sequence_header(SPS, PPS).unwrap();
        let key = flv::avc_video_tag(&[0, 0, 0, 2, 0x65, 0x88], true, 0).unwrap();
        publisher.send_video(0, &header).unwrap();
        publisher.send_video(0, &key).unwrap();
        publisher.poll().unwrap();
        publisher.close();

        let deadline = Instant::now() + Duration::from_secs(2);
        while server.state.video_messages().len() < 2 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        let videos = server.state.video_messages();
        assert_eq!(videos.len(), 2);
        assert_eq!(videos[0].payload, header);
        assert_eq!(videos[1].payload, key);
    }

    fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        condition()
    }

    fn fast_policy() -> ReconnectPolicy {
        ReconnectPolicy {
            base_delay: Duration::from_millis(40),
            max_delay: Duration::from_millis(120),
            factor: 2.0,
            jitter: 0.0,
            max_attempts: 5,
            after_publish_delay: Duration::from_millis(0),
        }
    }

    fn session_for(
        destination: &StreamDestination,
        policy: ReconnectPolicy,
    ) -> (LiveSession, Arc<StreamTap>, Arc<AtomicU64>) {
        let (tap, frames) = StreamTap::channel(128);
        let mut config = LiveConfig::new(destination.clone());
        config.reconnect = policy;
        config.timeouts = fast_timeouts();
        let requests = Arc::new(AtomicU64::new(0));
        let requests_for_session = Arc::clone(&requests);
        let session = LiveSession::start(
            config,
            Arc::clone(&tap),
            frames,
            Box::new(move || {
                requests_for_session.fetch_add(1, Ordering::SeqCst);
            }),
        );
        (session, tap, requests)
    }

    #[test]
    fn session_reconnects_without_a_duplicate_publisher_and_resumes_at_a_keyframe() {
        let server = TestServer::start(ServerOptions {
            drop_after_video_messages: Some(2),
            ..ServerOptions::default()
        });
        let destination = StreamDestination::parse(&server.url).unwrap();
        let (mut session, tap, keyframe_requests) = session_for(&destination, fast_policy());

        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Publishing
        }));

        tap.submit(sample_config());
        tap.submit(sample_keyframe(0));
        tap.submit(sample_inter(33_000));

        // The server drops the first connection after two video messages.
        assert!(wait_until(Duration::from_secs(4), || {
            let status = session.status();
            status.reconnects >= 1
                && status.state == LiveState::Publishing
                && status.connections >= 2
        }));

        tap.submit(sample_keyframe(200_000));
        tap.submit(sample_inter(233_000));
        assert!(wait_until(Duration::from_secs(3), || {
            server.state.video_messages().len() >= 4
        }));

        let status = session.status();
        assert_eq!(status.state, LiveState::Publishing);
        assert!(keyframe_requests.load(Ordering::SeqCst) >= 2);
        assert_eq!(server.state.max_active_publishers.load(Ordering::SeqCst), 1);
        assert!(server.state.connections.load(Ordering::SeqCst) >= 2);

        let header = flv::avc_sequence_header(SPS, PPS).unwrap();
        let key_one = flv::avc_video_tag(&[0, 0, 0, 2, 0x65, 0x88], true, 0).unwrap();
        let videos = server.state.video_messages();
        let first_connection: Vec<&ReceivedMessage> = videos
            .iter()
            .filter(|message| message.connection == 1)
            .collect();
        assert_eq!(first_connection.len(), 2);
        assert_eq!(first_connection[0].payload, header);
        assert_eq!(first_connection[1].payload, key_one);

        let second_connection: Vec<&ReceivedMessage> = videos
            .iter()
            .filter(|message| message.connection == 2)
            .collect();
        assert!(second_connection.len() >= 2);
        assert_eq!(
            second_connection[0].payload, header,
            "new connection starts with codec config"
        );
        assert_eq!(
            second_connection[1].payload, key_one,
            "media resumes with a keyframe"
        );
        assert_eq!(
            second_connection[1].timestamp, 0,
            "timestamps restart per publish session"
        );
        assert!(second_connection[0].timestamp <= second_connection[1].timestamp);

        let frames_before_stop = session.status().frames_sent;
        assert!(frames_before_stop >= 3);

        session.stop();
        assert_eq!(session.status().state, LiveState::Stopped);
        session.stop();
        assert_eq!(session.status().state, LiveState::Stopped);
    }

    #[test]
    fn session_publishes_aac_audio_after_the_sequence_header() {
        let server = TestServer::start(ServerOptions::default());
        let destination = StreamDestination::parse(&server.url).unwrap();
        let (mut session, tap, _requests) = session_for(&destination, fast_policy());
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Publishing
        }));
        tap.submit(sample_config());
        tap.submit(sample_audio_config());
        tap.submit(sample_keyframe(0));
        tap.submit(sample_audio(0));
        tap.submit(sample_audio(21_333));
        tap.submit(sample_audio(42_667));
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().audio_frames_sent >= 3
        }));
        assert!(wait_until(Duration::from_secs(3), || {
            server.state.audio_messages().len() >= 4
        }));

        let audios = server.state.audio_messages();
        assert_eq!(audios.len(), 4, "sequence header plus three AAC frames");
        assert_eq!(audios[0].payload, flv::aac_sequence_header(&[0x11, 0x90]));
        let expected = flv::aac_audio_tag(&[1, 2, 3]);
        for message in &audios[1..] {
            assert_eq!(message.payload, expected);
        }
        let timestamps: Vec<u32> = audios[1..]
            .iter()
            .map(|message| message.timestamp)
            .collect();
        assert_eq!(timestamps, vec![0, 21, 42]);
        assert_eq!(session.status().audio_frames_sent, 3);
        assert_eq!(server.state.max_active_publishers.load(Ordering::SeqCst), 1);
        session.stop();
    }

    #[test]
    fn session_resends_audio_config_after_reconnect() {
        let server = TestServer::start(ServerOptions {
            drop_after_video_messages: Some(2),
            ..ServerOptions::default()
        });
        let destination = StreamDestination::parse(&server.url).unwrap();
        let (mut session, tap, _requests) = session_for(&destination, fast_policy());
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Publishing
        }));
        tap.submit(sample_config());
        tap.submit(sample_audio_config());
        tap.submit(sample_keyframe(0));
        // The server drops the first connection after the config and keyframe.
        assert!(wait_until(Duration::from_secs(4), || {
            let status = session.status();
            status.reconnects >= 1
                && status.connections >= 2
                && status.state == LiveState::Publishing
        }));
        let before = session.status().audio_frames_sent;
        tap.submit(sample_keyframe(300_000));
        tap.submit(sample_audio(300_000));
        tap.submit(sample_audio(321_333));
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().audio_frames_sent >= before + 2
        }));

        assert!(wait_until(Duration::from_secs(3), || {
            server
                .state
                .audio_messages()
                .iter()
                .filter(|message| message.connection == 2)
                .count()
                >= 3
        }));
        let audios = server.state.audio_messages();
        let second: Vec<&ReceivedMessage> = audios
            .iter()
            .filter(|message| message.connection == 2)
            .collect();
        assert_eq!(second.len(), 3, "sequence header plus two AAC headers");
        assert_eq!(
            second[0].payload,
            flv::aac_sequence_header(&[0x11, 0x90]),
            "audio config precedes audio on a new connection"
        );
        let expected = flv::aac_audio_tag(&[1, 2, 3]);
        assert_eq!(second[1].payload, expected);
        assert_eq!(second[2].payload, expected);
        assert_eq!(second[1].timestamp, 0, "timestamps restart per session");
        assert_eq!(second[2].timestamp, 21);
        assert_eq!(server.state.max_active_publishers.load(Ordering::SeqCst), 1);
        session.stop();
    }

    #[test]
    fn session_fails_without_retrying_a_rejected_stream_key() {
        let server = TestServer::start(ServerOptions {
            reject_publish: true,
            echo_stream_name_in_error: true,
            ..ServerOptions::default()
        });
        let destination = StreamDestination::parse(&server.url).unwrap();
        let (mut session, tap, keyframe_requests) = session_for(&destination, fast_policy());

        tap.submit(sample_config());
        tap.submit(sample_keyframe(0));
        tap.submit(sample_inter(33_000));

        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Failed
        }));
        let status = session.status();
        assert_eq!(status.connections, 0);
        assert_eq!(status.reconnects, 0);
        let error = status.last_error.clone().unwrap_or_default();
        assert!(error.contains("BadName"), "{error}");
        assert!(!error.contains("test-key"), "{error}");
        assert!(server.messages().is_empty());
        assert_eq!(server.state.connections.load(Ordering::SeqCst), 1);
        assert_eq!(keyframe_requests.load(Ordering::SeqCst), 0);

        session.stop();
        assert_eq!(session.status().state, LiveState::Failed);
    }

    #[test]
    fn session_gives_up_after_the_retry_budget() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let destination =
            StreamDestination::parse(&format!("rtmp://127.0.0.1:{port}/live/test-key")).unwrap();
        let policy = ReconnectPolicy {
            base_delay: Duration::from_millis(15),
            max_delay: Duration::from_millis(30),
            factor: 2.0,
            jitter: 0.0,
            max_attempts: 2,
            after_publish_delay: Duration::from_millis(0),
        };
        let (mut session, _tap, _requests) = session_for(&destination, policy);
        assert!(wait_until(Duration::from_secs(5), || {
            session.status().state == LiveState::Failed
        }));
        let status = session.status();
        let message = status.message.clone().unwrap_or_default();
        assert!(message.contains("3 attempts"), "{message}");
        assert!(status.last_error.is_some());
        assert!(!message.contains("test-key"), "{message}");
        session.stop();
    }

    #[test]
    fn probe_reaches_the_server_without_publishing() {
        let server = TestServer::start(ServerOptions::default());
        let destination = StreamDestination::parse(&server.url).unwrap();
        crate::probe_destination(&destination, RtmpTimeouts::default()).unwrap();
        assert!(wait_until(Duration::from_secs(2), || {
            server.state.connections.load(Ordering::SeqCst) >= 1
        }));
        assert!(server.messages().is_empty(), "probe must not publish media");
        assert!(
            server.state.published_names.lock().unwrap().is_empty(),
            "probe must not send the stream key"
        );
    }

    #[test]
    fn probe_reports_a_closed_port_without_leaking_the_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let destination =
            StreamDestination::parse(&format!("rtmp://127.0.0.1:{port}/live/test-key")).unwrap();
        let timeouts = RtmpTimeouts {
            connect: Duration::from_millis(250),
            ..RtmpTimeouts::default()
        };
        let error = crate::probe_destination(&destination, timeouts).unwrap_err();
        let message = format!("{error} {error:?}");
        assert!(!message.contains("test-key"), "{message}");
    }

    #[test]
    fn session_without_reconnect_fails_after_one_attempt() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let destination =
            StreamDestination::parse(&format!("rtmp://127.0.0.1:{port}/live/test-key")).unwrap();
        let policy = ReconnectPolicy {
            base_delay: Duration::from_millis(10),
            max_delay: Duration::from_millis(10),
            factor: 1.0,
            jitter: 0.0,
            max_attempts: 0,
            after_publish_delay: Duration::from_millis(0),
        };
        let (mut session, _tap, _requests) = session_for(&destination, policy);
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Failed
        }));
        let status = session.status();
        let message = status.message.clone().unwrap_or_default();
        assert!(message.starts_with("Could not connect."), "{message}");
        assert!(!message.contains("attempts"), "{message}");
        assert_eq!(status.connections, 0);
        session.stop();
    }

    #[test]
    fn session_stops_cleanly_while_connected() {
        let server = TestServer::start(ServerOptions::default());
        let destination = StreamDestination::parse(&server.url).unwrap();
        let (mut session, tap, _requests) = session_for(&destination, fast_policy());
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Publishing
        }));
        tap.submit(sample_config());
        tap.submit(sample_keyframe(0));
        assert!(wait_until(Duration::from_secs(2), || {
            session.status().frames_sent >= 1
        }));
        session.stop();
        let status = session.status();
        assert_eq!(status.state, LiveState::Stopped);
        assert!(status.bytes_sent > 0);
        assert!(wait_until(Duration::from_secs(2), || {
            server.state.active_publishers.load(Ordering::SeqCst) == 0
        }));
    }

    #[test]
    fn session_keeps_video_timestamps_strictly_increasing() {
        let server = TestServer::start(ServerOptions::default());
        let destination = StreamDestination::parse(&server.url).unwrap();
        let (mut session, tap, _requests) = session_for(&destination, fast_policy());
        assert!(wait_until(Duration::from_secs(3), || {
            session.status().state == LiveState::Publishing
        }));
        tap.submit(sample_config());
        tap.submit(sample_keyframe(0));
        // Sub-millisecond spacing would map to the same millisecond.
        tap.submit(sample_inter(300));
        tap.submit(sample_inter(600));
        tap.submit(sample_inter(900));
        assert!(wait_until(Duration::from_secs(2), || {
            session.status().frames_sent >= 4
        }));
        assert!(wait_until(Duration::from_secs(2), || {
            server
                .state
                .video_messages()
                .iter()
                .filter(|message| message.payload.get(1) == Some(&1))
                .count()
                >= 4
        }));

        let frame_timestamps: Vec<u32> = server
            .state
            .video_messages()
            .into_iter()
            .filter(|message| message.payload.get(1) == Some(&1))
            .map(|message| message.timestamp)
            .collect();
        assert_eq!(frame_timestamps.len(), 4);
        for pair in frame_timestamps.windows(2) {
            assert!(
                pair[1] > pair[0],
                "timestamps must increase: {frame_timestamps:?}"
            );
        }
        session.stop();
    }
}
