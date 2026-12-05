use super::Status;

pub const MAX_MESSAGE_BYTES: usize = 2_048;
const BEGIN: u8 = 0x80;
const END: u8 = 0x40;
const CHUNKED: u8 = 0x20;
const SHORT: u8 = 0x10;
const HAS_ID: u8 = 0x08;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub tnf: u8,
    pub kind: Vec<u8>,
    pub id: Vec<u8>,
    pub payload: Vec<u8>,
}

impl Record {
    pub fn text(text: &str, language: &str) -> Result<Self, Status> {
        if language.is_empty() || language.len() > 63 || !language.is_ascii() {
            return Err(Status::InvalidData);
        }
        let mut payload = vec![language.len() as u8];
        payload.extend_from_slice(language.as_bytes());
        payload.extend_from_slice(text.as_bytes());
        Ok(Self::well_known(b'T', payload))
    }

    pub fn uri(uri: &str) -> Result<Self, Status> {
        if uri.is_empty() {
            return Err(Status::InvalidData);
        }
        let mut payload = vec![0];
        payload.extend_from_slice(uri.as_bytes());
        Ok(Self::well_known(b'U', payload))
    }

    pub fn value(&self) -> Value {
        match (self.tnf, self.kind.as_slice()) {
            (1, b"T") => decode_text(&self.payload).map_or(Value::Opaque, Value::Text),
            (1, b"U") => decode_uri(&self.payload).map_or(Value::Opaque, Value::Uri),
            _ => Value::Opaque,
        }
    }

    fn well_known(kind: u8, payload: Vec<u8>) -> Self {
        Self {
            tnf: 1,
            kind: vec![kind],
            id: Vec::new(),
            payload,
        }
    }

    fn valid(&self) -> bool {
        if self.kind.len() > 255 || self.id.len() > 255 || self.payload.len() > MAX_MESSAGE_BYTES {
            return false;
        }
        match self.tnf {
            0 => self.kind.is_empty() && self.id.is_empty() && self.payload.is_empty(),
            1..=4 => !self.kind.is_empty(),
            5 => self.kind.is_empty(),
            _ => false,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Value {
    Text(String),
    Uri(String),
    Opaque,
}

pub fn decode(bytes: &[u8]) -> Result<Vec<Record>, Status> {
    if bytes.len() > MAX_MESSAGE_BYTES {
        return Err(Status::InvalidData);
    }
    let mut records = Vec::new();
    let mut remaining = bytes;
    while let Some((&header, bytes)) = remaining.split_first() {
        if (header & BEGIN != 0) != records.is_empty() || header & CHUNKED != 0 {
            return Err(Status::InvalidData);
        }
        let (record, tail) = decode_record(bytes, header).ok_or(Status::InvalidData)?;
        if !record.valid() || (header & END != 0) != tail.is_empty() {
            return Err(Status::InvalidData);
        }
        records.push(record);
        remaining = tail;
    }
    Ok(records)
}

fn decode_record(bytes: &[u8], header: u8) -> Option<(Record, &[u8])> {
    let (&kind_size, bytes) = bytes.split_first()?;
    let (payload_size, bytes) = if header & SHORT != 0 {
        let (&len, rest) = bytes.split_first()?;
        (usize::from(len), rest)
    } else {
        let (len, rest) = bytes.split_first_chunk::<4>()?;
        (usize::try_from(u32::from_be_bytes(*len)).ok()?, rest)
    };
    let (id_size, bytes) = if header & HAS_ID != 0 {
        let (&len, rest) = bytes.split_first()?;
        (usize::from(len), rest)
    } else {
        (0, bytes)
    };
    let (kind, bytes) = bytes.split_at_checked(kind_size.into())?;
    let (id, bytes) = bytes.split_at_checked(id_size)?;
    let (payload, tail) = bytes.split_at_checked(payload_size)?;
    Some((
        Record {
            tnf: header & 7,
            kind: kind.to_vec(),
            id: id.to_vec(),
            payload: payload.to_vec(),
        },
        tail,
    ))
}

pub fn encode(records: &[Record]) -> Result<Vec<u8>, Status> {
    let mut bytes = Vec::new();
    for (index, record) in records.iter().enumerate() {
        if !record.valid() {
            return Err(Status::InvalidData);
        }
        let mut header = record.tnf;
        if index == 0 {
            header |= BEGIN;
        }
        if index + 1 == records.len() {
            header |= END;
        }
        append_record(&mut bytes, record, header);
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(Status::InvalidData);
        }
    }
    Ok(bytes)
}

fn append_record(bytes: &mut Vec<u8>, record: &Record, mut header: u8) {
    let short = u8::try_from(record.payload.len()).ok();
    if short.is_some() {
        header |= SHORT;
    }
    if !record.id.is_empty() {
        header |= HAS_ID;
    }
    bytes.extend_from_slice(&[header, record.kind.len() as u8]);
    match short {
        Some(len) => bytes.push(len),
        None => bytes.extend_from_slice(&(record.payload.len() as u32).to_be_bytes()),
    }
    if header & HAS_ID != 0 {
        bytes.push(record.id.len() as u8);
    }
    bytes.extend_from_slice(&record.kind);
    bytes.extend_from_slice(&record.id);
    bytes.extend_from_slice(&record.payload);
}

fn decode_text(payload: &[u8]) -> Option<String> {
    let (&header, payload) = payload.split_first()?;
    let text = payload.get(usize::from(header & 0x3f)..)?;
    if header & 0x80 == 0 {
        return String::from_utf8(text.to_vec()).ok();
    }
    let (little_endian, text) = match text {
        [0xff, 0xfe, rest @ ..] => (true, rest),
        [0xfe, 0xff, rest @ ..] => (false, rest),
        _ => (false, text),
    };
    let (pairs, remainder) = text.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let words: Vec<_> = pairs
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes(*pair)
            } else {
                u16::from_be_bytes(*pair)
            }
        })
        .collect();
    String::from_utf16(&words).ok()
}

