use flow_contracts::Band;
use flow_voice::{Block, Fx, Simple, SAMPLES};
#[test]
fn managed_eq_and_gate_trajectory() {
    let reference: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../tests/fixtures/v1.1.1/fx.json")).unwrap();
    let mut checked = 0;
    let mut max_error = 0.0f32;
    for kind in ["eq", "gate", "auto", "both"] {
        let mut fx = Fx {
            on: true,
            gate: kind != "eq",
            eq: matches!(kind, "eq" | "both"),
            mic: true,
            auto: kind == "auto",
            threshold: -34,
            ..Fx::default()
        };
        fx.bands[3] = Band {
            freq: 370.,
            gain: 5.25,
            q: 1.5,
            ..Default::default()
        };
        fx.bands[8] = Band {
            freq: 8120.,
            gain: -4.2,
            q: 0.68,
            ..Default::default()
        };
        let mut proc = Simple::default();
        for n in 0..48 {
            match n {
                14 => {
                    fx.bands[3] = Band {
                        freq: 122.,
                        gain: -1.5,
                        q: 2.8,
                        ..Default::default()
                    }
                }
                26 => {
                    fx.eq = false;
                    fx.gate = false
                }
                32 => {
                    fx.eq = true;
                    fx.gate = true
                }
                _ => (),
            }
            let mut data: Block = std::array::from_fn(|k| {
                (((k * 37 + n * 7) % 191) as i32 - 95) as f32
                    * if n % 20 < 11 { 0.00011 } else { 0.0017 }
            });
            let (_, threshold) = proc.apply(&mut data, &fx);
            let r = &reference[checked];
            checked += 1;
            assert_eq!(r["kind"], kind);
            assert_eq!(r["block"], n);
            if fx.auto || fx.gate {
                assert_eq!(r["threshold"], threshold, "{kind} {n}")
            }
            for (j, i) in [0, 1, 16, 17, 128, 129, 478, 479, 480, 481, 958, 959]
                .into_iter()
                .enumerate()
            {
                let want = r["points"][j].as_f64().unwrap() as f32;
                assert!(data[i].is_finite());
                let err = (want - data[i]).abs();
                max_error = max_error.max(err);
                assert!(
                    err < 0.000001,
                    "{kind} {n} {i} expected {want} got {}",
                    data[i]
                );
            }
        }
    }
    println!(
        "{} transitions, {} checked samples, max error {max_error}",
        checked,
        checked * 12
    );
}
#[test]
fn app_gate_and_disabled_paths() {
    let mut proc = Simple::default();
    let mut v = [0.001; SAMPLES];
    proc.apply(
        &mut v,
        &Fx {
            on: true,
            gate: true,
            mic: false,
            ..Default::default()
        },
    );
    assert!(v[SAMPLES - 1] < 0.001);
    let mut v = [0.001; SAMPLES];
    for f in [
        Fx::default(),
        Fx {
            on: false,
            mic: true,
            ai: true,
            gate: true,
            eq: true,
            ..Default::default()
        },
    ] {
        let (t, _) = proc.apply(&mut v, &f);
        assert_eq!(t.total(), 0.);
        assert_eq!(v, [0.001; SAMPLES])
    }
}
#[test]
fn actual_output_matches_the_shared_response_for_all_six_types() {
    use flow_contracts::{equalizer::Response, Kind, Speaker};
    for kind in [
        Kind::Peak,
        Kind::LowShelf,
        Kind::HighShelf,
        Kind::HighPass,
        Kind::LowPass,
        Kind::Notch,
    ] {
        let mut row = Speaker {
            eq: true,
            fx: true,
            ..Default::default()
        };
        row.bands = vec![Band {
            kind,
            freq: 1000.,
            gain: 7.5,
            q: 1.5,
            ..Default::default()
        }];
        for hz in [100., 1000., 5000.] {
            for auto in [false, true] {
                row.auto_gain = auto;
                let fx = Fx::from(&row);
                let mut proc = Simple::default();
                let mut v = [0.; SAMPLES];
                for _ in 0..14 {
                    v = std::array::from_fn(|i| {
                        if i % 2 == 1 {
                            0.
                        } else {
                            (0.01 * (std::f64::consts::TAU * (i / 2) as f64 * hz / 48000.).sin())
                                as f32
                        }
                    });
                    proc.process_row(&mut v, &fx);
                }
                assert!(v.iter().skip(1).step_by(2).all(|x| *x == 0.));
                let actual =
                    (v.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / 240.).sqrt() / 0.01;
                let target = 10.0f64.powf(Response::new(&row.bands).db(hz) / 20.) * fx.eq_scale;
                assert!(
                    (actual - target).abs() < 0.0001,
                    "{kind:?}, {hz}, {auto} {actual} {target}"
                );
            }
        }
    }
}
#[test]
fn disabled_shelves_and_zero_db_sections_are_identity() {
    let mut fx = Fx {
        on: true,
        eq: true,
        band_count: 31,
        ..Default::default()
    };
    for (i, b) in fx.bands.iter_mut().enumerate() {
        *b = Band {
            freq: 200.,
            kind: if i % 2 == 0 {
                flow_contracts::Kind::LowShelf
            } else {
                flow_contracts::Kind::Notch
            },
            enabled: i % 2 == 0,
            ..Default::default()
        };
    }
    let mut proc = Simple::default();
    let mut x = [0.123; SAMPLES];
    proc.process_row(&mut x, &fx);
    assert_eq!(x, [0.123; SAMPLES]);
    fx.band_count = 0;
    proc.process_row(&mut x, &fx);
    assert_eq!(x, [0.123; SAMPLES]);
}
#[test]
fn strength_scales_audible_eq_without_rewriting_nodes() {
    use flow_contracts::{equalizer::Response, Kind, Speaker};
    for kind in [
        Kind::Peak,
        Kind::HighShelf,
        Kind::LowShelf,
        Kind::HighPass,
        Kind::LowPass,
        Kind::Notch,
    ] {
        let mut row = Speaker {
            eq: true,
            fx: true,
            bands: vec![Band {
                freq: 1000.,
                gain: 10.,
                q: 1.,
                kind,
                ..Default::default()
            }],
            ..Default::default()
        };
        let original = row.bands.clone();
        let mut proc = Simple::default();
        for strength in [10, 5, 1, 10] {
            row.rack.intensity = strength;
            let fx = Fx::from(&row);
            let db = Response::with_strength(&row.bands, strength).db(1000.);
            if kind == Kind::Peak {
                assert!((db - strength as f64).abs() < 0.001);
            }
            let mut b = [0.; SAMPLES];
            for _ in 0..8 {
                b = std::array::from_fn(|i| {
                    0.01 * (std::f64::consts::TAU * (i / 2) as f64 / 48.).sin() as f32
                });
                proc.process_row(&mut b, &fx);
            }
            let power = b.iter().map(|s| (*s as f64).powi(2)).sum::<f64>() / SAMPLES as f64;
            let ratio = (2. * power).sqrt() / 0.01;
            assert!(
                (ratio - 10f64.powf(db / 20.)).abs() < 0.0005,
                "{kind:?} {strength} {ratio} {db}"
            );
            assert_eq!(row.bands, original);
        }
    }
}
