pub mod ndef;
pub mod type5;

use ndef::{Record, decode, encode};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Status {
    Ready,
    Absent,
    #[default]
    Unavailable,
    Denied,
    Failed,
    TimedOut,
    Busy,
    Conflict,
    ReadOnly,
    InvalidData,
    UnknownOutcome,
    Incompatible,
    DriverMissing,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub status: Status,
    pub present: bool,
    pub name: String,
    pub uid: String,
    pub field: Option<bool>,
    pub capacity: usize,
    pub max_content_size: usize,
    pub writable: bool,
    pub event_driven: bool,
    pub content: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteRequest {
    pub expected: Vec<u8>,
    pub content: Vec<u8>,
}

impl WriteRequest {
    pub fn validate(&self, current: &Snapshot) -> Result<(), Status> {
        validate_content(&self.expected, &self.content, current)?;
        if current.field != Some(false) {
            return Err(Status::Busy);
        }
        Ok(())
    }
}

fn validate_content(expected: &[u8], content: &[u8], current: &Snapshot) -> Result<(), Status> {
    if current.status != Status::Ready {
        return Err(current.status);
    }
    if expected != current.content {
        return Err(Status::Conflict);
    }
    if content.len() > current.max_content_size || decode(content).is_err() {
        return Err(Status::InvalidData);
    }
    if !current.writable {
        return Err(Status::ReadOnly);
    }
    Ok(())
}

/// A complete message whose write expectation remains fixed until the editor closes.
pub struct Draft {
    expected: Vec<u8>,
    original: Vec<Record>,
    records: Vec<Record>,
}

impl Draft {
    pub fn from_snapshot(current: &Snapshot) -> Result<Self, Status> {
        if current.status != Status::Ready {
            return Err(current.status);
        }
        let records = decode(&current.content)?;
        Ok(Self {
            expected: current.content.clone(),
            original: records.clone(),
            records,
        })
    }

    pub fn records(&self) -> &[Record] {
        &self.records
    }

    pub fn dirty(&self) -> bool {
        self.records != self.original
    }

    pub fn conflicts(&self, observed: &Snapshot) -> bool {
        self.expected != observed.content
    }

    pub fn bytes(&self) -> Result<Vec<u8>, Status> {
        if self.dirty() {
            encode(&self.records)
        } else {
            Ok(self.expected.clone())
        }
    }

    pub fn add(&mut self, record: Record) -> Result<(), Status> {
        self.insert(self.records.len(), record)
    }

    pub fn replace(&mut self, index: usize, mut record: Record) -> Result<(), Status> {
        let original = self.records.get(index).ok_or(Status::InvalidData)?;
        record.id.clone_from(&original.id);
        let mut next = self.records.clone();
        next[index] = record;
        self.set_records(next)
    }

    pub fn remove(&mut self, index: usize) -> Result<(), Status> {
        self.records.get(index).ok_or(Status::InvalidData)?;
        self.records.remove(index);
        Ok(())
    }

    pub fn move_record(&mut self, from: usize, to: usize) -> Result<(), Status> {
        self.records.get(from).ok_or(Status::InvalidData)?;
        self.records.get(to).ok_or(Status::InvalidData)?;
        let record = self.records.remove(from);
        self.records.insert(to, record);
        Ok(())
    }

    pub fn duplicate(&mut self, index: usize) -> Result<(), Status> {
        let record = self.records.get(index).ok_or(Status::InvalidData)?.clone();
        self.insert(index + 1, record)
    }

    pub fn import(&mut self, bytes: &[u8]) -> Result<(), Status> {
        self.records = decode(bytes)?;
        Ok(())
    }

    pub fn prepare(&self, observed: &Snapshot) -> Result<WriteRequest, Status> {
        if !self.dirty() {
            return Err(Status::InvalidData);
        }
        let content = self.bytes()?;
        validate_content(&self.expected, &content, observed)?;
        Ok(WriteRequest {
            expected: self.expected.clone(),
            content,
        })
    }

    fn insert(&mut self, index: usize, record: Record) -> Result<(), Status> {
        let mut next = self.records.clone();
        next.insert(index, record);
        self.set_records(next)
    }

    fn set_records(&mut self, next: Vec<Record>) -> Result<(), Status> {
        encode(&next)?;
        self.records = next;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndef::Value;

    #[test]
    fn editing_text_preserves_opaque_records_and_refuses_a_stale_or_busy_tag() {
        let factory = Record {
            tnf: 4,
            kind: b"xiaomi.example:test".to_vec(),
            id: vec![9],
            payload: vec![0, 3, 5],
        };
        let mut snapshot = Snapshot {
            status: Status::Ready,
            max_content_size: 1020,
            writable: true,
            field: Some(false),
            content: encode(std::slice::from_ref(&factory)).unwrap(),
            ..Default::default()
        };
        let mut draft = Draft::from_snapshot(&snapshot).unwrap();
        draft.add(Record::text("Привет", "ru").unwrap()).unwrap();
        draft
            .add(Record::uri("https://example.org").unwrap())
            .unwrap();
        let request = draft.prepare(&snapshot).unwrap();
        let records = decode(&request.content).unwrap();
        assert_eq!(records[0], factory);
        assert_eq!(records[1].value(), Value::Text("Привет".into()));
        assert_eq!(records[2].value(), Value::Uri("https://example.org".into()));
        snapshot.field = Some(true);
        assert_eq!(request.validate(&snapshot), Err(Status::Busy));
        snapshot.field = Some(false);
        snapshot.content.clear();
        assert_eq!(request.validate(&snapshot), Err(Status::Conflict));
    }
}
