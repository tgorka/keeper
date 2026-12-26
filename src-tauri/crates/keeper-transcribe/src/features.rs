//! The two log-mel front ends: NeMo's for the speech model, Kaldi's for the
//! voice model. Each is written after the code its model was trained behind.

use std::f32::consts::PI;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::RATE;

const FFT: usize = 512;
const BINS: usize = FFT / 2 + 1;
const FRAME: usize = 400;
const HOP: usize = 160;
const PREEMPHASIS: f32 = 0.97;

/// Frames of `mels` values each, one after another.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Frames {
    pub mels: usize,
    pub values: Vec<f32>,
}

impl Frames {
    #[must_use]
    pub fn count(&self) -> usize {
        self.values.len().checked_div(self.mels).unwrap_or(0)
    }
}

/// One mel band: the first bin it weighs, and the weights from there on.
struct Band {
    first: usize,
    weights: Vec<f32>,
}

impl Band {
    fn of(weights: Vec<f32>) -> Self {
        let first = weights.iter().position(|w| *w > 0.0).unwrap_or(0);
        let last = weights
            .iter()
            .rposition(|w| *w > 0.0)
            .map_or(first, |i| i + 1);
        Self {
            first,
            weights: weights[first..last].to_vec(),
        }
    }

    fn energy(&self, power: &[f32]) -> f32 {
        self.weights
            .iter()
            .zip(&power[self.first..])
            .map(|(w, p)| w * p)
            .sum()
    }
}

struct Spectrum {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    bands: Vec<Band>,
    buffer: Vec<Complex32>,
    power: Vec<f32>,
}

impl Spectrum {
    fn new(window: Vec<f32>, bands: Vec<Band>) -> Self {
        Self {
            fft: FftPlanner::new().plan_fft_forward(FFT),
            window,
            bands,
            buffer: vec![Complex32::default(); FFT],
            power: vec![0.0; BINS],
        }
    }

    /// The band energies of one frame of [`FRAME`] samples, through `floor`.
    fn push(
        &mut self,
        frame: impl Iterator<Item = f32>,
        floor: impl Fn(f32) -> f32,
        out: &mut Vec<f32>,
    ) {
        self.buffer.fill(Complex32::default());
        for ((slot, sample), weight) in self.buffer.iter_mut().zip(frame).zip(&self.window) {
            slot.re = sample * weight;
        }
        self.fft.process(&mut self.buffer);
        for (power, bin) in self.power.iter_mut().zip(&self.buffer) {
            *power = bin.norm_sqr();
        }
        out.extend(
            self.bands
                .iter()
                .map(|band| floor(band.energy(&self.power))),
        );
    }
}

fn bin_hz(bin: usize) -> f32 {
    bin as f32 * RATE as f32 / FFT as f32
}

/// Slaney's mel scale and area normalisation, as librosa gives them to NeMo.
fn slaney_bands(count: usize) -> Vec<Band> {
    const STEP: f64 = 200.0 / 3.0;
    let log_step = 6.4_f64.ln() / 27.0;
    let to_hz = |mel: f64| {
        if mel < 15.0 {
            mel * STEP
        } else {
            1000.0 * ((mel - 15.0) * log_step).exp()
        }
    };
    let top = 15.0 + (RATE as f64 / 2.0 / 1000.0).ln() / log_step;
    let edges: Vec<f64> = (0..count + 2)
        .map(|i| to_hz(top * i as f64 / (count + 1) as f64))
        .collect();
    edges
        .windows(3)
        .map(|e| {
            let area = 2.0 / (e[2] - e[0]);
            Band::of(
                (0..BINS)
                    .map(|bin| {
                        let hz = f64::from(bin_hz(bin));
                        let rise = (hz - e[0]) / (e[1] - e[0]);
                        let fall = (e[2] - hz) / (e[2] - e[1]);
                        (rise.min(fall).max(0.0) * area) as f32
                    })
                    .collect(),
            )
        })
        .collect()
}

/// Kaldi's mel scale: triangles in mel, from 20 Hz to the top, not normalised.
fn kaldi_bands(count: usize) -> Vec<Band> {
    let mel = |hz: f32| 1127.0 * (1.0 + hz / 700.0).ln();
    let (low, high) = (mel(20.0), mel(RATE as f32 / 2.0));
    let step = (high - low) / (count + 1) as f32;
    (0..count)
        .map(|i| {
            let (left, center) = (low + i as f32 * step, low + (i + 1) as f32 * step);
            let right = center + step;
            Band::of(
                (0..BINS)
                    .map(|bin| {
                        let at = mel(bin_hz(bin));
                        ((at - left) / step).min((right - at) / step).max(0.0)
                    })
                    // Kaldi leaves out the topmost bin.
                    .enumerate()
                    .map(|(bin, w)| if bin + 1 == BINS { 0.0 } else { w })
                    .collect(),
            )
        })
        .collect()
}

