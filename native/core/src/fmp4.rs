//! Just enough ISO-BMFF (fragmented MP4) to pull one H.264 keyframe out of an HLS I-frame playlist entry: the
//! decoder setup (SPS/PPS and the NAL length size) from the init segment's `avcC`, the first sample of a fragment
//! (`moof` + `mdat`, the byte range an `EXT-X-I-FRAMES-ONLY` entry points at) and both as an Annex B stream.

/// The decoder setup of an `avc1` track (the init segment's `avcC` box)
#[derive(Debug, Clone, PartialEq)]
pub struct AvcConfig {
    /// Bytes before each NAL unit in a sample (1, 2 or 4)
    pub nal_len: usize,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

fn be(data: &[u8], at: usize, n: usize) -> Option<u64> {
    let b = data.get(at..at.checked_add(n)?)?;
    Some(b.iter().fold(0u64, |v, &x| (v << 8) | x as u64))
}

/// The boxes in `data` as (type, body offset, body end, box start); a box that runs past the end is cut at the end
fn boxes(data: &[u8]) -> Vec<([u8; 4], usize, usize, usize)> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= data.len() {
        let size = be(data, at, 4).unwrap_or(0) as usize;
        let kind: [u8; 4] = data[at + 4..at + 8].try_into().unwrap();
        let (head, size) = match size {
            1 => match be(data, at + 8, 8) {
                Some(s) => (16, usize::try_from(s).unwrap_or(usize::MAX)),
                None => break,
            },
            0 => (8, data.len() - at),
            s => (8, s),
        };
        if size < head {
            break;
        }
        let end = at.saturating_add(size).min(data.len());
        out.push((kind, at + head, end, at));
        at = at.saturating_add(size);
    }
    out
}

/// The avcC box anywhere in the init segment (moov/trak/mdia/minf/stbl/stsd/avc1/avcC; found by its type, with
/// the record checked)
pub fn avc_config(init: &[u8]) -> Option<AvcConfig> {
    let mut from = 0;
    while let Some(p) = init.get(from..)?.windows(4).position(|w| w == b"avcC") {
        let body = from + p + 4;
        if let Some(c) = parse_avcc(&init[body..]) {
            return Some(c);
        }
        from = body;
    }
    None
}

fn parse_avcc(d: &[u8]) -> Option<AvcConfig> {
    if *d.first()? != 1 {
        return None;
    }
    let nal_len = (*d.get(4)? & 3) as usize + 1;
    // A count (masked), then that many 16-bit-length-prefixed parameter sets
    let list = |at: &mut usize, mask: u8| -> Option<Vec<Vec<u8>>> {
        let count = (*d.get(*at)? & mask) as usize;
        *at += 1;
        let mut v = Vec::new();
        for _ in 0..count {
            let n = be(d, *at, 2)? as usize;
            v.push(d.get(*at + 2..*at + 2 + n)?.to_vec());
            *at += 2 + n;
        }
        Some(v)
    };
    let mut at = 5;
    let sps = list(&mut at, 0x1f)?;
    let pps = list(&mut at, 0xff)?;
    if sps.is_empty() || pps.is_empty() {
        return None;
    }
    Some(AvcConfig { nal_len, sps, pps })
}

/// The first sample of a fragment: `moof` (its `traf`'s `tfhd`/`trun`) then the `mdat` it points into. The data
/// may end before the mdat does (an I-frame entry's byte range ends with its keyframe).
pub fn first_sample(frag: &[u8]) -> Option<&[u8]> {
    let top = boxes(frag);
    let &(_, moof_body, moof_end, moof_start) = top.iter().find(|b| &b.0 == b"moof")?;
    let traf = boxes(&frag[moof_body..moof_end]).into_iter().find(|b| &b.0 == b"traf")?;
    let traf = &frag[moof_body + traf.1..moof_body + traf.2];
    let inner = boxes(traf);
    let mut default_size = None;
    // A base-data-offset counts from the start of the file, which a fetched byte range does not know
    let mut file_base = false;
    if let Some(&(_, s, e, _)) = inner.iter().find(|b| &b.0 == b"tfhd") {
        let t = &traf[s..e];
        let flags = be(t, 1, 3)? as u32;
        let mut at = 8; // version/flags + track id
        if flags & 0x1 != 0 {
            file_base = true;
            at += 8;
        }
        if flags & 0x2 != 0 {
            at += 4;
        }
        if flags & 0x8 != 0 {
            at += 4;
        }
        if flags & 0x10 != 0 {
            default_size = be(t, at, 4);
        }
    }
    let &(_, s, e, _) = inner.iter().find(|b| &b.0 == b"trun")?;
    let t = &traf[s..e];
    let flags = be(t, 1, 3)? as u32;
    let count = be(t, 4, 4)?;
    let mut at = 8;
    let data_offset = if flags & 0x1 != 0 {
        let o = be(t, at, 4)? as u32 as i32;
        at += 4;
        Some(o)
    } else {
        None
    };
    if flags & 0x4 != 0 {
        at += 4;
    }
    if flags & 0x100 != 0 {
        at += 4;
    }
    let size = if count > 0 && flags & 0x200 != 0 { be(t, at, 4) } else { default_size };
    let start = match data_offset.filter(|_| !file_base) {
        Some(o) => usize::try_from(moof_start as i64 + o as i64).ok()?,
        // No offset: the mdat's payload right after the moof
        None => top.iter().find(|b| &b.0 == b"mdat" && b.1 >= moof_end)?.1,
    };
    let end = match size {
        Some(n) => start.saturating_add(n as usize).min(frag.len()),
        None => frag.len(),
    };
    frag.get(start..end).filter(|s| !s.is_empty())
}

