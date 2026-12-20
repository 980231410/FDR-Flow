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
        };
        fx.bands[8] = Band {
            freq: 8120.,
            gain: -4.2,
            q: 0.68,
        };
        let mut proc = Simple::default();
        for n in 0..48 {
            match n {
                14 => {
                    fx.bands[3] = Band {
                        freq: 122.,
                        gain: -1.5,
                        q: 2.8,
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
fn unaffected_mic_and_disabled_paths() {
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
    assert_eq!(v, [0.001; SAMPLES]);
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
