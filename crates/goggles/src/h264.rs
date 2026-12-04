//! Minimal H.264 Annex-B helpers: a port of src/common/h264.py.

/// NAL units of an Annex-B byte string, without start codes (3- or 4-byte).
pub fn split_nals(data: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    let mut nals = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).map_or(data.len(), |&next| next - 3);
        let mut nal = &data[s..end.max(s)];
        while let [rest @ .., 0] = nal {
            nal = rest; // a 4-byte start code's leading zero, and trailing zeros
        }
        if !nal.is_empty() {
            nals.push(nal);
        }
    }
    nals
}

pub fn nal_type(nal: &[u8]) -> u8 {
    nal[0] & 0x1F
}

pub fn is_idr_au(au: &[u8]) -> bool {
    split_nals(au).iter().any(|n| nal_type(n) == 5)
}

#[derive(Debug, Default)]
pub struct Sps {
    pub profile_idc: u8,
    pub constraint_flags: u8,
    pub level_idc: u8,
    pub num_ref_frames: u32,
    pub width: u32,
    pub height: u32,
}

pub fn parse_sps(nal: &[u8]) -> Result<Sps, String> {
    let [_, profile_idc, constraint_flags, level_idc, ..] = *nal else { return Err("SPS too short".into()) };
    let mut pos = 32; // bit position, after the NAL header, profile, constraint flags and level
    let mut bit = || -> Result<u32, String> {
        let byte = nal.get(pos >> 3).ok_or("SPS ends early")?;
        pos += 1;
        Ok((byte >> (7 - ((pos - 1) & 7)) & 1) as u32)
    };
    let ue = |bit: &mut dyn FnMut() -> Result<u32, String>| -> Result<u32, String> {
        let mut zeros = 0;
        while bit()? == 0 {
            zeros += 1;
        }
        let rest = (0..zeros).try_fold(0, |v, _| Ok::<_, String>(v << 1 | bit()?))?;
        Ok((1 << zeros) - 1 + rest)
    };
    ue(&mut bit)?; // seq_parameter_set_id
    ue(&mut bit)?; // log2_max_frame_num - 4
    ue(&mut bit)?; // pic_order_cnt_type (2 in the app's stream)
    let num_ref_frames = ue(&mut bit)?;
    bit()?; // gaps_in_frame_num_value_allowed_flag
    let (w_mbs, h_mbs) = (ue(&mut bit)? + 1, ue(&mut bit)? + 1);
    bit()?; // frame_mbs_only_flag: 1 in Baseline
    bit()?; // direct_8x8_inference_flag
    let mut crop = [0; 4];
    if bit()? == 1 {
        for c in &mut crop {
            *c = ue(&mut bit)?;
        }
    }
    // 4:2:0 progressive: crop units are 2 pixels each way
    let (width, height) = (w_mbs * 16 - 2 * (crop[0] + crop[1]), h_mbs * 16 - 2 * (crop[2] + crop[3]));
    Ok(Sps { profile_idc, constraint_flags, level_idc, num_ref_frames, width, height })
}

/// Keeps only the NAL types the app sends (P/IDR slices, SPS, PPS), each behind a 4-byte start code.
pub fn app_layout(au: &[u8]) -> Vec<u8> {
    split_nals(au)
        .into_iter()
        .filter(|n| matches!(nal_type(n), 1 | 5 | 7 | 8))
        .flat_map(|n| [&[0, 0, 0, 1][..], n].concat())
        .collect()
}
