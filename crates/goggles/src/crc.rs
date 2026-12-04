//! DJI DUML v1 checksums (parameters verified on captured app packets, work/PROTOCOL.md §9.1).

const fn table(poly: u16) -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u16;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { (c >> 1) ^ poly } else { c >> 1 };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
}

const T8: [u16; 256] = table(0x8C);
const T16: [u16; 256] = table(0x8408);

/// CRC-8, init 0x77, reflected poly 0x8C.
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0x77u8, |c, &b| T8[(c ^ b) as usize] as u8)
}

/// CRC-16, init 0x3692, reflected poly 0x8408.
pub fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0x3692u16, |c, &b| (c >> 8) ^ T16[((c ^ b as u16) & 0xFF) as usize])
}
