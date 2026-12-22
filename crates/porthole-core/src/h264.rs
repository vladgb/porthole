//! H.264 decoding with OpenH264, loaded at run time.
//!
//! OpenH264 isn't linked in: H.264 needs a patent licence, which Cisco's binaries carry and
//! distributions pass on through their own packages (or the Flatpak OpenH264 extension).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use ironrdp_egfx::decode::{DecodedFrame, DecoderError, DecoderResult, H264Decoder, Yuv420Frame};
use openh264::OpenH264API;
use openh264::decoder::{Decoder, DecoderConfig};
use openh264::formats::YUVSource as _;
use tracing::{info, trace, warn};

/// The OpenH264 version the bindings are written against.
const ABI_VERSION_PREFIX: &str = "libopenh264.so.2.6.";

const SEARCH_DIRS: &[&str] = &[
    "/app/extra", // Cisco's binary, downloaded when the Flatpak is installed
    "/usr/lib/x86_64-linux-gnu",
    "/usr/lib64",
    "/usr/lib",
    "/app/lib/openh264/extra", // Flatpak OpenH264 extension
    "/usr/lib/extensions/openh264/extra",
];
const NAMES: &[&str] = &["libopenh264.so.8", "libopenh264.so.7", "libopenh264.so"];

/// A new decoder (one per H.264 stream), if OpenH264 is installed. `None`: the session falls
/// back to other codecs.
pub(crate) fn decoder() -> Option<Box<dyn H264Decoder>> {
    // The library is looked for (and its hash checked) once.
    static LIBRARY: OnceLock<Option<PathBuf>> = OnceLock::new();
    if let Some(Some(path)) = LIBRARY.get() {
        return load(path).ok().and_then(|api| start(path, api));
    }
    for path in SEARCH_DIRS
        .iter()
        .flat_map(|dir| NAMES.iter().map(move |name| Path::new(dir).join(name)))
        .filter(|path| path.exists())
    {
        match load(&path) {
            Ok(api) => {
                if let Some(decoder) = start(&path, api) {
                    info!(library = %path.display(), "H.264 decoding available");
                    let _ = LIBRARY.set(Some(path));
                    return Some(decoder);
                }
            }
            Err(reason) => trace!(library = %path.display(), %reason, "OpenH264 not loaded"),
        }
    }
    info!("OpenH264 not found; H.264 is off");
    let _ = LIBRARY.set(None);
    None
}

fn start(path: &Path, api: OpenH264API) -> Option<Box<dyn H264Decoder>> {
    match Decoder::with_api_config(api, DecoderConfig::default()) {
        Ok(decoder) => Some(Box::new(OpenH264 {
            decoder,
            annex_b: Vec::new(),
        })),
        Err(e) => {
            warn!(library = %path.display(), error = %e, "OpenH264 decoder failed to start");
            None
        }
    }
}

fn load(path: &Path) -> Result<OpenH264API, String> {
    // Cisco's own binaries are recognised by hash.
    if let Ok(api) = OpenH264API::from_blob_path(path) {
        return Ok(api);
    }
    // Distribution builds have other hashes; accept them only at the exact version the bindings
    // match, so the function signatures are the ones we call.
    let real: PathBuf = std::fs::canonicalize(path).map_err(|e| e.to_string())?;
    let name = real.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !name.starts_with(ABI_VERSION_PREFIX) {
        return Err(format!("{name} is not OpenH264 2.6"));
    }
    load_unchecked(&real)
}

#[allow(unsafe_code)]
fn load_unchecked(path: &Path) -> Result<OpenH264API, String> {
    // SAFETY: the library is OpenH264 2.6.x (checked by its file name above), the ABI these
    // bindings are generated for, so the symbols resolve to functions with matching signatures.
    unsafe { OpenH264API::from_blob_path_unchecked(path) }.map_err(|e| e.to_string())
}

struct OpenH264 {
    decoder: Decoder,
    annex_b: Vec<u8>,
}

impl H264Decoder for OpenH264 {
    fn decode(&mut self, data: &[u8]) -> DecoderResult<DecodedFrame> {
        // IronRDP's conversion is BT.709 full range, as RDP's H.264 is encoded. OpenH264's own
        // assumes BT.601 limited range, which crushes dark greys to black and oversaturates.
        Ok(self.decode_yuv420(data)?.to_rgba())
    }

