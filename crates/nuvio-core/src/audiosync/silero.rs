//! Pure Rust inference for the 16 kHz branch of Silero VAD v5 (https://github.com/snakers4/silero-vad),
//! ported from `SileroVad.kt` of NuvioTV Reshaped. The bundled weights (`assets/silero_vad_v5_16k.bin`,
//! float16) are converted from the official ONNX export: Copyright (c) 2020-present Silero Team,
//! MIT License (see `assets/SILERO_LICENSE.txt`).
//!
//! The network is small: a Hann-windowed 256-point STFT, four 1D convolutions, one LSTM cell and a
//! 1x1 projection. Running it directly avoids shipping a native inference runtime. Each call to
//! [`SileroVad::process`] consumes 512 samples (32 ms) at 16 kHz.

use std::sync::{Arc, OnceLock};

use super::fft::Fft;

pub const SAMPLE_RATE: u32 = 16_000;
pub const CHUNK_SAMPLES: usize = 512;
pub const CHUNK_DURATION_US: i64 = CHUNK_SAMPLES as i64 * 1_000_000 / SAMPLE_RATE as i64;
const CONTEXT_SAMPLES: usize = 64;
const REFLECT_PAD: usize = 64;
const PADDED_SAMPLES: usize = CONTEXT_SAMPLES + CHUNK_SAMPLES + REFLECT_PAD;
const STFT_SIZE: usize = 256;
const STFT_HOP: usize = 128;
const STFT_BINS: usize = STFT_SIZE / 2 + 1;
const STFT_FRAMES: usize = (PADDED_SAMPLES - STFT_SIZE) / STFT_HOP + 1;
const LSTM_INPUT: usize = 128;
const LSTM_HIDDEN: usize = 128;

static WEIGHT_FILE: &[u8] = include_bytes!("../../assets/silero_vad_v5_16k.bin");

pub struct SileroWeights {
    enc0_weight: Vec<f32>,
    enc0_bias: Vec<f32>,
    enc1_weight: Vec<f32>,
    enc1_bias: Vec<f32>,
    enc2_weight: Vec<f32>,
    enc2_bias: Vec<f32>,
    enc3_weight: Vec<f32>,
    enc3_bias: Vec<f32>,
    /// Row-major [4 * 128, 128 + 128]: input weights then recurrent weights, gate order i, f, g, o.
    lstm_weight: Vec<f32>,
    /// Sum of the input and recurrent LSTM biases.
    lstm_bias: Vec<f32>,
    decoder_weight: Vec<f32>,
    decoder_bias: f32,
}

impl SileroWeights {
    /// The bundled weights, read once.
    pub fn bundled() -> Arc<SileroWeights> {
        static WEIGHTS: OnceLock<Arc<SileroWeights>> = OnceLock::new();
        WEIGHTS.get_or_init(|| Arc::new(Self::read(WEIGHT_FILE).expect("bundled Silero VAD weights"))).clone()
    }

    /// Reads the float16 weight file produced from the official ONNX export.
    pub fn read(data: &[u8]) -> Result<SileroWeights, String> {
        const MAGIC: &[u8] = b"NSVAD16\0";
        if data.len() < 12 || &data[..8] != MAGIC {
            return Err("unexpected Silero VAD weight file".into());
        }
        let mut at = 8;
        let int = |data: &[u8], at: &mut usize| -> Result<usize, String> {
            let bytes = data.get(*at..*at + 4).ok_or("truncated weights")?;
            *at += 4;
            Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize)
        };
        let count = int(data, &mut at)?;
        if count != 14 {
            return Err(format!("unexpected Silero VAD tensor count {count}"));
        }
        let mut tensors = Vec::with_capacity(count);
        for _ in 0..count {
            let size = int(data, &mut at)?;
            let start = at;
            let bytes = data.get(start..start + size * 2).ok_or("truncated weights")?;
            at += size * 2;
            tensors.push(bytes.chunks_exact(2).map(|b| half_to_float(u16::from_le_bytes([b[0], b[1]]))).collect::<Vec<f32>>());
        }
        let need = |t: &Vec<f32>, n: usize| if t.len() == n { Ok(t.clone()) } else { Err(format!("unexpected Silero VAD tensor size {} (expected {n})", t.len())) };
        let (ih, hh) = (&tensors[8], &tensors[9]);
        if ih.len() != 512 * 128 || hh.len() != 512 * 128 {
            return Err("unexpected LSTM shape".into());
        }
        let mut lstm_weight = vec![0f32; 512 * 256];
        for g in 0..512 {
            lstm_weight[g * 256..g * 256 + 128].copy_from_slice(&ih[g * 128..g * 128 + 128]);
            lstm_weight[g * 256 + 128..g * 256 + 256].copy_from_slice(&hh[g * 128..g * 128 + 128]);
        }
        Ok(SileroWeights {
            enc0_weight: need(&tensors[0], 128 * 129 * 3)?,
            enc0_bias: need(&tensors[1], 128)?,
            enc1_weight: need(&tensors[2], 64 * 128 * 3)?,
            enc1_bias: need(&tensors[3], 64)?,
            enc2_weight: need(&tensors[4], 64 * 64 * 3)?,
            enc2_bias: need(&tensors[5], 64)?,
            enc3_weight: need(&tensors[6], 128 * 64 * 3)?,
            enc3_bias: need(&tensors[7], 128)?,
            lstm_weight,
            lstm_bias: (0..512).map(|i| tensors[10][i] + tensors[11][i]).collect(),
            decoder_weight: need(&tensors[12], 128)?,
            decoder_bias: need(&tensors[13], 1)?[0],
        })
    }
}

