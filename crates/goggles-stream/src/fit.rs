//! The 1920x1080 output and how a source of any size goes into it: Fit (black bars) or Fill (edges cut).
pub const OUT_W: u32 = 1920;
pub const OUT_H: u32 = 1080;

/// Aspect-fit (sw x sh) into (dw x dh): (x, y, w, h), all even for NV12's half-size chroma.
pub fn fit_rect(sw: u32, sh: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32) {
    let (sw, sh, dw, dh) = (sw as u64, sh as u64, dw as u64, dh as u64);
    let (w, h) = if sw * dh >= dw * sh { (dw, sh * dw / sw) } else { (sw * dh / sh, dh) };
    let (w, h) = (w & !1, h & !1);
    ((((dw - w) / 2) & !1) as u32, (((dh - h) / 2) & !1) as u32, w as u32, h as u32)
}

/// The centred part of (sw x sh) with the shape of (dw x dh): (x, y, w, h), even as in fit_rect. Fill
/// scales it to the whole output; the rest of the source is cut off.
pub fn fill_rect(sw: u32, sh: u32, dw: u32, dh: u32) -> (u32, u32, u32, u32) {
    let (sw, sh, dw, dh) = (sw as u64, sh as u64, dw as u64, dh as u64);
    let (w, h) = if sw * dh >= dw * sh { (sh * dw / dh, sh) } else { (sw, sw * dh / dw) };
    let (w, h) = (w & !1, h & !1);
    ((((sw - w) / 2) & !1) as u32, (((sh - h) / 2) & !1) as u32, w as u32, h as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rect_cases() {
        assert_eq!(fit_rect(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fit_rect(2560, 1440, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fit_rect(3440, 1440, 1920, 1080), (0, 138, 1920, 802)); // h 803.7 -> 802, y 139 -> 138
        assert_eq!(fit_rect(1280, 1024, 1920, 1080), (284, 0, 1350, 1080)); // x 285 -> 284
        assert_eq!(fit_rect(1080, 1920, 1920, 1080), (656, 0, 606, 1080)); // w 607.5 -> 606, x 657 -> 656
    }

    #[test]
    fn fill_rect_cases() {
        // the centred part of the source with the goggles' 16:9 shape
        assert_eq!(fill_rect(1920, 1080, 1920, 1080), (0, 0, 1920, 1080));
        assert_eq!(fill_rect(2560, 1440, 1920, 1080), (0, 0, 2560, 1440));
        assert_eq!(fill_rect(3440, 1440, 1920, 1080), (440, 0, 2560, 1440)); // ultrawide: the sides go
        assert_eq!(fill_rect(1280, 1024, 1920, 1080), (0, 152, 1280, 720)); // 5:4: top and bottom go
        assert_eq!(fill_rect(1080, 1920, 1920, 1080), (0, 656, 1080, 606)); // h 607.5 -> 606, y 657 -> 656
    }
}
