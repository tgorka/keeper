//! A media file's audio tracks as 16 kHz mono, in Rust from the container to
//! the sample.

use std::fs::File;
use std::path::Path;

use keeper_recordings::transcription::{AudioTrackInfo, EngineError, TrackSelect};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CodecParameters, Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::RATE;

/// The longest sound taken from one file: 12 hours are 2.8 GB of samples, and
/// no recording of a person is longer.
const MAX_SAMPLES: usize = LONGEST_S as usize * RATE;
const LONGEST_S: f64 = 12.0 * 3_600.0;
/// The rates sound is recorded at; a header may say anything, and the filters
/// to come down from it are made from what it says.
const RATES: std::ops::RangeInclusive<u32> = 4_000..=384_000;
/// So many damaged packets are a few clicks in any recording; more of them, and
/// more than a twentieth of all, are a file that cannot be heard.
const FORGIVEN: u32 = 20;

fn failed(what: &str, error: impl std::fmt::Display) -> EngineError {
    EngineError(format!("{what}: {error}"))
}

fn open(media: &Path) -> Result<Box<dyn FormatReader>, EngineError> {
    let file = File::open(media).map_err(|e| failed("the file could not be opened", e))?;
    let mut hint = Hint::new();
    if let Some(ending) = media.extension().and_then(|e| e.to_str()) {
        hint.with_extension(&ending.to_ascii_lowercase());
    }
    symphonia::default::get_probe()
        .format(
            &hint,
            MediaSourceStream::new(Box::new(file), Default::default()),
            &FormatOptions {
                enable_gapless: true,
                ..Default::default()
            },
            &MetadataOptions::default(),
        )
        .map(|probed| probed.format)
        .map_err(|e| failed("this is no media file keeper can read", e))
}

/// The container's id and coding of each audio track, in file order. A picture
/// track has no sample rate.
fn audio(format: &dyn FormatReader) -> Vec<(u32, CodecParameters)> {
    format
        .tracks()
        .iter()
        .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL && t.codec_params.sample_rate.is_some())
        .map(|t| (t.id, t.codec_params.clone()))
        .collect()
}

/// The audio tracks of `media`, in file order, each as long as the file says and
/// 0 where it says nothing. One without a track keeper can read is refused: an empty transcript would say that nobody spoke.
pub fn tracks(media: &Path) -> Result<Vec<AudioTrackInfo>, EngineError> {
    held(|| read_tracks(media))
}

/// A reader of files that stops at what it did not expect has met a file that
/// cannot be read, and not a fault of this computer.
fn held<T>(read: impl FnOnce() -> Result<T, EngineError>) -> Result<T, EngineError> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read))
        .unwrap_or_else(|_| Err(EngineError("the file is broken".to_owned())))
}

fn read_tracks(media: &Path) -> Result<Vec<AudioTrackInfo>, EngineError> {
    let found = audio(open(media)?.as_ref());
    if found.is_empty() {
        return Err(EngineError(
            "the file holds no sound keeper can read".to_owned(),
        ));
    }
    found
        .iter()
        .enumerate()
        .map(|(nth, (_, params))| {
            let index = u32::try_from(nth).unwrap_or(u32::MAX);
            // Only for the progress; the length that counts is what was decoded.
            let duration_s = length(params).unwrap_or(0.0).clamp(0.0, LONGEST_S);
            Ok(AudioTrackInfo {
                index,
                channels: params
                    .channels
                    .map_or(1, |c| u32::try_from(c.count()).unwrap_or(1)),
                duration_s,
            })
        })
        .collect()
}

/// How long the container says a track is: its frames are counted in its own
/// time base, which need not be the sample rate.
fn length(params: &CodecParameters) -> Option<f64> {
    let frames = params.n_frames?;
    let time = match params.time_base {
        Some(base) => base.calc_time(frames),
        None => symphonia::core::units::TimeBase::new(1, params.sample_rate?).calc_time(frames),
    };
    Some(time.seconds as f64 + time.frac)
}

/// One track while it is read.
struct Track {
    id: u32,
    params: CodecParameters,
    decoder: Box<dyn Decoder>,
    /// What came at an earlier rate of the same track.
    before: Vec<f32>,
    resampler: Option<Resampler>,
    packets: u32,
    damaged: u32,
}

impl Track {
    fn given(&self) -> usize {
        self.before.len() + self.resampler.as_ref().map_or(0, |r| r.out.len())
    }

