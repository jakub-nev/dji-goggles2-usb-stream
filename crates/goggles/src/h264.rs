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
    // pic_order_cnt_type: 2 in the app's stream; 0 and 1 add fields (se values read as ue: same bits)
    match ue(&mut bit)? {
        0 => {
            ue(&mut bit)?; // log2_max_pic_order_cnt_lsb - 4
        }
        1 => {
            bit()?; // delta_pic_order_always_zero_flag
            ue(&mut bit)?; // offset_for_non_ref_pic
            ue(&mut bit)?; // offset_for_top_to_bottom_field
            for _ in 0..ue(&mut bit)? {
                ue(&mut bit)?; // offset_for_ref_frame[i]
            }
        }
        _ => {}
    }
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

/// Checks an access unit against what the goggles' decoder takes (the DJI app's stream): one slice per
/// frame, and in an SPS Baseline profile, at most one reference frame and 1920×1080. The error says
/// which rule an encoder broke, in words a pilot can pass on.
pub fn goggles_rules(au: &[u8]) -> Result<(), String> {
    let nals = split_nals(au);
    let slices = nals.iter().filter(|n| matches!(nal_type(n), 1 | 5)).count();
    if slices != 1 {
        return Err(format!("the encoder makes {slices} slices per frame; the goggles need 1"));
    }
    for nal in nals.iter().filter(|n| nal_type(n) == 7) {
        // the profile first: other profiles have SPS fields parse_sps doesn't read
        let profile = nal.get(1).copied().unwrap_or(0);
        if profile != 66 {
            return Err(format!("the encoder uses H.264 profile {profile}; the goggles need Baseline (66)"));
        }
        let sps = parse_sps(nal)?;
        if sps.num_ref_frames > 1 {
            return Err(format!("the encoder makes {} reference frames; the goggles need 1", sps.num_ref_frames));
        }
        if (sps.width, sps.height) != (1920, 1080) {
            return Err(format!("the encoder makes {}×{}; the goggles need 1920×1080", sps.width, sps.height));
        }
    }
    Ok(())
}

/// The last SPS and PPS seen, put back in front of an IDR that comes without them (the goggles need
/// them before every IDR; some encoders send them once).
#[derive(Default)]
pub struct ParamSets {
    sps: Vec<u8>,
    pps: Vec<u8>,
}

impl ParamSets {
    /// Remembers SPS and PPS from an Annex-B sequence header (MF_MT_MPEG_SEQUENCE_HEADER).
    pub fn remember_header(&mut self, header: &[u8]) {
        for nal in split_nals(header) {
            match nal_type(nal) {
                7 => self.sps = nal.to_vec(),
                8 => self.pps = nal.to_vec(),
                _ => {}
            }
        }
    }

    /// The access unit with 4-byte start codes, and the remembered SPS and PPS in front if it is an
    /// IDR without them.
    pub fn fill(&mut self, au: &[u8]) -> Vec<u8> {
        self.remember_header(au);
        let nals = split_nals(au);
        let has = |t: u8| nals.iter().any(|n| nal_type(n) == t);
        let mut out = Vec::with_capacity(au.len() + self.sps.len() + self.pps.len() + 8);
        if has(5) && !(has(7) && has(8)) && !self.sps.is_empty() && !self.pps.is_empty() {
            for n in [&self.sps, &self.pps] {
                out.extend([0, 0, 0, 1]);
                out.extend_from_slice(n);
            }
        }
        for n in nals {
            out.extend([0, 0, 0, 1]);
            out.extend_from_slice(n);
        }
        out
    }
}