/// NeMo's features for the speech model: `mels` bands by time, each band
/// brought to mean 0 and deviation 1 over the whole buffer. Laid out band after
/// band, as the encoder takes them.
#[must_use]
pub fn nemo(samples: &[f32], mels: usize) -> Frames {
    let count = samples.len() / HOP;
    if count < 2 {
        return Frames {
            mels,
            values: Vec::new(),
        };
    }
    let mut sound = Vec::with_capacity(samples.len());
    let mut last = 0.0;
    for (i, sample) in samples.iter().enumerate() {
        sound.push(if i == 0 {
            *sample
        } else {
            sample - PREEMPHASIS * last
        });
        last = *sample;
    }
    let window = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / (FRAME - 1) as f32).cos())
        .collect();
    let mut spectrum = Spectrum::new(window, slaney_bands(mels));
    let mut frames = Vec::with_capacity(count * mels);
    let guard = 2.0_f32.powi(-24);
    for frame in 0..count {
        // Each frame is centred on its hop, silence before and after the buffer.
        let start = (frame * HOP) as isize - (FRAME / 2) as isize;
        let heard = (0..FRAME as isize).map(|i| {
            usize::try_from(start + i)
                .ok()
                .and_then(|at| sound.get(at))
                .copied()
                .unwrap_or(0.0)
        });
        spectrum.push(heard, |energy| (energy + guard).ln(), &mut frames);
    }
    let mut values = vec![0.0; frames.len()];
    for band in 0..mels {
        let of_band = || frames.iter().skip(band).step_by(mels);
        let mean = of_band().map(|v| f64::from(*v)).sum::<f64>() / count as f64;
        let variance = of_band()
            .map(|v| (f64::from(*v) - mean).powi(2))
            .sum::<f64>()
            / (count - 1) as f64;
        let deviation = variance.sqrt() + 1e-5;
        for (slot, value) in values[band * count..(band + 1) * count]
            .iter_mut()
            .zip(of_band())
        {
            *slot = ((f64::from(*value) - mean) / deviation) as f32;
        }
    }
    Frames { mels, values }
}

/// Kaldi's features for the voice model, each band's mean taken off. Laid out
/// frame after frame.
#[must_use]
pub fn kaldi(samples: &[f32], mels: usize) -> Frames {
    if samples.len() < FRAME {
        return Frames {
            mels,
            values: Vec::new(),
        };
    }
    let count = 1 + (samples.len() - FRAME) / HOP;
    let window = (0..FRAME)
        .map(|i| 0.54 - 0.46 * (2.0 * PI * i as f32 / (FRAME - 1) as f32).cos())
        .collect();
    let mut spectrum = Spectrum::new(window, kaldi_bands(mels));
    let mut values = Vec::with_capacity(count * mels);
    for frame in 0..count {
        let heard = &samples[frame * HOP..frame * HOP + FRAME];
        let mean = heard.iter().sum::<f32>() / FRAME as f32;
        // The model was trained on 16-bit numbers.
        let at = |i: usize| (heard[i] - mean) * 32_768.0;
        let sharpened = (0..FRAME).map(|i| at(i) - PREEMPHASIS * at(i.saturating_sub(1)));
        spectrum.push(
            sharpened,
            |energy| energy.max(f32::EPSILON).ln(),
            &mut values,
        );
    }
    for band in 0..mels {
        let mean = values.iter().skip(band).step_by(mels).sum::<f32>() / count as f32;
        for value in values.iter_mut().skip(band).step_by(mels) {
            *value -= mean;
        }
    }
    Frames { mels, values }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, seconds: f32) -> Vec<f32> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| (2.0 * PI * hz * i as f32 / RATE as f32).sin() * 0.3)
            .collect()
    }

    #[test]
    fn a_louder_tone_has_the_same_shape_for_both_models() {
        let quiet: Vec<f32> = tone(440.0, 1.0);
        let loud: Vec<f32> = quiet.iter().map(|s| s * 3.0).collect();
        let (a, b) = (kaldi(&quiet, 80), kaldi(&loud, 80));
        assert_eq!((a.count(), a.mels), (98, 80));
        assert!(a
            .values
            .iter()
            .zip(&b.values)
            .all(|(x, y)| (x - y).abs() < 0.05));
    }

    #[test]
    fn each_band_of_the_speech_model_is_brought_to_mean_zero_and_deviation_one() {
        let mut sound = tone(300.0, 1.0);
        sound.extend(tone(2_000.0, 1.0));
        let frames = nemo(&sound, 128);
        assert_eq!(frames.count(), 200);
        for band in frames.values.chunks(200) {
            let mean = band.iter().sum::<f32>() / 200.0;
            let var = band.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / 199.0;
            assert!(
                mean.abs() < 1e-3 && (var - 1.0).abs() < 1e-2,
                "{mean} {var}"
            );
        }
    }

    #[test]
    fn a_tone_is_strongest_in_the_band_it_lies_in() {
        let bands = slaney_bands(128);
        let mut power = vec![0.0; BINS];
        power[32] = 1.0; // 1,000 Hz
        let loudest = (0..128)
            .max_by(|a, b| {
                bands[*a]
                    .energy(&power)
                    .total_cmp(&bands[*b].energy(&power))
            })
            .expect("bands");
        // 15 mel of 45.2, on 129 steps.
        assert!((41..=43).contains(&loudest), "{loudest}");
    }

    #[test]
    fn nothing_is_made_of_a_buffer_shorter_than_a_frame() {
        assert_eq!(kaldi(&[0.0; 399], 80).count(), 0);
        assert_eq!(nemo(&[0.0; 200], 128).count(), 0);
    }
}
