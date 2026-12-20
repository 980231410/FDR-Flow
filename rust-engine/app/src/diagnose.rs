use anyhow::{ensure, Result};
use flow_contracts::{Profile, SendLevel, INPUTS};
use flow_mix::{Graph, Matrix, Source};
use flow_voice::{Assets, Fx, Processor};
use flow_win::audio::Audio;
use serde_json::json;
use std::{path::Path, sync::Arc, time::Instant};
pub fn self_check(root: &Path, dir: &Path) -> Result<()> {
    let devices = Audio::new(false)?.scan(false)?.len();
    let assets = Arc::new(Assets::new(root.to_owned()));
    let mut profile = Profile::default();
    for i in 0..8 {
        let s = profile.speaker_mut(i);
        s.enabled = true;
        s.fx = true;
        s.eq = true;
        s.ai = true;
        s.gate = true;
        s.device = "synthetic".into();
        s.denoise_mode = if i == 7 { "quality" } else { "performance" }.into();
        s.sends.insert(
            "personal".into(),
            SendLevel {
                volume: 10,
                ..Default::default()
            },
        );
    }
    let mut workers = [
        Processor::new(assets.clone(), false),
        Processor::new(assets.clone(), false),
    ];
    let g = Graph::offline(&profile);
    let mut mixer = Matrix::default();
    mixer.transition(&g);
    let mut start = Instant::now();
    for t in 0..115 {
        if t == 15 {
            start = Instant::now()
        }
        mixer.begin();
        for i in 0..8 {
            for (j, sample) in mixer.rows[i].iter_mut().enumerate() {
                *sample = (j as f32 * 0.04).sin() * 0.2
            }
            if i >= 6 {
                let fx = Fx::from(profile.speakers[i].as_ref());
                let r = workers[i - 6].process(&fx, &mut mixer.rows[i])?;
                mixer.input(
                    i,
                    Source {
                        processed: true,
                        threshold: r.threshold,
                        effects: r.times,
                        model: r.delay,
                        ..Default::default()
                    },
                );
            }
        }
        mixer.render(&g, t * 10);
    }
    ensure!(
        mixer.outputs[0].iter().all(|x| x.is_finite())
            && mixer.outputs[0].iter().any(|x| x.abs() > 0.0001),
        "音频自检失败"
    );
    let summary = json!({"frontend":"Slint","engine":"Rust","windowsEndpoints":devices,"modelBytes":root.join("Models/DeepFilterNet3.onnx").metadata()?.len()+root.join("Effects/rnnoise.dll").metadata()?.len(),"sampleRate":48000,"channels":INPUTS.len(),"frames":100,"elapsedMilliseconds":start.elapsed().as_millis(),"status":"ok"});
    let data = serde_json::to_vec(&summary)?;
    flow_control::store::atomic_file(&dir.join("diagnostics.json"), &data)?;
    Ok(())
}
