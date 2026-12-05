//! The scrub preview against DR itself (network, a Danish IP): `KANAL_LIVE_CLEAR_MASTER=<master_manifest.m3u8 of a title
//! without DRM> KANAL_LIVE_ENCRYPTED_MASTER=<one with AES-128> cargo test --release -p kanal-core --test thumbs_live --
//! --ignored --nocapture` (take the two URLs from the app's log; none are kept in the repository). A clear and an AES-128 title: the I-frame playlist loads, keyframes
//! fetch, decrypt and decode, and the decode time per frame is printed (the number in docs/scrubbing.md).
#![cfg(feature = "thumbs")]

use kanal_core::net::Net;
use kanal_core::{fmp4, thumbs};
use std::time::Instant;

fn master(var: &str) -> String {
    std::env::var(var).unwrap_or_else(|_| panic!("set {var} to a master_manifest.m3u8 URL (see the top of this file)"))
}

fn run(name: &str, master: &str) {
    let net = Net::new();
    let t = Instant::now();
    let src = thumbs::load(&net, master, thumbs::MIN_WIDTH).expect("load").expect("an I-frame playlist");
    println!("{name}: index of {} keyframes in {} ms", src.index.frames.len(), t.elapsed().as_millis());
    let n = src.index.frames.len();
    for i in [1, n / 3, n / 2, n - 2] {
        let t = Instant::now();
        let f = thumbs::fetch(&net, &src, i).unwrap_or_else(|e| panic!("{name} keyframe {i}: {e}"));
        let fetched = t.elapsed();
        assert_eq!((f.width, f.height), (640, 360));
        // Not a flat picture (a wrong key decrypts to noise and fails earlier, at the padding)
        let first = &f.rgba[..3];
        assert!(f.rgba.chunks(4).any(|p| &p[..3] != first), "{name} keyframe {i} is one colour");
        println!("{name}: keyframe {i} at {:.0} s: fetch+decrypt+decode {} ms", f.start, fetched.as_millis());
        if std::env::var_os("THUMBS_DUMP").is_some() {
            std::fs::write(format!("{}/{name}-{i}.bmp", std::env::temp_dir().display()), f.to_bmp()).unwrap();
        }
    }
}

#[test]
#[ignore = "network: DR's CDN"]
fn clear_title_keyframes() {
    run("clear", &master("KANAL_LIVE_CLEAR_MASTER"));
}

#[test]
#[ignore = "network: DR's CDN"]
fn encrypted_title_keyframes() {
    run("encrypted", &master("KANAL_LIVE_ENCRYPTED_MASTER"));
}

/// The decode alone, 50 times on one real 640x360 keyframe: median and worst (ms)
#[test]
#[ignore = "network: DR's CDN"]
fn decode_time_per_keyframe() {
    let net = Net::new();
    let src = thumbs::load(&net, &master("KANAL_LIVE_CLEAR_MASTER"), thumbs::MIN_WIDTH).unwrap().unwrap();
    let f = &src.index.frames[src.index.frames.len() / 2];
    let data = net.bytes(&f.url, f.range, 4 << 20).unwrap();
    let init = net.bytes(&src.index.init_url, src.index.init_range, 1 << 20).unwrap();
    let cfg = fmp4::avc_config(&init).unwrap();
    let annex_b = fmp4::annex_b(&cfg, fmp4::first_sample(&data).unwrap());
    let mut ms: Vec<f64> = (0..50)
        .map(|_| {
            let t = Instant::now();
            thumbs::decode(&annex_b).unwrap();
            t.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    ms.sort_by(|a, b| a.total_cmp(b));
    println!("decode {} B keyframe to 640x360 RGBA: median {:.2} ms, worst {:.2} ms", annex_b.len(), ms[25], ms[49]);
}
