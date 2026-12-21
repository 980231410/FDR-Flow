use flow_contracts::{Profile, SendLevel, MIXES};
use flow_mix::{Graph, Matrix};
#[test]
fn mix_8x5_no_heap() {
    let mut p = Profile::default();
    for m in &mut p.mixes {
        m.enabled = true
    }
    for i in 0..8 {
        let r = p.speaker_mut(i);
        r.enabled = true;
        r.eq = true;
        r.fx = true;
        r.device = "test".into();
        r.bands.resize(31, flow_contracts::flat()[3]);
        r.auto_gain = true;
        if i < 6 {
            for slot in 0..5 {
                r.rack.set_step(slot, 8);
            }
        }
        r.smart_volume = i < 6;
        r.smart_strength = 75;
        r.bands[2].gain = 3.;
        for id in MIXES {
            r.sends.insert(id.into(), SendLevel::default());
        }
    }
    let g = Graph::offline(&p);
    let mut m = Matrix::default();
    m.transition(&g);
    m.begin();
    m.render(&g, 0);
    let mut allocation = flow_rt::AllocationWatch::start();
    for i in 1..=128 {
        m.begin();
        for row in &mut m.rows {
            row.fill(0.001)
        }
        m.render(&g, i * 10);
        if m.telemetry_due() {
            m.latency(&g, i * 10, Default::default(), None)
        }
    }
    assert_eq!(allocation.sample(), (0, 0));
}
#[test]
#[ignore = "release-mode offline render timing, no live devices"]
fn six_playback_channels_render_timing() {
    use std::time::Instant;
    let mut p = Profile::default();
    for m in &mut p.mixes {
        m.enabled = true;
    }
    for i in 0..6 {
        let r = p.speaker_mut(i);
        r.enabled = true;
        r.eq = true;
        r.fx = true;
        for (i, b) in r.bands.iter_mut().enumerate() {
            b.gain = if i % 2 == 0 { 2. } else { -2. };
        }
        for j in 0..5 {
            r.rack.set_step(j, 8);
        }
        for id in MIXES {
            r.sends.insert(id.into(), SendLevel::default());
        }
    }
    let input: [f32; 960] = std::array::from_fn(|i| 0.035 * ((i as f32) * 0.125).sin());
    for enabled in [false, true] {
        for i in 0..6 {
            p.speaker_mut(i).fx = enabled;
        }
        let g = Graph::offline(&p);
        let mut m = Matrix::default();
        m.transition(&g);
        let mut elapsed = Vec::with_capacity(2000);
        for n in 0..2050 {
            m.begin();
            for row in &mut m.rows[..6] {
                row.copy_from_slice(&input);
            }
            let start = Instant::now();
            m.render(&g, n * 10);
            if n >= 50 {
                elapsed.push(start.elapsed().as_secs_f64() * 1000.);
            }
            std::hint::black_box(&m.last_playback);
        }
        elapsed.sort_by(f64::total_cmp);
        println!("6 inputs -> 5 buses, FX {enabled}, 2000 blocks of 10 ms, median {:.4} ms, p95 {:.4} ms, p99 {:.4} ms, worst {:.4} ms",elapsed[1000],elapsed[1900],elapsed[1980],elapsed[1999]);
        assert!(elapsed[1980] < 10.);
    }
}
#[test]
#[ignore = "20 s paced offline playback, using the mixer clock and scheduler, no user devices"]
fn paced_six_channels_and_all_enhancements() {
    use std::time::{Duration, Instant};
    let mut p = Profile::default();
    for m in &mut p.mixes {
        m.enabled = true;
    }
    for i in 0..6 {
        let s = p.speaker_mut(i);
        s.enabled = true;
        s.fx = true;
        s.eq = true;
        for (k, b) in s.bands.iter_mut().enumerate() {
            b.gain = if k % 2 == 0 { 2. } else { -2. };
        }
        for effect in 0..5 {
            s.rack.set_step(effect, 8);
        }
        for bus in MIXES {
            s.sends.insert(bus.into(), SendLevel::default());
        }
    }
    let g = Graph::offline(&p);
    assert!(g.rows[..6]
        .iter()
        .all(|r| r.needed() && r.fx.effects.iter().all(|v| *v > 0)));
    assert!(g.virtual_out.iter().all(|b| *b));
    let mut m = Matrix::default();
    m.transition(&g);
    let input: [f32; 960] = std::array::from_fn(|i| 0.035 * ((i as f32) * 0.125).sin());
    let mut work = Vec::with_capacity(2000);
    let mut total = Vec::with_capacity(2000);
    let timer = flow_mix::clock::Timer::open();
    let mode = std::cell::Cell::new(0);
    let _priority = flow_rt::Priority::register(|_, task| mode.set(task));
    let mut due = Instant::now() + Duration::from_millis(10);
    let mut late = 0;
    let mut watch = flow_rt::AllocationWatch::start();
    for n in 0..2000 {
        timer.until(due);
        let begin = Instant::now();
        m.begin();
        for block in &mut m.rows[..6] {
            block.copy_from_slice(&input);
        }
        m.render(&g, n * 10);
        if m.telemetry_due() {
            m.latency(&g, n * 10, Default::default(), None);
        }
        std::hint::black_box(&m.last_playback);
        let end = Instant::now();
        work.push(end.duration_since(begin).as_secs_f64() * 1000.);
        total.push(end.saturating_duration_since(due).as_secs_f64() * 1000.);
        due += Duration::from_millis(10);
        if end > due {
            late += 1;
        }
    }
    let allocations = watch.sample();
    drop(watch);
    drop(_priority);
    work.sort_by(f64::total_cmp);
    total.sort_by(f64::total_cmp);
    println!("MMCSS={} blocks=2000 render median={:.4} p99={:.4} max={:.4} ms; wake+render p99={:.4} max={:.4} ms; missed={late}, allocations={allocations:?}",mode.get(),work[1000],work[1980],work[1999],total[1980],total[1999]);
    assert_eq!(allocations, (0, 0));
    assert!(work[1980] < 10.);
}
