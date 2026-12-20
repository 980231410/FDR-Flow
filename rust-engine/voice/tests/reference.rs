//! Synthetic, private offline signals only. The expected digests are from v1.1.1
//! Processor.Process (128 ten-millisecond blocks for each switch combination).
use flow_voice::{Assets, Block, Fx, Processor, SAMPLES};
use std::{path::PathBuf, sync::Arc};
use windows_sys::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};

fn assets() -> Arc<Assets> {
    Arc::new(Assets::new(PathBuf::from(
        std::env::var_os("FLOW_TEST_PACKAGE")
            .expect("set FLOW_TEST_PACKAGE to a verified installation"),
    )))
}
fn digest(bytes: &[u8]) -> String {
    let mut h = [0u8; 32];
    let status = unsafe {
        BCryptHash(
            BCRYPT_SHA256_ALG_HANDLE,
            std::ptr::null(),
            0,
            bytes.as_ptr(),
            bytes.len() as _,
            h.as_mut_ptr(),
            32,
        )
    };
    assert_eq!(status, 0);
    h.iter().map(|x| format!("{x:02X}")).collect()
}
#[test]
#[ignore = "requires pinned voice DLLs and model assets"]
fn matches_reference_chain() {
    let a = assets();
    let hashes = include_str!("../../tests/fixtures/v1.1.1/voice-digests.txt");
    let mut total = 0;
    for quality in [false, true] {
        for strength in [0, 25, 75, 100] {
            for echo in [false, true] {
                let mut p = Processor::new(a.clone(), false);
                let mut fx = Fx {
                    on: true,
                    mic: true,
                    ai: true,
                    quality,
                    echo,
                    strength,
                    eq: true,
                    gate: true,
                    auto: true,
                    ..Default::default()
                };
                fx.bands[3] = flow_contracts::Band {
                    freq: 357.,
                    gain: 4.25,
                    q: 0.82,
                };
                let name = format!("{}-{strength}-{}.f32", quality as u8, echo as u8);
                let mut bytes = Vec::with_capacity(128 * SAMPLES * 4);
                for j in 0..128 {
                    let mut y: Block = std::array::from_fn(|i| {
                        (((i * 37 + j * 7) % 191) as i32 - 95) as f32
                            * if j % 20 < 11 { 0.00011 } else { 0.0017 }
                    });
                    let reference: Block = std::array::from_fn(|i| {
                        (((i * 3 + j * 11) % 135) as i32 - 67) as f32 * 0.00058
                    });
                    let stats = p.process(&fx, &mut y, &reference, 15).unwrap();
                    if strength == 0 {
                        assert_eq!(stats.runs, 0);
                        assert_eq!(stats.delay, 0.)
                    }
                    for v in y {
                        bytes.extend_from_slice(&v.to_le_bytes());
                        total += 1
                    }
                }
                let hash = digest(&bytes);
                let expected = hashes.lines().find(|s| s.ends_with(&name)).unwrap();
                if !expected.starts_with(&hash) {
                    if let Some(dir) = std::env::var_os("FLOW_REFERENCE_DATA") {
                        let file = std::fs::read(PathBuf::from(dir).join(&name)).unwrap();
                        let mut max = 0f32;
                        let mut diff = 0usize;
                        let mut first = 0;
                        for (i, (x, y)) in file
                            .as_chunks::<4>()
                            .0
                            .iter()
                            .zip(bytes.as_chunks::<4>().0)
                            .enumerate()
                        {
                            let err = (f32::from_le_bytes(*x) - f32::from_le_bytes(*y)).abs();
                            if err != 0. {
                                if diff == 0 {
                                    first = i
                                }
                                diff += 1;
                                max = max.max(err)
                            }
                        }
                        eprintln!("case {name} differed at {first}, count {diff}, max error {max}");
                    }
                    panic!("reference mismatch {name} {hash}");
                }
            }
        }
    }
    println!("full stereo APM / filter / EQ / gate exact comparison, {total} values");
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
        let info = p.process(&fx, &mut x, &[0.; SAMPLES], 5).unwrap();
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
            let m = mono.process(&fx, &mut x, &[0.; SAMPLES], 10).unwrap();
            let s = stereo.process(&fx, &mut y, &[0.; SAMPLES], 10).unwrap();
            assert_eq!(m.runs * 2, s.runs);
            runs = m.runs;
            assert_eq!(m.delay, if quality { 42. } else { 20. });
            assert!(x.as_chunks::<2>().0.iter().all(|v| v[0] == v[1]));
        }
        assert_eq!(runs, if quality { 75 } else { 80 });
        let mut rev = fx;
        rev.quality = !quality;
        let mut loaded = false;
        for _ in 0..400 {
            let mut x = [0.02; SAMPLES];
            let s = mono.process(&rev, &mut x, &[0.; SAMPLES], 10).unwrap();
            assert!(s.delay >= 19.999 && s.delay <= 42.001 && x.iter().all(|v| v.is_finite()));
            if s.quality != quality {
                loaded = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(loaded);
    }
}
