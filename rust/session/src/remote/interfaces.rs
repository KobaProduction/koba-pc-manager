use std::{io, mem::size_of, net::Ipv4Addr, ptr};

use windows_sys::Win32::{
    Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, ERROR_SUCCESS},
    NetworkManagement::{
        IpHelper::{
            GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
            GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
            IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_UNICAST_ADDRESS_LH,
        },
        Ndis::IfOperStatusUp,
    },
    Networking::WinSock::{AF_INET, SOCKADDR_IN},
};

pub use super::link::Link;

#[allow(unsafe_code)]
pub fn links() -> io::Result<Vec<Link>> {
    let mut size = 16_384_u32;
    for _ in 0..3 {
        let mut buffer = vec![0_usize; (size as usize).div_ceil(size_of::<usize>())];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // The aligned allocation owns all records and their nested pointers.
        let status = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_INET),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                ptr::null(),
                head,
                &mut size,
            )
        };
        match status {
            ERROR_NO_DATA => return Ok(Vec::new()),
            ERROR_SUCCESS => return Ok(collect(&buffer)),
            ERROR_BUFFER_OVERFLOW if size <= 1_048_576 => {}
            _ => return Err(io::Error::from_raw_os_error(status as i32)),
        }
    }
    Err(io::Error::other(
        "network interfaces changed during enumeration",
    ))
}

fn collect(buffer: &[usize]) -> Vec<Link> {
    let mut links = Vec::new();
    let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
    for _ in 0..128 {
        let Some(adapter) = element(buffer, next) else {
            break;
        };
        next = adapter.Next;
        if adapter.OperStatus != IfOperStatusUp
            || !matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
        {
            continue;
        }
        let mac = if adapter.PhysicalAddressLength == 6 {
            let bytes: [u8; 6] = adapter.PhysicalAddress[..6].try_into().unwrap_or_default();
            (bytes != [0; 6] && bytes[0] & 1 == 0).then_some(bytes)
        } else {
            None
        };
        let mut unicast = adapter.FirstUnicastAddress as *const IP_ADAPTER_UNICAST_ADDRESS_LH;
        for _ in 0..32 {
            let Some(entry) = element(buffer, unicast) else {
                break;
            };
            unicast = entry.Next;
            if let Some(link) = ipv4_link(buffer, entry, mac)
                && !links.iter().any(|observed: &Link| observed.ip == link.ip)
            {
                links.push(link);
                if links.len() >= 32 {
                    return links;
                }
            }
        }
    }
    links
}

#[allow(unsafe_code)]
fn ipv4_link(
    buffer: &[usize],
    entry: &IP_ADAPTER_UNICAST_ADDRESS_LH,
    mac: Option<[u8; 6]>,
) -> Option<Link> {
    if entry.Address.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
        || !(1..=32).contains(&entry.OnLinkPrefixLength)
    {
        return None;
    }
    let address = element(buffer, entry.Address.lpSockaddr.cast::<SOCKADDR_IN>())?;
    if address.sin_family != AF_INET {
        return None;
    }
    let ip = Ipv4Addr::from(unsafe { address.sin_addr.S_un.S_addr }.to_ne_bytes());
    if ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip == Ipv4Addr::BROADCAST {
        return None;
    }
    Some(Link {
        ip,
        prefix_length: entry.OnLinkPrefixLength,
        mac,
    })
}

#[allow(unsafe_code)]
fn element<T>(buffer: &[usize], pointer: *const T) -> Option<&T> {
    let start = buffer.as_ptr().addr();
    let end = start + std::mem::size_of_val(buffer);
    let address = pointer.addr();
    if address < start || address.checked_add(size_of::<T>())? > end || !pointer.is_aligned() {
        return None;
    }
    // Every record is aligned and completely inside the live Windows allocation.
    unsafe { pointer.as_ref() }
}
