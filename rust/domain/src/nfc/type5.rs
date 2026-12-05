use super::{Status, ndef};

const NDEF_TLV: u8 = 0x03;
const TERMINATOR: u8 = 0xfe;

pub struct Image<'a> {
    memory: &'a [u8],
    offset: usize,
    end: usize,
    limit: usize,
    terminator: bool,
    writable: bool,
    message: &'a [u8],
}

impl<'a> Image<'a> {
    pub fn parse(memory: &'a [u8]) -> Result<Self, Status> {
        let (start, limit) = bounds(memory).ok_or(Status::InvalidData)?;
        let mut offset = start;
        while let Some(&kind) = memory.get(offset).filter(|_| offset < limit) {
            if kind == TERMINATOR {
                break;
            }
            if kind == 0 {
                offset += 1;
                continue;
            }
            let (value_offset, content) =
                read_tlv(&memory[..limit], offset).ok_or(Status::InvalidData)?;
            let end = value_offset + content.len();
            if kind == NDEF_TLV {
                return Ok(Self {
                    memory,
                    offset,
                    end,
                    limit,
                    terminator: end < limit && memory[end] == TERMINATOR,
                    writable: memory[1] & 3 == 0,
                    message: content,
                });
            }
            offset = end;
        }
        Err(Status::InvalidData)
    }

    pub fn message(&self) -> &'a [u8] {
        self.message
    }

    pub fn capacity(&self) -> usize {
        self.limit - self.offset
    }

    pub fn writable(&self) -> bool {
        self.writable
    }

    pub fn max_content(&self) -> usize {
        let space = self.capacity() - usize::from(self.terminator);
        if space >= 259 {
            space - 4
        } else {
            space.saturating_sub(2).min(254)
        }
    }

    pub fn plan_replace(&self, content: &[u8]) -> Result<WritePlan, Status> {
        if !self.writable {
            return Err(Status::ReadOnly);
        }
        if content.len() > self.max_content() || ndef::decode(content).is_err() {
            return Err(Status::InvalidData);
        }
        let mut result = self.memory.to_vec();
        let replacement = tlv(content);
        let end = self.offset + replacement.len();
        result[self.offset..end].copy_from_slice(&replacement);
        if self.terminator {
            result[end] = self.memory[self.end];
        }

        let length_offset = self.offset + 1;
        let block_start = length_offset / 4 * 4;
        let commit = block_start..block_start + 4;
        if commit.end > self.memory.len() {
            return Err(Status::InvalidData);
        }
        let mut invalidated = self.memory.to_vec();
        invalidated[length_offset] = 0;
        let mut staged = result.clone();
        staged[commit.clone()].copy_from_slice(&invalidated[commit]);
        Ok(WritePlan {
            invalidated,
            staged,
            result,
        })
    }
}

pub struct WritePlan {
    pub invalidated: Vec<u8>,
    pub staged: Vec<u8>,
    pub result: Vec<u8>,
}

fn bounds(memory: &[u8]) -> Option<(usize, usize)> {
    let fields = memory.first_chunk::<8>()?;
    if !matches!(fields[0], 0xe1 | 0xe2) || fields[1] & 0xf0 != 0x40 || fields[1] & 0x0c != 0 {
        return None;
    }
    let (start, units) = match fields[2] {
        0 => (8, usize::from(u16::from_be_bytes([fields[6], fields[7]]))),
        units => (4, usize::from(units)),
    };
    let limit = start + units * 8;
    (units > 0 && limit <= memory.len()).then_some((start, limit))
}

fn read_tlv(memory: &[u8], offset: usize) -> Option<(usize, &[u8])> {
    let (&length, tail) = memory.get(offset + 1..)?.split_first()?;
    let (length, value_offset, value) = match length {
        0xff => {
            let (bytes, value) = tail.split_first_chunk::<2>()?;
            (usize::from(u16::from_be_bytes(*bytes)), offset + 4, value)
        }
        size => (usize::from(size), offset + 2, tail),
    };
    Some((value_offset, value.get(..length)?))
}

fn tlv(content: &[u8]) -> Vec<u8> {
    let mut encoded = vec![NDEF_TLV];
    if content.len() < 255 {
        encoded.push(content.len() as u8);
    } else {
        encoded.push(0xff);
        encoded.extend_from_slice(&(content.len() as u16).to_be_bytes());
    }
    encoded.extend_from_slice(content);
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_extended_ndef_without_exposing_a_partial_message() {
        let factory = ndef::Record {
            tnf: 4,
            kind: b"com.xiaomi.mi_connect_service:externaltype".to_vec(),
            id: Vec::new(),
            payload: vec![10, 75, 4, 9],
        };
        let old = ndef::encode(std::slice::from_ref(&factory)).unwrap();
        let mut memory = vec![0x88; 1_032];
        memory[..8].copy_from_slice(&[0xe2, 0x40, 0, 0, 0, 0, 0, 128]);
        let initial = tlv(&old);
        memory[8..8 + initial.len()].copy_from_slice(&initial);
        memory[8 + initial.len()] = TERMINATOR;
        let screen_text = "Текст NFC — ".repeat(20);
        let message = ndef::encode(&[
            factory.clone(),
            ndef::Record::text(&screen_text, "ru").unwrap(),
        ])
        .unwrap();
        let plan = Image::parse(&memory)
            .unwrap()
            .plan_replace(&message)
            .unwrap();
        for stage in [&plan.invalidated, &plan.staged] {
            assert!(Image::parse(stage).unwrap().message().is_empty());
        }
        let committed = Image::parse(&plan.result).unwrap();
        let records = ndef::decode(committed.message()).unwrap();
        assert_eq!(records[0], factory);
        assert_eq!(records[1].value(), ndef::Value::Text(screen_text));
        assert_eq!(plan.result[8 + 4 + message.len()], TERMINATOR);
        assert_eq!(plan.result.last(), memory.last());
    }
}
