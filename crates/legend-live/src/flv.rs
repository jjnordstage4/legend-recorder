//! FLV/RTMP payload builders for H.264 video and AAC audio.

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FlvError {
    #[error("The H.264 sequence parameter set is too short.")]
    InvalidSps,
    #[error("The H.264 picture parameter set is empty.")]
    InvalidPps,
    #[error("The parameter set is too large to describe in FLV.")]
    ParameterSetTooLarge,
    #[error("The composition time offset is out of range.")]
    CompositionTimeOutOfRange,
}

/// Build the AVCDecoderConfigurationRecord stored in an FLV AVC sequence
/// header from raw SPS and PPS NAL units (without start codes or length
/// prefixes).
pub fn avc_decoder_configuration_record(sps: &[u8], pps: &[u8]) -> Result<Vec<u8>, FlvError> {
    if sps.len() < 4 {
        return Err(FlvError::InvalidSps);
    }
    if pps.is_empty() {
        return Err(FlvError::InvalidPps);
    }
    if sps.len() > u16::MAX as usize || pps.len() > u16::MAX as usize {
        return Err(FlvError::ParameterSetTooLarge);
    }

    let mut out = Vec::with_capacity(11 + sps.len() + pps.len());
    out.push(1); // configurationVersion
    out.push(sps[1]); // AVCProfileIndication
    out.push(sps[2]); // profile_compatibility
    out.push(sps[3]); // AVCLevelIndication
    out.push(0xFF); // 6 bits reserved + lengthSizeMinusOne = 3
    out.push(0xE1); // 3 bits reserved + numOfSequenceParameterSets = 1
    out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    out.extend_from_slice(sps);
    out.push(1); // numOfPictureParameterSets
    out.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    out.extend_from_slice(pps);
    Ok(out)
}

/// FLV video tag body for an H.264 sequence header.
pub fn avc_sequence_header(sps: &[u8], pps: &[u8]) -> Result<Vec<u8>, FlvError> {
    let record = avc_decoder_configuration_record(sps, pps)?;
    let mut out = Vec::with_capacity(5 + record.len());
    out.push(0x17); // keyframe + AVC
    out.push(0x00); // AVCPacketType: sequence header
    out.extend_from_slice(&[0, 0, 0]); // composition time
    out.extend_from_slice(&record);
    Ok(out)
}

/// FLV video tag body for an H.264 access unit. `data` is the AVCC payload
/// with 4-byte length prefixes. `composition_time_ms` is PTS minus DTS.
pub fn avc_video_tag(
    data: &[u8],
    keyframe: bool,
    composition_time_ms: i32,
) -> Result<Vec<u8>, FlvError> {
    if !(-(1 << 23)..(1 << 23)).contains(&composition_time_ms) {
        return Err(FlvError::CompositionTimeOutOfRange);
    }
    let mut out = Vec::with_capacity(5 + data.len());
    out.push(if keyframe { 0x17 } else { 0x27 }); // frame type + AVC
    out.push(0x01); // AVCPacketType: NALU
    let cts = (composition_time_ms as u32) & 0x00FF_FFFF;
    out.extend_from_slice(&cts.to_be_bytes()[1..]);
    out.extend_from_slice(data);
    Ok(out)
}

/// FLV audio tag body for an AAC sequence header.
pub fn aac_sequence_header(audio_specific_config: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + audio_specific_config.len());
    out.push(0xAF); // AAC, 44 kHz/16-bit? SoundFormat 10 + SoundRate 3 + SoundType 1 + SoundSize 1
    out.push(0x00); // AACPacketType: sequence header
    out.extend_from_slice(audio_specific_config);
    out
}

/// FLV audio tag body for a raw AAC frame.
pub fn aac_audio_tag(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + data.len());
    out.push(0xAF);
    out.push(0x01); // AACPacketType: raw
    out.extend_from_slice(data);
    out
}

/// Build the two-byte AudioSpecificConfig for AAC-LC at a common sample rate.
pub fn aac_audio_specific_config(sample_rate: u32, channels: u8) -> Option<[u8; 2]> {
    let sample_rate_index: u32 = match sample_rate {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        16_000 => 8,
        12_000 => 9,
        11_025 => 10,
        8_000 => 11,
        7_350 => 12,
        _ => return None,
    };
    if !(1..=7).contains(&channels) {
        return None;
    }
    let bits: u16 = (2u16 << 11) | ((sample_rate_index as u16) << 7) | ((channels as u16) << 3);
    Some([(bits >> 8) as u8, (bits & 0xFF) as u8])
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0x67, 0x42, 0xC0, 0x1F, 0xDA, 0x01, 0x40, 0x16];
    const PPS: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];

    #[test]
    fn builds_avc_configuration_record_and_sequence_header() {
        let record = avc_decoder_configuration_record(SPS, PPS).unwrap();
        assert_eq!(
            &record[..10],
            &[
                1,
                0x42,
                0xC0,
                0x1F,
                0xFF,
                0xE1,
                0x00,
                SPS.len() as u8,
                0x67,
                0x42
            ]
        );
        let header = avc_sequence_header(SPS, PPS).unwrap();
        assert_eq!(&header[..5], &[0x17, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(&header[5..], record.as_slice());
    }

    #[test]
    fn builds_video_tags_with_keyframe_flag_and_composition_time() {
        let data = [0x00, 0x00, 0x00, 0x02, 0x65, 0x88];
        let key = avc_video_tag(&data, true, 0).unwrap();
        assert_eq!(&key[..5], &[0x17, 0x01, 0x00, 0x00, 0x00]);
        assert_eq!(&key[5..], &data);

        let inter = avc_video_tag(&data, false, 16).unwrap();
        assert_eq!(&inter[..5], &[0x27, 0x01, 0x00, 0x00, 0x10]);

        let negative = avc_video_tag(&data, false, -2).unwrap();
        assert_eq!(&negative[2..5], &[0xFF, 0xFF, 0xFE]);

        assert_eq!(
            avc_video_tag(&data, true, 1 << 23),
            Err(FlvError::CompositionTimeOutOfRange)
        );
        assert_eq!(
            avc_decoder_configuration_record(&[0x67], PPS),
            Err(FlvError::InvalidSps)
        );
        assert_eq!(
            avc_decoder_configuration_record(SPS, &[]),
            Err(FlvError::InvalidPps)
        );
    }

    #[test]
    fn builds_aac_tags_and_specific_config() {
        assert_eq!(aac_audio_specific_config(48_000, 2), Some([0x11, 0x90]));
        assert_eq!(aac_audio_specific_config(44_100, 2), Some([0x12, 0x10]));
        assert_eq!(aac_audio_specific_config(48_000, 1), Some([0x11, 0x88]));
        assert_eq!(aac_audio_specific_config(12_345, 2), None);
        assert_eq!(
            aac_sequence_header(&[0x11, 0x90]),
            vec![0xAF, 0x00, 0x11, 0x90]
        );
        assert_eq!(aac_audio_tag(&[1, 2, 3]), vec![0xAF, 0x01, 1, 2, 3]);
    }
}
