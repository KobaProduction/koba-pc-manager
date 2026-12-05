use std::{
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::Arc,
    time::Duration,
};

use koba_local_ipc::integrations::PairingState;
use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    net::UdpSocket,
    sync::watch,
    task::JoinSet,
    time::{MissedTickBehavior, interval},
};

use super::{identity::Device, interfaces::Link};

const GROUP: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const PORT: u16 = 5353;
const SERVICE: &str = "_redmibook._tcp.local";
const TTL: u32 = 120;
const MAX_PACKET: usize = 2_048;

pub async fn publish(
    device: Arc<Device>,
    port: u16,
    addresses: Vec<Link>,
    gate: watch::Receiver<PairingState>,
) {
    let mut tasks = JoinSet::new();
    for link in addresses {
        let local = gate.clone();
        let device = device.clone();
        tasks.spawn(async move {
            if let Err(error) = link_service(&device, port, link, local).await {
                eprintln!("Koba Home Assistant IPv4 discovery on {}: {error}", link.ip);
            }
        });
    }
    while tasks.join_next().await.is_some() {}
}

async fn link_service(
    device: &Device,
    port: u16,
    link: Link,
    mut gate: watch::Receiver<PairingState>,
) -> io::Result<()> {
    let socket = socket(link)?;
    let announcement = Announcement::new(device, link.ip, port);
    let destination = SocketAddrV4::new(GROUP, PORT);
    let mut advertise = interval(Duration::from_secs(30));
    advertise.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut packet = [0; MAX_PACKET];
    let mut open = gate.borrow_and_update().open();
    if open {
        socket
            .send_to(&announcement.response(TTL, None), destination)
            .await?;
    }
    loop {
        tokio::select! {
            change = gate.changed() => {
                if change.is_err() { return Ok(()) };
                let active = gate.borrow_and_update().open();
                if open != active {
                    open = active;
                    socket.send_to(&announcement.response(if open { TTL } else { 0 }, None), destination).await?;
                }
            }
            _ = advertise.tick(), if open => {
                socket.send_to(&announcement.response(TTL, None), destination).await?;
            }
            received = socket.recv_from(&mut packet), if open => {
                let (size, source) = received?;
                let SocketAddr::V4(source) = source else { continue };
                if link.contains(*source.ip()) && let Some(question) = announcement.question(&packet[..size]) {
                    let legacy = source.port() != PORT;
                    let target = if legacy || question.unicast { source } else { destination };
                    let echo = legacy.then_some((&packet[..size], question.end));
                    socket.send_to(&announcement.response(TTL, echo), target).await?;
                }
            }
        }
    }
}

fn socket(link: Link) -> io::Result<UdpSocket> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT).into())?;
    socket.set_multicast_if_v4(&link.ip)?;
    socket.set_multicast_ttl_v4(255)?;
    socket.set_multicast_loop_v4(true)?;
    socket.join_multicast_v4(&GROUP, &link.ip)?;
    socket.set_nonblocking(true)?;
    UdpSocket::from_std(socket.into())
}

struct Announcement {
    instance: String,
    host: String,
    text: Vec<u8>,
    address: Ipv4Addr,
    port: u16,
}

impl Announcement {
    fn new(device: &Device, address: Ipv4Addr, port: u16) -> Self {
        let label = &device.id[..8];
        let mut text = Vec::new();
        txt(&mut text, &format!("id={}", device.id));
        txt(&mut text, &format!("name={}", device.name));
        Self {
            instance: format!("koba-{label}.{SERVICE}"),
            host: format!("koba-{label}.local"),
            text,
            address,
            port,
        }
    }

    fn response(&self, ttl: u32, echo: Option<(&[u8], usize)>) -> Vec<u8> {
        let mut packet = Vec::with_capacity(400);
        let legacy = echo.is_some();
        let id = echo.map_or(0, |(query, _)| read16(query, 0).unwrap_or_default());
        let questions = echo.map_or(0, |(query, _)| read16(query, 4).unwrap_or_default());
        for field in [id, 0x8400, questions, 4, 0, 0] {
            put16(&mut packet, field);
        }
        if let Some((query, end)) = echo {
            packet.extend_from_slice(&query[12..end]);
        }
        let ttl = if legacy { ttl.min(10) } else { ttl };
        record(
            &mut packet,
            SERVICE,
            12,
            ttl,
            &wire_name(&self.instance),
            false,
        );
        let mut endpoint = vec![0; 4];
        put16(&mut endpoint, self.port);
        endpoint.extend(wire_name(&self.host));
        record(&mut packet, &self.instance, 33, ttl, &endpoint, !legacy);
        record(&mut packet, &self.instance, 16, ttl, &self.text, !legacy);
        record(
            &mut packet,
            &self.host,
            1,
            ttl,
            &self.address.octets(),
            !legacy,
        );
        packet
    }

    fn question(&self, packet: &[u8]) -> Option<Question> {
        if packet.len() < 12 || read16(packet, 2)? & 0x8000 != 0 {
            return None;
        }
        let questions = read16(packet, 4)?;
        if questions == 0 || questions > 16 {
            return None;
        }
        let mut offset = 12;
        let mut relevant = false;
        let mut unicast = false;
        for _ in 0..questions {
            let (name, end) = name_at(packet, offset)?;
            let kind = read16(packet, end)?;
            let class = read16(packet, end + 2)?;
            offset = end + 4;
            if class & 0x7fff == 1
                && ((name == SERVICE && matches!(kind, 12 | 255))
                    || (name == self.instance && matches!(kind, 16 | 33 | 255))
                    || (name == self.host && matches!(kind, 1 | 255)))
            {
                relevant = true;
                unicast |= class & 0x8000 != 0;
            }
        }
        relevant.then_some(Question {
            end: offset,
            unicast,
        })
    }
}

struct Question {
    end: usize,
    unicast: bool,
}

fn name_at(packet: &[u8], start: usize) -> Option<(String, usize)> {
    let mut position = start;
    let mut consumed = None;
    let mut label_bytes = Vec::new();
    for _ in 0..32 {
        let kind = *packet.get(position)?;
        match kind {
            0 => {
                return Some((
                    String::from_utf8(label_bytes).ok()?.to_ascii_lowercase(),
                    consumed.unwrap_or(position + 1),
                ));
            }
            0xc0..=0xff => {
                let pointer = usize::from(read16(packet, position)? & 0x3fff);
                if pointer >= position {
                    return None;
                }
                consumed.get_or_insert(position + 2);
                position = pointer;
            }
            1..=63 => {
                let end = position + 1 + usize::from(kind);
                if !label_bytes.is_empty() {
                    label_bytes.push(b'.');
                }
                label_bytes.extend_from_slice(packet.get(position + 1..end)?);
                if label_bytes.len() > 253 {
                    return None;
                }
                position = end;
            }
            _ => return None,
        }
    }
    None
}

fn wire_name(name: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for label in name.split('.') {
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out
}

fn txt(target: &mut Vec<u8>, value: &str) {
    if let Ok(length) = u8::try_from(value.len()) {
        target.push(length);
        target.extend_from_slice(value.as_bytes());
    }
}

fn record(packet: &mut Vec<u8>, name: &str, kind: u16, ttl: u32, data: &[u8], flush: bool) {
    packet.extend(wire_name(name));
    put16(packet, kind);
    put16(packet, if flush { 0x8001 } else { 1 });
    packet.extend_from_slice(&ttl.to_be_bytes());
    put16(packet, data.len() as u16);
    packet.extend_from_slice(data);
}

fn read16(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn put16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_be_bytes());
}