    /// Takes sound at `rate`, silence for a damaged packet too, and no more in all
    /// than a recording can hold.
    fn take(&mut self, rate: u32, sound: impl Iterator<Item = f32>) -> Result<(), EngineError> {
        self.at_rate(rate)?.push(sound);
        if self.given() > MAX_SAMPLES {
            return Err(EngineError(
                "the recording is longer than 12 hours".to_owned(),
            ));
        }
        Ok(())
    }

    /// The resampler for sound at `rate`; what was at another rate is closed.
    fn at_rate(&mut self, rate: u32) -> Result<&mut Resampler, EngineError> {
        if !RATES.contains(&rate) {
            return Err(EngineError(format!(
                "no recording has {rate} samples a second"
            )));
        }
        let from = rate as usize;
        if self.resampler.as_ref().is_some_and(|r| r.from != from) {
            if let Some(done) = self.resampler.take() {
                self.before.extend(done.finish());
            }
        }
        Ok(self.resampler.get_or_insert_with(|| Resampler::new(from)))
    }

    /// A damaged packet is silence of its length, so that what follows stays
    /// where it was.
    fn silence(&mut self, duration: u64) -> Result<(), EngineError> {
        self.damaged += 1;
        let Some(rate) = self.params.sample_rate else {
            return Ok(());
        };
        let seconds = match self.params.time_base {
            Some(base) => {
                let time = base.calc_time(duration);
                time.seconds as f64 + time.frac
            }
            None => duration as f64 / f64::from(rate),
        };
        // A packet is a fraction of a second; one that says otherwise lies.
        let missing = (seconds.clamp(0.0, 1.0) * f64::from(rate)) as usize;
        self.take(rate, std::iter::repeat_n(0.0, missing))
    }

    fn finish(mut self) -> Result<Vec<f32>, EngineError> {
        if self.damaged > FORGIVEN && self.damaged > self.packets / 20 {
            return Err(EngineError("too much of the sound is damaged".to_owned()));
        }
        let last = self
            .resampler
            .take()
            .map(Resampler::finish)
            .unwrap_or_default();
        if self.before.is_empty() {
            return Ok(last);
        }
        self.before.extend(last);
        Ok(self.before)
    }
}

/// One track, or all of them mixed, as 16 kHz mono.
pub fn samples(media: &Path, track: TrackSelect) -> Result<Vec<f32>, EngineError> {
    held(|| read_samples(media, track))
}

fn read_samples(media: &Path, track: TrackSelect) -> Result<Vec<f32>, EngineError> {
    let mut format = open(media)?;
    let found = audio(format.as_ref());
    let wanted: Vec<(u32, CodecParameters)> = match track {
        TrackSelect::MixAll => found,
        TrackSelect::Index(nth) => found.into_iter().nth(nth as usize).into_iter().collect(),
    };
    if wanted.is_empty() {
        return Err(EngineError("the file holds no such audio track".to_owned()));
    }
    let mut heard = Vec::with_capacity(wanted.len());
    for (id, params) in wanted {
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| failed("keeper cannot read how this sound is coded", e))?;
        heard.push(Track {
            id,
            params,
            decoder,
            before: Vec::new(),
            resampler: None,
            packets: 0,
            damaged: 0,
        });
    }
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            // The end of the file, also of one that was cut.
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(failed("the file could not be read to its end", e)),
        };
        let Some(track) = heard.iter_mut().find(|t| t.id == packet.track_id()) else {
            continue;
        };
        track.packets = track.packets.saturating_add(1);
        let decoded = match track.decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // Both say that this packet is to be thrown away and the next one read.
            Err(Error::DecodeError(_) | Error::IoError(_)) => {
                track.silence(packet.dur())?;
                continue;
            }
            Err(e) => return Err(failed("the sound could not be decoded", e)),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let mut buffer = SampleBuffer::<f32>::new(decoded.capacity() as u64, spec);
        buffer.copy_interleaved_ref(decoded);
        track.take(
            spec.rate,
            buffer
                .samples()
                .chunks_exact(channels)
                .map(|frame| frame.iter().sum::<f32>() / channels as f32)
                // A file may hold numbers that are none.
                .map(|sample| if sample.is_finite() { sample } else { 0.0 }),
        )?;
    }
    let mut mixed: Vec<f32> = Vec::new();
    for track in heard {
        let sound = track.finish()?;
        if mixed.is_empty() {
            mixed = sound;
            continue;
        }
        if mixed.len() < sound.len() {
            mixed.resize(sound.len(), 0.0);
        }
        for (slot, sample) in mixed.iter_mut().zip(sound) {
            *slot += sample;
        }
    }
    if mixed.is_empty() {
        return Err(EngineError("the file holds no sound".to_owned()));
    }
    Ok(mixed)
}