fn half_to_float(half: u16) -> f32 {
    let half = half as u32;
    let sign = (half & 0x8000) << 16;
    let exponent = (half >> 10) & 0x1F;
    let mantissa = half & 0x3FF;
    if exponent == 0 {
        // Zero or subnormal: mantissa * 2^-24.
        let magnitude = mantissa as f32 * 5.960_464_5e-8;
        return if sign != 0 { -magnitude } else { magnitude };
    }
    let bits = if exponent == 0x1F { sign | 0x7F80_0000 | (mantissa << 13) } else { sign | ((exponent + 127 - 15) << 23) | (mantissa << 13) };
    f32::from_bits(bits)
}

pub struct SileroVad {
    weights: Arc<SileroWeights>,
    context: [f32; CONTEXT_SAMPLES],
    padded: [f32; PADDED_SAMPLES],
    magnitude: Vec<f32>,
    enc0: Vec<f32>,
    enc1: Vec<f32>,
    enc2: Vec<f32>,
    enc3: Vec<f32>,
    lstm_input: Vec<f32>,
    gates: Vec<f32>,
    cell: Vec<f32>,
    column: Vec<f32>,
    fft: Arc<Fft>,
    fft_re: Vec<f64>,
    fft_im: Vec<f64>,
    window: Vec<f32>,
}

