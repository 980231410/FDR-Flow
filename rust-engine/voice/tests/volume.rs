use flow_voice::{Block, EffectTimes, Fx, PlaybackVolume, SmartVolume, FRAMES, RATE, SAMPLES};
use rodio::{
    buffer::SamplesBuffer,
    math::{db_to_linear, linear_to_db},
    source::AutomaticGainControlSettings,
    ChannelCount, SampleRate, Source,
};

fn fx(db: u8, smart: u8) -> Fx {
    Fx {
        on: true,
        eq: true,
        effects: [0, 0, 0, db, 0],
        smart_strength: smart,
        ..Default::default()
    }
}
fn chain() -> PlaybackVolume {
    let mut v = PlaybackVolume::default();
    v.smart = Some(SmartVolume::default());
    v
}
fn signal(amp: f32) -> Block {
    std::array::from_fn(|i| {
        let sample =
            (std::f64::consts::TAU * (i / 2) as f64 * 1000. / RATE as f64).sin() as f32 * amp;
        if i % 2 == 0 {
            sample
        } else {
            -0.5 * sample
        }
    })
}
fn peak(b: &Block) -> f64 {
    b.iter().map(|x| x.abs() as f64).fold(0., f64::max)
}
fn pass(v: &mut PlaybackVolume, settings: &Fx, mut b: Block) -> Block {
    v.process(&mut b, settings, &mut EffectTimes::default());
    b
}
fn mono(levels: Vec<f64>) -> SamplesBuffer {
    SamplesBuffer::new(
        ChannelCount::MIN,
        SampleRate::new(RATE as u32).unwrap(),
        levels,
    )
}

#[test]
fn smart_matches_rodio_per_sample_and_reduces_quiet_loud_gap() {
    let mut v = chain();
    let quiet = signal(0.02);
    let loud = signal(0.95);
    let data: Vec<_> = (0..510)
        .flat_map(|block| {
            let b = if block < 500 { &quiet } else { &loud };
            b.chunks_exact(2).map(|s| s[0].abs() as f64)
        })
        .collect();
    let mut reference = mono(data).automatic_gain_control(AutomaticGainControlSettings {
        target_level: db_to_linear(-6.),
        absolute_max_gain: db_to_linear(12.),
        ..Default::default()
    });
    let mut low = 0.;
    let mut high = 0.;
    for k in 0..510 {
        let b = pass(&mut v, &fx(0, 100), if k < 500 { quiet } else { loud });
        for (i, frame) in b.chunks_exact(2).enumerate() {
            let expected = reference.next().unwrap();
            if k != 0 || i > 240 {
                assert!((frame[0].abs() as f64 - expected).abs() < 2e-6);
            }
            assert_eq!(frame[1], -0.5 * frame[0], "stereo link");
        }
        if k == 499 {
            low = peak(&b)
        }
        if k == 500 {
            high = peak(&b)
        }
    }
    let raw_gap = linear_to_db(peak(&loud) / peak(&quiet));
    let gap = linear_to_db(high / low);
    println!("5 s at -34 dBFS then loud tone: gap {raw_gap:.2} -> {gap:.2} dB, lift {:.2} dB, loud peak {:.2} dBFS", linear_to_db(low/peak(&quiet)),linear_to_db(high));
    assert!(low > 2. * peak(&quiet) && high <= db_to_linear(-6.) + 2e-5 && gap < raw_gap - 10.);
}
#[test]
fn dynamics_catch_asymmetric_peaks_at_block_edges_without_sample_delay() {
    let mut v = chain();
    let on = fx(127, 0);
    let _ = pass(&mut v, &on, signal(0.01));
    let b = pass(&mut v, &on, signal(0.01));
    let gain = linear_to_db(peak(&b) / 0.01);
    assert!((gain - 11.6).abs() < 0.0001);
    for offset in [0, 1, 35, 170, 479] {
        let mut input = [0.; SAMPLES];
        input[offset * 2] = 0.24;
        input[offset * 2 + 1] = -0.96;
        let b = pass(&mut v, &on, input);
        assert_eq!(b.chunks_exact(2).position(|s| s[1] != 0.), Some(offset));
        assert_eq!(b[offset * 2], -0.25 * b[offset * 2 + 1]);
        assert!(peak(&b) <= db_to_linear(-0.3) + 1e-6);
        println!(
            "peak at frame {offset}: gain {gain:.2}, output {:.2} dBFS, shift 0 samples",
            linear_to_db(peak(&b))
        );
    }
}
#[test]
fn off_zero_bypass_mic_silence_and_invalid_samples() {
    let mut v = chain();
    let dry = signal(0.042);
    assert_eq!(dry, pass(&mut v, &fx(0, 0), dry));
    let boosted = fx(127, 100);
    for _ in 0..10 {
        assert_eq!(pass(&mut v, &boosted, [0.; SAMPLES]), [0.; SAMPLES]);
    }
    let mut bad = dry;
    bad[5] = f32::NAN;
    bad[24] = f32::INFINITY;
    let good = pass(&mut v, &boosted, bad);
    assert!(good.iter().all(|s| s.is_finite() && s.abs() < 1.));
    assert_eq!(good[5], 0.);
    assert_eq!(good[24], 0.);
    assert_eq!(
        dry,
        pass(
            &mut v,
            &Fx {
                on: false,
                ..boosted
            },
            dry
        )
    );
    assert_eq!(
        dry,
        pass(
            &mut v,
            &Fx {
                mic: true,
                ..boosted
            },
            dry
        )
    );
    let _ = pass(&mut v, &boosted, dry);
    let _ = pass(&mut v, &fx(0, 0), [0.; SAMPLES]);
    assert_eq!(dry, pass(&mut v, &fx(0, 0), dry));
}
#[test]
fn slider_mix_is_monotonic_and_preserves_opposite_channels() {
    let mut gains = Vec::new();
    for amount in [0, 25, 50, 75, 100] {
        let mut v = chain();
        let settings = fx(0, amount);
        let mut b = [0.; SAMPLES];
        for _ in 0..25 {
            b = pass(
                &mut v,
                &settings,
                std::array::from_fn(|i| if i % 2 == 0 { 0.9 } else { -0.9 }),
            );
        }
        for p in b.chunks_exact(2) {
            assert_eq!(p[0], -p[1]);
        }
        gains.push(b[2 * (FRAMES - 1)]);
    }
    assert!(gains.windows(2).all(|w| w[0] > w[1]));
}
#[test]
fn five_effects_keep_the_direct_frame_and_the_plate_has_a_tail() {
    for settings in [
        [127, 0, 0, 0, 0],
        [0, 127, 0, 0, 0],
        [0, 0, 127, 0, 0],
        [0, 0, 0, 127, 0],
        [0, 0, 0, 0, 127],
        [127; 5],
    ] {
        let mut v = chain();
        v.plate = Some(flow_voice::Plate::default());
        let opts = Fx {
            effects: settings,
            ..fx(0, 0)
        };
        let mut pulse = [0.; SAMPLES];
        pulse[2 * 319] = 0.15;
        pulse[2 * 319 + 1] = -0.06;
        let out = pass(&mut v, &opts, pulse);
        assert_eq!(
            out.chunks_exact(2).position(|s| s[0] != 0. || s[1] != 0.),
            Some(319)
        );
        assert_ne!(pulse, out);
        let mut tail = 0f64;
        for _ in 0..36 {
            let b = pass(&mut v, &opts, [0.; SAMPLES]);
            assert!(b.iter().all(|s| s.is_finite()));
            tail = tail.max(peak(&b));
        }
        if settings[1] != 0 {
            assert!(tail > 0.00001, "reverb missing {tail}");
        }
        let dry = signal(0.011);
        let _ = pass(&mut v, &fx(0, 0), dry);
        assert_eq!(dry, pass(&mut v, &fx(0, 0), dry));
    }
}

