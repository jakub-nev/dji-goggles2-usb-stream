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
