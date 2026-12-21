use flow_voice::{Block, EffectTimes, Fx, PlaybackVolume, SmartVolume, FRAMES, RATE, SAMPLES};
use rodio::{
    buffer::SamplesBuffer,
    math::{db_to_linear, linear_to_db},
    source::{AutomaticGainControlSettings, LimitSettings},
    ChannelCount, SampleRate, Source,
};
use std::time::Duration;

fn fx(db: u8, smart: u8) -> Fx {
    Fx {
        on: true,
        boost_db: db,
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
fn boost_matches_rodio_and_limits_first_asymmetric_peak_without_delay() {
    let mut v = chain();
    let on = fx(6, 0);
    let _ = pass(&mut v, &on, signal(0.01));
    let b = pass(&mut v, &on, signal(0.01));
    let gain = linear_to_db(peak(&b) / 0.01);
    assert!((gain - 6.).abs() < 0.0001);
    let mut input: Block = [0.; SAMPLES];
    for (j, frame) in input.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        if j == 53 || j > 160 {
            *frame = [0.24, -0.96];
        }
    }
    let mut reference = mono(input.chunks_exact(2).map(|s| s[1].abs() as f64).collect())
        .amplify_decibel(6.)
        .limit(LimitSettings::default().with_attack(Duration::ZERO));
    let b = pass(&mut v, &on, input);
    assert_eq!(b.chunks_exact(2).position(|s| s[1] != 0.), Some(53));
    for frame in b.chunks_exact(2) {
        assert!((frame[1].abs() as f64 - reference.next().unwrap()).abs() < 2e-6);
        assert_eq!(frame[0], -0.25 * frame[1]);
    }
    println!(
        "boost {gain:.3} dB, transient {:.3} dBFS, offset 0 samples",
        linear_to_db(peak(&b))
    );
    assert!(peak(&b) <= db_to_linear(-1.) + 1e-6);
}
#[test]
fn off_zero_bypass_mic_silence_and_invalid_samples() {
    let mut v = chain();
    let dry = signal(0.042);
    assert_eq!(dry, pass(&mut v, &fx(0, 0), dry));
    let boosted = fx(12, 100);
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
