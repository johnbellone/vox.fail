//! The microphone's way to the wire: mono, then 16 kHz, then packets. The game's capture and Vox
//! Avatar's sender both run this, so the two cannot drift apart.
//!
//! The packetizer is not owned here. Each app keeps its own, and the game shares its one with the
//! main thread (push-to-talk), so [`Uplink::push`] takes it as an argument.

use crate::RATE;
use crate::packet::{Packet, Packetizer};
use crate::resample::Resampler;

/// Averages each frame of interleaved samples into one mono sample. A partial last frame is
/// dropped, and `ch == 0` gives nothing.
pub fn downmix(interleaved: &[f32], ch: usize, out: &mut Vec<f32>) {
    out.clear();
    if ch == 0 {
        return;
    }
    out.extend(
        interleaved
            .chunks_exact(ch)
            .map(|fr| fr.iter().sum::<f32>() / ch as f32),
    );
}

/// Mono audio at any rate in, 16 kHz packets out. The resampler is rebuilt when the rate changes.
pub struct Uplink {
    /// the rate the resampler was built for, and the resampler
    rs: Option<(u32, Resampler)>,
    /// resampled audio, kept between calls so the audio callback does not allocate
    wire: Vec<f32>,
}

impl Default for Uplink {
    fn default() -> Self {
        Self::new()
    }
}

impl Uplink {
    pub fn new() -> Uplink {
        Uplink {
            rs: None,
            wire: Vec::new(),
        }
    }

    /// Resamples `mono` (at `rate` Hz) to the wire rate, then appends the packets `pk` completes to
    /// `out`.
    pub fn push(&mut self, mono: &[f32], rate: u32, pk: &mut Packetizer, out: &mut Vec<Packet>) {
        let (from, rs) = self
            .rs
            .get_or_insert_with(|| (rate, Resampler::new(rate, RATE)));
        if *from != rate {
            *from = rate;
            *rs = Resampler::new(rate, RATE);
        }
        rs.push(mono, &mut self.wire);
        pk.push(&self.wire, out);
        self.wire.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A voice-ish mix at `rate` Hz, as the microphone would deliver it.
    fn tone(n: usize, rate: f32) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f32 / rate;
                0.4 * (t * 220.0 * std::f32::consts::TAU).sin() * (t * 3.0).sin().abs()
                    + 0.15 * (t * 1100.0 * std::f32::consts::TAU).sin()
            })
            .collect()
    }

    fn same(a: &[Packet], b: &[Packet]) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert_eq!(x.seq, y.seq);
            assert_eq!(x.samples, y.samples);
            assert_eq!(x.pred, y.pred);
            assert_eq!(x.index, y.index);
            assert_eq!(x.data, y.data);
        }
    }

    #[test]
    fn downmix_averages_each_frame() {
        let mut out = Vec::new();
        downmix(&[0.2, 0.4, -1.0, 1.0], 2, &mut out);
        assert_eq!(out.len(), 2);
        assert!((out[0] - 0.3).abs() < 1e-6);
        assert!(out[1].abs() < 1e-6);
    }

    #[test]
    fn downmix_mono_is_a_copy_and_zero_channels_is_empty() {
        let mut out = Vec::new();
        downmix(&[0.5, -0.5], 1, &mut out);
        assert_eq!(out, vec![0.5, -0.5]);
        downmix(&[0.5, -0.5], 0, &mut out);
        assert!(out.is_empty());
    }

    #[test]
    fn downmix_drops_a_partial_frame() {
        let mut out = Vec::new();
        downmix(&[1.0, 1.0, 1.0], 2, &mut out);
        assert_eq!(out, vec![1.0]);
    }

    #[test]
    fn a_48k_tone_gives_the_packets_of_resampling_and_packetizing_by_hand() {
        let x = tone(48_000, 48_000.0);

        let mut up = Uplink::new();
        let mut pk = Packetizer::new();
        let mut got = Vec::new();
        up.push(&x, 48_000, &mut pk, &mut got);

        let mut rs = Resampler::new(48_000, RATE);
        let mut mid = Vec::new();
        rs.push(&x, &mut mid);
        let mut pk2 = Packetizer::new();
        let mut want = Vec::new();
        pk2.push(&mid, &mut want);

        assert!(!want.is_empty(), "the tone must make packets");
        same(&got, &want);
    }

    #[test]
    fn chunked_pushes_give_the_same_packets_as_one_push() {
        let x = tone(48_000, 48_000.0);

        let mut up = Uplink::new();
        let mut pk = Packetizer::new();
        let mut got = Vec::new();
        for chunk in x.chunks(1_000) {
            up.push(chunk, 48_000, &mut pk, &mut got);
        }

        let mut one = Uplink::new();
        let mut pk2 = Packetizer::new();
        let mut want = Vec::new();
        one.push(&x, 48_000, &mut pk2, &mut want);

        same(&got, &want);
    }

    #[test]
    fn a_rate_change_rebuilds_the_resampler() {
        let mut up = Uplink::new();
        let mut pk = Packetizer::new();
        let mut out = Vec::new();
        up.push(&tone(4_800, 48_000.0), 48_000, &mut pk, &mut out);
        assert_eq!(up.rs.as_ref().map(|(r, _)| *r), Some(48_000));

        // at 16 kHz, the wire rate, the resampler passes every sample through, so 6400 samples
        // make exactly 20 packets; a resampler still at 48 kHz would make far fewer.
        let y = tone(6_400, 16_000.0);
        let mut pk2 = Packetizer::new();
        let mut out2 = Vec::new();
        up.push(&y, 16_000, &mut pk2, &mut out2);
        assert_eq!(up.rs.as_ref().map(|(r, _)| *r), Some(16_000));
        assert_eq!(out2.len(), 20);
    }
}
