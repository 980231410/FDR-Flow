//! Physical render endpoint loopback on the microphone capture thread.
//! Never route the reference into the matrix, and never wait on the render device.
use anyhow::Result;
use flow_voice::{Assets, Block, EchoCanceller, FRAMES, SAMPLES};
use flow_win::stream::{CaptureEffect, Packet, Recorder};
use std::{
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Arc,
    },
    time::Instant,
};

const RING: usize = FRAMES * 16;
const BLOCK_HNS: u64 = 100_000;
#[derive(Default, Clone)]
pub struct EchoStats {
    pub cost_us: Arc<AtomicU64>,
    pub frames: Arc<AtomicU64>,
    pub reference_frames: Arc<AtomicU64>,
    pub gaps: Arc<AtomicU64>,
    pub received: Arc<AtomicU64>,
    pub packet_frames: Arc<AtomicU64>,
    pub skew_hns: Arc<std::sync::atomic::AtomicI64>,
    pub lag_ms: Arc<AtomicU64>,
    pub shift_ms: Arc<AtomicU64>,
}
struct Timeline {
    ring: Vec<[f32; 2]>,
    head: u64,
    end_hns: u64,
    read: Option<u64>,
}
impl Timeline {
    fn new() -> Self {
        Self {
            ring: vec![[0.; 2]; RING],
            head: 0,
            end_hns: 0,
            read: None,
        }
    }
    fn clear(&mut self) {
        self.read = None;
        self.head = 0;
        self.end_hns = 0;
    }
    fn push(&mut self, data: &[f32], packet: Packet) {
        let valid = packet.qpc != 0 && !packet.timestamp_error();
        if packet.discontinuity()
            || (valid && self.end_hns != 0 && packet.qpc.abs_diff(self.end_hns) > 3 * BLOCK_HNS)
        {
            self.clear();
        }
        for (i, p) in data.chunks_exact(2).enumerate() {
            self.ring[(self.head as usize + i) % RING] = [p[0], p[1]];
        }
        self.head += packet.frames as u64;
        let duration = packet.frames as u64 * 10_000_000 / 48000;
        self.end_hns = if valid {
            packet.qpc.saturating_add(duration)
        } else if self.end_hns != 0 {
            self.end_hns.saturating_add(duration)
        } else {
            0
        };
    }
    fn take(&mut self, start: u64, out: &mut Block) -> bool {
        out.fill(0.);
        let Some(latest) = self.head.checked_sub(FRAMES as u64) else {
            return false;
        };
        // Render QPC can point well ahead of microphone time on Bluetooth, or
        // behind it after sample-rate conversion. Anchor only in the recent,
        // available part of the stream. An unbounded QPC offset would leave the
        // entire reference outside the ring for the lifetime of the endpoint.
        // The adaptive correlation stage handles the remaining acoustic delay.
        let before = if start != 0 && self.end_hns != 0 {
            self.end_hns.saturating_sub(start).min(3 * BLOCK_HNS) * 48 / 10_000
        } else {
            0
        };
        let want = self.head.saturating_sub(before).min(latest);
        // Stay sample-continuous despite jitter in the timestamps. Re-anchor on a
        // real gap or a build-up of more than two blocks, never replay an old packet.
        let pos = match self.read {
            Some(next) if next > latest => return false,
            Some(next) if next.abs_diff(want) <= 2 * FRAMES as u64 => next,
            Some(next) => want.max(next),
            None => want,
        };
        let pos = pos.max(self.head.saturating_sub(RING as u64));
        for (i, s) in out.chunks_exact_mut(2).enumerate() {
            s.copy_from_slice(&self.ring[(pos as usize + i) % RING]);
        }
        self.read = Some(pos + FRAMES as u64);
        true
    }
}
pub struct EndpointEcho {
    reader: Recorder,
    clock: Timeline,
    aec: EchoCanceller,
    stats: EchoStats,
}
impl EndpointEcho {
    pub fn open(id: &str, assets: &Assets, stats: EchoStats) -> Result<Self> {
        let aec = EchoCanceller::new(assets)?;
        let reader = Recorder::open(id, 60, false, true)?;
        reader.client.start()?;
        Ok(Self {
            reader,
            aec,
            stats,
            clock: Timeline::new(),
        })
    }
    pub fn apply(&mut self, audio: &mut Block, start_hns: u64, gap: bool) -> Result<()> {
        let begin = Instant::now();
        if gap {
            self.clock.clear();
            self.aec.reset_reference();
        }
        let mut reference = [0.; SAMPLES];
        self.reader.drain(|samples, packet| {
            self.stats.received.fetch_add(packet.frames as u64, Relaxed);
            self.stats
                .packet_frames
                .store(packet.frames as u64, Relaxed);
            self.clock.push(samples, packet);
        })?;
        self.stats.skew_hns.store(
            (self.clock.end_hns as i64).saturating_sub(start_hns as i64),
            Relaxed,
        );
        if self.clock.take(start_hns, &mut reference) {
            self.stats.reference_frames.fetch_add(1, Relaxed);
        } else {
            // WASAPI stops sending packets while the endpoint is idle. Keep AEC3
            // running at the capture cadence, with silence replacing unavailable audio.
            self.stats.gaps.fetch_add(1, Relaxed);
        }
        self.aec.process(audio, &reference)?;
        self.stats.frames.fetch_add(1, Relaxed);
        self.stats
            .lag_ms
            .store(self.aec.delay_ms().unwrap_or_default() as u64, Relaxed);
        self.stats
            .shift_ms
            .store(self.aec.shift_ms() as u64, Relaxed);
        self.stats
            .cost_us
            .store(begin.elapsed().as_micros() as u64, Relaxed);
        Ok(())
    }
}
impl CaptureEffect for EndpointEcho {
    fn process(&mut self, audio: &mut Block, start_hns: u64, gap: bool) -> Result<()> {
        self.apply(audio, start_hns, gap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_clock_offsets_do_not_silence_fresh_packets_or_replay_old_ones() {
        for skew in [-60i64, 0, 98, 200, 310] {
            let mut r = Timeline::new();
            let mut out = [0.; SAMPLES];
            for i in 1..80 {
                let start = 100_000_000 + i * BLOCK_HNS;
                let packet = Packet {
                    qpc: (start as i64 + skew * 10_000) as u64,
                    frames: FRAMES,
                    ..Default::default()
                };
                r.push(&[i as f32; SAMPLES], packet);
                assert!(r.take(start, &mut out));
                assert_eq!(out, [i as f32; SAMPLES]);
                assert!(!r.take(start + BLOCK_HNS, &mut out));
            }
        }
    }

    #[test]
    fn timestamped_blocks_are_not_replayed_or_taken_from_another_output() {
        let mut r = Timeline::new();
        let mut out = [0.; SAMPLES];
        for i in 1..=34 {
            let frame = Packet {
                qpc: i * BLOCK_HNS,
                frames: FRAMES,
                ..Default::default()
            };
            r.push(&[i as f32; SAMPLES], frame);
            assert!(r.take(frame.qpc, &mut out));
            assert_eq!(out, [i as f32; SAMPLES]);
            assert!(!r.take(frame.qpc, &mut out));
            assert_eq!(out, [0.; SAMPLES]);
        }
        r.push(
            &[0.2; 2 * SAMPLES],
            Packet {
                qpc: 100 * BLOCK_HNS,
                frames: 2 * FRAMES,
                ..Default::default()
            },
        );
        assert!(r.take(100 * BLOCK_HNS, &mut out));
        assert!(r.take(101 * BLOCK_HNS, &mut out));
        assert!(!r.take(102 * BLOCK_HNS, &mut out));
        r.clear();
        assert!(!r.take(0, &mut out));
    }
}