/// A windowed-sinc resampler to 16 kHz, one buffer at a time.
struct Resampler {
    from: usize,
    /// Samples taken in and not yet out of reach; `dropped` came before them.
    held: Vec<f32>,
    dropped: usize,
    /// How many samples were given out.
    given: usize,
    reach: usize,
    /// One filter for each place between two samples a new one can fall on.
    filters: Vec<Vec<f32>>,
    out: Vec<f32>,
}

/// Zero crossings of the sinc on each side.
const LOBES: f64 = 16.0;

fn common(a: usize, b: usize) -> usize {
    if b == 0 {
        a
    } else {
        common(b, a % b)
    }
}

impl Resampler {
    fn new(from: usize) -> Self {
        let from = from.max(1);
        let cutoff = (RATE as f64 / from as f64).min(1.0) * 0.96;
        let reach = (LOBES / cutoff).ceil() as usize;
        let places = if from == RATE {
            0
        } else {
            RATE / common(RATE, from)
        };
        let filter = |place: usize| {
            let between = (place * from % RATE) as f64 / RATE as f64;
            (0..=2 * reach)
                .map(|i| {
                    let away = (i as f64 - reach as f64 - between) * cutoff;
                    if away.abs() >= LOBES {
                        return 0.0;
                    }
                    let turn = std::f64::consts::PI * away;
                    let sinc = if away == 0.0 { 1.0 } else { turn.sin() / turn };
                    (sinc * (0.5 + 0.5 * (turn / LOBES).cos()) * cutoff) as f32
                })
                .collect()
        };
        Self {
            from,
            held: Vec::new(),
            dropped: 0,
            given: 0,
            reach,
            filters: (0..places).map(filter).collect(),
            out: Vec::new(),
        }
    }

    fn push(&mut self, samples: impl Iterator<Item = f32>) {
        if self.from == RATE {
            self.out.extend(samples);
            return;
        }
        self.held.extend(samples);
        self.give(false);
    }

    fn give(&mut self, end: bool) {
        let taken = self.dropped + self.held.len();
        let center = |given: usize| given * self.from / RATE;
        loop {
            let at = center(self.given);
            if at + if end { 0 } else { self.reach } >= taken {
                break;
            }
            let filter = &self.filters[self.given % self.filters.len()];
            // Before the first sample and after the last there is silence.
            let first = at.saturating_sub(self.reach).max(self.dropped);
            let last = (at + self.reach + 1).min(taken);
            let sum = self.held[first - self.dropped..last - self.dropped]
                .iter()
                .zip(&filter[first + self.reach - at..])
                .map(|(sample, weight)| sample * weight)
                .sum();
            self.out.push(sum);
            self.given += 1;
        }
        let gone = center(self.given)
            .saturating_sub(self.reach)
            .saturating_sub(self.dropped)
            .min(self.held.len());
        self.held.drain(..gone);
        self.dropped += gone;
    }

