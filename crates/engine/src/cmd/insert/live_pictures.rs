//! Pictures while editing live (W12, interim design B).
//!
//! A picture added while live travels to the other editors with its bytes inside the shared
//! document (the live layer's `md` block attribute), so it is kept small: one picture is at most
//! [`LIVE_PICTURE_BYTES`] (a bigger one is scaled down and re-encoded, and the result says so),
//! and the pictures added in one live session together at most [`LIVE_ROOM_BYTES`], half of what
//! the relay keeps for a document. A later W-4 moves the bytes out of the document into blobs
//! named by their SHA-256, and these caps can then grow.

use wordcraft_doc::Document;

/// The most one picture added while live may take, bytes. A bigger one is shrunk to fit.
pub const LIVE_PICTURE_BYTES: usize = 1_500_000;

/// The most all pictures added while live may take together, bytes (6 MB: about 8 MB as base64,
/// half of the relay's 16 MiB per document).
pub const LIVE_ROOM_BYTES: usize = 6_000_000;

/// The media key prefix of pictures added while live (see the live layer's content keys).
pub const LIVE_MEDIA_PREFIX: &str = "live-";

/// Largest side decoded when shrinking, pixels.
const MAX_SIDE: u32 = 16_384;

/// JPEG quality of a shrunk picture without transparency.
const JPEG_QUALITY: u8 = 85;

/// Bytes the pictures added while live take now.
pub fn live_room_used(doc: &Document) -> usize {
    doc.media.iter().filter(|(k, _)| k.starts_with(LIVE_MEDIA_PREFIX)).map(|(_, b)| b.len()).sum()
}

/// Whether a picture with these bytes was added live already (it then costs nothing more).
pub fn live_has(doc: &Document, bytes: &[u8]) -> bool {
    doc.media.iter().any(|(k, b)| k.starts_with(LIVE_MEDIA_PREFIX) && b.as_slice() == bytes)
}

/// A picture made fit for live editing ([`fit_for_live`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Fit {
    /// Small enough as it is.
    Kept(Vec<u8>),
    /// Scaled down or re-encoded to fit [`LIVE_PICTURE_BYTES`].
    Shrunk(Vec<u8>),
    /// It could not be made small enough (or decoded to try: a metafile, a broken file).
    TooBig,
}

/// `bytes` at most [`LIVE_PICTURE_BYTES`]: as they are when they fit; else re-encoded (JPEG, or
/// PNG when the picture has transparency) and scaled down until they do.
pub fn fit_for_live(bytes: Vec<u8>) -> Fit {
    if bytes.len() <= LIVE_PICTURE_BYTES {
        return Fit::Kept(bytes);
    }
    let Ok(mut img) = wordcraft_geom::picture::decode_for_drawing(&bytes, wordcraft_geom::MAX_DECODED_BYTES, MAX_SIDE) else {
        return Fit::TooBig;
    };
    drop(bytes);
    let alpha = img.color().has_alpha();
    for _ in 0..12 {
        let Some(out) = encode(&img, alpha) else { return Fit::TooBig };
        if out.len() <= LIVE_PICTURE_BYTES {
            return Fit::Shrunk(out);
        }
        // Bytes go roughly with the pixel count: scale both sides by the square root, a little
        // under, so a few rounds are enough.
        let k = ((LIVE_PICTURE_BYTES as f64 / out.len() as f64).sqrt() * 0.9).clamp(0.1, 0.9);
        let (w, h) = (img.width(), img.height());
        let (nw, nh) = (((w as f64 * k) as u32).max(1), ((h as f64 * k) as u32).max(1));
        if (nw, nh) == (w, h) {
            break;
        }
        img = img.resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    }
    Fit::TooBig
}

fn encode(img: &image::DynamicImage, alpha: bool) -> Option<Vec<u8>> {
    if alpha {
        wordcraft_geom::picture::encode_png(img).ok()
    } else {
        let rgb = img.to_rgb8();
        wordcraft_geom::picture::encode_jpeg(rgb.as_raw(), rgb.width(), rgb.height(), JPEG_QUALITY).ok()
    }
}
