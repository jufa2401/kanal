//! HLS AES-128 (`#EXT-X-KEY:METHOD=AES-128`): AES-128-CBC with PKCS7 padding over a whole segment. Used by the TV's
//! decrypting proxy (`hlsproxy`) and by the scrub previews (`thumbs`), which fetch single I-frame entries of
//! DR's encrypted titles. The IV rules (the key line's IV, else the media sequence number) are in `hls`.

use aes::Aes128;
use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};

/// AES-128-CBC with PKCS7 padding, in place: the plain bytes
pub fn decrypt(key: &[u8; 16], iv: &[u8; 16], mut data: Vec<u8>) -> Result<Vec<u8>, String> {
    if data.is_empty() || !data.len().is_multiple_of(16) {
        return Err(format!("encrypted length {} is not a multiple of 16", data.len()));
    }
    let plain = cbc::Decryptor::<Aes128>::new(key.into(), iv.into())
        .decrypt_padded::<Pkcs7>(&mut data)
        .map_err(|_| "bad padding (wrong key or IV)".to_string())?
        .len();
    data.truncate(plain);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fmp4::{self, tests::{TESTSRC, split}};
    use crate::hls::{parse_iv, sequence_iv};

    /// The fixtures' key, as openssl was given it (`-K 4b616e616c2d6165733132382d6b6579`, "Kanal-aes128-key")
    const KEY: [u8; 16] = *b"Kanal-aes128-key";

    /// Made by openssl, not by the crate under test (`tests/fixtures/README.md` has the commands): the first
    /// fragment of the testsrc keyframe fixture, encrypted the way DR's Akamai I-frame entries are (one entry, IV =
    /// its media sequence number, 7 here)
    #[test]
    fn decrypts_an_openssl_encrypted_keyframe_with_the_sequence_iv() {
        let enc = include_bytes!("../tests/fixtures/iframe_testsrc_seq7.aes").to_vec();
        let (init, frag) = split(TESTSRC);
        let plain = decrypt(&KEY, &sequence_iv(7), enc.clone()).unwrap();
        assert_eq!(plain, frag);
        // It is the picture: the decrypted fragment's sample decodes (with a decoder built in; else its SPS is there)
        let cfg = fmp4::avc_config(init).unwrap();
        let sample = fmp4::annex_b(&cfg, fmp4::first_sample(&plain).unwrap());
        #[cfg(feature = "h264-source")]
        assert_eq!(crate::thumbs::decode(&sample).map(|(w, h, _)| (w, h)), Ok((160, 90)));
        assert!(sample.starts_with(&[0, 0, 0, 1, 0x67]), "Annex B, led by its SPS");
        // The wrong sequence number or key does not give it back
        assert_ne!(decrypt(&KEY, &sequence_iv(8), enc.clone()).ok().as_deref(), Some(frag));
        let mut wrong = KEY;
        wrong[0] ^= 1;
        assert_ne!(decrypt(&wrong, &sequence_iv(7), enc).ok().as_deref(), Some(frag));
    }

    /// A text with an explicit IV attribute (`IV=0x0f1e…`) and a length that is not a multiple of 16 (PKCS7 pads 2)
    #[test]
    fn decrypts_openssl_text_with_an_explicit_iv() {
        let enc = include_bytes!("../tests/fixtures/aes128_text.aes").to_vec();
        let iv = parse_iv("0x0f1e2d3c4b5a69788796a5b4c3d2e1f0").unwrap();
        let plain = decrypt(&KEY, &iv, enc.clone()).unwrap();
        assert_eq!(plain, b"Kanal: an AES-128 fixture made by openssl, not by RustCrypto.\n");
        assert!(decrypt(&KEY, &iv, enc[..enc.len() - 1].to_vec()).is_err());
    }
}
