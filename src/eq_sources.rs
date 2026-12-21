// Read only numeric EQ records at pinned revisions. Never execute remote source.
use super::*;
use flow_contracts::{Band, Kind};
use std::f64::consts::FRAC_1_SQRT_2 as BUTTER;
pub(super) const SONAR: &str = "afbf69a1767332a3a056928c74f2d305ea5cf342";
pub(super) const SCULPT: &str = "47a90a6bae952c1e714982b7dbe5078053976c8b";
pub(super) const EDGE: &str = "2155a048aaf68bc7d916634a78b5c2e3429f8168";
pub(super) fn location(e: &Entry) -> (&'static str, &'static str, String) {
    match e.source {
        "factory" => (
            "fxsound2/fxsound-app",
            FACTORY,
            format!("Installer/Resources/Factsoft/{}", e.file),
        ),
        "bonus" => (
            "fxsound2/Resources",
            RESOURCES,
            format!("Presets/Bonus/{}", e.file),
        ),
        "sonar" => (
            "loteran/Arctis-Sound-Manager",
            SONAR,
            format!("src/arctis_sound_manager/gui/presets/{}", e.file),
        ),
        "sculpt" => ("michaellandi/sculpteq", SCULPT, "src/popup.ts".into()),
        "edge" => ("shhhitsok/SonicEdge", EDGE, "Models/Preset.cs".into()),
        "voice" => (
            "shhhitsok/SonicEdge",
            EDGE,
            "Services/ConfigBuilder.cs".into(),
        ),
        _ => unreachable!(),
    }
}
fn band(kind: Kind, freq: f64, gain: f64, q: f64) -> Band {
    Band {
        kind,
        freq,
        gain,
        q,
        enabled: true,
    }
}
fn voice(text: &str, key: &str) -> Result<Vec<Band>> {
    let section = text
        .split_once(&format!("case \"{key}\":"))
        .context("缺少音色")?
        .1
        .split_once("break;")
        .context("缺少音色结尾")?
        .0;
    let mut bands = vec![];
    for line in section
        .lines()
        .filter_map(|l| l.split_once("Filter: ON ").map(|p| p.1))
    {
        let parts: Vec<_> = line
            .trim_end_matches(['"', ')', ';'])
            .split_whitespace()
            .collect();
        let kind = match parts.first().copied() {
            Some("HP") => Kind::HighPass,
            Some("LP") => Kind::LowPass,
            Some("PK") => Kind::Peak,
            Some("HS") => Kind::HighShelf,
            Some("LS") => Kind::LowShelf,
            _ => anyhow::bail!("未知滤波器"),
        };
        let num = |i: usize| -> Result<f64> { Ok(parts.get(i).context("缺少数值")?.parse()?) };
        let gain = if parts.contains(&"Gain") { num(5)? } else { 0. };
        let q = if parts.contains(&"Q") {
            num(8)?
        } else {
            BUTTER
        };
        bands.push(band(kind, num(2)?, gain, q));
    }
    Ok(bands)
}
fn graphic(text: &str, key: &str, sculpt: bool) -> Result<Vec<Band>> {
    let (body, freqs): (&str, &[f64]) = if sculpt {
        let line = text
            .lines()
            .find(|l| l.contains(&format!("name: '{key}'")))
            .context("未找到音乐预设")?;
        (
            line.split_once('[')
                .context("缺少频段")?
                .1
                .split_once(']')
                .context("缺少增益")?
                .0,
            &[
                25., 40., 63., 100., 160., 250., 400., 630., 1000., 1600., 2500., 4000., 6300.,
                10000., 16000., 20000.,
            ],
        )
    } else {
        let entry = text
            .split_once(&format!("Name = \"{key}\""))
            .context("未找到音效")?
            .1;
        (
            entry
                .split_once("Gains = new double[] {")
                .context("缺少增益")?
                .1
                .split_once('}')
                .context("无效增益")?
                .0,
            &[
                31., 62., 125., 250., 500., 1000., 2000., 4000., 8000., 16000.,
            ],
        )
    };
    let gains = body
        .split(',')
        .map(|g| g.trim().parse::<f64>())
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(freqs.len() == gains.len(), "频段数量错误");
    let mut bands: Vec<_> = freqs
        .iter()
        .zip(gains)
        .enumerate()
        .map(|(i, (&freq, gain))| {
            let (kind, q) = match (sculpt, i) {
                (true, 0) => (Kind::LowShelf, BUTTER),
                (true, 15) => (Kind::HighShelf, BUTTER),
                (true, _) => (Kind::Peak, 1.4),
                _ => (Kind::Peak, 1.41),
            };
            band(kind, freq, gain, q)
        })
        .collect();
    if !sculpt {
        let entry = text
            .split_once(&format!("Name = \"{key}\""))
            .unwrap()
            .1
            .split("new Preset")
            .next()
            .unwrap();
        if entry.contains("FootstepBoost = true") {
            bands.extend([
                band(Kind::Peak, 650., 4., 1.),
                band(Kind::Peak, 1100., 3., 1.2),
            ]);
        }
        if entry.contains("TamerEnabled = true") {
            let t = entry
                .split_once("TamerIntensity = ")
                .context("缺少高频抑制量")?
                .1
                .split(',')
                .next()
                .unwrap()
                .trim()
                .parse::<f64>()?
                / 100.;
            bands.extend([
                band(Kind::Peak, 3800., -9. * t, 1.1),
                band(Kind::HighShelf, 6500., -7. * t, BUTTER),
            ]);
        }
    }
    Ok(bands)
}
pub(super) fn decode(e: &Entry, bytes: &[u8]) -> Result<EqFile> {
    match e.source {
        "factory" | "bonus" => return EqFile::fac_bytes(bytes).map(|v| v.0),
        "sonar" => return eq_sonar::parse(&serde_json::from_slice(bytes)?),
        _ => {}
    }
    let text = std::str::from_utf8(bytes)?;
    let bands = if e.source == "voice" {
        voice(text, e.file)?
    } else {
        graphic(text, e.file, e.source == "sculpt")?
    };
    ensure!(!bands.is_empty(), "未找到音效频段");
    let eq = EqFile {
        version: 1,
        bands,
        auto_gain: false,
        rack: None,
        eq_on: None,
    };
    eq.validate()?;
    Ok(eq)
}
