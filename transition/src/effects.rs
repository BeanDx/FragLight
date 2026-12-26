// The sounds of the transitions without arrows, all of them calculated.
use crate::sound::{RATE, Rng, Stereo, clack, click, phase, put, thud, times};
use crate::style::Style;
use std::f64::consts::{PI, TAU};

/// air that is moved: noise between two frequencies, loudest at `top` (0..1)
fn whoosh(len: f64, from: f64, to: f64, top: f64, rng: &mut Rng) -> Vec<f64> {
    let noise = rng.noise((len * RATE) as usize);
    let (mut a, mut b) = (0.0, 0.0);
    noise
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let t = i as f64 / noise.len() as f64;
            let f = from * (to / from).powf(t);
            let k = |f: f64| 1.0 - (-TAU * f / RATE).exp();
            a += k(f) * (v - a);
            b += k(f * 0.35) * (v - b);
            let loud = if t < top { (t / top).powf(1.6) } else { ((1.0 - t) / (1.0 - top)).powf(1.4) };
            (a - b) * loud * (2500.0 / f).sqrt().clamp(0.6, 3.0)
        })
        .collect()
}

/// a tone that goes from one frequency to another
fn glide(len: f64, from: f64, to: f64, shape: impl Fn(f64) -> f64) -> Vec<f64> {
    let ph = phase(times(len).map(|t| from * (to / from).powf(t / len)));
    ph.iter().enumerate().map(|(i, p)| p.sin() * shape(i as f64 / ph.len() as f64)).collect()
}

/// a touch of metal
fn ping(f: f64, fall: f64) -> Vec<f64> {
    times((5.0 / fall).min(0.6)).map(|t| ((TAU * f * t).sin() + 0.45 * (TAU * f * 2.76 * t).sin()) * (-t * fall).exp()).collect()
}

/// a big picture that is moved from one side to the other
pub fn air(secs: f64) -> Stereo {
    let mut s: Stereo = vec![];
    let mut rng = Rng(0x51ED270B9F6A3C21);
    put(&mut s, &whoosh(secs, 260.0, 900.0, 0.45, &mut rng), 0.0, 0.2, 0.13);
    put(&mut s, &whoosh(secs, 420.0, 1500.0, 0.6, &mut rng), 0.0, 0.8, 0.1);
    s
}

/// starts where the transition starts, may ring on after its end
pub fn sound(style: Style, secs: f64) -> Stereo {
    let mut s: Stereo = vec![];
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let r = &mut rng;
    match style {
        Style::Build | Style::Raise => {}
        Style::Scan => {
            put(&mut s, &whoosh(secs * 0.95, 500.0, 5200.0, 0.55, r), 0.0, 0.5, 0.16);
            for (f, p) in [(196.0, 0.25), (294.0, 0.75), (392.0, 0.5)] {
                put(&mut s, &glide(secs, f, f * 2.0, |t| (PI * t).sin().powi(2)), 0.0, p, 0.035);
            }
            for i in 0..14 {
                let t = i as f64 / 14.0;
                put(&mut s, &ping(1400.0 + 2600.0 * t, 60.0), t * secs * 0.8, r.even(), 0.022);
            }
        }
        Style::Tiles => {
            put(&mut s, &whoosh(secs, 900.0, 1800.0, 0.45, r), 0.0, 0.5, 0.09);
            for i in 0..70 {
                let t = (i as f64 + r.even()) / 70.0;
                let p = 0.7 + 0.7 * r.even();
                let gain = 0.05 * (PI * (0.1 + 0.85 * t)).sin();
                put(&mut s, &click(p), t * secs * 0.85, r.even(), gain);
                if i % 5 == 0 {
                    put(&mut s, &thud(1.5 * p, 0.2, r), t * secs * 0.85, r.even(), gain * 1.1);
                }
            }
        }
        Style::Gyro => {
            put(&mut s, &whoosh(secs, 420.0, 1500.0, 0.5, r), 0.0, 0.5, 0.14);
            put(&mut s, &glide(secs, 70.0, 110.0, |t| (PI * t).sin().powi(2)), 0.0, 0.5, 0.11);
            for i in 0..7 {
                let t = i as f64 / 7.0;
                put(&mut s, &clack(1.5 - 0.08 * i as f64, r), t * secs * 0.3, 0.2 + 0.6 * r.even(), 0.03);
                put(&mut s, &clack(1.2 - 0.07 * i as f64, r), (0.62 + 0.33 * t) * secs, 0.2 + 0.6 * r.even(), 0.055);
            }
        }
        Style::Cubes => {
            put(&mut s, &whoosh(secs * 0.55, 500.0, 2600.0, 0.6, r), 0.0, 0.5, 0.11);
            for i in 0..80 {
                let t = (i as f64 + r.even()) / 80.0;
                // up, and down again
                let f = 500.0 + 1500.0 * (PI * t).sin();
                put(&mut s, &ping(f * (0.9 + 0.2 * r.even()), 70.0), t * secs * 0.8, r.even(), 0.02);
                if t > 0.4 {
                    put(&mut s, &thud(1.0 + r.even(), 0.35, r), (0.25 + 0.72 * t) * secs, r.even(), 0.045);
                }
            }
        }
    }
    s
}
