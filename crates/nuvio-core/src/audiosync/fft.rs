//! Iterative in-place radix-2 complex FFT with precomputed twiddles and bit-reversal table
//! (`Fft.kt` of NuvioTV Reshaped).

use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

pub struct Fft {
    pub size: usize,
    cos: Vec<f64>,
    sin: Vec<f64>,
    reversed: Vec<usize>,
}

impl Fft {
    fn new(size: usize) -> Self {
        assert!(size >= 2 && size.is_power_of_two(), "FFT size must be a power of two: {size}");
        let bits = size.trailing_zeros();
        Self {
            size,
            cos: (0..size / 2).map(|k| (2.0 * PI * k as f64 / size as f64).cos()).collect(),
            sin: (0..size / 2).map(|k| (2.0 * PI * k as f64 / size as f64).sin()).collect(),
            reversed: (0..size).map(|i| (i as u32).reverse_bits() as usize >> (32 - bits)).collect(),
        }
    }

    /// A shared instance for `size`; the tables never change, so transforms of one size share
    /// them instead of rebuilding them on every alignment pass.
    pub fn of(size: usize) -> Arc<Fft> {
        static CACHE: Mutex<VecDeque<Arc<Fft>>> = Mutex::new(VecDeque::new());
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = cache.iter().position(|f| f.size == size) {
            let found = cache.remove(at).expect("cached fft");
            cache.push_back(found.clone());
            return found;
        }
        let made = Arc::new(Fft::new(size));
        cache.push_back(made.clone());
        while cache.len() > 4 {
            cache.pop_front();
        }
        made
    }

    pub fn size_for(minimum: usize) -> usize {
        let mut n = 2;
        while n < minimum {
            n <<= 1;
        }
        n
    }

    /// Forward transform (e^{-i...}) unless `inverse`; the inverse is unnormalized.
    pub fn transform(&self, re: &mut [f64], im: &mut [f64], inverse: bool) {
        let size = self.size;
        for i in 0..size {
            let j = self.reversed[i];
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let sign = if inverse { 1.0 } else { -1.0 };
        let mut half = 1;
        while half < size {
            let step = size / (half * 2);
            let mut start = 0;
            while start < size {
                let mut k = 0;
                for j in start..start + half {
                    let wr = self.cos[k];
                    let wi = sign * self.sin[k];
                    let l = j + half;
                    let xr = re[l] * wr - im[l] * wi;
                    let xi = re[l] * wi + im[l] * wr;
                    re[l] = re[j] - xr;
                    im[l] = im[j] - xi;
                    re[j] += xr;
                    im[j] += xi;
                    k += step;
                }
                start += half * 2;
            }
            half *= 2;
        }
    }
}
