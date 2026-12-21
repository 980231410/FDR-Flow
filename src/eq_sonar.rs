//! Import the EQ portion of a Sonar share. Never launch GG or navigate to a pasted URL.
use crate::eq_file::EqFile;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD};
use flow_contracts::{Band, Kind, MAX_BANDS};
use serde_json::Value;
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::*;

const CDN: &str = "community-configs.steelseriescdn.com";
const MAX: usize = 128 * 1024;

// Accept the CDN envelope, a saved Sonar config, a bare effect bank, or its parametricEQ object.
pub fn parse(root: &Value) -> Result<EqFile> {
    let mut cur = root;
    let mut decoded: Value;
    for _ in 0..2 {
        if cur.get("parametricEQ").is_some() || cur.get("filter1").is_some() {
            break;
        }
        let Some(child) = cur.get("data") else { break };
        if let Some(s) = child.as_str() {
            decoded = serde_json::from_str(s).context("Sonar 预设的 data 无效")?;
            cur = &decoded;
        } else {
            cur = child;
        }
    }
    let eq = cur
        .get("parametricEQ")
        .unwrap_or(cur)
        .as_object()
        .context("未找到 Sonar 参数均衡器")?;
    let count = eq
        .keys()
        .filter(|k| {
            k.strip_prefix("filter")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .count();
    ensure!(
        (1..=MAX_BANDS).contains(&count),
        "未找到可导入的 Sonar 频段"
    );
    let mut bands = Vec::with_capacity(count);
    for i in 1..=count {
        let f = eq
            .get(&format!("filter{i}"))
            .with_context(|| format!("缺少第 {i} 个 Sonar 频段"))?;
        let kind = match f["type"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase()
            .as_str()
        {
            "peakingeq" | "peak" => Kind::Peak,
            "lowshelving" | "lowshelf" => Kind::LowShelf,
            "highshelving" | "highshelf" => Kind::HighShelf,
            "lowpass" => Kind::LowPass,
            "highpass" => Kind::HighPass,
            "notchfilter" | "notch" => Kind::Notch,
            _ => bail!("第 {i} 段滤波器类型暂不支持"),
        };
        let number = |field: &str| {
            f[field]
                .as_f64()
                .with_context(|| format!("第 {i} 段的 {field} 无效"))
        };
        let band = Band {
            kind,
            enabled: f["enabled"]
                .as_bool()
                .with_context(|| format!("第 {i} 段缺少开关状态"))?,
            freq: number("frequency")?,
            gain: number("gain")?,
            q: number("qFactor")?,
        };
        ensure!(band.valid(), "第 {i} 段超出当前 EQ 范围，未应用预设");
        bands.push(band);
    }
    Ok(EqFile {
        version: 1,
        bands,
        auto_gain: false,
        rack: None,
        eq_on: None,
    })
}

fn unescape(s: &str) -> Result<String> {
    let mut bytes = s.bytes();
    let mut out = Vec::with_capacity(s.len());
    while let Some(c) = bytes.next() {
        if c == b'%' {
            let mut hex = || {
                bytes
                    .next()
                    .and_then(|b| (b as char).to_digit(16))
                    .context("链接转义无效")
            };
            out.push((hex()? * 16 + hex()?) as u8);
        } else {
            out.push(c);
        }
    }
    Ok(String::from_utf8(out)?)
}
fn share_id(input: &str) -> Result<String> {
    let input = input.trim();
    ensure!(
        input.len() <= 4096 && input.is_ascii(),
        "请输入有效的 Sonar 分享链接"
    );
    let cdn_prefix = format!("https://{CDN}/v1/");
    let url = if input.starts_with(&cdn_prefix) {
        input.to_owned()
    } else {
        let (base, query) = input
            .split_once('?')
            .context("请粘贴完整的 Sonar 分享链接")?;
        let (host, path) = base
            .strip_prefix("https://")
            .and_then(|s| s.split_once('/'))
            .context("请使用赛睿的 HTTPS 分享链接")?;
        let valid_host = matches!(
            host.to_ascii_lowercase().as_str(),
            "steelseries.com" | "www.steelseries.com"
        );
        let route = "deeplink/gg/sonar/config/v1/import";
        let path = path.trim_end_matches('/');
        let valid_route = path == route
            || path.split_once('/').is_some_and(|(locale, tail)| {
                tail == route
                    && (2..=7).contains(&locale.len())
                    && locale.bytes().all(|b| b == b'-' || b.is_ascii_alphabetic())
            });
        ensure!(
            valid_host && valid_route,
            "请使用 SteelSeries GG 的 Sonar 分享链接"
        );
        let mut fields = query
            .split('#')
            .next()
            .unwrap_or("")
            .split('&')
            .filter_map(|s| s.strip_prefix("url="));
        let token = unescape(fields.next().context("链接缺少预设编号")?)?;
        ensure!(fields.next().is_none(), "链接包含多个预设地址");
        let token = token
            .trim_end_matches('=')
            .replace('-', "+")
            .replace('_', "/");
        String::from_utf8(STANDARD_NO_PAD.decode(token).context("预设链接编码错误")?)
            .context("预设链接损坏")?
    };
    let id = url
        .strip_prefix(&cdn_prefix)
        .context("链接没有指向赛睿的预设服务")?;
    ensure!(
        id.len() == 36
            && id
                .bytes()
                .enumerate()
                .all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }),
        "Sonar 预设编号无效"
    );
    Ok(id.to_owned())
}
pub fn import(link: &str) -> Result<(String, EqFile)> {
    let id = share_id(link)?;
    let bytes = get(CDN, &format!("/v1/{id}"))?;
    let data: Value = serde_json::from_slice(&bytes).context("服务未返回有效的预设 JSON")?;
    let name = data["metadata"]["name"]
        .as_str()
        .unwrap_or("Sonar EQ")
        .chars()
        .filter(|c| !c.is_control())
        .take(84)
        .collect();
    Ok((name, parse(&data)?))
}

struct Handle(*mut c_void);
impl Handle {
    fn checked(h: *mut c_void) -> Result<Self> {
        if h.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self(h))
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}
fn ok(v: i32) -> Result<()> {
    if v == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}
pub fn get(host: &str, path: &str) -> Result<Vec<u8>> {
    ensure!(
        matches!(host, CDN | "raw.githubusercontent.com" | "cdn.jsdelivr.net"),
        "不支持的预设来源"
    );
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let start = Instant::now();
    // Windows provides TLS verification and proxy discovery. Only fixed public
    // hosts are used, without redirects or interactive credentials.
    unsafe {
        let s = Handle::checked(WinHttpOpen(
            wide("FDR Flow EQ").as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        ok(WinHttpSetTimeouts(s.0, 3500, 4000, 4000, 6000))?;
        let conn = Handle::checked(WinHttpConnect(s.0, wide(host).as_ptr(), 443, 0))?;
        let req = Handle::checked(WinHttpOpenRequest(
            conn.0,
            wide("GET").as_ptr(),
            wide(path).as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE | WINHTTP_FLAG_ESCAPE_DISABLE,
        ))?;
        let block =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        ok(WinHttpSetOption(
            req.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&block as *const u32).cast(),
            4,
        ))?;
        ok(WinHttpSendRequest(req.0, null(), 0, null(), 0, 0, 0)).context("无法连接预设服务")?;
        ok(WinHttpReceiveResponse(req.0, null_mut())).context("预设服务未响应")?;
        let mut status = 0u32;
        let mut len = 4;
        ok(WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&mut status as *mut u32).cast(),
            &mut len,
            null_mut(),
        ))?;
        if status == 404 || status == 410 {
            bail!("预设不存在或链接已失效");
        }
        ensure!(status == 200, "预设服务返回 HTTP {status}");
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            ensure!(start.elapsed() < Duration::from_secs(16), "预设下载超时");
            let mut n = 0;
            ok(WinHttpReadData(
                req.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut n,
            ))?;
            if n == 0 {
                break;
            }
            ensure!(out.len() + n as usize <= MAX, "预设超过 128 KiB");
            out.extend_from_slice(&buf[..n as usize]);
        }
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SAMPLE: &str = "https://www.steelseries.com/deeplink/gg/sonar/config/v1/import?url=aHR0cHM6Ly9jb21tdW5pdHktY29uZmlncy5zdGVlbHNlcmllc2Nkbi5jb20vdjEvNWE1YTU5MGUtMjRmYi00NWRhLTg3MDktNGJiNWMyYTM2OWIx";
    #[test]
    fn gg_links_resolve_only_to_supported_public_presets() {
        let id = "5a5a590e-24fb-45da-8709-4bb5c2a369b1";
        assert_eq!(share_id(SAMPLE).unwrap(), id);
        assert_eq!(
            share_id(&SAMPLE.replace("www.steelseries.com/", "steelseries.com/en-us/")).unwrap(),
            id
        );
        assert_eq!(share_id(&format!("https://{CDN}/v1/{id}")).unwrap(), id);
        assert!(
            share_id(&SAMPLE.replace("www.steelseries.com", "steelseries.com.example.org"))
                .is_err()
        );
        assert!(share_id(&SAMPLE.replace("https:", "http:")).is_err());
        assert!(share_id(&format!("{SAMPLE}&url=bad")).is_err());
        for value in [
            "https://example.org/other",
            "https://community-configs.steelseriescdn.com/v1/../../not-an-id",
            "",
        ] {
            let url = format!(
                "{}?url={}",
                SAMPLE.split_once('?').unwrap().0,
                STANDARD_NO_PAD.encode(value)
            );
            assert!(share_id(&url).is_err());
        }
    }
    #[test]
    fn eq_only_with_preserved_indices_precision_and_states() {
        let eq = json!({"enabled":true,
            "filter2":{"enabled":false,"type":"lowShelving","frequency":304.25,"gain":3.5,"qFactor":0.7071},
            "filter1":{"enabled":true,"type":"highPass","frequency":85,"gain":0,"qFactor":1.1}});
        let data = json!({"generalGain":12,"parametricEQ":eq,"smartVolume":{"enabled":true}});
        for item in [
            &eq,
            &data,
            &json!({"data":data}),
            &json!({"data":{"data":data}}),
            &json!({"data":data.to_string()}),
        ] {
            let r = parse(item).unwrap();
            assert_eq!(r.bands.len(), 2);
            assert_eq!(r.bands[0].kind, Kind::HighPass);
            assert!(!r.bands[1].enabled);
            assert_eq!(r.bands[1].freq, 304.25);
            assert_eq!(r.bands[1].q, 0.7071);
            assert_eq!(r.bands[1].gain, 3.5);
        }
        let mut bad = data.clone();
        bad["parametricEQ"]["filter1"]["type"] = json!("other");
        assert!(parse(&bad).is_err());
        bad = data.clone();
        bad["parametricEQ"]["filter1"]["frequency"] = json!(23000);
        assert!(parse(&bad).is_err());
        bad = data;
        bad["parametricEQ"]
            .as_object_mut()
            .unwrap()
            .remove("filter1");
        assert!(parse(&bad).is_err());
    }
    #[test]
    #[ignore = "opt-in public Sonar CDN read"]
    fn shared_link_live() {
        let (name, eq) = import(SAMPLE).unwrap();
        assert_eq!(eq.bands.len(), 10);
        assert!(eq.bands.iter().any(|x| !x.enabled));
        println!("Sonar CDN returned {name}, {} nodes", eq.bands.len());
    }
}