impl SileroVad {
    pub fn new(weights: Arc<SileroWeights>) -> Self {
        Self {
            weights,
            context: [0.0; CONTEXT_SAMPLES],
            padded: [0.0; PADDED_SAMPLES],
            magnitude: vec![0.0; STFT_BINS * STFT_FRAMES],
            enc0: vec![0.0; 128 * 4],
            enc1: vec![0.0; 64 * 2],
            enc2: vec![0.0; 64],
            enc3: vec![0.0; 128],
            lstm_input: vec![0.0; LSTM_INPUT + LSTM_HIDDEN],
            gates: vec![0.0; 4 * LSTM_HIDDEN],
            cell: vec![0.0; LSTM_HIDDEN],
            column: vec![0.0; STFT_BINS * 3],
            fft: Fft::of(STFT_SIZE),
            fft_re: vec![0.0; STFT_SIZE],
            fft_im: vec![0.0; STFT_SIZE],
            window: (0..STFT_SIZE).map(|i| (0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / STFT_SIZE as f64).cos()) as f32).collect(),
        }
    }

    pub fn reset(&mut self) {
        self.context = [0.0; CONTEXT_SAMPLES];
        self.lstm_input.fill(0.0);
        self.cell.fill(0.0);
    }

    /// The speech probability of `chunk` (exactly [`CHUNK_SAMPLES`] mono samples at 16 kHz).
    pub fn process(&mut self, chunk: &[f32]) -> f32 {
        debug_assert_eq!(chunk.len(), CHUNK_SAMPLES);
        self.padded[..CONTEXT_SAMPLES].copy_from_slice(&self.context);
        self.padded[CONTEXT_SAMPLES..CONTEXT_SAMPLES + CHUNK_SAMPLES].copy_from_slice(chunk);
        let input_length = CONTEXT_SAMPLES + CHUNK_SAMPLES;
        // Reflect-pad the right edge by 64 samples, as the exported model does.
        for j in 0..REFLECT_PAD {
            self.padded[input_length + j] = self.padded[input_length - 2 - j];
        }
        self.context.copy_from_slice(&chunk[CHUNK_SAMPLES - CONTEXT_SAMPLES..]);

        self.stft_magnitude();
        let w = self.weights.clone();
        conv1d(&self.magnitude, STFT_BINS, STFT_FRAMES, &w.enc0_weight, &w.enc0_bias, 128, 1, &mut self.enc0, &mut self.column);
        conv1d(&self.enc0, 128, 4, &w.enc1_weight, &w.enc1_bias, 64, 2, &mut self.enc1, &mut self.column);
        conv1d(&self.enc1, 64, 2, &w.enc2_weight, &w.enc2_bias, 64, 2, &mut self.enc2, &mut self.column);
        conv1d(&self.enc2, 64, 1, &w.enc3_weight, &w.enc3_bias, 128, 1, &mut self.enc3, &mut self.column);
        self.lstm_step()
    }

    fn stft_magnitude(&mut self) {
        for frame in 0..STFT_FRAMES {
            let start = frame * STFT_HOP;
            for i in 0..STFT_SIZE {
                self.fft_re[i] = (self.padded[start + i] * self.window[i]) as f64;
                self.fft_im[i] = 0.0;
            }
            self.fft.transform(&mut self.fft_re, &mut self.fft_im, false);
            for bin in 0..STFT_BINS {
                let (re, im) = (self.fft_re[bin], self.fft_im[bin]);
                self.magnitude[bin * STFT_FRAMES + frame] = (re * re + im * im).sqrt() as f32;
            }
        }
    }

    fn lstm_step(&mut self) -> f32 {
        let hidden = LSTM_HIDDEN;
        self.lstm_input[..LSTM_INPUT].copy_from_slice(&self.enc3[..LSTM_INPUT]);
        let w = &self.weights;
        let width = LSTM_INPUT + hidden;
        for g in 0..4 * hidden {
            self.gates[g] = w.lstm_bias[g] + dot(&w.lstm_weight[g * width..g * width + width], &self.lstm_input);
        }
        let mut logit = w.decoder_bias;
        for j in 0..hidden {
            let i = sigmoid(self.gates[j]);
            let f = sigmoid(self.gates[hidden + j]);
            let c = (self.gates[2 * hidden + j] as f64).tanh() as f32;
            let o = sigmoid(self.gates[3 * hidden + j]);
            let next = f * self.cell[j] + i * c;
            self.cell[j] = next;
            let h = o * (next as f64).tanh() as f32;
            self.lstm_input[LSTM_INPUT + j] = h;
            if h > 0.0 {
                logit += w.decoder_weight[j] * h;
            }
        }
        sigmoid(logit)
    }
}

fn sigmoid(x: f32) -> f32 {
    (1.0 / (1.0 + (-(x as f64)).exp())) as f32
}

/// a . b with four independent accumulators.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let (mut s0, mut s1, mut s2, mut s3) = (0f32, 0f32, 0f32, 0f32);
    let mut i = 0;
    while i + 3 < n {
        s0 += a[i] * b[i];
        s1 += a[i + 1] * b[i + 1];
        s2 += a[i + 2] * b[i + 2];
        s3 += a[i + 3] * b[i + 3];
        i += 4;
    }
    while i < n {
        s0 += a[i] * b[i];
        i += 1;
    }
    (s0 + s1) + (s2 + s3)
}

/// Conv1d with kernel 3 and padding 1, followed by ReLU. Layouts are [channel * time + t];
/// weights are [out][in][3].
#[allow(clippy::too_many_arguments)]
fn conv1d(input: &[f32], in_channels: usize, in_length: usize, weight: &[f32], bias: &[f32], out_channels: usize, stride: usize, output: &mut [f32], column: &mut [f32]) {
    let out_length = (in_length - 1) / stride + 1;
    let width = in_channels * 3;
    for t in 0..out_length {
        let center = t * stride;
        let (mut j, mut row) = (0, 0);
        for _ in 0..in_channels {
            column[j] = if center > 0 { input[row + center - 1] } else { 0.0 };
            column[j + 1] = input[row + center];
            column[j + 2] = if center + 1 < in_length { input[row + center + 1] } else { 0.0 };
            j += 3;
            row += in_length;
        }
        for o in 0..out_channels {
            let acc = bias[o] + dot(&weight[o * width..o * width + width], &column[..width]);
            output[o * out_length + t] = if acc > 0.0 { acc } else { 0.0 };
        }
    }
}
