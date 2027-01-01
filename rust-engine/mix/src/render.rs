use crate::{telemetry::Envelope, *};
use flow_rt::PortInfo;
use flow_voice::{ms, Plate, PlaybackVolume, Simple, SmartVolume};
use std::time::Instant;

pub struct Matrix {
    pub rows: [Block; 8],
    pub outputs: [Block; 5],
    pub last_playback: Block,
    pub meter: Meter,
    processors: [Simple; 8],
    volume: [PlaybackVolume; 8],
    guards: [flow_voice::PeakGuard; 8],
    bus_guards: [flow_voice::PeakGuard; 5],
    pub(crate) source: [Source; 8],
    effects: [EffectTimes; 8],
    other: [f64; 8],
    peak: [f32; 8],
    envelopes: [Envelope; 16],
    fades: [bool; 8],
    fade_monitor: bool,
    audition_state: [[f64; 2]; 2],
    audition_coeff: flow_contracts::equalizer::Coefficients,
    init: bool,
    previous: Graph,
    readers: [i64; 5],
    mix_time: f64,
    counter: u8,
}
impl Default for Matrix {
    fn default() -> Self {
        Self {
            rows: [[0.; SAMPLES]; 8],
            outputs: [[0.; SAMPLES]; 5],
            last_playback: [0.; SAMPLES],
            meter: Meter::default(),
            processors: std::array::from_fn(|_| Simple::default()),
            volume: std::array::from_fn(|_| PlaybackVolume::default()),
            guards: Default::default(),
            bus_guards: Default::default(),
            source: [Source::default(); 8],
            effects: [EffectTimes::default(); 8],
            other: [0.; 8],
            peak: [0.; 8],
            envelopes: Default::default(),
            fades: [false; 8],
            fade_monitor: false,
            audition_state: Default::default(),
            audition_coeff: Default::default(),
            init: false,
            previous: Graph::default(),
            readers: [0; 5],
            mix_time: 0.,
            counter: 0,
        }
    }
}
// Post-effects only. Unity is an explicit pass-through. A send is
// applied once per destination, never folded back into its input.
#[inline]
fn attenuate(sample: f32, gain: f32) -> f32 {
    if gain >= 1. {
        sample
    } else if gain > 0. {
        sample * gain
    } else {
        0.
    }
}
fn limit(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(-1., 1.)
    } else {
        0.
    }
}
fn fade(data: &mut Block, pending: &mut bool) {
    if !*pending {
        return;
    }
    let Some(pos) = data
        .as_chunks::<2>()
        .0
        .iter()
        .position(|v| v[0] != 0. || v[1] != 0.)
    else {
        return;
    };
    let length = (480 - pos).min(240);
    for (i, pair) in data[2 * pos..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .take(length)
        .enumerate()
    {
        let x = (i + 1) as f32 / length as f32;
        pair[0] *= x;
        pair[1] *= x
    }
    *pending = false
}
fn smooth(prev: Option<f64>, curr: f64) -> f64 {
    prev.map_or(curr, |v| v + 0.25 * (curr - v))
}
impl Matrix {
    // The live clock receives these already allocated in its patch. Old AGCs go
    // back to the control thread for destruction, including on a source change.
    pub(crate) fn prepare_states<T: Default>(
        old: [Option<u64>; 8],
        new: [Option<u64>; 8],
    ) -> [Swap<T>; 8] {
        std::array::from_fn(|i| {
            if old[i] == new[i] {
                Swap::Keep
            } else {
                Swap::Set(new[i].map(|_| T::default()))
            }
        })
    }
    /// Synchronous entry point for offline matrices and tests.
    pub fn transition(&mut self, g: &Graph) {
        let mut smart = Self::prepare_states(self.previous.smart_sources(), g.smart_sources());
        let mut plates = Self::prepare_states(self.previous.plate_sources(), g.plate_sources());
        self.transition_prepared(g, &mut smart, &mut plates);
    }
    pub(crate) fn transition_prepared(
        &mut self,
        g: &Graph,
        smart: &mut [Swap<SmartVolume>; 8],
        plates: &mut [Swap<Plate>; 8],
    ) {
        for (change, volume) in plates.iter_mut().zip(&mut self.volume) {
            change.apply(&mut volume.plate);
        }
        for (change, volume) in smart.iter_mut().zip(&mut self.volume) {
            change.apply(&mut volume.smart);
        }
        if self.init {
            for (i, row) in g.rows.iter().enumerate() {
                let last = &self.previous.rows[i];
                if row.generation != last.generation
                    || row.active != last.active
                    || row.needed() != last.needed()
                    || row.fx.worker() != last.fx.worker()
                {
                    self.processors[i].reset();
                    self.guards[i] = Default::default();
                    if let Some(volume) = self.volume.get_mut(i) {
                        volume.reset();
                    }
                    self.fades[i] = row.needed();
                    self.peak[i] = 0.;
                    self.other[i] = 0.;
                    self.effects[i] = EffectTimes::default();
                    self.envelopes[2 * i] = Envelope::default();
                    self.envelopes[2 * i + 1] = Envelope::default();
                }
            }
            if g.listen != self.previous.listen
                || g.playback_generation != self.previous.playback_generation
            {
                self.last_playback.fill(0.);
                self.fade_monitor = true;
            }
        }
        if self.previous.solo != g.solo
            || self.previous.playback_generation != g.playback_generation
        {
            self.audition_state = Default::default();
            if let Some(a) = g.solo {
                self.audition_coeff =
                    flow_contracts::equalizer::Coefficients::audition(a.freq(), a.q());
            }
            if self.previous.solo.map(|a| a.input) != g.solo.map(|a| a.input) {
                self.fade_monitor = true;
            }
        }
        if self.previous.generation != g.generation {
            self.meter.levels.details = Details::default();
            self.meter.blocks = Default::default();
            self.counter = 0;
            self.mix_time = 0.;
            self.readers.fill(0);
        }
        self.previous = *g;
        self.init = true;
    }
    pub fn begin(&mut self) {
        for r in &mut self.rows {
            r.fill(0.)
        }
        for o in &mut self.outputs {
            o.fill(0.)
        }
        self.source.fill(Source::default());
        self.meter.sequence += 1;
    }
    pub fn input(&mut self, i: usize, s: Source) {
        self.source[i] = s
    }
    pub(crate) fn merge_input(&mut self, i: usize, src: Source) {
        if !self.source[i].transfer.ready
            || src.transfer.received > self.source[i].transfer.received
        {
            self.input(i, src);
        }
    }
    pub fn render(&mut self, g: &Graph, now: u64) {
        let sequence = self.meter.sequence;
        self.meter.generation = g.generation;
        self.meter.faults = 0;
        for i in 0..8 {
            let row = &g.rows[i];
            let src = &mut self.source[i];
            let block = &mut self.rows[i];
            let stats = &mut self.meter.blocks[i];
            self.meter.levels.thresholds[i] = row.fx.threshold;
            if !row.needed() {
                if row.active {
                    stats.mute(sequence)
                } else {
                    stats.state = 0
                }
                self.peak[i] = 0.;
                self.effects[i] = EffectTimes::default();
                self.other[i] = 0.;
                block.fill(0.);
                self.meter.peaks[i * 2..i * 2 + 2].fill(0.);
                continue;
            }
            stats.count(sequence, src.transfer);
            if src.fault || src.late {
                block.fill(0.);
                if src.late {
                    stats.late(sequence)
                } else {
                    stats.state = 6;
                    self.meter.faults |= 1 << i
                }
            } else if !src.processed && row.fx.worker() {
                // Missing worker output must never reveal the underlying microphone.
                block.fill(0.);
                stats.late(sequence)
            } else if !src.processed {
                let t = Instant::now();
                let echo_ms = src.effects.web;
                (src.effects, src.threshold) = self.processors[i].process_row(block, &row.fx);
                src.effects.web = echo_ms;
                src.other += (ms(t) - src.effects.total() + echo_ms).max(0.);
            }
            if !src.fault && !src.late && (src.processed || !row.fx.worker()) {
                self.volume[i].process(block, &row.fx, &mut src.effects);
                if row.fx.enabled() && (row.fx.mic || row.fx.worker()) {
                    let t = Instant::now();
                    self.guards[i].apply(block);
                    src.other += ms(t);
                } else {
                    self.guards[i] = Default::default();
                }
            } else {
                // A late or invalid block must not cause a full-level restart.
                self.fades[i] = true;
            }
            if row.fx.auto && src.threshold != 0 {
                self.meter.levels.thresholds[i] = src.threshold
            }
            self.effects[i] = src.effects.smoothed(self.effects[i]);
            self.other[i] = if self.other[i] == 0. || src.other == 0. {
                src.other
            } else {
                self.other[i] + 0.1 * (src.other - self.other[i])
            };
        }
        let start = Instant::now();
        for i in 0..8 {
            let row = &g.rows[i];
            if !row.needed() {
                continue;
            }
            let block = &mut self.rows[i];
            fade(block, &mut self.fades[i]);
            let mut peak = [0f32; 2];
            for v in block.as_chunks_mut::<2>().0 {
                for side in 0..2 {
                    v[side] = limit(attenuate(v[side], row.gain));
                    peak[side] = peak[side].max(v[side].abs())
                }
            }
            for (k, value) in peak.into_iter().enumerate() {
                self.meter.peaks[2 * i + k] = self.envelopes[2 * i + k].step(value, false, now);
            }
            self.peak[i] = (self.peak[i] * 0.91).max(peak[0]).max(peak[1]);
            for (gain, bus) in row.sends.iter().zip(&mut self.outputs) {
                if *gain == [0., 0.] {
                    continue;
                }
                for (out, x) in bus
                    .as_chunks_mut::<2>()
                    .0
                    .iter_mut()
                    .zip(block.as_chunks::<2>().0)
                {
                    out[0] += attenuate(x[0], gain[0]);
                    out[1] += attenuate(x[1], gain[1]);
                }
            }
        }
        for j in 0..5 {
            if g.virtual_out[j] || g.listen == Some(j) {
                if g.rows.iter().any(|r| {
                    r.needed() && r.sends_to(j) && r.fx.enabled() && (r.fx.mic || r.fx.worker())
                }) {
                    self.bus_guards[j].apply(&mut self.outputs[j]);
                } else {
                    self.bus_guards[j] = Default::default();
                }
                for v in &mut self.outputs[j] {
                    *v = limit(*v)
                }
            }
        }
        self.mix_time += 0.1 * (ms(start) - self.mix_time);
        if let Some(a) = g.solo {
            // The normal matrix and the mic mirror have already been rendered.
            // Listen to a constant-peak bandpass from this input, not to another mix.
            let c = self.audition_coeff;
            for (i, (x, y)) in self.rows[a.input]
                .iter()
                .zip(&mut self.last_playback)
                .enumerate()
            {
                let z = &mut self.audition_state[i % 2];
                let x = *x as f64;
                let v = c.b0 * x + z[0];
                z[0] = c.b1 * x - c.a1 * v + z[1];
                z[1] = c.b2 * x - c.a2 * v;
                *y = limit(v as f32);
            }
            fade(&mut self.last_playback, &mut self.fade_monitor);
        } else if let Some(bus) = g.listen {
            self.last_playback.copy_from_slice(&self.outputs[bus]);
            fade(&mut self.last_playback, &mut self.fade_monitor)
        } else {
            self.last_playback.fill(0.)
        }
    }
    pub fn telemetry_due(&mut self) -> bool {
        let due = self.counter == 0;
        self.counter = (self.counter + 1) % 10;
        due
    }
    pub fn latency(
        &mut self,
        g: &Graph,
        now: u64,
        output: [PortInfo; 5],
        playback: Option<&[i64; 40]>,
    ) {
        let old = self.meter.levels.details;
        let mut view = Details {
            route: g.generation,
            revision: old.revision + 2,
            sample_ms: now,
            unit: "ms",
            ..Default::default()
        };
        let mut audible = [false; 5];
        for (i, r) in g.rows.iter().enumerate() {
            if !r.needed() || self.peak[i] < 0.00001 {
                continue;
            }
            let src = &self.source[i];
            let level = src.port.buffered as f64 / 96.;
            view.inputs[i] = Some(Input {
                capture: src.capture as f64,
                queue: smooth(old.inputs[i].map(|x| x.queue), level),
                frame: if src.frame > 0. { src.frame } else { 5. },
                model: src.model,
                effects: self.effects[i],
                other: self.other[i],
                missed: self.meter.blocks[i].late,
                reserve: src.port.into(),
                level,
                blocks: self.meter.blocks[i],
            });
            for (j, a) in audible.iter_mut().enumerate() {
                *a |= r.sends_to(j)
            }
        }
        for (j, port) in output.iter().enumerate() {
            let prior = self.readers[j];
            self.readers[j] = port.position;
            if !g.virtual_out[j] || !audible[j] || prior == port.position {
                continue;
            }
            let level = port.buffered as f64 / 96.;
            view.outputs[j] = Some(Output {
                mix: self.mix_time,
                queue: smooth(old.outputs[j].map(|v| v.queue), level),
                render: 0.,
                padding: -1.,
                reserve: (*port).into(),
                level,
                device_frames: -1,
                after_frames: -1,
                ..Default::default()
            })
        }
        if let (Some(bus), Some(v)) = (g.listen, playback) {
            if audible[bus] {
                let level = v[4] as f64 / 96.;
                view.outputs[5] = Some(Output {
                    mix: self.mix_time,
                    queue: smooth(old.outputs[5].map(|o| o.queue), level),
                    render: ((v[7] + 47) / 48) as f64,
                    padding: if v[2] < 0 { -1. } else { v[2] as f64 / 48. },
                    underruns: v[8],
                    dropped: v[9],
                    reason: v[11] as i32,
                    reserve: Reserve::monitor(v),
                    level,
                    device_frames: v[2],
                    period_frames: v[6],
                    capacity_frames: v[5],
                    after_frames: v[31],
                });
            }
        }
        self.meter.levels.details = view;
    }
}
#[cfg(test)]
mod volume_tests {
    use super::*;
    #[test]
    fn eq_switch_bypasses_all_five_effects_and_discards_reverb_without_disturbing_smart_volume() {
        let mut p = flow_contracts::Profile::default();
        let row = p.speaker_mut(0);
        row.fx = true;
        row.eq = true;
        for i in 0..5 {
            row.rack.set_step(i, 9);
        }
        let rack = row.rack;
        let signal: Block = std::array::from_fn(|i| if i % 2 == 0 { 0.12 } else { -0.04 });
        let mut m = Matrix::default();
        let mut g = Graph::offline(&p);
        m.transition(&g);
        assert!(m.volume[0].plate.is_some());
        for tick in 0..8 {
            m.begin();
            m.rows[0] = signal;
            m.render(&g, tick * 10);
        }
        assert_ne!(m.rows[0], signal);
        p.speaker_mut(0).eq = false;
        g = Graph::offline(&p);
        assert_eq!(g.rows[0].fx.effects, [0; 5]);
        assert!(!g.rows[0].fx.enabled());
        m.transition(&g);
        assert!(m.volume[0].plate.is_none());
        m.begin();
        m.render(&g, 80);
        assert_eq!(
            m.outputs[0], [0.; SAMPLES],
            "the old reverb must stop immediately"
        );
        m.begin();
        m.rows[0] = signal;
        m.render(&g, 90);
        assert_eq!(m.rows[0], signal);
        assert_eq!(m.last_playback, signal);
        assert_eq!(m.effects[0].enhancement, 0.);
        assert_eq!(p.speakers[0].rack, rack);
        p.speaker_mut(0).smart_volume = true;
        p.speaker_mut(0).smart_strength = 100;
        g = Graph::offline(&p);
        m.transition(&g);
        assert!(m.volume[0].smart.is_some());
        for tick in 10..15 {
            m.begin();
            m.rows[0].fill(0.95);
            m.render(&g, tick * 10);
        }
        assert!(m.rows[0][700] < 0.55);
        assert_eq!(m.effects[0].enhancement, 0.);
        assert!(m.volume[0].plate.is_none());
        p.speaker_mut(0).eq = true;
        g = Graph::offline(&p);
        m.transition(&g);
        assert_eq!(g.rows[0].fx.effects, rack.effective());
        assert!(m.volume[0].plate.is_some() && m.volume[0].smart.is_some());
        for tick in 16..25 {
            m.begin();
            m.render(&g, tick * 10);
            assert_eq!(
                m.outputs[0], [0.; SAMPLES],
                "re-enabling EQ must not resurrect a tail"
            );
        }
    }
    #[test]
    fn prepared_level_changes_never_allocate_or_free_on_clock() {
        let mut p = flow_contracts::Profile::default();
        let mut m = Matrix::default();
        let mut g = Graph::offline(&p);
        m.transition(&g);
        for amount in [100, 75, 0, 85, 0] {
            let row = p.speaker_mut(0);
            row.fx = true;
            row.eq = true;
            row.smart_volume = true;
            row.smart_strength = amount;
            for i in 0..5 {
                row.rack.set_step(i, (amount / 10) as u8);
            }
            let new = Graph::offline(&p);
            let mut slots = Matrix::prepare_states(g.smart_sources(), new.smart_sources());
            let mut plates = Matrix::prepare_states(g.plate_sources(), new.plate_sources());
            {
                let mut watch = flow_rt::AllocationWatch::start();
                m.transition_prepared(&new, &mut slots, &mut plates);
                m.begin();
                m.rows[0].fill(0.08);
                m.render(&new, 10);
                assert_eq!(watch.sample(), (0, 0));
            }
            g = new;
        }
    }
}
