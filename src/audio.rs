//! Sound processing: the Opus decoder and the sample rate converter.
use anyhow::{bail, Result};
use opusic_sys as sys;

/// Opus always decodes to 48 kHz.
pub const OPUS_RATE: u32 = 48_000;
/// The longest Opus packet: 120 ms.
const MAX_FRAMES: usize = 5760;

/// The reference decoder (libopus), built into the program.
pub struct Opus {
    decoder: *mut sys::OpusDecoder,
    gain: f32,
    /// Frames at the start of a stream that only warm the decoder up.
    pub pre_skip: usize,
    pcm: Vec<f32>,
}

impl Opus {
    /// `head` is the stream's "OpusHead" block.
    pub fn new(head: &[u8]) -> Result<Self> {
        let field = |at: usize| head.get(at..at + 2).map(|b| [b[0], b[1]]);
        let pre_skip = field(10).map_or(0, |b| u16::from_le_bytes(b) as usize);
        let gain_db = field(16).map_or(0.0, |b| f32::from(i16::from_le_bytes(b)) / 256.0);
        let mut error = 0;
        // SAFETY: a valid rate and channel count; the result is checked.
        let decoder = unsafe { sys::opus_decoder_create(OPUS_RATE as i32, 2, &mut error) };
        if decoder.is_null() || error != 0 {
            bail!("cannot start the Opus decoder");
        }
        Ok(Self { decoder, gain: 10f32.powf(gain_db / 20.0), pre_skip, pcm: vec![0.0; MAX_FRAMES * 2] })
    }

    /// One packet to interleaved stereo; empty if the packet is damaged.
    pub fn decode(&mut self, packet: &[u8]) -> &[f32] {
        // SAFETY: `pcm` holds MAX_FRAMES stereo frames, which is what we announce.
        let frames = unsafe {
            sys::opus_decode_float(
                self.decoder,
                packet.as_ptr(),
                packet.len() as i32,
                self.pcm.as_mut_ptr(),
                MAX_FRAMES as i32,
                0,
            )
        };
        let samples = &mut self.pcm[..frames.max(0) as usize * 2];
        if self.gain != 1.0 {
            samples.iter_mut().for_each(|s| *s *= self.gain);
        }
        samples
    }
}

impl Drop for Opus {
    fn drop(&mut self) {
        // SAFETY: created in `new`, destroyed once.
        unsafe { sys::opus_decoder_destroy(self.decoder) };
    }
}

/// Filter length: flat to about 19 kHz, with what would alias pushed below -70 dB.
const TAPS: usize = 96;

/// Stereo rate conversion with a windowed-sinc filter.
pub struct Resampler {
    /// `up` output frames are made from every `down` input frames.
    up: usize,
    down: usize,
    phase: usize,
    /// `TAPS` weights for each of the `up` positions between two input frames.
    filter: Vec<f32>,
    frames: Vec<[f32; 2]>,
}

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Modified Bessel function, for the Kaiser window.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..32 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        let g = gcd(from, to).max(1);
        let (up, down) = ((to / g) as usize, (from / g) as usize);
        let mut filter = Vec::new();
        if up != down {
            let cutoff = (f64::from(to) / f64::from(from)).min(1.0) * 0.94;
            let half = TAPS as f64 / 2.0;
            const BETA: f64 = 8.0;
            for phase in 0..up {
                let weights: Vec<f64> = (0..TAPS)
                    .map(|k| {
                        let x = k as f64 - (half - 1.0) - phase as f64 / up as f64;
                        let angle = std::f64::consts::PI * cutoff * x;
                        let sinc = if angle.abs() < 1e-9 { 1.0 } else { angle.sin() / angle };
                        let window = bessel(BETA * (1.0 - (x / half).powi(2)).max(0.0).sqrt()) / bessel(BETA);
                        sinc * window
                    })
                    .collect();
                let total: f64 = weights.iter().sum();
                filter.extend(weights.iter().map(|w| (w / total) as f32));
            }
        }
        Self { up, down, phase: 0, filter, frames: vec![[0.0; 2]; TAPS / 2 - 1] }
    }

    /// Append the converted form of interleaved stereo `input` to `out`.
    pub fn push(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.up == self.down {
            return out.extend_from_slice(input); // same rate: untouched
        }
        self.frames.extend(input.chunks_exact(2).map(|f| [f[0], f[1]]));
        let mut at = 0;
        while at + TAPS <= self.frames.len() {
            let weights = &self.filter[self.phase * TAPS..][..TAPS];
            let (mut left, mut right) = (0.0, 0.0);
            for (w, f) in weights.iter().zip(&self.frames[at..at + TAPS]) {
                left += w * f[0];
                right += w * f[1];
            }
            out.extend([left, right]);
            self.phase += self.down;
            at += self.phase / self.up;
            self.phase %= self.up;
        }
        self.frames.drain(..at.min(self.frames.len()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Loudness of a tone after conversion, compared with before, in dB.
    fn level(hz: f32, from: u32, to: u32) -> f32 {
        let input: Vec<f32> = (0..from)
            .flat_map(|i| {
                let turn = f64::from(hz) * f64::from(i) / f64::from(from);
                let s = (std::f64::consts::TAU * turn).sin() as f32 * 0.5;
                [s, s]
            })
            .collect();
        let mut out = Vec::new();
        let mut converter = Resampler::new(from, to);
        input.chunks(1920).for_each(|block| converter.push(block, &mut out));
        assert!((out.len() as f32 / 2.0 - to as f32).abs() < 200.0, "{}", out.len());
        let middle = &out[out.len() / 4..out.len() * 3 / 4];
        let rms = (middle.iter().map(|s| s * s).sum::<f32>() / middle.len() as f32).sqrt();
        20.0 * (rms / (0.5 / 2f32.sqrt())).log10()
    }

    #[test]
    fn converting_keeps_what_you_can_hear() {
        for (from, to) in [(48_000, 44_100), (44_100, 48_000)] {
            for hz in [100.0, 1_000.0, 10_000.0, 16_000.0, 18_000.0] {
                let db = level(hz, from, to);
                assert!(db.abs() < 0.1, "{hz} Hz from {from}: {db} dB");
            }
        }
    }

    #[test]
    fn converting_down_does_not_alias() {
        // 23.5 kHz cannot exist at 44.1 kHz: it must vanish, not fold back.
        let db = level(23_500.0, 48_000, 44_100);
        println!("alias level {db} dB");
        assert!(db < -60.0, "{db} dB");
    }
}
