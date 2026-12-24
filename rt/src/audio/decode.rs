//! Decoding: WAV (PCM 8/16/24/32-bit, float 32/64) with a small built-in parser, OGG Vorbis
//! and MP3 through symphonia (pure Rust). Everything becomes interleaved f32 samples.

use std::sync::Arc;

pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    /// interleaved, -1..1
    pub data: Vec<f32>,
}

impl Pcm {
    pub fn frames(&self) -> usize {
        self.data.len() / self.channels.max(1) as usize
    }
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// A RIFF/WAVE file -> PCM (None if it is not a WAV file we understand).
pub fn wav(b: &[u8]) -> Option<Result<Pcm, String>> {
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let mut i: usize = 12;
    let (mut fmt, mut channels, mut rate, mut bits) = (0u16, 0u16, 0u32, 0u16);
    while i.saturating_add(8) <= b.len() {
        let id = &b[i..i + 4];
        let len = u32le(b, i + 4) as usize;
        let body = i + 8;
        let end = body.saturating_add(len).min(b.len());
        // (what the file really holds: the length it names may go past its end)
        let have = end - body;
        if id == b"fmt " && have >= 16 {
            fmt = u16le(b, body);
            channels = u16le(b, body + 2);
            rate = u32le(b, body + 4);
            bits = u16le(b, body + 14);
            if fmt == 0xFFFE && have >= 26 {
                fmt = u16le(b, body + 24); // WAVE_FORMAT_EXTENSIBLE: sub-format GUID starts with the tag
            }
        } else if id == b"data" {
            if channels == 0 || rate == 0 {
                return Some(Err("WAV: data before fmt chunk".into()));
            }
            let d = &b[body..end];
            let data: Vec<f32> = match (fmt, bits) {
                (1, 8) => d.iter().map(|&x| (x as f32 - 128.0) / 128.0).collect(),
                (1, 16) => d.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect(),
                (1, 24) => d.chunks_exact(3).map(|c| (((c[2] as i32) << 24 | (c[1] as i32) << 16 | (c[0] as i32) << 8) >> 8) as f32 / 8388608.0).collect(),
                (1, 32) => d.chunks_exact(4).map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2147483648.0).collect(),
                (3, 32) => d.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect(),
                (3, 64) => d.chunks_exact(8).map(|c| f64::from_le_bytes(c.try_into().unwrap()) as f32).collect(),
                _ => return Some(Err(format!("WAV: unsupported sample format (tag {fmt}, {bits} bits)"))),
            };
            return Some(Ok(Pcm { rate, channels, data }));
        }
        i = body.saturating_add(len).saturating_add(len & 1);
    }
    Some(Err("WAV: no data chunk".into()))
}

/// Decode a whole file (any supported format).
pub fn decode_all(b: Arc<Vec<u8>>, ext: &str) -> Result<Pcm, String> {
    if let Some(r) = wav(&b) {
        return r;
    }
    let mut s = Stream::open(b, ext)?;
    let mut data = Vec::new();
    while s.next(&mut data)? {}
    Ok(Pcm { rate: s.rate, channels: s.channels, data })
}

/// Incremental decoder (music streaming): decodes one packet at a time.
pub struct Stream {
    bytes: Arc<Vec<u8>>,
    ext: String,
    format: Box<dyn symphonia::core::formats::FormatReader>,
    decoder: Box<dyn symphonia::core::codecs::Decoder>,
    track: u32,
    pub rate: u32,
    pub channels: u16,
}

impl Stream {
    pub fn open(bytes: Arc<Vec<u8>>, ext: &str) -> Result<Stream, String> {
        use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
        use symphonia::core::formats::FormatOptions;
        use symphonia::core::io::MediaSourceStream;
        use symphonia::core::meta::MetadataOptions;
        use symphonia::core::probe::Hint;
        let cursor = std::io::Cursor::new(SharedBytes(bytes.clone()));
        let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
        let mut hint = Hint::new();
        if !ext.is_empty() {
            hint.with_extension(ext);
        }
        let probed = symphonia::default::get_probe()
            .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
            .map_err(|e| format!("unsupported or corrupt audio file ({e}); use WAV, OGG Vorbis or MP3"))?;
        let format = probed.format;
        let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("no audio track")?;
        let decoder = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| format!("cannot decode: {e}"))?;
        let rate = track.codec_params.sample_rate.unwrap_or(44100);
        let channels = track.codec_params.channels.map(|c| c.count() as u16).unwrap_or(2);
        let id = track.id;
        Ok(Stream { bytes, ext: ext.to_string(), format, decoder, track: id, rate, channels })
    }

    /// Append the next packet's samples; false at the end of the stream.
    pub fn next(&mut self, out: &mut Vec<f32>) -> Result<bool, String> {
        use symphonia::core::audio::SampleBuffer;
        use symphonia::core::errors::Error;
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(Error::ResetRequired) => return Ok(false),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    let spec = *buf.spec();
                    if spec.channels.count() as u16 != self.channels || buf.frames() == 0 {
                        self.channels = spec.channels.count() as u16;
                    }
                    let mut sb = SampleBuffer::<f32>::new(buf.capacity() as u64, spec);
                    sb.copy_interleaved_ref(buf);
                    out.extend_from_slice(sb.samples());
                    return Ok(true);
                }
                Err(Error::DecodeError(_)) => continue, // skip a corrupt packet
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    /// Start again from the beginning (looping music).
    pub fn rewind(&mut self) -> Result<(), String> {
        *self = Stream::open(self.bytes.clone(), &self.ext.clone())?;
        Ok(())
    }
}

/// `Arc<Vec<u8>>` as a byte slice for `std::io::Cursor` (shared, no copy).
struct SharedBytes(Arc<Vec<u8>>);
impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_wav_cut_anywhere_is_no_crash() {
        let mut w = b"RIFF\x40\0\0\0WAVEfmt \x28\0\0\0".to_vec();
        w.extend([0xFE, 0xFF, 1, 0, 0x44, 0xAC, 0, 0, 0, 0, 0, 0, 2, 0, 16, 0]);
        w.extend([0u8; 8]);
        w.extend([1, 0]);
        w.extend([0u8; 14]);
        w.extend(b"data\xff\xff\xff\xff\0\x40\0\xC0");
        for n in 0..w.len() {
            let _ = super::wav(&w[..n]);
        }
        let p = super::wav(&w).unwrap().unwrap();
        assert_eq!((p.rate, p.channels, p.data), (44100, 1, vec![0.5, -0.5]));
    }
}
