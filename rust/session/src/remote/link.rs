use std::net::Ipv4Addr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Link {
    pub ip: Ipv4Addr,
    pub prefix_length: u8,
    pub mac: Option<[u8; 6]>,
}

impl Link {
    pub fn contains(self, source: Ipv4Addr) -> bool {
        let shift = 32 - u32::from(self.prefix_length);
        let mask = u32::MAX.checked_shl(shift).unwrap_or_default();
        u32::from(self.ip) & mask == u32::from(source) & mask
    }

    pub fn mac_text(self) -> Option<String> {
        self.mac.map(|bytes| {
            bytes
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<Vec<_>>()
                .join(":")
        })
    }
}
