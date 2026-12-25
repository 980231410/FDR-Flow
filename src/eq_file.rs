//! Interchange for EQ and the five FxSound playback effects. No external code is executed.
//! FxSound CLASS1 is handled from its public text-file records, not linked DSP code.
use anyhow::{Context, Result, bail, ensure};
use flow_contracts::{
    Band, Kind, MAX_BANDS, Rack,
    equalizer::{Response, frequency},
    valid_bands,
};
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EqFile {
    pub version: u8,
    pub bands: Vec<Band>,
    #[serde(default)]
    pub auto_gain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rack: Option<Rack>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_on: Option<bool>,
}
impl EqFile {
    pub fn from_row(row: &serde_json::Value) -> Result<Self> {
        let bands = serde_json::from_value(row["bands"].clone()).context("当前均衡器无法导出")?;
        let v = Self {
            version: 1,
            bands,
            auto_gain: row["autoGain"] == true,
            rack: if row["id"].as_str().unwrap_or("").starts_with("Mic") {
                None
            } else {
                Some(crate::effects::rack(row))
            },
            eq_on: Some(row["eq"] == true),
        };
        v.validate()?;
        Ok(v)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(self.rack.is_none_or(|r| r.valid()), "音效参数无效");
        ensure!(self.version == 1, "无法识别预设版本");
        ensure!(valid_bands(&self.bands), "频段数量或参数超出范围");
        Ok(())
    }
    fn native(&self) -> Result<Vec<u8>> {
        self.validate()?;
        Ok(serde_json::to_vec_pretty(self)?)
    }
    fn projected(&self) -> bool {
        self.auto_gain
            || self.bands.len() < 5
            || self
                .bands
                .iter()
                .any(|b| b.kind != Kind::Peak || !b.enabled)
    }
    fn fac(&self, name: &str) -> Result<Vec<u8>> {
        self.validate()?;
        let mut bands = self.bands.clone();
        let rack = self.rack.unwrap_or_default();
        if self.projected() {
            // FAC stores a graphic EQ: project the effective transfer onto 31 centers.
            let shape = Response::with_strength(&bands, rack.intensity);
            let trim = if self.auto_gain {
                shape.compensation(&bands)
            } else {
                0.
            };
            bands = (0..MAX_BANDS)
                .map(|i| {
                    let freq = frequency(i as f64 / (MAX_BANDS - 1) as f64);
                    Band {
                        freq,
                        gain: (shape.db(freq) + trim).clamp(-12., 12.),
                        ..Default::default()
                    }
                })
                .collect();
        } else if rack.intensity < 10 {
            for b in &mut bands {
                b.gain *= rack.intensity as f64 / 10.;
            }
        }
        if !bands.windows(2).all(|w| w[0].freq <= w[1].freq) {
            bands.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        }
        let mut label: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
        if label.trim().is_empty() {
            label = "FDR Flow EQ".into()
        }
        let mut out = format!(
            "CLASS1 : Effect Type\n9: Version\n{label}\n0: Double Params Flag\n1: Total number of elements\n"
        );
        let [c, a, s, d, b] = rack.amounts;
        for (i, v) in [c, s, 0, a, d, b].into_iter().enumerate() {
            writeln!(out, "{v}: Main {i}")?;
        }
        writeln!(out, "0: Element Number")?;
        for i in 0..7 {
            writeln!(out, "   0: Param {i}")?;
        }
        for (n, field) in [(7, "Integers"), (0, "Reals"), (0, "Strings")] {
            writeln!(out, "{n}: Number of Application Dependent {field}")?;
        }
        let flags = rack.enabled.map(u8::from);
        for (i, v) in [
            flags[0],
            flags[2],
            flags[1],
            flags[3],
            flags[4],
            u8::from(rack.headphone),
            rack.music_mode,
        ]
        .iter()
        .enumerate()
        {
            writeln!(out, "{v}: Integer[{i}]")?;
        }
        writeln!(
            out,
            "{}: Number of EQ Bands\n{}: On/Off Flag",
            bands.len(),
            u8::from(self.eq_on.unwrap_or(true))
        )?;
        for (i, b) in bands.iter().enumerate() {
            writeln!(
                out,
                "Band {}\n   {}: CF\n   {}: Boost/Cut",
                i + 1,
                b.freq,
                b.gain
            )?;
        }
        Ok(out.replace('\n', "\r\n").into_bytes())
    }
    fn parse_fac(text: &str) -> Result<Self> {
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
        fn field<'a>(line: &'a str, expected: &str) -> Result<&'a str> {
            let (v, k) = line.split_once(':').context("FxSound 预设缺少字段")?;
            ensure!(
                k.trim().eq_ignore_ascii_case(expected),
                "FxSound 预设字段错误 · {expected}"
            );
            Ok(v.trim())
        }
        ensure!(
            field(lines.next().unwrap_or(""), "Effect Type")?.eq_ignore_ascii_case("CLASS1"),
            "无法识别 FxSound 预设"
        );
        let version = field(lines.next().unwrap_or(""), "Version")?.parse::<f64>()?;
        ensure!(version.is_finite() && version > 0., "FxSound 预设版本无效");
        // Main 2 is reserved. The effect enable array does not contain this gap.
        // Read each by its labelled index, not by row count or UI order.
        lines.next().context("缺少 FxSound 预设名称")?;
        let mut main = [None; 6];
        let mut flags = [None; 7];
        let header = loop {
            let line = lines.next().context("未找到 FxSound 均衡器")?;
            if line.to_ascii_lowercase().ends_with("number of eq bands") {
                break line;
            }
            let Some((number, key)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim();
            let value = || number.trim().parse::<u8>().context("FxSound 音效数值无效");
            if let Some(n) = key.strip_prefix("Main ") {
                let i = n.parse::<usize>().context("音效编号无效")?;
                if let Some(slot) = main.get_mut(i) {
                    ensure!(slot.replace(value()?).is_none(), "音效参数重复");
                }
            } else if let Some(n) = key
                .strip_prefix("Integer[")
                .and_then(|s| s.strip_suffix(']'))
            {
                let i = n.parse::<usize>().context("音效开关编号无效")?;
                if let Some(slot) = flags.get_mut(i) {
                    ensure!(slot.replace(value()?).is_none(), "音效开关重复");
                }
            }
        };
        let mut rack = Rack::default();
        for (i, (m, f)) in [(0, 0), (3, 2), (1, 1), (4, 3), (5, 4)]
            .into_iter()
            .enumerate()
        {
            if version < 3. && i == 4 {
                continue;
            }
            rack.amounts[i] = main[m].unwrap_or(0);
            let flag = flags[f].unwrap_or(0);
            ensure!(flag <= 1, "FxSound 音效开关无效");
            rack.enabled[i] = flag == 1 && main[m].is_some();
        }
        rack.headphone = flags[5].unwrap_or(0) == 1;
        rack.music_mode = flags[6].unwrap_or(2);
        ensure!(
            main[2].unwrap_or(0) == 0 && flags[5].unwrap_or(0) <= 1 && rack.valid(),
            "不支持的 FxSound 控制参数"
        );
        let n = field(header, "Number of EQ Bands")?.parse::<usize>()?;
        ensure!(
            (1..=MAX_BANDS).contains(&n),
            "只支持 1 至 31 段的 FxSound 预设"
        );
        let on = field(lines.next().unwrap_or(""), "On/Off Flag")?;
        ensure!(matches!(on, "0" | "1"), "FxSound EQ 开关无效");
        // Approximate the nominal logarithmic graphic-EQ bandwidth at reference
        // spacing (62.5 Hz to 16 kHz). FAC itself does not encode a Q per node.
        let ratio = 256f64.powf(1. / (n.max(2) - 1) as f64);
        let base_q = if n == 10 {
            1.6
        } else {
            (ratio.sqrt() / (ratio - 1.)).clamp(0.1, 12.)
        };
        let mut bands = Vec::with_capacity(n);
        for index in 1..=n {
            let label = lines.next().context("预设频段不完整")?;
            ensure!(
                label.eq_ignore_ascii_case(&format!("Band {index}")),
                "FxSound 频段编号无效"
            );
            let num = |line: Option<&str>, k: &str| -> Result<f64> {
                Ok(field(line.context("预设频段不完整")?, k)?
                    .replace(',', ".")
                    .parse()
                    .context("频段数值无效")?)
            };
            let freq = num(lines.next(), "CF")?;
            let gain = num(lines.next(), "Boost/Cut")?;
            bands.push(Band {
                freq,
                gain,
                q: if gain.abs() > 0. && gain.abs() < 6. {
                    base_q.min(3.3 * gain.abs() + 0.2)
                } else {
                    base_q
                },
                ..Default::default()
            });
        }
        ensure!(
            !lines.any(|s| s.starts_with("Band ")),
            "FxSound 频段数量不一致"
        );
        let eq = Self {
            version: 1,
            bands,
            auto_gain: false,
            rack: Some(rack),
            eq_on: Some(on == "1"),
        };
        eq.validate()?;
        Ok(eq)
    }
    pub fn fac_bytes(bytes: &[u8]) -> Result<(Self, String)> {
        ensure!(bytes.len() <= 128 * 1024, "预设超过 128 KiB");
        let bytes = bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes);
        let text = if bytes.starts_with(&[255, 254]) || bytes.starts_with(&[254, 255]) {
            let (parts, tail) = bytes[2..].as_chunks::<2>();
            ensure!(tail.is_empty(), "FxSound 预设编码无效");
            String::from_utf16_lossy(
                &parts
                    .iter()
                    .map(|&v| {
                        if bytes[0] == 255 {
                            u16::from_le_bytes(v)
                        } else {
                            u16::from_be_bytes(v)
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        };
        let name = text
            .lines()
            .nth(2)
            .map(str::trim)
            .filter(|s| !s.contains('�'))
            .unwrap_or_default()
            .to_owned();
        Ok((Self::parse_fac(&text)?, name))
    }
    #[cfg(test)]
    pub fn read(path: &Path) -> Result<Self> {
        Ok(Self::read_for_channel(path, false)?.0)
    }
    pub fn read_for_channel(path: &Path, auto_gain: bool) -> Result<(Self, bool, String)> {
        let name = |embedded: Option<&str>| {
            embedded
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| path.file_stem().and_then(|n| n.to_str()))
                .unwrap_or("导入预设")
                .to_owned()
        };
        const LIMIT: u64 = 128 * 1024;
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= LIMIT, "预设超过 128 KiB");
        let bytes = bytes.strip_prefix(&[239, 187, 191]).unwrap_or(&bytes);
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("fac"))
        {
            let (data, title) = Self::fac_bytes(bytes)?;
            return Ok((data, false, name(Some(&title))));
        }
        let root: serde_json::Value =
            serde_json::from_slice(bytes).context("无法读取均衡器 JSON")?;
        if root.get("bands").is_none() {
            let mut eq = crate::eq_sonar::parse(&root)?;
            eq.auto_gain = auto_gain;
            let title = root["metadata"]["name"]
                .as_str()
                .or_else(|| root["name"].as_str());
            return Ok((eq, true, name(title)));
        }
        let label = name(root["name"].as_str());
        let eq = Self::native_preset(root)?;
        eq.validate()?;
        Ok((eq, false, label))
    }
    fn native_preset(mut root: serde_json::Value) -> Result<Self> {
        // Partial arrays specify only the leading controls. Never inherit the remainder.
        if let Some(rack) = root.get_mut("rack") {
            for (field, zero) in [
                ("amounts", serde_json::json!(0)),
                ("enabled", serde_json::json!(false)),
            ] {
                if let Some(values) = rack.get_mut(field).and_then(|v| v.as_array_mut()) {
                    ensure!(values.len() <= 5, "音效参数数量超出范围");
                    values.resize(5, zero);
                }
            }
        }
        Ok(serde_json::from_value(root).context("无法读取 FDR Flow EQ 预设")?)
    }
    pub fn save(&self, path: &Path, fac: bool) -> Result<()> {
        let suffix = if fac { "fac" } else { "json" };
        ensure!(
            path.extension()
                .is_some_and(|s| s.eq_ignore_ascii_case(suffix)),
            "请选择 .{suffix} 文件名"
        );
        let data = if fac {
            self.fac(
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("FDR Flow EQ"),
            )?
        } else {
            self.native()?
        };
        let parent = path.parent().context("预设位置无效")?;
        let temp = parent.join(format!(
            ".flow-{}-{}.tmp",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let mut file = fs::File::create_new(&temp)?;
        let result = (|| -> Result<()> {
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
}

pub fn choose(owner: usize, mode: &str) -> Result<Option<(PathBuf, bool)>> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (title, pattern, extension) = match mode {
        "import" => (
            "导入均衡器预设",
            "均衡器预设 (*.json, *.fac)\0*.json;*.fac\0FDR Flow / SteelSeries Sonar (*.json)\0*.json\0FxSound 完整预设 (*.fac)\0*.fac\0FxSound 仅导入 EQ (*.fac)\0*.fac\0",
            "",
        ),
        "export" => (
            "导出 FDR Flow 预设",
            "FDR Flow EQ (*.json)\0*.json\0",
            "json",
        ),
        "fac" => ("导出 FxSound 预设", "FxSound (*.fac)\0*.fac\0", "fac"),
        _ => bail!("未知的预设操作"),
    };
    let (title, pattern, ext) = (wide(title), wide(pattern), wide(extension));
    let mut path = vec![0u16; 32768];
    if mode != "import" {
        let name = wide(&format!("FDR Flow EQ.{extension}"));
        path[..name.len()].copy_from_slice(&name);
    }
    let mut dialog = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner as _,
        lpstrFilter: pattern.as_ptr(),
        nFilterIndex: 1,
        lpstrFile: path.as_mut_ptr(),
        nMaxFile: path.len() as u32,
        lpstrTitle: title.as_ptr(),
        lpstrDefExt: ext.as_ptr(),
        Flags: OFN_NOCHANGEDIR
            | OFN_PATHMUSTEXIST
            | OFN_EXPLORER
            | OFN_HIDEREADONLY
            | if mode == "import" {
                OFN_FILEMUSTEXIST
            } else {
                OFN_OVERWRITEPROMPT
            },
        ..Default::default()
    };
    let ok = unsafe {
        if mode == "import" {
            GetOpenFileNameW(&mut dialog)
        } else {
            GetSaveFileNameW(&mut dialog)
        }
    };
    if ok == 0 {
        let code = unsafe { CommDlgExtendedError() };
        ensure!(code == 0, "无法打开文件选择器 ({code})");
        return Ok(None);
    }
    let end = path.iter().position(|&w| w == 0).context("路径过长")?;
    Ok(Some((
        std::ffi::OsString::from_wide(&path[..end]).into(),
        mode == "import" && dialog.nFilterIndex == 4,
    )))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fac_control_order_disabled_values_and_native_intensity_are_preserved() {
        let r = Rack {
            intensity: 10,
            amounts: [50, 38, 20, 89, 25],
            enabled: [true, false, true, true, true],
            ..Default::default()
        };
        let mut p = EqFile {
            version: 1,
            bands: flow_contracts::flat(),
            rack: Some(r),
            auto_gain: false,
            eq_on: Some(false),
        };
        let dump = String::from_utf8(p.fac("精确").unwrap()).unwrap();
        for field in [
            "50: Main 0",
            "20: Main 1",
            "38: Main 3",
            "89: Main 4",
            "25: Main 5",
            "0: Integer[2]",
            "0: On/Off Flag",
        ] {
            assert!(dump.contains(field));
        }
        let partial = dump
            .lines()
            .filter(|l| !l.contains(": Main 1") && !l.contains(": Integer[4]"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            EqFile::parse_fac(&partial)
                .unwrap()
                .rack
                .unwrap()
                .effective(),
            [50, 0, 0, 89, 0]
        );
        let mut native = serde_json::to_value(&p).unwrap();
        native["rack"] = serde_json::json!({"amounts":[33,66],"enabled":[true,true]});
        assert_eq!(
            EqFile::native_preset(native)
                .unwrap()
                .rack
                .unwrap()
                .effective(),
            [33, 66, 0, 0, 0]
        );
        let parsed = EqFile::parse_fac(&dump).unwrap();
        assert_eq!(parsed.rack, Some(r));
        assert_eq!(parsed.eq_on, Some(false));
        assert_eq!(parsed.rack.unwrap().effective(), [50, 0, 20, 89, 25]);
        assert!(EqFile::parse_fac(&dump.replace("50: Main 0", "128: Main 0")).is_err());
        assert!(EqFile::parse_fac(&dump.replace("20: Main 1", "20: Main 0")).is_err());
        p.rack.as_mut().unwrap().intensity = 5;
        p.bands[2].gain = 8.;
        assert_eq!(
            serde_json::from_slice::<EqFile>(&p.native().unwrap()).unwrap(),
            p
        );
        assert_eq!(
            EqFile::fac_bytes(&p.fac("test").unwrap()).unwrap().0.bands[2].gain,
            4.
        );
    }
    #[test]
    fn lossless_json_and_fac_roundtrip() {
        let mut x = EqFile {
            version: 1,
            rack: None,
            eq_on: None,
            bands: flow_contracts::flat(),
            auto_gain: false,
        };
        x.bands[2].freq = 123.456;
        x.bands[2].gain = 5.529;
        let data = String::from_utf8(x.fac("自定义").unwrap()).unwrap();
        let f = EqFile::parse_fac(&data).unwrap();
        assert_eq!(f.bands.len(), 10);
        assert_eq!(f.bands[2].freq, x.bands[2].freq);
        assert_eq!(f.bands[2].gain, x.bands[2].gain);
        assert!(EqFile::parse_fac(&data.replace("Band 4", "Band 96")).is_err());
        assert!(EqFile::parse_fac(&data.replace("123.456", "NaN")).is_err());
        assert!(EqFile::parse_fac(&data.replace("10: Number of EQ", "32: Number of EQ")).is_err());
        x.bands[3].kind = Kind::HighPass;
        x.bands[0].enabled = false;
        x.auto_gain = true;
        assert_eq!(
            serde_json::from_slice::<EqFile>(&x.native().unwrap()).unwrap(),
            x
        );
        let projected =
            EqFile::parse_fac(std::str::from_utf8(&x.fac("F").unwrap()).unwrap()).unwrap();
        assert_eq!(projected.bands.len(), 31);
        assert!(projected.bands[0].gain < -6.);
    }
    #[test]
    #[ignore = "set FLOW_FAC_SAMPLES to an external sample directory, no presets are redistributed"]
    fn fx_interop() {
        fn walk(dir: &Path) -> usize {
            fs::read_dir(dir)
                .unwrap()
                .flatten()
                .map(|item| {
                    let p = item.path();
                    if p.is_dir() {
                        walk(&p)
                    } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("fac")) {
                        let bank =
                            EqFile::read(&p).unwrap_or_else(|e| panic!("{}: {e:#}", p.display()));
                        let bytes = bank.fac("FDR Flow").unwrap();
                        let result =
                            EqFile::parse_fac(std::str::from_utf8(&bytes).unwrap()).unwrap();
                        assert_eq!(result.bands, bank.bands);
                        assert_eq!(result.rack, bank.rack);
                        assert_eq!(result.eq_on, bank.eq_on);
                        1
                    } else {
                        0
                    }
                })
                .sum()
        }
        let n = walk(&PathBuf::from(
            std::env::var_os("FLOW_FAC_SAMPLES").unwrap(),
        ));
        assert!(n > 0);
        println!("{n} external FAC presets imported and exported");
    }
}
