//! Retain graph verification against the official full sequence in tools/voice/export_streaming.py.
//! These tests exercise the actual Rust FFT, bypass, duplicated stereo and preset changes.
use flow_voice::{Assets, Block, Fx, Processor, SAMPLES};
use std::{path::PathBuf, sync::Arc};

fn assets() -> Arc<Assets> {
    Arc::new(Assets::new(PathBuf::from(
        std::env::var_os("FLOW_TEST_PACKAGE")
            .expect("set FLOW_TEST_PACKAGE to a verified installation"),
    )))
}
#[test]
#[ignore = "requires pinned voice DLLs and model assets"]
fn duplicate_mono_forks_without_losing_prior_state() {
    let a = assets();
    for quality in [false, true] {
        let fx = Fx {
            on: true,
            mic: true,
            ai: true,
            quality,
            ..Default::default()
        };
        let mut stereo = Processor::new(a.clone(), false);
        let mut reference = Processor::new(a.clone(), true);
        for n in 0..40 {
            let mut data: Block = std::array::from_fn(|i| {
                let val = ((i / 2 * 37 + n * 3) % 193) as f32 / 1500. - 0.064;
                if n >= 20 && i % 2 == 0 {
                    -val
                } else {
                    val
                }
            });
            let mut mono: Block = std::array::from_fn(|i| data[i / 2 * 2 + 1]);
            let st = stereo.process(&fx, &mut data).unwrap();
            reference.process(&fx, &mut mono).unwrap();
            if n < 20 {
                assert_eq!(st.runs, (n + 1) as u64 * if quality { 1 } else { 2 })
            }
            for i in (1..SAMPLES).step_by(2) {
                assert!(
                    (data[i] - mono[i]).abs() < 1e-6,
                    "wrong stereo history at frame {n}"
                );
            }
        }
    }
}
#[test]
fn bypass_requires_no_assets() {
    let a = Arc::new(Assets::new(PathBuf::from("missing")));
    let mut p = Processor::new(a.clone(), false);
    for fx in [
        Fx::default(),
        Fx {
            on: false,
            ai: true,
            mic: true,
            echo: true,
            ..Default::default()
        },
    ] {
        let mut x = [0.15; SAMPLES];
        let info = p.process(&fx, &mut x).unwrap();
        assert_eq!(info.runs, 0);
        assert_eq!(info.times.total(), 0.);
        assert_eq!(x, [0.15; SAMPLES]);
        assert_eq!(a.loaded(), [false; 3]);
    }
}
#[test]
#[ignore = "requires pinned voice DLLs and model assets"]
fn mono_stereo_alignment_and_switch() {
    let a = assets();
    for quality in [false, true] {
        let mut mono = Processor::new(a.clone(), true);
        let mut stereo = Processor::new(a.clone(), false);
        let fx = Fx {
            on: true,
            mic: true,
            ai: true,
            strength: 75,
            quality,
            ..Default::default()
        };
        let mut runs = 0;
        for n in 0..80 {
            let mut x: Block =
                std::array::from_fn(|i| (((i * 37 + n * 7) % 191) as i32 - 95) as f32 * 0.00035);
            let mut y = x;
            let m = mono.process(&fx, &mut x).unwrap();
            let s = stereo.process(&fx, &mut y).unwrap();
            assert_eq!(m.runs * 2, s.runs);
            runs = m.runs;
            assert_eq!(m.delay, if quality { 30. } else { 20. });
            assert!(x.as_chunks::<2>().0.iter().all(|v| v[0] == v[1]));
        }
        assert_eq!(runs, 80);
        let mut rev = fx;
        rev.quality = !quality;
        let mut loaded = false;
        for _ in 0..400 {
            let mut x = [0.02; SAMPLES];
            let s = mono.process(&rev, &mut x).unwrap();
            assert!(s.delay >= 19.999 && s.delay <= 30.001 && x.iter().all(|v| v.is_finite()));
            if s.quality != quality {
                loaded = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(loaded);
    }
}