    fn finish(mut self) -> Vec<f32> {
        if self.from != RATE {
            self.give(true);
        }
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, rate: usize, seconds: usize) -> Vec<f32> {
        (0..rate * seconds)
            .map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate as f64).sin() as f32)
            .collect()
    }

    fn loudness(sound: &[f32]) -> f32 {
        (sound.iter().map(|s| s * s).sum::<f32>() / sound.len() as f32).sqrt()
    }

    #[test]
    fn a_tone_keeps_its_length_pitch_and_loudness_whatever_the_buffers() {
        for rate in [8_000, 44_100, 48_000] {
            let mut resampler = Resampler::new(rate);
            for piece in tone(440.0, rate, 2).chunks(1_153) {
                resampler.push(piece.iter().copied());
            }
            let sound = resampler.finish();
            assert_eq!(sound.len(), 2 * RATE, "{rate}");
            let expected = tone(440.0, RATE, 2);
            let worst = sound[400..31_600]
                .iter()
                .zip(&expected[400..31_600])
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, f32::max);
            assert!(worst < 0.01, "{rate}: {worst}");
        }
    }

    #[test]
    fn what_lies_above_the_new_rate_is_taken_out_and_not_folded_down() {
        let mut resampler = Resampler::new(48_000);
        resampler.push(tone(11_000.0, 48_000, 1).into_iter());
        let sound = resampler.finish();
        assert!(
            loudness(&sound[200..15_800]) < 0.005,
            "{}",
            loudness(&sound)
        );
    }

    /// A WAV file of `samples` that says it has `rate` a second.
    fn wav(rate: u32, samples: &[f32]) -> Vec<u8> {
        let data = u32::try_from(samples.len() * 4).expect("short");
        let mut file = b"RIFF".to_vec();
        file.extend((36 + data).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16_u32.to_le_bytes());
        for word in [3_u16, 1] {
            file.extend(word.to_le_bytes());
        }
        file.extend(rate.to_le_bytes());
        file.extend(rate.wrapping_mul(4).to_le_bytes());
        for word in [4_u16, 32] {
            file.extend(word.to_le_bytes());
        }
        file.extend(b"data");
        file.extend(data.to_le_bytes());
        file.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        file
    }

    #[test]
    fn a_rate_no_recording_has_is_refused_before_anything_is_made_for_it() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("lies.wav");
        for rate in [0, 1, 3_999, 10_000_019, u32::MAX - 4] {
            std::fs::write(&path, wav(rate, &[0.1; 4_000])).expect("write");
            assert!(samples(&path, TrackSelect::MixAll).is_err(), "{rate}");
            assert!(rate > 0 || tracks(&path).is_err());
        }
    }

    #[test]
    fn a_number_that_is_none_is_silence_and_spoils_nothing_else() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("odd.wav");
        let mut sound = vec![0.25_f32; 16_000];
        sound[100] = f32::NAN;
        sound[101] = f32::INFINITY;
        std::fs::write(&path, wav(16_000, &sound)).expect("write");
        let heard = samples(&path, TrackSelect::MixAll).expect("heard");
        assert_eq!(heard.len(), 16_000);
        assert_eq!((heard[100], heard[101], heard[102]), (0.0, 0.0, 0.25));
        let told = tracks(&path).expect("tracks");
        assert!((told[0].duration_s - 1.0).abs() < 1e-6);
    }

    /// The one track of a second of sound at 8 kHz, before anything is read of it.
    fn begun(dir: &Path) -> Track {
        let path = dir.join("begun.wav");
        std::fs::write(&path, wav(8_000, &[0.1; 8_000])).expect("write");
        let (id, params) = audio(open(&path).expect("open").as_ref()).remove(0);
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .expect("decoder");
        Track {
            id,
            params,
            decoder,
            before: Vec::new(),
            resampler: None,
            packets: 0,
            damaged: 0,
        }
    }

    #[test]
    fn a_damaged_packet_is_silence_as_long_as_it_was() {
        let dir = tempfile::tempdir().expect("dir");
        let mut track = begun(dir.path());
        track.packets = 3;
        track
            .take(8_000, std::iter::repeat_n(0.5, 4_000))
            .expect("sound");
        track.silence(4_000).expect("silence");
        track
            .take(8_000, std::iter::repeat_n(0.5, 4_000))
            .expect("sound");
        let heard = track.finish().expect("a click is forgiven");
        assert_eq!(heard.len(), 24_000);
        assert!(heard[4_000] > 0.45 && heard[12_000].abs() < 0.01 && heard[20_000] > 0.45);
    }

    #[test]
    fn a_file_of_nothing_but_damage_is_refused_and_never_fills_the_memory() {
        let dir = tempfile::tempdir().expect("dir");
        let mut track = begun(dir.path());
        track.packets = 200;
        (0..FORGIVEN + 1).for_each(|_| track.silence(80).expect("silence"));
        assert!(track.finish().is_err());
        let mut track = begun(dir.path());
        track.before = vec![0.0; MAX_SAMPLES];
        assert!(track.silence(u64::MAX / 2).is_err());
    }

    #[test]
    fn a_rate_that_changes_on_the_way_loses_nothing() {
        let dir = tempfile::tempdir().expect("dir");
        let mut track = begun(dir.path());
        for rate in [8_000, 48_000, 8_000] {
            let second = std::iter::repeat_n(0.5, rate as usize);
            track.take(rate, second).expect("sound");
        }
        assert_eq!(track.finish().expect("heard").len(), 3 * RATE);
    }

    #[test]
    fn a_file_that_is_no_media_is_refused() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("broken.mp3");
        std::fs::write(&path, vec![7_u8; 4_096]).expect("write");
        assert!(tracks(&path).is_err());
    }
}