#[test]
fn side_width_bass_and_harmonics_match_the_control_contract() {
    let mut v = chain();
    let wide = Fx {
        effects: [0, 0, 127, 0, 0],
        ..fx(0, 0)
    };
    let _ = pass(&mut v, &wide, [0.1; SAMPLES]);
    let mid = pass(&mut v, &wide, [0.1; SAMPLES]);
    assert!((mid[10] - 0.079).abs() < 0.0001);
    let side = pass(
        &mut v,
        &wide,
        std::array::from_fn(|i| if i % 2 == 0 { 0.1 } else { -0.1 }),
    );
    assert!((side[10] - 0.31).abs() < 0.0001 && side[11] == -side[10]);
    let mut v = chain();
    let bass = Fx {
        effects: [0, 0, 0, 0, 127],
        ..fx(0, 0)
    };
    let mut amplitude = 0f64;
    for block in 0..60 {
        let b = pass(
            &mut v,
            &bass,
            std::array::from_fn(|i| {
                0.01 * (std::f64::consts::TAU * (block * FRAMES + i / 2) as f64 * 90. / RATE as f64)
                    .sin() as f32
            }),
        );
        if block > 40 {
            amplitude = amplitude.max(peak(&b));
        }
    }
    let gain = linear_to_db(amplitude / 0.01);
    println!(
        "90 Hz {gain:.3} dB; mid {:.2}, side {:.2}",
        mid[10] / 0.1,
        side[10] / 0.1
    );
    assert!((gain - 15.).abs() < 0.02);
    let mut v = chain();
    let clarity = Fx {
        effects: [127, 0, 0, 0, 0],
        ..fx(0, 0)
    };
    let tone = std::array::from_fn(|i| {
        0.35 * (std::f64::consts::TAU * (i / 2) as f64 * 3000. / RATE as f64).sin() as f32
    });
    let _ = pass(&mut v, &clarity, tone);
    let b = pass(&mut v, &clarity, tone);
    let harmonic = |x: &Block| {
        let (a, b) = x
            .chunks_exact(2)
            .enumerate()
            .fold((0., 0.), |(a, b), (i, p)| {
                let (s, c) = (std::f64::consts::TAU * i as f64 * 9000. / RATE as f64).sin_cos();
                (a + p[0] as f64 * s, b + p[0] as f64 * c)
            });
        (a * a + b * b).sqrt() / FRAMES as f64
    };
    assert!(harmonic(&b) > harmonic(&tone) + 0.0001);
}
#[test]
fn direct_volume_path_must_respect_eq_even_with_stale_enabled_parameters() {
    for index in 0..5 {
        let mut v = chain();
        v.plate = Some(Default::default());
        let mut enabled = fx(0, 0);
        enabled.effects[index] = 127;
        let dry = signal(0.10);
        for _ in 0..12 {
            let _ = pass(&mut v, &enabled, dry);
        }
        let disabled = Fx {
            eq: false,
            ..enabled
        };
        let mut x = dry;
        let mut times = EffectTimes::default();
        v.process(&mut x, &disabled, &mut times);
        assert_eq!(x, dry, "unexpected effect {index} with EQ off");
        assert_eq!(times.enhancement, 0.);
    }
}