/// A sample's length-prefixed NAL units as an Annex B stream led by the SPS and PPS (what a decoder takes)
pub fn annex_b(cfg: &AvcConfig, sample: &[u8]) -> Vec<u8> {
    const START: [u8; 4] = [0, 0, 0, 1];
    let mut out = Vec::with_capacity(sample.len() + 64);
    for p in cfg.sps.iter().chain(&cfg.pps) {
        out.extend_from_slice(&START);
        out.extend_from_slice(p);
    }
    let mut at = 0;
    while at + cfg.nal_len <= sample.len() {
        let n = be(sample, at, cfg.nal_len).unwrap_or(0) as usize;
        at += cfg.nal_len;
        let end = at.saturating_add(n).min(sample.len());
        if n == 0 {
            continue;
        }
        out.extend_from_slice(&START);
        out.extend_from_slice(&sample[at..end]);
        at = end;
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// 3 frames of ffmpeg's testsrc2 at 160x90, H.264 Constrained Baseline, one IDR per fragment (moof+mdat each),
    /// as `-movflags frag_keyframe+empty_moov+default_base_moof` writes it: an I-frame playlist's shape
    pub const TESTSRC: &[u8] = include_bytes!("../tests/fixtures/iframe_testsrc.mp4");

    /// (init segment, first fragment) of the fixture
    pub fn split(file: &[u8]) -> (&[u8], &[u8]) {
        let top = boxes(file);
        let moof = top.iter().position(|b| &b.0 == b"moof").unwrap();
        let start = top[moof].3;
        let end = top[moof + 1].2;
        (&file[..start], &file[start..end])
    }

    #[test]
    fn init_gives_the_parameter_sets() {
        let (init, _) = split(TESTSRC);
        let cfg = avc_config(init).unwrap();
        assert_eq!(cfg.nal_len, 4);
        assert_eq!((cfg.sps.len(), cfg.pps.len()), (1, 1));
        // SPS NAL type 7, PPS 8; Constrained Baseline (profile_idc 66)
        assert_eq!(cfg.sps[0][0] & 0x1f, 7);
        assert_eq!(cfg.sps[0][1], 66);
        assert_eq!(cfg.pps[0][0] & 0x1f, 8);
        assert_eq!(avc_config(b"no boxes here"), None);
    }

    #[test]
    fn the_first_sample_is_found_through_trun_and_survives_a_cut_range() {
        let (init, frag) = split(TESTSRC);
        let cfg = avc_config(init).unwrap();
        let sample = first_sample(frag).unwrap();
        // The fragment holds one frame: the sample is the whole mdat payload
        let mdat = boxes(frag).into_iter().find(|b| &b.0 == b"mdat").unwrap();
        assert_eq!(sample, &frag[mdat.1..mdat.2]);
        let annexb = annex_b(&cfg, sample);
        assert!(annexb.starts_with(&[0, 0, 0, 1, cfg.sps[0][0]]));
        // An IDR slice (type 5) is in there
        assert!(annexb.windows(5).any(|w| w[..4] == [0, 0, 0, 1] && w[4] & 0x1f == 5));
        // A range that ends inside the sample: what is there
        let cut = &frag[..frag.len() - 10];
        assert_eq!(first_sample(cut).unwrap().len(), sample.len() - 10);
        assert_eq!(first_sample(&frag[..20]), None);
        assert_eq!(first_sample(&[]), None);
    }

    proptest! {
        /// Whatever bytes come (a wrong key decrypts to noise), parsing never panics
        #[test]
        fn garbage_never_panics(data in proptest::collection::vec(any::<u8>(), 0..600), cut in 0usize..600) {
            let _ = avc_config(&data);
            let _ = first_sample(&data);
            let mut frag = split(TESTSRC).1.to_vec();
            let n = cut.min(frag.len());
            frag[n..].iter_mut().zip(&data).for_each(|(b, d)| *b ^= d);
            if let Some(s) = first_sample(&frag) {
                let cfg = AvcConfig { nal_len: 4, sps: vec![vec![0x67]], pps: vec![vec![0x68]] };
                let _ = annex_b(&cfg, s);
            }
        }
    }
}