    fn decode_yuv420(&mut self, data: &[u8]) -> DecoderResult<Yuv420Frame> {
        let mut picture = Yuv420Frame::default();
        self.decode_yuv420_into(data, &mut picture)?;
        Ok(picture)
    }

    fn decode_yuv420_into(&mut self, data: &[u8], out: &mut Yuv420Frame) -> DecoderResult<()> {
        // Windows sends Annex B (start codes); length-prefixed AVC is converted.
        let annex_b = if data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1]) {
            data
        } else {
            to_annex_b(data, &mut self.annex_b);
            &self.annex_b
        };
        let yuv = self
            .decoder
            .decode(annex_b)
            .map_err(|e| DecoderError::new("OpenH264 decode failed", e))?
            .ok_or_else(|| DecoderError::msg("OpenH264 returned no picture"))?;
        let (width, height) = yuv.dimensions();
        let (Ok(width), Ok(height)) = (u16::try_from(width), u16::try_from(height)) else {
            return Err(DecoderError::msg("H.264 picture too large"));
        };
        let (y_stride, uv_stride, _) = yuv.strides();
        out.refill(width, height, yuv.y(), y_stride, yuv.u(), yuv.v(), uv_stride)
    }

    /// AVC444 needs the planes: it carries full chroma as two such pictures.
    fn supports_yuv420(&self) -> bool {
        true
    }
}

/// AVC NAL units with 4-byte big-endian lengths → Annex B start codes, which OpenH264 wants.
fn to_annex_b(data: &[u8], out: &mut Vec<u8>) {
    out.clear();
    let mut rest = data;
    while let Some((len, tail)) = rest.split_first_chunk::<4>() {
        let len = u32::from_be_bytes(*len) as usize;
        let Some(nal) = tail.get(..len) else { break };
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(nal);
        rest = &tail[len..];
    }
}

/// A single-colour picture as an H.264 stream, or `None` without OpenH264.
#[cfg(test)]
pub(crate) fn encode_solid(width: usize, height: usize, (y, u, v): (u8, u8, u8)) -> Option<Vec<u8>> {
    use openh264::encoder::{Encoder, EncoderConfig};
    use openh264::formats::YUVBuffer;

    let api = SEARCH_DIRS
        .iter()
        .flat_map(|dir| NAMES.iter().map(move |name| Path::new(dir).join(name)))
        .find_map(|path| load(&path).ok())?;
    let mut planes = vec![y; width * height];
    planes.resize(planes.len() + width * height / 4, u);
    planes.resize(planes.len() + width * height / 4, v);
    let mut encoder = Encoder::with_api_config(api, EncoderConfig::new()).unwrap();
    let stream = encoder.encode(&YUVBuffer::from_vec(planes, width, height)).unwrap();
    Some(stream.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_full_range_bt709() {
        // Windows Terminal's #0C0C0C background and a light blue, as Windows encodes them.
        let rgb_to_yuv = |r: f64, g: f64, b: f64| {
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let u = (b - y) / 1.8556 + 128.0;
            let v = (r - y) / 1.5748 + 128.0;
            (y.round() as u8, u.round() as u8, v.round() as u8)
        };
        for (r, g, b) in [(12, 12, 12), (142, 179, 206), (0, 0, 0), (255, 255, 255), (200, 30, 40)] {
            let (y, u, v) = rgb_to_yuv(f64::from(r), f64::from(g), f64::from(b));
            let picture = Yuv420Frame::new(2, 1, vec![y, y], 2, vec![u], vec![v], 1).unwrap();
            let frame = picture.to_rgba();
            let rgba = frame.data();
            for (got, want) in rgba[..3].iter().zip([r, g, b]) {
                assert!(got.abs_diff(want) <= 2, "{:?} for {:?}", &rgba[..3], (r, g, b));
            }
            assert_eq!(rgba[3], 0xFF);
        }
    }

    #[test]
    fn converts_length_prefixed_nals() {
        let mut out = Vec::new();
        to_annex_b(&[0, 0, 0, 2, 0xAA, 0xBB, 0, 0, 0, 1, 0xCC, 0, 0, 0, 9, 1], &mut out);
        assert_eq!(out, [0, 0, 0, 1, 0xAA, 0xBB, 0, 0, 0, 1, 0xCC]);
    }
}
