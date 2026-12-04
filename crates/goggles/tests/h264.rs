//! H.264 helpers: NAL splitting, IDR detection, the app's NAL layout, SPS fields.
use goggles::h264::*;

const SPS: [u8; 10] = [0x67, 0x42, 0x00, 0x28, 0xda, 0x01, 0xe0, 0x08, 0x9f, 0x95]; // the app's (NOTES 2026-10-30)

fn idr_au() -> Vec<u8> {
    [&[0, 0, 0, 1][..], &SPS, &[0, 0, 0, 1, 0x68, 0xce], &[0, 0, 1, 0x65, 0x88]].concat()
}

#[test]
fn split_and_types() {
    let au = idr_au();
    assert_eq!(split_nals(&au).iter().map(|n| nal_type(n)).collect::<Vec<_>>(), [7, 8, 5]);
    assert!(is_idr_au(&au));
}

#[test]
fn app_layout_drops_aud_and_sei() {
    let au = [&[0, 0, 0, 1, 0x09, 0xf0][..], &[0, 0, 1, 0x06, 0x05, 0x01, 0x00, 0x80], &idr_au()].concat();
    let want = [&[0, 0, 0, 1][..], &SPS, &[0, 0, 0, 1, 0x68, 0xce], &[0, 0, 0, 1, 0x65, 0x88]].concat();
    assert_eq!(app_layout(&au), want);
}

#[test]
fn parses_app_sps() {
    let sps = parse_sps(&SPS).unwrap();
    assert_eq!((sps.profile_idc, sps.level_idc), (66, 40));
    assert_eq!(sps.num_ref_frames, 1);
    assert_eq!((sps.width, sps.height), (1920, 1080));
}

#[test]
fn parses_720p_sps_with_three_refs() {
    // Built by hand, no cropping; src/common/h264.py parse_sps reads it as 1280x720, num_ref_frames 3.
    let sps = parse_sps(&[0x67, 0x42, 0xc0, 0x1f, 0x95, 0x90, 0x05, 0x00, 0x5b, 0x90]).unwrap();
    assert_eq!(sps.num_ref_frames, 3);
    assert_eq!((sps.width, sps.height), (1280, 720));
}

/// An SPS NAL built bit by bit: POC type 2, no VUI; `crop_bottom` in 2-pixel units.
fn sps(profile: u8, refs: u32, w_mbs: u32, h_mbs: u32, crop_bottom: u32) -> Vec<u8> {
    sps_poc(profile, refs, w_mbs, h_mbs, crop_bottom, 2)
}

/// As sps(), with picture order count type `poc` (0, 1 or 2: all legal in Baseline).
fn sps_poc(profile: u8, refs: u32, w_mbs: u32, h_mbs: u32, crop_bottom: u32, poc: u32) -> Vec<u8> {
    let mut bits: Vec<u8> = Vec::new();
    let mut ue = |bits: &mut Vec<u8>, v: u32| {
        let x = v + 1;
        let n = 32 - x.leading_zeros();
        bits.extend(std::iter::repeat_n(0, n as usize - 1));
        bits.extend((0..n).rev().map(|i| ((x >> i) & 1) as u8));
    };
    for v in [0, 0, poc] {
        ue(&mut bits, v); // sps id, log2_max_frame_num - 4, POC type
    }
    match poc {
        0 => ue(&mut bits, 2), // log2_max_pic_order_cnt_lsb - 4
        1 => {
            bits.push(0); // delta_pic_order_always_zero
            ue(&mut bits, 1); // offset_for_non_ref_pic = -1 (se)
            ue(&mut bits, 0); // offset_for_top_to_bottom_field = 0 (se)
            ue(&mut bits, 2); // two offsets in the cycle
            ue(&mut bits, 1); // offset_for_ref_frame = 1 (se)
            ue(&mut bits, 3); // offset_for_ref_frame = 2 (se)
        }
        _ => {}
    }
    ue(&mut bits, refs);
    bits.push(0); // gaps allowed
    ue(&mut bits, w_mbs - 1);
    ue(&mut bits, h_mbs - 1);
    bits.extend([1, 1]); // frame_mbs_only, direct_8x8
    bits.push(u8::from(crop_bottom > 0));
    if crop_bottom > 0 {
        for v in [0, 0, 0, crop_bottom] {
            ue(&mut bits, v);
        }
    }
    bits.extend([0, 1]); // no VUI, RBSP stop bit
    while bits.len() % 8 != 0 {
        bits.push(0);
    }
    let body = bits.chunks(8).map(|c| c.iter().fold(0, |b, &bit| b << 1 | bit));
    [0x67, profile, 0, 40].into_iter().chain(body).collect()
}

