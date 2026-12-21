//! A single opaque image prevents partially invalidated translucent paths from
//! accumulating on the backing store. The grid, curves and solo region share one
//! height lookup, including the exact first pixel of each vertical boundary.
use flow_contracts::{
    Band,
    equalizer::{Response, frequency, position},
};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

use crate::{AppWindow, EffectsData};
use slint::ComponentHandle;
use std::{
    cell::OnceCell,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

// The UI owns Slint images. Only CPU pixels and scalar settings cross threads.
// Keep at most one pending request and one completed frame, even on a 1 kHz mouse.
#[derive(Default)]
pub struct Renderer(OnceCell<Option<Worker>>);

pub struct Request {
    pub intensity: u8,
    pub bands: Vec<Band>,
    pub active: bool,
    pub auto_gain: bool,
    pub range: Option<(f32, f32)>,
    pub scale: f32,
    pub w: u32,
    pub h: u32,
    pub channel: String,
}

struct Frame {
    pixels: SharedPixelBuffer<Rgb8Pixel>,
    trim: f64,
    channel: String,
    solo: bool,
}
impl Frame {
    fn present(self, ui: &AppWindow) {
        let fx = ui.global::<EffectsData>();
        if fx.get_active_id() != self.channel || (fx.get_solo() >= 0) != self.solo {
            return;
        }
        fx.set_gain_text(format!("{:.2} dB", self.trim).into());
        fx.set_plot_image(Image::from_rgb8(self.pixels));
    }
}
impl Request {
    fn render(self) -> Frame {
        let trim = if self.auto_gain {
            Response::with_strength(&self.bands, self.intensity).compensation(&self.bands)
        } else {
            0.
        };
        let mut pixels = SharedPixelBuffer::new(self.w, self.h);
        Plot {
            bands: &self.bands,
            intensity: self.intensity,
            active: self.active,
            trim,
            range: self.range,
            scale: self.scale,
        }
        .paint(self.w as usize, self.h as usize, pixels.make_mut_bytes());
        Frame {
            pixels,
            trim,
            channel: self.channel,
            solo: self.range.is_some(),
        }
    }
}
struct Worker {
    pending: Arc<Mutex<Option<Request>>>,
    wake: mpsc::SyncSender<()>,
}
impl Worker {
    fn start(ui: &AppWindow) -> Option<Self> {
        let (wake, rx) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(None::<Request>));
        let jobs = pending.clone();
        let weak = ui.as_weak();
        std::thread::Builder::new()
            .name("Flow EQ plot".into())
            .spawn(move || {
                let output = Arc::new(Mutex::new(None::<Frame>));
                let mut next = Instant::now();
                while rx.recv().is_ok() {
                    // Sample the latest position *after* the frame interval, never play back a backlog.
                    if let Some(wait) = next.checked_duration_since(Instant::now()) {
                        std::thread::sleep(wait);
                    }
                    let Some(job) = jobs.lock().unwrap().take() else {
                        continue;
                    };
                    next = Instant::now() + Duration::from_millis(8);
                    let frame = job.render();
                    if output.lock().unwrap().replace(frame).is_none() {
                        let slot = output.clone();
                        if weak
                            .upgrade_in_event_loop(move |ui| {
                                let ready = slot.lock().unwrap().take();
                                if let Some(frame) = ready {
                                    frame.present(&ui);
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            })
            .ok()?;
        Some(Self { pending, wake })
    }
}
impl Renderer {
    pub fn submit(&self, ui: &AppWindow, request: Request) {
        if let Some(worker) = self.0.get_or_init(|| Worker::start(ui)) {
            *worker.pending.lock().unwrap() = Some(request);
            if let Err(mpsc::TrySendError::Disconnected(_)) = worker.wake.try_send(()) {
                let request = worker.pending.lock().unwrap().take();
                if let Some(request) = request {
                    request.render().present(ui);
                }
            }
        } else {
            request.render().present(ui);
        }
    }
}

pub fn preview(bands: &[Band], auto_gain: bool, intensity: u8) -> Image {
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(760, 314);
    let trim = if auto_gain {
        Response::with_strength(bands, intensity).compensation(bands)
    } else {
        0.
    };
    Plot {
        bands,
        intensity,
        active: true,
        trim,
        range: None,
        scale: 2.,
    }
    .paint(760, 314, pixels.make_mut_bytes());
    Image::from_rgb8(pixels)
}

type Rgb = [u8; 3];
const BG: Rgb = [27, 32, 42];
fn blend(a: Rgb, b: Rgb, w: f32) -> Rgb {
    let t = (w.clamp(0., 1.) * 256.) as u32;
    std::array::from_fn(|i| ((a[i] as u32 * (256 - t) + b[i] as u32 * t + 128) >> 8) as u8)
}

pub struct Plot<'a> {
    pub intensity: u8,
    pub bands: &'a [Band],
    pub active: bool,
    pub trim: f64,
    pub range: Option<(f32, f32)>,
    pub scale: f32,
}
impl Plot<'_> {
    fn heights(&self, w: usize, h: usize) -> Vec<f32> {
        let response = Response::with_strength(self.bands, self.intensity);
        let y = |f: f64| {
            ((12. - (response.db(f) + self.trim).clamp(-12., 12.)) / 24. * (h - 1) as f64) as f32
        };
        let mut heights: Vec<_> = (0..w)
            .map(|x| y(frequency(x as f64 / (w - 1) as f64)))
            .collect();
        for b in self.bands.iter().filter(|b| b.enabled) {
            let i = (position(b.freq) * (w - 1) as f64).round() as usize;
            let v = y(b.freq);
            // Preserve subpixel extrema (especially narrow notch filters).
            if i > 0
                && i + 1 < w
                && (v < heights[i - 1].min(heights[i + 1])
                    || v > heights[i - 1].max(heights[i + 1]))
            {
                heights[i] = v;
            }
        }
        heights
    }
    fn paint(&self, w: usize, h: usize, buf: &mut [u8]) {
        let y = self.heights(w, h);
        let sx = |p: f32| (p.clamp(0., 1.) * (w - 1) as f32).round() as usize;
        let range = self.range.map(|(a, b)| (sx(a), sx(b)));
        let mut grid = vec![false; w];
        for f in [
            20., 50., 100., 200., 500., 1000., 2000., 5000., 10000., 20000.,
        ] {
            grid[sx(position(f) as f32)] = true;
        }
        let mut rows = vec![0u8; h];
        for j in 0..=4 {
            rows[(j * (h - 1) + 2) / 4] = if j == 2 { 2 } else { 1 };
        }
        let fill = if self.active {
            [50, 88, 128]
        } else {
            [53, 64, 81]
        };
        let line = if self.active {
            [132, 192, 255]
        } else {
            [148, 165, 187]
        };
        let ruler = (self.scale * 1.15).round().max(1.) as usize;
        let palette: Vec<_> = (0..h)
            .map(|row| {
                let alpha = 1. - row as f32 / (h - 1) as f32;
                let lower = blend(BG, fill, alpha * 0.82 + 0.07);
                let glow = blend(BG, [59, 169, 167], 0.22 + 0.62 * alpha);
                let colors = [BG, lower, glow, [109, 229, 211]];
                colors.map(|base| {
                    [
                        base,
                        blend(base, [191, 212, 245], 0.085),
                        blend(base, [191, 212, 245], 0.24),
                    ]
                })
            })
            .collect();
        for (row, pixels) in buf.chunks_exact_mut(3 * w).enumerate() {
            for (i, pixel) in pixels.chunks_exact_mut(3).enumerate() {
                let zone = if (row as f32) < y[i] {
                    0
                } else if let Some((l, r)) = range
                    && (l..=r).contains(&i)
                {
                    if i - l < ruler || r - i < ruler { 3 } else { 2 }
                } else {
                    1
                };
                // A ruler covers the grid only beneath the response.
                let idx = if zone == 3 {
                    0
                } else {
                    rows[row].max(grid[i] as u8)
                };
                pixel.copy_from_slice(&palette[row][zone][idx as usize]);
            }
        }
        // Draw connected anti-aliased segments, including near-vertical notch edges.
        let radius = (0.98 * self.scale).max(0.9);
        let mut coverage = vec![0u8; w * h];
        let span = (radius + 0.5).ceil() as usize;
        for i in 0..w - 1 {
            let (a, b) = (y[i], y[i + 1]);
            let dy = b - a;
            let inv = 1. / (1. + dy * dy);
            let lo = (a.min(b) as usize).saturating_sub(span);
            let hi = (a.max(b).ceil() as usize + span).min(h - 1);
            for r in lo..=hi {
                let py = r as f32 - a;
                for x in i.saturating_sub(span)..=(i + span + 1).min(w - 1) {
                    let px = x as f32 - i as f32;
                    let t = ((px + dy * py) * inv).clamp(0., 1.);
                    let distance = ((px - t).powi(2) + (py - dy * t).powi(2)).sqrt();
                    let weight = ((radius + 0.5 - distance).clamp(0., 1.) * 255.) as u8;
                    let p = &mut coverage[r * w + x];
                    *p = (*p).max(weight);
                }
            }
        }
        for (index, &alpha) in coverage.iter().enumerate() {
            if alpha == 0 {
                continue;
            }
            let k = index * 3;
            let old = [buf[k], buf[k + 1], buf[k + 2]];
            buf[k..k + 3].copy_from_slice(&blend(old, line, alpha as f32 / 255.));
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn solo_only_changes_selected_pixels_below_response_and_clears_completely() {
        let mut bands = flow_contracts::flat();
        bands[3].gain = 6.;
        bands[5].gain = -5.;
        let mut p = Plot {
            intensity: 10,
            bands: &bands,
            active: true,
            trim: 0.,
            range: None,
            scale: 1.,
        };
        let (w, h) = (901, 301);
        let mut rgb = vec![0u8; w * h * 3];
        p.paint(w, h, &mut rgb);
        let baseline = rgb.clone();
        let y = p.heights(w, h);
        for pair in [(0., 0.35), (0.35, 0.60), (0.67, 1.)] {
            p.range = Some(pair);
            p.paint(w, h, &mut rgb);
            let l = (pair.0 * (w - 1) as f32).round() as usize;
            let r = (pair.1 * (w - 1) as f32).round() as usize;
            for (k, (a, b)) in rgb
                .chunks_exact(3)
                .zip(baseline.chunks_exact(3))
                .enumerate()
            {
                if a != b {
                    assert!((l..=r).contains(&(k % w)) && (k / w) as f32 >= y[k % w]);
                }
            }
            for x in [l, r] {
                let pixel = 3 * ((h - 1) * w + x);
                assert_eq!(rgb[pixel..pixel + 3], [109, 229, 211]);
            }
        }
        p.range = None;
        p.paint(w, h, &mut rgb);
        assert_eq!(rgb, baseline);
    }
}