fn decode_uri(payload: &[u8]) -> Option<String> {
    const PREFIXES: [&str; 36] = [
        "",
        "http://www.",
        "https://www.",
        "http://",
        "https://",
        "tel:",
        "mailto:",
        "ftp://anonymous:anonymous@",
        "ftp://ftp.",
        "ftps://",
        "sftp://",
        "smb://",
        "nfs://",
        "ftp://",
        "dav://",
        "news:",
        "telnet://",
        "imap:",
        "rtsp://",
        "urn:",
        "pop:",
        "sip:",
        "sips:",
        "tftp:",
        "btspp://",
        "btl2cap://",
        "btgoep://",
        "tcpobex://",
        "irdaobex://",
        "file://",
        "urn:epc:id:",
        "urn:epc:tag:",
        "urn:epc:pat:",
        "urn:epc:raw:",
        "urn:epc:",
        "urn:nfc:",
    ];
    let (&code, tail) = payload.split_first()?;
    let prefix = PREFIXES.get(usize::from(code))?;
    Some(format!("{prefix}{}", std::str::from_utf8(tail).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_records_decode_and_opaque_ids_survive_short_and_long_payloads() {
        let uri = Record {
            tnf: 1,
            kind: vec![b'U'],
            id: vec![],
            payload: b"\x04example.org".to_vec(),
        };
        let text = Record::text("Привет", "ru").unwrap();
        assert_eq!(uri.value(), Value::Uri("https://example.org".into()));
        assert_eq!(text.value(), Value::Text("Привет".into()));
        for size in [255, 256] {
            let vendor = Record {
                tnf: 4,
                kind: b"example.org:tag".to_vec(),
                id: vec![0x10, 0x80],
                payload: vec![0xa5; size],
            };
            let message = [vendor, uri.clone(), text.clone()];
            let bytes = encode(&message).unwrap();
            assert_eq!(bytes[0] & SHORT != 0, size == 255);
            assert_eq!(decode(&bytes), Ok(message.to_vec()));
        }
    }

    #[test]
    fn invalid_message_boundaries_and_partial_records_cannot_be_imported() {
        for bytes in [
            &[0x51, 1, 1, b'U', 0][..],
            &[0x91, 1, 1, b'U', 0],
            &[0xf1, 1, 1, b'U', 0],
            &[0xd1, 1, 2, b'U', 0],
            &[0xd9, 1, 1, 2, b'U', 0],
            &[0xd1, 1, 1, b'U', 0, 0],
        ] {
            assert_eq!(
                decode(bytes),
                Err(Status::InvalidData),
                "accepted {bytes:02x?}"
            );
        }
        assert_eq!(
            decode(&[0; MAX_MESSAGE_BYTES + 1]),
            Err(Status::InvalidData)
        );
    }
}