fn au(nals: &[&[u8]]) -> Vec<u8> {
    nals.iter().flat_map(|n| [&[0, 0, 0, 1][..], n].concat()).collect()
}

const PPS: [u8; 4] = [0x68, 0xce, 0x38, 0x80];
const IDR: [u8; 4] = [0x65, 0x88, 0x84, 0x21]; // slices end in a non-zero byte (split_nals drops trailing zeros)
const P: [u8; 4] = [0x41, 0x9a, 0x02, 0x10];

#[test]
fn sps_helper_matches_the_parser() {
    let s = parse_sps(&sps(66, 1, 120, 68, 4)).unwrap();
    assert_eq!((s.profile_idc, s.num_ref_frames, s.width, s.height), (66, 1, 1920, 1080));
}

#[test]
fn parses_sps_of_every_poc_type() {
    // POC types 0 and 1 have extra fields before num_ref_frames; an AMD or Intel encoder may use them
    for poc in [0, 1, 2] {
        let s = parse_sps(&sps_poc(66, 1, 120, 68, 4, poc)).unwrap();
        assert_eq!((s.num_ref_frames, s.width, s.height), (1, 1920, 1080), "POC type {poc}");
    }
}

#[test]
fn rules_accept_the_dji_app_stream() {
    assert_eq!(goggles_rules(&au(&[&SPS, &PPS, &IDR])), Ok(()));
}

#[test]
fn rules_reject_three_reference_frames() {
    let e = goggles_rules(&au(&[&sps(66, 3, 120, 68, 4), &PPS, &IDR])).unwrap_err();
    assert!(e.contains("3 reference frames"), "{e}");
}

#[test]
fn rules_reject_high_profile() {
    let e = goggles_rules(&au(&[&sps(100, 1, 120, 68, 4), &PPS, &IDR])).unwrap_err();
    assert!(e.contains("profile 100"), "{e}");
}

#[test]
fn rules_reject_two_slices() {
    let e = goggles_rules(&au(&[&SPS, &PPS, &IDR, &IDR])).unwrap_err();
    assert!(e.contains("2 slices"), "{e}");
}

#[test]
fn rules_reject_720p() {
    let e = goggles_rules(&au(&[&sps(66, 1, 80, 45, 0), &PPS, &IDR])).unwrap_err();
    assert!(e.contains("1280×720"), "{e}");
}

#[test]
fn rules_check_slices_on_p_frames() {
    assert_eq!(goggles_rules(&au(&[&P])), Ok(()));
    assert!(goggles_rules(&au(&[&P, &P])).is_err());
}

#[test]
fn param_sets_are_put_before_a_bare_idr() {
    let mut ps = ParamSets::default();
    let first = au(&[&SPS, &PPS, &IDR]);
    assert_eq!(ps.fill(&first), first);
    assert_eq!(ps.fill(&au(&[&IDR])), first, "the remembered SPS and PPS go in front");
    assert_eq!(ps.fill(&au(&[&P])), au(&[&P]), "P frames pass unchanged");
}

#[test]
fn param_sets_come_from_the_sequence_header() {
    let mut ps = ParamSets::default();
    assert_eq!(ps.fill(&au(&[&IDR])), au(&[&IDR]), "nothing remembered yet: unchanged");
    ps.remember_header(&au(&[&SPS, &PPS]));
    assert_eq!(ps.fill(&au(&[&IDR])), au(&[&SPS, &PPS, &IDR]));
}
