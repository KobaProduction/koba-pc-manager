use std::{ffi::CStr, io, net::Ipv4Addr, path::Path, ptr};

pub use super::link::Link;

struct Ifaces(*mut libc::ifaddrs);

impl Drop for Ifaces {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            // getifaddrs owns and frees the nested records in the returned list.
            unsafe { libc::freeifaddrs(self.0) };
        }
    }
}

#[allow(unsafe_code)]
pub fn links() -> io::Result<Vec<Link>> {
    let mut list = Ifaces(ptr::null_mut());
    // The address list stays alive while we copy individual IPv4 records.
    if unsafe { libc::getifaddrs(&mut list.0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut result = Vec::new();
    let mut next = list.0;
    for _ in 0..256 {
        let Some(address) = (unsafe { next.as_ref() }) else {
            break;
        };
        next = address.ifa_next;
        if let Some(link) = record(address)
            && !result.contains(&link)
        {
            result.push(link);
        }
    }
    Ok(result)
}

#[allow(unsafe_code)]
fn record(entry: &libc::ifaddrs) -> Option<Link> {
    let flags = entry.ifa_flags as libc::c_int;
    if flags & (libc::IFF_UP | libc::IFF_MULTICAST) != libc::IFF_UP | libc::IFF_MULTICAST
        || flags & (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) != 0
        || entry.ifa_name.is_null()
    {
        return None;
    }
    let name = unsafe { CStr::from_ptr(entry.ifa_name) }.to_str().ok()?;
    if !name
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return None;
    }
    let device = Path::new("/sys/class/net").join(name);
    if !device.join("device").exists() && !device.join("wireless").is_dir() {
        return None;
    }
    let ip = ipv4(entry.ifa_addr)?;
    let mask = u32::from(ipv4(entry.ifa_netmask)?);
    let prefix = mask.leading_ones();
    if prefix == 0
        || mask.trailing_zeros() + prefix != 32
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip == Ipv4Addr::BROADCAST
    {
        return None;
    }
    Some(Link {
        ip,
        prefix_length: prefix as u8,
        mac: mac(&device),
    })
}

#[allow(unsafe_code)]
fn ipv4(address: *const libc::sockaddr) -> Option<Ipv4Addr> {
    // ifaddrs provides a sockaddr_in whenever sa_family is AF_INET.
    let header = unsafe { address.as_ref() }?;
    if i32::from(header.sa_family) != libc::AF_INET {
        return None;
    }
    let address = unsafe { address.cast::<libc::sockaddr_in>().read_unaligned() };
    Some(Ipv4Addr::from(address.sin_addr.s_addr.to_ne_bytes()))
}

fn mac(device: &Path) -> Option<[u8; 6]> {
    let address = std::fs::read_to_string(device.join("address")).ok()?;
    let bytes: Vec<_> = address
        .trim()
        .split(':')
        .map(|part| u8::from_str_radix(part, 16))
        .collect::<Result<_, _>>()
        .ok()?;
    let address: [u8; 6] = bytes.try_into().ok()?;
    (address != [0; 6] && address[0] & 1 == 0).then_some(address)
}
