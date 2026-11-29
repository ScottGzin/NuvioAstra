//! 16 kHz mono PCM -> 32 ms chunks aligned to the media timeline -> Silero VAD -> speech
//! timeline (`SpeechAnalyzer.kt` of NuvioTV Reshaped; the decoder already resamples to 16 kHz).
//! Also cuts the analysed audio into speech segments for the recogniser (`SpeechSegmenter.kt`).

use super::silero::{SileroVad, SileroWeights, CHUNK_SAMPLES, SAMPLE_RATE};
use super::timeline::{SpeechTimeline, FRAME_DURATION_US};

/// The LSTM needs a few chunks after a reset before its output is meaningful.
const WARMUP_CHUNKS: usize = 4;

/// One stretch of decoded sound analysed in order. Chunks start on the first frame boundary at
/// or after `start_us`.
pub struct StretchAnalyzer {
    vad: SileroVad,
    chunk: Vec<f32>,
    fill: usize,
    next_frame: i64,
    /// Input samples to drop before the first frame boundary.
    skip: usize,
    warmup: usize,
    pub segmenter: Option<Segmenter>,
}

/// Analysed chunk: frame, probability, and the 16 kHz samples (for the segmenter).
impl StretchAnalyzer {
    pub fn new(start_us: i64) -> Self {
        let first_frame = (start_us + FRAME_DURATION_US - 1).div_euclid(FRAME_DURATION_US);
        let skip = ((first_frame * FRAME_DURATION_US - start_us) * SAMPLE_RATE as i64 / 1_000_000).max(0) as usize;
        Self {
            vad: SileroVad::new(SileroWeights::bundled()),
            chunk: vec![0.0; CHUNK_SAMPLES],
            fill: 0,
            next_frame: first_frame,
            skip,
            warmup: WARMUP_CHUNKS,
            segmenter: None,
        }
    }

    /// Feeds samples; the probabilities found go into `record(frame, probability)`.
    pub fn accept(&mut self, samples: &[f32], record: &mut dyn FnMut(i64, f32)) {
        for &sample in samples {
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            self.chunk[self.fill] = sample;
            self.fill += 1;
            if self.fill == CHUNK_SAMPLES {
                self.fill = 0;
                let probability = self.vad.process(&self.chunk);
                let frame = self.next_frame;
                self.next_frame += 1;
                if self.warmup > 0 {
                    self.warmup -= 1;
                } else {
                    record(frame, probability);
                    if let Some(segmenter) = self.segmenter.as_mut() {
                        segmenter.on_chunk(frame, &self.chunk, probability);
                    }
                }
            }
        }
    }

    /// The sound ends: hands on the speech in progress.
    pub fn finish(&mut self) {
        if let Some(segmenter) = self.segmenter.as_mut() {
            segmenter.flush();
        }
    }
}

/// Analyses a whole decoded stretch into `timeline`.
pub fn analyze_into(timeline: &mut SpeechTimeline, start_us: i64, samples: &[f32]) {
    let mut analyzer = StretchAnalyzer::new(start_us);
    analyzer.accept(samples, &mut |frame, p| timeline.record(frame, p));
}

const SPEECH_THRESHOLD: f32 = 0.5;
const PREROLL_FRAMES: usize = 3;
const TAIL_FRAMES: usize = 4;
const HANGOVER_FRAMES: i64 = 8;
const MIN_SPEECH_FRAMES: i64 = 6;
/// 12 s.
const MAX_SEGMENT_FRAMES: usize = 375;

/// Cuts analysed audio into speech segments using the Silero probabilities, so the recogniser only
/// sees dialogue. Segments are at most 12 s long so words come back quickly.
pub struct Segmenter {
    on_segment: Box<dyn FnMut(i64, Vec<f32>) + Send>,
    preroll: std::collections::VecDeque<Vec<f32>>,
    buffer: Vec<f32>,
    buffer_frames: usize,
    in_speech: bool,
    start_frame: i64,
    last_speech_frame: i64,
    expected_frame: i64,
}

impl Segmenter {
    pub fn new(on_segment: Box<dyn FnMut(i64, Vec<f32>) + Send>) -> Self {
        Self {
            on_segment,
            preroll: Default::default(),
            buffer: Vec::new(),
            buffer_frames: 0,
            in_speech: false,
            start_frame: 0,
            last_speech_frame: 0,
            expected_frame: i64::MIN,
        }
    }

    fn on_chunk(&mut self, frame: i64, chunk: &[f32], probability: f32) {
        if frame != self.expected_frame {
            self.flush();
        }
        self.expected_frame = frame + 1;
        let speech = probability >= SPEECH_THRESHOLD;
        if !self.in_speech {
            if speech {
                self.in_speech = true;
                self.start_frame = frame - self.preroll.len() as i64;
                self.last_speech_frame = frame;
                self.buffer_frames = 0;
                self.buffer.clear();
                let preroll: Vec<Vec<f32>> = self.preroll.drain(..).collect();
                for p in preroll {
                    self.append(&p);
                }
                self.append(chunk);
            } else {
                self.preroll.push_back(chunk.to_vec());
                if self.preroll.len() > PREROLL_FRAMES {
                    self.preroll.pop_front();
                }
            }
            return;
        }
        self.append(chunk);
        if speech {
            self.last_speech_frame = frame;
        }
        if frame - self.last_speech_frame > HANGOVER_FRAMES || self.buffer_frames >= MAX_SEGMENT_FRAMES {
            self.finish_segment();
        }
    }

    pub fn flush(&mut self) {
        if self.in_speech {
            self.finish_segment();
        }
        self.in_speech = false;
        self.buffer_frames = 0;
        self.preroll.clear();
        self.expected_frame = i64::MIN;
    }

    fn finish_segment(&mut self) {
        let keep = ((self.last_speech_frame - self.start_frame + 1) as usize + TAIL_FRAMES).min(self.buffer_frames);
        let speech_frames = self.last_speech_frame - self.start_frame + 1 - PREROLL_FRAMES as i64;
        if speech_frames >= MIN_SPEECH_FRAMES {
            (self.on_segment)(self.start_frame, self.buffer[..keep * CHUNK_SAMPLES].to_vec());
        }
        self.in_speech = false;
        self.buffer_frames = 0;
        self.buffer.clear();
        self.preroll.clear();
    }

    fn append(&mut self, samples: &[f32]) {
        self.buffer.extend_from_slice(&samples[..CHUNK_SAMPLES]);
        self.buffer_frames += 1;
    }
}
