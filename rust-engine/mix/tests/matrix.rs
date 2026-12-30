use flow_contracts::{Profile, SendLevel, MIXES};
use flow_mix::*;
use serde::Deserialize;
#[derive(Deserialize)]
struct Ref {
    i: usize,
    j: usize,
    outcome: [[f32; 2]; 5],
}
#[test]
fn managed_all_40_connections() {
    let cases: Vec<Ref> =
        serde_json::from_slice(include_bytes!("../../tests/fixtures/v1.1.1/matrix.json")).unwrap();
    assert_eq!(cases.len(), 40);
    for Ref { i, j, outcome } in cases {
        let mut s = Profile::default();
        for i in 0..8 {
            s.speaker_mut(i).sends.clear()
        }
        s.mixes[j].enabled = true;
        let r = s.speaker_mut(i);
        r.enabled = true;
        r.volume = 85 - i as i32;
        if i >= 6 {
            r.device = "mic".into()
        }
        r.sends.insert(
            MIXES[j].into(),
            SendLevel {
                volume: 93 - j as i32,
                left: 23 + i as i32,
                right: 85 - j as i32,
                ..Default::default()
            },
        );
        let g = Graph::offline(&s);
        let mut mix = Matrix::default();
        mix.transition(&g);
        for tick in 0..2 {
            mix.begin();
            for pair in mix.rows[i].as_chunks_mut::<2>().0 {
                pair[0] = 0.5;
                pair[1] = -0.3125
            }
            mix.render(&g, tick * 10);
        }
        for (dst, want) in mix.outputs.iter().zip(outcome) {
            for &pair in dst.as_chunks::<2>().0 {
                assert_eq!(pair, want, "source {i}, bus {j}")
            }
        }
    }
}
#[test]
fn coherent_sends_silence_and_stereo() {
    let mut p = Profile::default();
    let r = p.speaker_mut(0);
    r.sends.insert(
        "stream".into(),
        SendLevel {
            left: 0,
            right: 25,
            ..Default::default()
        },
    );
    let mut mix = Matrix::default();
    let mut g = Graph::offline(&p);
    mix.transition(&g);
    mix.begin();
    mix.rows[0].fill(0.8);
    mix.rows[1].fill(0.4);
    mix.render(&g, 0);
    assert_eq!(mix.outputs[0], [1.; SAMPLES]);
    assert_eq!(mix.last_playback, mix.outputs[0]);
    assert!(mix.outputs[1]
        .as_chunks::<2>()
        .0
        .iter()
        .all(|v| *v == [0., 0.2]));
    p.speaker_mut(0).mute = true;
    g = Graph::offline(&p);
    mix.transition(&g);
    mix.begin();
    mix.rows[0].fill(0.8);
    mix.rows[1].fill(-0.2);
    mix.render(&g, 10);
    assert_eq!(mix.outputs[1], [0.; SAMPLES]);
    assert_eq!(mix.outputs[0], [-0.2; SAMPLES]);
    assert_eq!(mix.meter.peaks[..2], [0., 0.]);
    p.speaker_mut(1).sends.clear();
    g = Graph::offline(&p);
    mix.transition(&g);
    mix.begin();
    mix.rows[1].fill(1.);
    mix.render(&g, 20);
    assert_eq!(mix.last_playback, [0.; SAMPLES]);
}
#[test]
fn monitor_switch_never_fades_recording() {
    let mut p = Profile::default();
    p.speaker_mut(0)
        .sends
        .insert("stream".into(), SendLevel::default());
    let mut mix = Matrix::default();
    let g = Graph::offline(&p);
    mix.transition(&g);
    p.listen = "stream".into();
    let g = Graph::offline(&p);
    mix.transition(&g);
    mix.begin();
    mix.render(&g, 0);
    mix.begin();
    mix.rows[0].fill(0.5);
    mix.render(&g, 10);
    assert_eq!(mix.outputs[1], [0.5; SAMPLES]);
    assert_eq!(mix.last_playback[0], 0.5 / 240.);
    assert_eq!(mix.last_playback[479], 0.5);
}
#[test]
fn no_unfiltered_voice_when_a_worker_misses() {
    let mut p = Profile::default();
    let mic = p.speaker_mut(6);
    mic.device = "mic".into();
    mic.mirror = true;
    mic.fx = true;
    mic.ai = true;
    mic.sends.insert("stream".into(), SendLevel::default());
    let mut m = Matrix::default();
    let g = Graph::offline(&p);
    m.transition(&g);
    m.begin();
    m.rows[6].fill(0.7);
    m.rows[0].fill(0.31);
    m.render(&g, 10);
    assert_eq!(m.rows[6], [0.; SAMPLES]);
    assert_eq!(m.outputs[1], [0.; SAMPLES]);
    assert_eq!(m.outputs[0], [0.31; SAMPLES]);
    assert_eq!(m.meter.blocks[6].late, 1);
}
#[test]
fn latency_hides_idle_recorders() {
    let g = Graph::offline(&Profile::default());
    let mut m = Matrix::default();
    m.transition(&g);
    m.begin();
    m.rows[0].fill(0.5);
    m.render(&g, 0);
    let mut fields = [0i64; 40];
    fields[2] = 480;
    fields[4] = 2880;
    fields[7] = 480;
    let mut info = [flow_rt::PortInfo::default(); 5];
    m.latency(&g, 0, info, Some(&fields));
    let v = m.meter.levels.details;
    assert!(v.inputs[0].is_some() && v.outputs[0].is_none());
    assert_eq!(v.outputs[5].unwrap().render, 10.);
    info[0].position = 960;
    m.latency(&g, 100, info, Some(&fields));
    assert_eq!(m.meter.levels.details.outputs[0].unwrap().render, 0.);
}
#[test]
fn band_audition_never_filters_the_virtual_outputs_or_mirror() {
    use flow_contracts::Audition;
    let mut p = Profile::default();
    for mix in &mut p.mixes {
        mix.enabled = true
    }
    let r = p.speaker_mut(6);
    r.device = "Test".into();
    r.mirror = true;
    r.enabled = true;
    for id in MIXES {
        r.sends.insert(id.into(), SendLevel::default());
    }
    let normal = Graph::offline(&p);
    let mut g = normal;
    let mut solo = Matrix::default();
    let mut control = Matrix::default();
    control.transition(&normal);
    solo.transition(&normal);
    let mut energy = [0.; 2];
    for n in 0..32 {
        if n == 2 || n == 14 {
            g.audition(
                Audition::new(6, 1000., if n == 2 { 1. } else { 10. }),
                &p,
                [true; 13],
            );
            solo.transition(&g);
        }
        if n == 28 {
            g = normal;
            solo.transition(&g)
        }
        for (m, graph) in [(&mut control, &normal), (&mut solo, &g)] {
            m.begin();
            m.rows[0].fill(0.11);
            for (i, pair) in m.rows[6].chunks_exact_mut(2).enumerate() {
                let a = std::f32::consts::TAU * i as f32 / 48.;
                pair[0] = 0.2 * a.sin();
                pair[1] = 0.2 * (a * 5.).sin();
            }
            m.render(graph, n * 10);
        }
        assert_eq!(solo.outputs, control.outputs);
        assert_eq!(solo.rows[6], control.rows[6]);
        if (18..28).contains(&n) {
            for (i, v) in solo.last_playback.iter().enumerate() {
                energy[i % 2] += v * v;
            }
        }
        if n >= 29 {
            assert_eq!(solo.last_playback, control.last_playback)
        }
    }
    assert!(energy[0] > 1. && energy[1] < energy[0] * 0.005);
}
#[test]
fn unassigned_solo_does_not_create_sends() {
    let mut p = Profile::default();
    p.listen = "off".into();
    p.speaker_mut(0).sends.clear();
    let mut g = Graph::offline(&p);
    g.audition(flow_contracts::Audition::new(0, 1000., 1.), &p, [true; 13]);
    let mut m = Matrix::default();
    m.transition(&g);
    for n in 0..3 {
        m.begin();
        m.rows[0].fill(0.2);
        m.rows[0][0] = 0.6;
        m.render(&g, n * 10);
        assert_eq!(m.outputs, [[0.; SAMPLES]; 5]);
        assert!(m.last_playback.iter().any(|v| v.abs() > 0.0001));
    }
}
#[test]
fn playback_volume_precedes_the_fader_fans_out_once_and_also_levels_mics() {
    let mut p = Profile::default();
    for b in &mut p.mixes {
        b.enabled = true;
    }
    for i in 0..8 {
        let r = p.speaker_mut(i);
        r.sends.clear();
        r.enabled = true;
        r.device = "mic".into();
        r.fx = true;
        r.eq = true;
        r.rack.set_step(3, 4);
        r.smart_volume = i >= 6;
        r.smart_strength = 100;
        if i >= 6 {
            r.mirror = true;
        }
    }
    for bus in MIXES {
        p.speaker_mut(0)
            .sends
            .insert(bus.into(), SendLevel::default());
    }
    p.speaker_mut(0).volume = 50;
    let mut m = Matrix::default();
    let mut g = Graph::offline(&p);
    m.transition(&g);
    for k in 0..3 {
        m.begin();
        m.rows[0].fill(0.1);
        m.rows[6].fill(0.96);
        m.rows[7].fill(-0.87);
        m.render(&g, k * 10);
    }
    let expected = 0.05 * 10.0_f32.powf(6.6 / 20.);
    for out in &m.outputs {
        assert!(out.iter().all(|s| (*s - expected).abs() < 1e-6));
    }
    assert_eq!(m.last_playback, m.outputs[0]);
    assert!(m.rows[6].iter().all(|v| *v > 0. && *v < 0.89));
    assert!(m.rows[7].iter().all(|v| *v < 0. && *v > -0.87));
    let s = p.speaker_mut(0);
    s.smart_volume = true;
    s.smart_strength = 100;
    g = Graph::offline(&p);
    m.transition(&g);
    for k in 0..4 {
        m.begin();
        m.rows[0].fill(0.95);
        m.render(&g, 100 + k * 10);
    }
    assert!(m.rows[0].iter().all(|s| s.abs() < 0.484));
    p.speaker_mut(0).fx = false;
    g = Graph::offline(&p);
    m.transition(&g);
    m.begin();
    m.rows[0].fill(0.1);
    m.render(&g, 200);
    assert_eq!(m.last_playback, [0.05; SAMPLES]);
    p.speaker_mut(0).mute = true;
    g = Graph::offline(&p);
    m.transition(&g);
    m.begin();
    m.rows[0].fill(0.9);
    m.render(&g, 210);
    assert_eq!(m.outputs, [[0.; SAMPLES]; 5]);
}

#[test]
fn playback_agc_history_is_per_bus_and_survives_other_ui_edits() {
    let mut p = Profile::default();
    for i in 0..2 {
        let r = p.speaker_mut(i);
        r.fx = true;
        r.smart_volume = true;
        r.smart_strength = 100;
    }
    let mut g = Graph::offline(&p);
    let mut m = Matrix::default();
    m.transition(&g);
    for i in 0..80 {
        m.begin();
        m.rows[0].fill(0.03);
        m.rows[1].fill(0.95);
        if i == 65 {
            g.rows[1].gain = 0.5;
            m.transition(&g);
        }
        m.render(&g, i * 10);
    }
    assert!(m.rows[0][900] > 0.045);
    assert!((m.rows[1][900] - 0.25059).abs() < 0.0001);
    g.rows[0].generation += 1;
    m.transition(&g);
    m.begin();
    m.rows[0].fill(0.03);
    m.render(&g, 900);
    assert!((m.rows[0][900] - 0.03).abs() < 0.001);
}
