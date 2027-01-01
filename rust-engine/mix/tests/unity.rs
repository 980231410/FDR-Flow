//! Uses local assets only when explicitly selected. Never opens hardware.
use flow_contracts::{Profile, SendLevel, MIXES};
use flow_mix::{Block, Graph, Matrix, Source, SAMPLES};
use flow_voice::{Assets, Processor};
use std::{env, fs, sync::Arc};
fn energy(block: &Block) -> f64 {
    block.iter().map(|x| f64::from(*x).powi(2)).sum()
}

#[test]
#[ignore = "local profile, 48 kHz mono f32le sample and production voice models"]
fn rendered_microphone_levels() {
    let path = env::var_os("FLOW_SAMPLE").unwrap();
    let bytes = fs::read(path).unwrap();
    let original = Profile::read(&fs::read(env::var_os("FLOW_PROFILE").unwrap()).unwrap()).unwrap();
    let assets = Arc::new(Assets::new(
        env::var_os("FLOW_TEST_PACKAGE").unwrap().into(),
    ));
    let mut results = Vec::new();
    for mode in [
        "dry",
        "voice",
        "profile",
        "profile-half",
        "profile-send-half",
        "profile-LR",
    ] {
        let mut p = original.clone();
        for i in 0..8 {
            p.speaker_mut(i).enabled = i == 6;
            p.speaker_mut(i).sends.clear();
        }
        let s = p.speaker_mut(6);
        s.device = "offline".into();
        s.mute = false;
        s.mirror = true;
        s.volume = if mode == "profile-half" { 50 } else { 100 };
        s.fx = mode != "dry";
        if mode == "voice" {
            s.eq = false;
            s.smart_volume = false;
        }
        let send = SendLevel {
            volume: if mode == "profile-send-half" { 50 } else { 100 },
            left: if mode == "profile-LR" { 25 } else { 100 },
            ..Default::default()
        };
        s.sends.insert("stream".into(), send);
        p.mixes[1].enabled = true;
        p.listen = "stream".into();
        let g = Graph::offline(&p);
        let fx = g.rows[6].fx;
        let mut worker = Processor::new(assets.clone(), true);
        let mut m = Matrix::default();
        m.transition(&g);
        let mut sums = [0f64; 4];
        let mut pk = 0.0f32;
        for (t, frame) in bytes.chunks_exact(4 * 480).take(1200).enumerate() {
            let mut b: Block = std::array::from_fn(|i| {
                let j = 4 * (i / 2);
                f32::from_le_bytes(frame[j..j + 4].try_into().unwrap()) * 0.6
            });
            m.begin();
            sums[0] += energy(&b);
            if fx.worker() {
                let status = worker.process(&fx, &mut b).unwrap();
                m.input(
                    6,
                    Source {
                        processed: true,
                        effects: status.times,
                        ..Default::default()
                    },
                );
            }
            m.rows[6] = b;
            m.render(&g, t as u64 * 10);
            sums[1] += energy(&m.rows[6]);
            assert_eq!(m.outputs[1], m.last_playback);
            for f in m.outputs[1].chunks_exact(2) {
                for ch in 0..2 {
                    sums[2 + ch] += 2. * f64::from(f[ch]).powi(2);
                    pk = pk.max(f[ch].abs());
                }
            }
        }
        let db = |v: f64| 10. * (v / sums[0]).log10();
        results.push([db(sums[1]), db(sums[2]), db(sums[3])]);
        println!(
            "{mode}: row={:.3}dB output L={:.3}dB R={:.3}dB peak={pk:.4}",
            db(sums[1]),
            db(sums[2]),
            db(sums[3])
        );
    }
    assert!(results[0].iter().all(|db| db.abs() < 1e-6));
    for idx in 0..3 {
        assert!((results[3][idx] - results[2][idx] + 6.0206).abs() < 0.001);
        if idx > 0 {
            assert!((results[4][idx] - results[2][idx] + 6.0206).abs() < 0.001);
        }
    }
    assert!((results[5][1] - results[2][1] + 12.0412).abs() < 0.001);
    assert!((results[5][2] - results[2][2]).abs() < 0.001);
}

