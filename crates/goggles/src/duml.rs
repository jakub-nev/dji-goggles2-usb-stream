//! DUML v1 packets and the video packetizer: a port of src/pc_sender/usb_link.py.

/// Addresses: the PC on the cable, and the goggles' two endpoints.
pub const PC: u8 = 0x2A;
pub const GOGGLES: u8 = 0x1C;
pub const GOGGLES_VIDEO: u8 = 0x3C;

pub type Cmd = (u8, u8);
pub const HEARTBEAT: Cmd = (0x00, 0x00);
pub const IDENTITY: Cmd = (0x00, 0xFF);
pub const SIM_MODE: Cmd = (0x0B, 0x1A);
pub const VIDEO: Cmd = (0x0B, 0x53);

pub const VIDEO_HEADER: usize = 32;
/// Frames from ~65 KB up left the goggles black until a power cycle (goggles-bridge's docs).
pub const MAX_FRAME: usize = 56_000;

/// The highest bitrate whose frames stay under MAX_FRAME: the encoder sizes a frame to about kbps / fps
/// (one-frame VBV), with 20% headroom for IDRs. Above it every frame is dropped and the picture freezes.
pub fn max_kbps(fps: u32) -> u32 {
    (MAX_FRAME as u64 * 8 * 8 / 10 * fps as u64 / 1000) as u32
}

/// Takes the complete, CRC-checked v1 packets off the front of buf, skipping garbage bytes.
/// A partial packet at the end stays in buf.
pub fn split_v1(buf: &mut Vec<u8>) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    while buf.len() - i >= 4 {
        let n = (buf[i + 1] as usize | (buf[i + 2] as usize) << 8) & 0x3FF;
        if buf[i] != 0x55 || buf[i + 2] >> 2 != 1 || n < 13 || crate::crc::crc8(&buf[i..i + 3]) != buf[i + 3] {
            i += 1;
            continue;
        }
        if buf.len() - i < n {
            break;
        }
        let p = &buf[i..i + n];
        if crate::crc::crc16(&p[..n - 2]) == u16::from_le_bytes([p[n - 2], p[n - 1]]) {
            out.push(p.to_vec());
            i += n;
        } else {
            i += 1;
        }
    }
    buf.drain(..i);
    out
}

/// H.264 bytes per packet: v1's 10-bit length leaves 1023 - 13 - 32.
pub const PIECE: usize = 1023 - 13 - VIDEO_HEADER;

/// One frame as 0b/53 packets from the PC to 0x3C, no ack: pieces of at most PIECE bytes, each behind
/// the video header. seq and piece_no advance by one per piece, wrapping.
pub fn video_packets(au: &[u8], t_ms: i64, seq: &mut u16, piece_no: &mut u32) -> Vec<u8> {
    let count = au.len().div_ceil(PIECE);
    let mut out = Vec::with_capacity(au.len() + count * (13 + VIDEO_HEADER));
    for (k, piece) in au.chunks(PIECE).enumerate() {
        let head = video_header(*piece_no, count > 1, k == count - 1, k == 0, t_ms, piece.len() as u32);
        out.extend(v1(PC, GOGGLES_VIDEO, *seq, VIDEO, &[&head[..], piece].concat(), 0, false));
        *seq = seq.wrapping_add(1);
        *piece_no = piece_no.wrapping_add(1);
    }
    out
}

/// The app's 32-byte video header (work/PROTOCOL.md §9.5): flags, piece counter, t, header size, length, first flag.
/// t is Unix ms as the app sends it: a signed 32-bit value widened to 64 bits.
pub fn video_header(piece_no: u32, split: bool, last: bool, first: bool, t_ms: i64, n: u32) -> [u8; VIDEO_HEADER] {
    let mut h = [0; VIDEO_HEADER];
    h[1] = split as u8;
    h[2] = last as u8;
    h[4..8].copy_from_slice(&piece_no.to_le_bytes());
    h[8..16].copy_from_slice(&(t_ms as i32 as i64).to_le_bytes());
    h[16..20].copy_from_slice(&(VIDEO_HEADER as u32).to_le_bytes());
    h[20..24].copy_from_slice(&n.to_le_bytes());
    h[24] = first as u8;
    h
}

/// One DUML v1 packet: 0x55, 10-bit length + version 1, crc8, sender, receiver, seq, flags, cmd, payload, crc16.
pub fn v1(sender: u8, receiver: u8, seq: u16, cmd: Cmd, payload: &[u8], ack: u8, response: bool) -> Vec<u8> {
    let n = 13 + payload.len();
    let mut p = vec![0x55, n as u8, (n >> 8) as u8 | 0x04];
    p.push(crate::crc::crc8(&p));
    p.extend([sender, receiver]);
    p.extend(seq.to_le_bytes());
    p.extend([(response as u8) << 7 | ack << 5, cmd.0, cmd.1]);
    p.extend(payload);
    p.extend(crate::crc::crc16(&p).to_le_bytes());
    p
}
