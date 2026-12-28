/// Resample mono f32 audio to 16 kHz with a windowed-sinc low-pass filter.
pub fn to_16k(input: &[f32], rate: u32) -> Vec<f32> {
    if rate == 16_000 || input.is_empty() { return input.to_vec(); }
    let ratio = 16_000.0 / rate as f64;
    let out_len = ((input.len() as f64) * ratio).round() as usize;
    let cutoff = ratio.min(1.0) * 0.95; // relative to input Nyquist*2
    const HALF: isize = 24;
    let mut out = Vec::with_capacity(out_len);
    let sinc = |x: f64| -> f64 { if x.abs() < 1e-9 { 1.0 } else { let p = std::f64::consts::PI * x; p.sin() / p } };
    for n in 0..out_len {
        let t = n as f64 / ratio;
        let c = t.floor() as isize;
        let mut acc = 0.0f64;
        let mut wsum = 0.0f64;
        for i in (c - HALF + 1)..=(c + HALF) {
            if i < 0 || i as usize >= input.len() { continue; }
            let d = t - i as f64;
            let w = 0.5 * (1.0 + (std::f64::consts::PI * d / HALF as f64).cos());
            let k = cutoff * sinc(cutoff * d) * w;
            acc += input[i as usize] as f64 * k;
            wsum += k;
        }
        if wsum.abs() > 1e-9 { acc /= wsum; }
        out.push(acc as f32);
    }
    out
}
