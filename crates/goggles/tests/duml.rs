//! DUML v1 and the video packetizer against golden vectors from the Python reference (src/tools/make_golden.py).
use goggles::crc::{crc8, crc16};
use goggles::duml::*;

fn golden(name: &str) -> Vec<u8> {
    let line = include_str!("golden.txt")
        .lines()
        .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no golden vector {name}"));
    (0..line.len()).step_by(2).map(|i| u8::from_str_radix(&line[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn crc_check_values() {
    assert_eq!(vec![crc8(b"123456789")], golden("crc8_123456789"));
    assert_eq!(crc16(b"123456789").to_le_bytes().to_vec(), golden("crc16_123456789"));
}

#[test]
fn handshake_packets_match_python() {
    let hb = [0x00, 0x00, 0x20, 0x00, 0x00, 0x00];
    assert_eq!(v1(PC, GOGGLES, 0, HEARTBEAT, &hb, 2, false), golden("heartbeat_seq0"));
    assert_eq!(v1(PC, GOGGLES_VIDEO, 1, IDENTITY, &[0], 2, false), golden("identity_seq1"));
    assert_eq!(v1(PC, GOGGLES, 0xFFFF, SIM_MODE, &[1, 1, 0, 0], 2, false), golden("simmode_seq65535"));
    assert_eq!(v1(GOGGLES, PC, 7, SIM_MODE, &[0], 0, true), golden("sim_reply"));
}

const T: i64 = 1_793_000_000_000;

#[test]
fn video_header_matches_python() {
    assert_eq!(video_header(0, false, true, true, T, 978).to_vec(), golden("vh_plain"));
    // piece_no 2^32 + 2 wraps to 2; t = 2^31 + 5 becomes a negative signed 32-bit value
    assert_eq!(video_header(2, true, false, false, 2_147_483_653, 17).to_vec(), golden("vh_wrap"));
}

#[test]
fn video_packets_match_python() {
    let au: Vec<u8> = (0..12).flat_map(|_| 0..=255u8).collect();
    let (mut seq, mut piece_no) = (65534u16, 0u32);
    assert_eq!(video_packets(&au, T, &mut seq, &mut piece_no), golden("au_3072_seq65534"));
    assert_eq!((seq, piece_no), (2, 4));

    let au: Vec<u8> = (0..8).flat_map(|_| 0..=255u8).take(1956).collect();
    assert_eq!(video_packets(&au, T, &mut 0, &mut 0), golden("au_1956_seq0"));
    assert_eq!(video_packets(&[0; 979], T, &mut 0, &mut 0), golden("au_979_seq0"));
}

#[test]
fn split_v1_skips_garbage_and_keeps_partial() {
    let (hb, id) = (golden("heartbeat_seq0"), golden("identity_seq1"));
    let mut buf = [&[0x00, 0x55][..], &hb, &id[..5]].concat();
    assert_eq!(split_v1(&mut buf), vec![hb]);
    assert_eq!(buf, id[..5]);
}

#[test]
fn quality_ceiling_keeps_frames_under_the_cap() {
    // the encoder sizes a frame to about kbps / fps; 20% headroom under MAX_FRAME for IDRs
    assert_eq!(max_kbps(100), 35_840);
    assert_eq!(max_kbps(60), 21_504);
    for fps in [30, 60, 100, 120] {
        let frame_bytes = max_kbps(fps) as usize * 1000 / 8 / fps as usize;
        assert!(frame_bytes <= MAX_FRAME * 8 / 10, "{fps} fps: {frame_bytes} B");
    }
}
