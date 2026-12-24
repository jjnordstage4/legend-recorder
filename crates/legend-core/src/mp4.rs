//! Minimal ISO base media (MP4) inspection.
//!
//! This exists so the test suite and CI can verify a finished recording
//! without depending on ffprobe: the movie duration, the video dimensions and
//! codec, and every audio track's format. It intentionally parses only the
//! boxes Legend needs; it is not a general-purpose media demuxer.

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum Mp4Error {
    #[error("the file is too short to contain an MP4 box")]
    TooShort,
    #[error("not an MP4: the required 'ftyp' box is missing")]
    NotMp4,
    #[error("not an MP4: the movie ('moov') box is missing")]
    MissingMovie,
    #[error("the movie header ('mvhd') is missing or malformed")]
    MissingMovieHeader,
    #[error("malformed MP4: the '{kind}' box is smaller than its header")]
    InvalidBox { kind: String },
    #[error("malformed MP4: the '{kind}' box extends past the end of the file")]
    TruncatedBox { kind: String },
    #[error("malformed MP4: {0}")]
    Invalid(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VideoTrack {
    pub codec: String,
    pub width: u32,
    pub height: u32,
    /// Encoded video frames (access units) declared by the track's `stts`.
    pub frame_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioTrack {
    pub codec: String,
    pub channels: u16,
    pub sample_rate: u32,
    /// Encoded audio packets (access units) declared by the track's `stts`.
    pub packet_count: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mp4Info {
    pub duration_ms: u64,
    pub video: Option<VideoTrack>,
    pub audio: Vec<AudioTrack>,
}

/// Parse the box structure of an MP4 held in memory.
pub fn inspect(data: &[u8]) -> Result<Mp4Info, Mp4Error> {
    let top_level = read_boxes(data)?;
    if top_level.is_empty() {
        return Err(Mp4Error::TooShort);
    }
    if !top_level.iter().any(|item| &item.kind == b"ftyp") {
        return Err(Mp4Error::NotMp4);
    }

    let movie = top_level
        .iter()
        .find(|item| &item.kind == b"moov")
        .ok_or(Mp4Error::MissingMovie)?;
    let movie_boxes = read_boxes(movie.payload)?;
    let movie_header = movie_boxes
        .iter()
        .find(|item| &item.kind == b"mvhd")
        .ok_or(Mp4Error::MissingMovieHeader)?;
    let duration_ms = parse_movie_header(movie_header.payload)?;

    let mut video = None;
    let mut audio = Vec::new();

    for track_box in movie_boxes.iter().filter(|item| &item.kind == b"trak") {
        let Some(track) = parse_track(track_box.payload)? else {
            continue;
        };
        match track.entry {
            Some(SampleEntry::Video {
                codec,
                width,
                height,
            }) => {
                if video.is_none() {
                    let (width, height) = if width > 0 && height > 0 {
                        (width, height)
                    } else {
                        (track.tkhd_width, track.tkhd_height)
                    };
                    video = Some(VideoTrack {
                        codec,
                        width,
                        height,
                        frame_count: track.sample_count,
                    });
                }
            }
            Some(SampleEntry::Audio {
                codec,
                channels,
                sample_rate,
            }) => audio.push(AudioTrack {
                codec,
                channels,
                sample_rate,
                packet_count: track.sample_count,
            }),
            None => {}
        }
    }

    Ok(Mp4Info {
        duration_ms,
        video,
        audio,
    })
}

struct RawBox<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
}

/// Read a flat sequence of boxes. A box size of zero means "to the end of the
/// enclosing data"; a size of one means the real size follows as a 64-bit
/// integer. Trailing zero padding is tolerated.
fn read_boxes(data: &[u8]) -> Result<Vec<RawBox<'_>>, Mp4Error> {
    let mut boxes = Vec::new();
    let mut offset = 0usize;

    while offset < data.len() {
        let remaining = data.len() - offset;
        if remaining < 8 {
            if data[offset..].iter().all(|byte| *byte == 0) {
                break;
            }
            return Err(Mp4Error::TruncatedBox {
                kind: "box header".into(),
            });
        }

        let declared_size = read_u32(data, offset)?;
        let kind: [u8; 4] = data[offset + 4..offset + 8]
            .try_into()
            .map_err(|_| Mp4Error::Invalid("a box type could not be read"))?;

        let (header_size, box_size) = match declared_size {
            0 => (8usize, remaining),
            1 => {
                let size = read_u64(data, offset + 8)?;
                let size = usize::try_from(size)
                    .map_err(|_| Mp4Error::Invalid("a 64-bit box size is too large"))?;
                (16usize, size)
            }
            size => (8usize, size as usize),
        };

        if box_size < header_size {
            return Err(Mp4Error::InvalidBox {
                kind: type_label(&kind),
            });
        }
        if box_size > remaining {
            return Err(Mp4Error::TruncatedBox {
                kind: type_label(&kind),
            });
        }

        boxes.push(RawBox {
            kind,
            payload: &data[offset + header_size..offset + box_size],
        });
        offset += box_size;
    }

    Ok(boxes)
}

fn parse_movie_header(payload: &[u8]) -> Result<u64, Mp4Error> {
    let version = *payload.first().ok_or(Mp4Error::MissingMovieHeader)?;
    let (timescale, duration) = match version {
        0 => (read_u32(payload, 12)?, read_u32(payload, 16)? as u64),
        1 => (read_u32(payload, 20)?, read_u64(payload, 24)?),
        _ => return Err(Mp4Error::MissingMovieHeader),
    };
    if timescale == 0 {
        return Err(Mp4Error::Invalid("the movie timescale is zero"));
    }

    let duration_ms = u128::from(duration) * 1_000 / u128::from(timescale);
    Ok(u64::try_from(duration_ms).unwrap_or(u64::MAX))
}

struct ParsedTrack {
    tkhd_width: u32,
    tkhd_height: u32,
    entry: Option<SampleEntry>,
    sample_count: u64,
}

enum SampleEntry {
    Video {
        codec: String,
        width: u32,
        height: u32,
    },
    Audio {
        codec: String,
        channels: u16,
        sample_rate: u32,
    },
}

fn parse_track(payload: &[u8]) -> Result<Option<ParsedTrack>, Mp4Error> {
    let track_boxes = read_boxes(payload)?;

    let tkhd = track_boxes.iter().find(|item| &item.kind == b"tkhd");
    let (tkhd_width, tkhd_height) = match tkhd {
        Some(tkhd) => parse_track_header(tkhd.payload)?,
        None => (0, 0),
    };

    let Some(media) = track_boxes.iter().find(|item| &item.kind == b"mdia") else {
        return Ok(None);
    };
    let media_boxes = read_boxes(media.payload)?;

    let handler = media_boxes
        .iter()
        .find(|item| &item.kind == b"hdlr")
        .map(|item| parse_handler(item.payload))
        .transpose()?;

    let mut entry = None;
    let mut sample_count = 0;

    if let Some(minf) = media_boxes.iter().find(|item| &item.kind == b"minf") {
        let minf_boxes = read_boxes(minf.payload)?;
        if let Some(stbl) = minf_boxes.iter().find(|item| &item.kind == b"stbl") {
            let stbl_boxes = read_boxes(stbl.payload)?;
            if let Some(stsd) = stbl_boxes.iter().find(|item| &item.kind == b"stsd") {
                entry = parse_sample_description(stsd.payload, handler)?;
            }
            if let Some(stts) = stbl_boxes.iter().find(|item| &item.kind == b"stts") {
                sample_count = parse_time_to_sample(stts.payload)?;
            }
        }
    }

    Ok(Some(ParsedTrack {
        tkhd_width,
        tkhd_height,
        entry,
        sample_count,
    }))
}

fn parse_handler(payload: &[u8]) -> Result<[u8; 4], Mp4Error> {
    let handler = payload
        .get(8..12)
        .ok_or(Mp4Error::Invalid("the handler box is too small"))?;
    handler
        .try_into()
        .map_err(|_| Mp4Error::Invalid("the handler type could not be read"))
}

fn parse_track_header(payload: &[u8]) -> Result<(u32, u32), Mp4Error> {
    let length = payload.len();
    if length < 8 {
        return Err(Mp4Error::Invalid("the track header is too small"));
    }
    // Width and height are the last two 16.16 fixed-point fields.
    let width = read_u32(payload, length - 8)? >> 16;
    let height = read_u32(payload, length - 4)? >> 16;
    Ok((width, height))
}

fn parse_sample_description(
    payload: &[u8],
    handler: Option<[u8; 4]>,
) -> Result<Option<SampleEntry>, Mp4Error> {
    let entry_count = read_u32(payload, 4)?;
    if entry_count == 0 {
        return Ok(None);
    }
    let entries = read_boxes(
        payload
            .get(8..)
            .ok_or(Mp4Error::Invalid("the sample description is too small"))?,
    )?;
    let Some(entry) = entries.first() else {
        return Ok(None);
    };

    match handler {
        Some(handler) if &handler == b"vide" => parse_video_entry(entry).map(Some),
        Some(handler) if &handler == b"soun" => parse_audio_entry(entry).map(Some),
        _ => {
            if is_video_codec(&entry.kind) {
                parse_video_entry(entry).map(Some)
            } else if is_audio_codec(&entry.kind) {
                parse_audio_entry(entry).map(Some)
            } else {
                Ok(None)
            }
        }
    }
}

fn parse_video_entry(entry: &RawBox<'_>) -> Result<SampleEntry, Mp4Error> {
    if entry.payload.len() < 28 {
        return Err(Mp4Error::Invalid("a video sample entry is too small"));
    }
    Ok(SampleEntry::Video {
        codec: video_codec(&entry.kind),
        width: u32::from(read_u16(entry.payload, 24)?),
        height: u32::from(read_u16(entry.payload, 26)?),
    })
}

fn parse_audio_entry(entry: &RawBox<'_>) -> Result<SampleEntry, Mp4Error> {
    if entry.payload.len() < 28 {
        return Err(Mp4Error::Invalid("an audio sample entry is too small"));
    }
    Ok(SampleEntry::Audio {
        codec: audio_codec(&entry.kind),
        channels: read_u16(entry.payload, 16)?,
        sample_rate: read_u32(entry.payload, 24)? >> 16,
    })
}

fn parse_time_to_sample(payload: &[u8]) -> Result<u64, Mp4Error> {
    let entry_count = read_u32(payload, 4)? as usize;
    let needed = entry_count
        .checked_mul(8)
        .and_then(|size| size.checked_add(8))
        .ok_or(Mp4Error::Invalid("the time-to-sample table is too large"))?;
    if needed > payload.len() {
        return Err(Mp4Error::Invalid(
            "the time-to-sample entry count exceeds the box size",
        ));
    }

    let mut total = 0u64;
    for index in 0..entry_count {
        let offset = 8 + index * 8;
        total = total.saturating_add(u64::from(read_u32(payload, offset)?));
        read_u32(payload, offset + 4)?;
    }
    Ok(total)
}

fn is_video_codec(kind: &[u8; 4]) -> bool {
    matches!(
        kind,
        b"avc1"
            | b"avc3"
            | b"hvc1"
            | b"hev1"
            | b"av01"
            | b"vp09"
            | b"apcn"
            | b"apch"
            | b"apcs"
            | b"apco"
            | b"ap4h"
            | b"ap4x"
    )
}

fn is_audio_codec(kind: &[u8; 4]) -> bool {
    matches!(kind, b"mp4a" | b"alac" | b"ac-3" | b"ec-3" | b"Opus")
}

fn video_codec(kind: &[u8; 4]) -> String {
    match kind {
        b"avc1" | b"avc3" => "H.264".into(),
        b"hvc1" | b"hev1" => "HEVC".into(),
        b"av01" => "AV1".into(),
        b"vp09" => "VP9".into(),
        b"apcn" => "ProRes 422".into(),
        b"apch" => "ProRes 422 HQ".into(),
        b"apcs" => "ProRes 422 LT".into(),
        b"apco" => "ProRes 422 Proxy".into(),
        b"ap4h" => "ProRes 4444".into(),
        b"ap4x" => "ProRes 4444 XQ".into(),
        other => type_label(other),
    }
}

fn audio_codec(kind: &[u8; 4]) -> String {
    match kind {
        b"mp4a" => "AAC".into(),
        b"alac" => "ALAC".into(),
        b"ac-3" => "AC-3".into(),
        b"ec-3" => "E-AC-3".into(),
        b"Opus" => "Opus".into(),
        other => type_label(other),
    }
}

fn type_label(kind: &[u8; 4]) -> String {
    kind.iter()
        .map(|byte| {
            if byte.is_ascii_graphic() {
                char::from(*byte)
            } else {
                '?'
            }
        })
        .collect()
}

fn read_u16(data: &[u8], offset: usize) -> Result<u16, Mp4Error> {
    let bytes = data
        .get(offset..offset + 2)
        .ok_or(Mp4Error::Invalid("a box ended before its declared fields"))?;
    let bytes: [u8; 2] = bytes
        .try_into()
        .map_err(|_| Mp4Error::Invalid("a 16-bit field could not be read"))?;
    Ok(u16::from_be_bytes(bytes))
}

fn read_u32(data: &[u8], offset: usize) -> Result<u32, Mp4Error> {
    let bytes = data
        .get(offset..offset + 4)
        .ok_or(Mp4Error::Invalid("a box ended before its declared fields"))?;
    let bytes: [u8; 4] = bytes
        .try_into()
        .map_err(|_| Mp4Error::Invalid("a 32-bit field could not be read"))?;
    Ok(u32::from_be_bytes(bytes))
}

fn read_u64(data: &[u8], offset: usize) -> Result<u64, Mp4Error> {
    let bytes = data
        .get(offset..offset + 8)
        .ok_or(Mp4Error::Invalid("a box ended before its declared fields"))?;
    let bytes: [u8; 8] = bytes
        .try_into()
        .map_err(|_| Mp4Error::Invalid("a 64-bit field could not be read"))?;
    Ok(u64::from_be_bytes(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = u32::try_from(payload.len() + 8).expect("test box fits in 32 bits");
        let mut result = Vec::with_capacity(size as usize);
        result.extend_from_slice(&size.to_be_bytes());
        result.extend_from_slice(kind);
        result.extend_from_slice(payload);
        result
    }

    fn boxed_64(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let size = u64::try_from(payload.len() + 16).expect("test box fits in 64 bits");
        let mut result = Vec::with_capacity(size as usize);
        result.extend_from_slice(&1u32.to_be_bytes());
        result.extend_from_slice(kind);
        result.extend_from_slice(&size.to_be_bytes());
        result.extend_from_slice(payload);
        result
    }

    fn ftyp() -> Vec<u8> {
        boxed(b"ftyp", b"isom\x00\x00\x02\x00isomiso2")
    }

    fn mvhd_v0(timescale: u32, duration: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 4];
        payload.extend_from_slice(&0u32.to_be_bytes());
        payload.extend_from_slice(&0u32.to_be_bytes());
        payload.extend_from_slice(&timescale.to_be_bytes());
        payload.extend_from_slice(&duration.to_be_bytes());
        boxed(b"mvhd", &payload)
    }

    fn mvhd_v1(timescale: u32, duration: u64) -> Vec<u8> {
        let mut payload = vec![1u8, 0, 0, 0];
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&0u64.to_be_bytes());
        payload.extend_from_slice(&timescale.to_be_bytes());
        payload.extend_from_slice(&duration.to_be_bytes());
        boxed(b"mvhd", &payload)
    }

    fn tkhd(width: u32, height: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 84];
        let length = payload.len();
        payload[length - 8..length - 4].copy_from_slice(&(width << 16).to_be_bytes());
        payload[length - 4..].copy_from_slice(&(height << 16).to_be_bytes());
        boxed(b"tkhd", &payload)
    }

    fn hdlr(handler: &[u8; 4]) -> Vec<u8> {
        let mut payload = vec![0u8; 4];
        payload.extend_from_slice(&0u32.to_be_bytes());
        payload.extend_from_slice(handler);
        boxed(b"hdlr", &payload)
    }

    fn stsd(entry: Vec<u8>) -> Vec<u8> {
        let mut payload = vec![0u8; 4];
        payload.extend_from_slice(&1u32.to_be_bytes());
        payload.extend_from_slice(&entry);
        boxed(b"stsd", &payload)
    }

    fn stts(count: u32, delta: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 4];
        payload.extend_from_slice(&1u32.to_be_bytes());
        payload.extend_from_slice(&count.to_be_bytes());
        payload.extend_from_slice(&delta.to_be_bytes());
        boxed(b"stts", &payload)
    }

    fn video_entry(kind: &[u8; 4], width: u16, height: u16) -> Vec<u8> {
        let mut payload = vec![0u8; 78];
        payload[24..26].copy_from_slice(&width.to_be_bytes());
        payload[26..28].copy_from_slice(&height.to_be_bytes());
        boxed(kind, &payload)
    }

    fn audio_entry(kind: &[u8; 4], channels: u16, sample_rate: u32) -> Vec<u8> {
        let mut payload = vec![0u8; 28];
        payload[16..18].copy_from_slice(&channels.to_be_bytes());
        let rate = u32::try_from(u64::from(sample_rate) * 65_536).expect("test rate fits");
        payload[24..28].copy_from_slice(&rate.to_be_bytes());
        boxed(kind, &payload)
    }

    fn trak(handler: &[u8; 4], entry: Vec<u8>, count: u32) -> Vec<u8> {
        let mut stbl_payload = stsd(entry);
        stbl_payload.extend_from_slice(&stts(count, 1));
        let stbl = boxed(b"stbl", &stbl_payload);
        let minf = boxed(b"minf", &stbl);
        let mut mdia_payload = hdlr(handler);
        mdia_payload.extend_from_slice(&minf);
        let mdia = boxed(b"mdia", &mdia_payload);
        let mut trak_payload = tkhd(1920, 1080);
        trak_payload.extend_from_slice(&mdia);
        boxed(b"trak", &trak_payload)
    }

    fn movie(movie_header: Vec<u8>, tracks: &[Vec<u8>]) -> Vec<u8> {
        let mut moov_payload = movie_header;
        for track in tracks {
            moov_payload.extend_from_slice(track);
        }
        let mut data = ftyp();
        data.extend_from_slice(&boxed(b"moov", &moov_payload));
        data
    }

    #[test]
    fn reads_a_video_track_and_duration() {
        let data = movie(
            mvhd_v0(1_000, 2_301),
            &[trak(b"vide", video_entry(b"avc1", 1152, 720), 123)],
        );
        let info = inspect(&data).expect("valid MP4");
        assert_eq!(info.duration_ms, 2_301);
        let video = info.video.expect("video track");
        assert_eq!(video.codec, "H.264");
        assert_eq!(video.width, 1152);
        assert_eq!(video.height, 720);
        assert_eq!(video.frame_count, 123);
        assert!(info.audio.is_empty());
    }

    #[test]
    fn reads_audio_tracks() {
        let data = movie(
            mvhd_v0(1_000, 1_200),
            &[
                trak(b"vide", video_entry(b"hvc1", 640, 360), 60),
                trak(b"soun", audio_entry(b"mp4a", 2, 48_000), 100),
                trak(b"soun", audio_entry(b"mp4a", 1, 44_100), 90),
            ],
        );
        let info = inspect(&data).expect("valid MP4");
        assert_eq!(info.duration_ms, 1_200);
        assert_eq!(info.video.expect("video").codec, "HEVC");
        assert_eq!(info.audio.len(), 2);
        assert_eq!(info.audio[0].codec, "AAC");
        assert_eq!(info.audio[0].channels, 2);
        assert_eq!(info.audio[0].sample_rate, 48_000);
        assert_eq!(info.audio[0].packet_count, 100);
        assert_eq!(info.audio[1].channels, 1);
        assert_eq!(info.audio[1].sample_rate, 44_100);
    }

    #[test]
    fn reads_prores_tracks_in_a_quicktime_movie() {
        for (kind, label) in [
            (&b"apcn"[..], "ProRes 422"),
            (&b"apch"[..], "ProRes 422 HQ"),
            (&b"apcs"[..], "ProRes 422 LT"),
            (&b"ap4h"[..], "ProRes 4444"),
            (&b"ap4x"[..], "ProRes 4444 XQ"),
        ] {
            let kind: &[u8; 4] = kind.try_into().unwrap();
            let data = movie(
                mvhd_v0(1_000, 1_200),
                &[trak(b"vide", video_entry(kind, 1920, 1080), 30)],
            );
            let info = inspect(&data).expect("valid MOV");
            let video = info.video.expect("video");
            assert_eq!(video.codec, label);
            assert_eq!((video.width, video.height), (1920, 1080));
        }
    }

    #[test]
    fn reads_a_version_one_movie_header() {
        let data = movie(
            mvhd_v1(60_000, 90_000),
            &[trak(b"vide", video_entry(b"av01", 320, 240), 7)],
        );
        let info = inspect(&data).expect("valid MP4");
        assert_eq!(info.duration_ms, 1_500);
        assert_eq!(info.video.expect("video").codec, "AV1");
    }

    #[test]
    fn supports_64_bit_box_sizes() {
        let mut data = boxed_64(b"ftyp", b"isom\x00\x00\x02\x00");
        data.extend_from_slice(&boxed(b"moov", &{
            let mut payload = mvhd_v0(1_000, 500);
            payload.extend_from_slice(&trak(b"vide", video_entry(b"avc1", 1280, 720), 30));
            payload
        }));
        let info = inspect(&data).expect("valid MP4");
        assert_eq!(info.duration_ms, 500);
        assert_eq!(info.video.expect("video").frame_count, 30);
    }

    #[test]
    fn rejects_a_missing_movie_box() {
        assert!(matches!(inspect(&ftyp()), Err(Mp4Error::MissingMovie)));
    }

    #[test]
    fn rejects_a_missing_movie_header() {
        let mut data = ftyp();
        data.extend_from_slice(&boxed(b"moov", &[]));
        assert!(matches!(inspect(&data), Err(Mp4Error::MissingMovieHeader)));
    }

    #[test]
    fn rejects_a_truncated_box() {
        let mut data = boxed(b"moov", &[]);
        data[0..4].copy_from_slice(&64u32.to_be_bytes());
        assert!(matches!(inspect(&data), Err(Mp4Error::TruncatedBox { .. })));
    }

    #[test]
    fn rejects_data_that_is_not_mp4() {
        assert!(matches!(inspect(b""), Err(Mp4Error::TooShort)));
        assert!(matches!(
            inspect(b"hello world"),
            Err(Mp4Error::TruncatedBox { .. })
        ));
    }

    #[test]
    fn rejects_a_zero_timescale() {
        let data = movie(mvhd_v0(0, 1_000), &[]);
        assert!(matches!(inspect(&data), Err(Mp4Error::Invalid(_))));
    }
}
