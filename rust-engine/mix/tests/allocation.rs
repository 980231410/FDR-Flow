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
        r.volume_boost = i < 6;
        r.boost_db = 6;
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