#[test]
fn every_channel_and_send_at_every_percent() {
    let mut p = Profile::default();
    for bus in &mut p.mixes {
        bus.enabled = true;
    }
    for i in 0..8 {
        let r = p.speaker_mut(i);
        r.enabled = true;
        r.fx = false;
        r.device = "test".into();
        r.sends.clear();
        for key in MIXES {
            r.sends.insert(key.into(), SendLevel::default());
        }
    }
    let mut g = Graph::offline(&p);
    let mut m = Matrix::default();
    m.transition(&g);
    let src: Block = std::array::from_fn(|i| if i % 2 == 0 { 0.19 } else { -0.13 });
    for ch in 0..8 {
        for pct in (0..=100).rev() {
            let r = p.speaker_mut(ch);
            r.volume = pct;
            let scale = pct as f32 / 100.;
            assert_eq!(r.gain(), scale);
            g.rows[ch].gain = r.gain();
            for (j, s) in g.rows[ch].sends.iter_mut().enumerate() {
                let mut a = SendLevel::default();
                match j {
                    0 => {}
                    1 => a.volume = pct,
                    2 => a.left = pct,
                    3 => a.right = pct,
                    _ => a.mute = true,
                }
                *s = a.gains();
            }
            m.begin();
            m.rows[ch] = src;
            m.render(&g, 1000);
            for k in 0..SAMPLES {
                let v = src[k] * scale;
                assert_eq!(m.rows[ch][k], v);
                for (j, expected) in [
                    v,
                    v * scale,
                    if k % 2 == 0 { v * scale } else { v },
                    if k % 2 == 1 { v * scale } else { v },
                    0.,
                ]
                .into_iter()
                .enumerate()
                {
                    assert_eq!(m.outputs[j][k], expected, "ch={ch} bus={j} pct={pct}");
                }
                assert_eq!(m.last_playback[k], v);
            }
        }
    }
}

#[test]
fn sends_are_attenuation_only_even_for_out_of_range_data() {
    for pct in -1..=101 {
        let v = pct.clamp(0, 100) as f32 / 100.;
        let pct: i32 = pct;
        let mut p = Profile::default();
        p.speaker_mut(0).volume = pct;
        assert_eq!(p.speakers[0].gain(), v);
        let mut send = SendLevel {
            volume: pct,
            ..Default::default()
        };
        assert_eq!(send.gains(), [v, v]);
        send.volume = 100;
        send.left = pct;
        assert_eq!(send.gains(), [v, 1.]);
        send.left = 100;
        send.right = pct;
        assert_eq!(send.gains(), [1., v]);
        send.mute = true;
        assert_eq!(send.gains(), [0., 0.]);
    }
}

#[test]
fn fader_scaling_does_not_cancel_effects() {
    let mut p = Profile::default();
    let row = p.speaker_mut(0);
    row.fx = true;
    row.eq = true;
    row.rack.set_step(3, 5);
    let mut m = Matrix::default();
    for percent in [100, 99, 50, 25, 1, 0] {
        p.speaker_mut(0).volume = percent;
        let g = Graph::offline(&p);
        m.transition(&g);
        for t in 0..4 {
            m.begin();
            m.rows[0].fill(0.03);
            m.render(&g, t * 10);
        }
        // The existing dynamic effect at step 5 supplies +10 dB. Master
        // and send gains must be relative to the processed frame.
        let expected = 0.03_f32 * 10f32.powf(10. / 20.) * percent as f32 / 100.;
        assert!(
            m.outputs[0].iter().all(|x| (*x - expected).abs() < 1e-6),
            "{percent}%"
        );
    }
}
