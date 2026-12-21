//! Minimal AMF0 encoding and decoding for RTMP commands.
//!
//! The decoder is bounded: nesting depth and object sizes have hard limits so a
//! malformed or hostile server response cannot exhaust memory or the stack.

use thiserror::Error;

const MAX_DEPTH: usize = 16;
const MAX_OBJECT_FIELDS: usize = 4096;
const MAX_ITEMS: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub enum AmfValue {
    Number(f64),
    Boolean(bool),
    String(String),
    Object(Vec<(String, AmfValue)>),
    Null,
    Undefined,
    EcmaArray(Vec<(String, AmfValue)>),
    Array(Vec<AmfValue>),
}

impl AmfValue {
    pub fn object(fields: impl IntoIterator<Item = (&'static str, AmfValue)>) -> Self {
        AmfValue::Object(
            fields
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )
    }

    pub fn string(value: impl Into<String>) -> Self {
        AmfValue::String(value.into())
    }

    pub fn get(&self, key: &str) -> Option<&AmfValue> {
        match self {
            AmfValue::Object(fields) | AmfValue::EcmaArray(fields) => {
                fields.iter().find(|(name, _)| name == key).map(|(_, v)| v)
            }
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            AmfValue::String(value) => Some(value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            AmfValue::Number(value) => Some(*value),
            _ => None,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AmfError {
    #[error("AMF data ended early.")]
    UnexpectedEnd,
    #[error("AMF data uses an unsupported type ({0}).")]
    UnsupportedType(u8),
    #[error("AMF text is not valid UTF-8.")]
    InvalidUtf8,
    #[error("AMF data is nested too deeply.")]
    TooDeep,
    #[error("AMF data has too many fields.")]
    TooLarge,
}

pub fn encode_values(values: &[AmfValue]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in values {
        encode_value(&mut out, value);
    }
    out
}

pub fn encode_value(out: &mut Vec<u8>, value: &AmfValue) {
    match value {
        AmfValue::Number(number) => {
            out.push(0x00);
            out.extend_from_slice(&number.to_be_bytes());
        }
        AmfValue::Boolean(flag) => {
            out.push(0x01);
            out.push(u8::from(*flag));
        }
        AmfValue::String(text) => {
            if text.len() > u16::MAX as usize {
                out.push(0x0C);
                out.extend_from_slice(&(text.len() as u32).to_be_bytes());
            } else {
                out.push(0x02);
                out.extend_from_slice(&(text.len() as u16).to_be_bytes());
            }
            out.extend_from_slice(text.as_bytes());
        }
        AmfValue::Object(fields) => {
            out.push(0x03);
            encode_fields(out, fields);
        }
        AmfValue::Null => out.push(0x05),
        AmfValue::Undefined => out.push(0x06),
        AmfValue::EcmaArray(fields) => {
            out.push(0x08);
            out.extend_from_slice(&(fields.len() as u32).to_be_bytes());
            encode_fields(out, fields);
        }
        AmfValue::Array(items) => {
            out.push(0x0A);
            out.extend_from_slice(&(items.len() as u32).to_be_bytes());
            for item in items {
                encode_value(out, item);
            }
        }
    }
}

fn encode_fields(out: &mut Vec<u8>, fields: &[(String, AmfValue)]) {
    for (key, value) in fields {
        out.extend_from_slice(&(key.len().min(u16::MAX as usize) as u16).to_be_bytes());
        out.extend_from_slice(&key.as_bytes()[..key.len().min(u16::MAX as usize)]);
        encode_value(out, value);
    }
    out.extend_from_slice(&[0x00, 0x00, 0x09]);
}

pub fn decode_all(data: &[u8]) -> Result<Vec<AmfValue>, AmfError> {
    let mut position = 0;
    let mut values = Vec::new();
    while position < data.len() {
        values.push(decode_value(data, &mut position, 0)?);
        if values.len() > MAX_ITEMS {
            return Err(AmfError::TooLarge);
        }
    }
    Ok(values)
}

pub fn decode_value(data: &[u8], position: &mut usize, depth: usize) -> Result<AmfValue, AmfError> {
    if depth > MAX_DEPTH {
        return Err(AmfError::TooDeep);
    }
    let marker = read_u8(data, position)?;
    match marker {
        0x00 => Ok(AmfValue::Number(f64::from_be_bytes(read_array::<8>(
            data, position,
        )?))),
        0x01 => Ok(AmfValue::Boolean(read_u8(data, position)? != 0)),
        0x02 => Ok(AmfValue::String(read_string(data, position, false)?)),
        0x03 => Ok(AmfValue::Object(read_fields(data, position, depth)?)),
        0x05 => Ok(AmfValue::Null),
        0x06 => Ok(AmfValue::Undefined),
        0x08 => {
            let _declared = read_u32(data, position)?;
            Ok(AmfValue::EcmaArray(read_fields(data, position, depth)?))
        }
        0x0A => {
            let count = read_u32(data, position)? as usize;
            if count > MAX_ITEMS {
                return Err(AmfError::TooLarge);
            }
            let mut items = Vec::with_capacity(count.min(64));
            for _ in 0..count {
                items.push(decode_value(data, position, depth + 1)?);
            }
            Ok(AmfValue::Array(items))
        }
        0x0C => Ok(AmfValue::String(read_string(data, position, true)?)),
        0x0D => {
            // Typed object: treat its fields like a plain object.
            let _class = read_string(data, position, false)?;
            Ok(AmfValue::Object(read_fields(data, position, depth)?))
        }
        other => Err(AmfError::UnsupportedType(other)),
    }
}

fn read_fields(
    data: &[u8],
    position: &mut usize,
    depth: usize,
) -> Result<Vec<(String, AmfValue)>, AmfError> {
    let mut fields = Vec::new();
    loop {
        let length = read_u16(data, position)? as usize;
        if length == 0 {
            let marker = read_u8(data, position)?;
            if marker == 0x09 {
                break;
            }
            return Err(AmfError::UnsupportedType(marker));
        }
        let key = read_text(data, position, length)?;
        let value = decode_value(data, position, depth + 1)?;
        fields.push((key, value));
        if fields.len() > MAX_OBJECT_FIELDS {
            return Err(AmfError::TooLarge);
        }
    }
    Ok(fields)
}

fn read_string(data: &[u8], position: &mut usize, long: bool) -> Result<String, AmfError> {
    let length = if long {
        read_u32(data, position)? as usize
    } else {
        read_u16(data, position)? as usize
    };
    read_text(data, position, length)
}

fn read_text(data: &[u8], position: &mut usize, length: usize) -> Result<String, AmfError> {
    let end = position
        .checked_add(length)
        .ok_or(AmfError::UnexpectedEnd)?;
    let slice = data.get(*position..end).ok_or(AmfError::UnexpectedEnd)?;
    *position = end;
    String::from_utf8(slice.to_vec()).map_err(|_| AmfError::InvalidUtf8)
}

fn read_u8(data: &[u8], position: &mut usize) -> Result<u8, AmfError> {
    let value = *data.get(*position).ok_or(AmfError::UnexpectedEnd)?;
    *position += 1;
    Ok(value)
}

fn read_u16(data: &[u8], position: &mut usize) -> Result<u16, AmfError> {
    Ok(u16::from_be_bytes(read_array::<2>(data, position)?))
}

fn read_u32(data: &[u8], position: &mut usize) -> Result<u32, AmfError> {
    Ok(u32::from_be_bytes(read_array::<4>(data, position)?))
}

fn read_array<const N: usize>(data: &[u8], position: &mut usize) -> Result<[u8; N], AmfError> {
    let end = position.checked_add(N).ok_or(AmfError::UnexpectedEnd)?;
    let slice = data.get(*position..end).ok_or(AmfError::UnexpectedEnd)?;
    let mut array = [0u8; N];
    array.copy_from_slice(slice);
    *position = end;
    Ok(array)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_connect_command() {
        let values = vec![
            AmfValue::string("connect"),
            AmfValue::Number(1.0),
            AmfValue::object([
                ("app", AmfValue::string("live")),
                ("type", AmfValue::string("nonprivate")),
                ("fpad", AmfValue::Boolean(false)),
                ("capabilities", AmfValue::Number(15.0)),
                ("audioCodecs", AmfValue::Number(4071.0)),
                ("videoCodecs", AmfValue::Number(252.0)),
            ]),
        ];
        let encoded = encode_values(&values);
        let decoded = decode_all(&encoded).unwrap();
        assert_eq!(decoded, values);
        assert_eq!(
            decoded[2].get("app").and_then(AmfValue::as_str),
            Some("live")
        );
        assert_eq!(
            decoded[2]
                .get("fpad")
                .map(|v| matches!(v, AmfValue::Boolean(false))),
            Some(true)
        );
    }

    #[test]
    fn round_trips_arrays_ecma_arrays_and_long_strings() {
        let long = "x".repeat(70_000);
        let values = vec![
            AmfValue::Null,
            AmfValue::Undefined,
            AmfValue::Array(vec![AmfValue::Number(1.0), AmfValue::string("two")]),
            AmfValue::EcmaArray(vec![("code".into(), AmfValue::string("ok"))]),
            AmfValue::String(long.clone()),
        ];
        let decoded = decode_all(&encode_values(&values)).unwrap();
        assert_eq!(decoded, values);
    }

    #[test]
    fn rejects_truncated_or_unknown_data() {
        assert_eq!(decode_all(&[0x00, 0x01]), Err(AmfError::UnexpectedEnd));
        assert_eq!(
            decode_all(&[0x02, 0x00, 0x05, b'a']),
            Err(AmfError::UnexpectedEnd)
        );
        assert_eq!(decode_all(&[0x7F]), Err(AmfError::UnsupportedType(0x7F)));
        assert!(decode_all(&[0x02, 0x00, 0x02, 0xFF, 0xFE]).is_err());
    }

    #[test]
    fn rejects_excessive_nesting() {
        let mut encoded = Vec::new();
        for _ in 0..(MAX_DEPTH + 4) {
            encoded.push(0x0A);
            encoded.extend_from_slice(&1u32.to_be_bytes());
        }
        encoded.push(0x05);
        assert_eq!(decode_all(&encoded), Err(AmfError::TooDeep));
    }
}
