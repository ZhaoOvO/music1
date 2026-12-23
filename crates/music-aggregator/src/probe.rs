use super::*;
use music_model::{Quality, StreamSource};
use music_script::ScriptError;
use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, RANGE};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Inspection {
    status: &'static str,
    pub(super) detail: String,
    quality: Option<Quality>,
}

impl Inspection {
    pub(super) fn new(status: &'static str, detail: impl Into<String>) -> Self {
        Self { status, detail: detail.into(), quality: None }
    }
}

// Keep signed URLs inside this request. Never send them to the UI or save a probe as a binding.
#[derive(Default)]
pub(super) struct Probe {
    next: usize,
    tried: Vec<String>,
    pub failure: Option<Inspection>,
}

impl Probe {
    // A successful header probe can still fail when the decoder opens the stream.
    pub(super) async fn try_urls(&mut self, client: &reqwest::Client, mut stream: StreamSource) -> Option<StreamSource> {
        loop {
            if !self.tried.contains(&stream.url) {
                match check_audio(client, &stream).await {
                    Ok(()) => {
                        self.tried.push(stream.url.clone());
                        return Some(stream);
                    }
                    Err(reason) => self.failure = Some(reason),
                }
                self.tried.push(stream.url);
            }
            stream.url = stream.backup_urls.pop()?;
        }
    }
}

impl Aggregator {
    pub async fn inspect_source(&self, track: &Track) -> Result<Inspection> {
        if web_only(track) {
            return Ok(Inspection::new("catalog", "仅在官网收听，不参与歌曲换源"));
        }
        if catalog_only(&track.source) {
            if ["preview", "has_preview"].iter().any(|key| track.extra.get(*key).is_some_and(|s| s == "1"))
                || track.extra.get("preview_url").is_some_and(|s| !s.is_empty()) {
                return Ok(Inspection::new("preview", "公开曲库仅提供试听，播放时匹配其他音源"));
            }
            return Ok(Inspection::new("catalog", "仅提供曲库，播放时匹配其他音源"));
        }
        if track.source == "local" {
            return Ok(Inspection::new("local", "播放时读取并解码本地文件"));
        }
        let cfg = self.storage.get_config()?;
        let mut probe = Probe::default();
        Ok(match self.prepare(track, &cfg, false, &mut probe).await {
            Ok(stream) => Inspection {
                status: "reachable",
                detail: if stream.cacheable { "音频可访问" } else { "音频可访问，仅在线播放" }.into(),
                quality: Some(stream.quality),
            },
            Err(reason) => reason,
        })
    }

    pub(super) async fn prepare(&self, track: &Track, cfg: &AppConfig, download: bool, probe: &mut Probe)
        -> std::result::Result<StreamSource, Inspection>
    {
        let source = track.source.as_str();
        let preferred = cfg.source_settings.get(source).and_then(|s| s.quality).unwrap_or(cfg.preferred_quality);
        let levels = playback::quality_steps(source, preferred, download && cfg.prefer_mp3);
        for quality in levels.skip(probe.next) {
            probe.next += 1;
            let mut stream = if source == "alist" {
                self.alist.resolve_alist_stream(&cfg.alist_url, &cfg.alist_token, track).await
                    .map_err(|e| match e {
                        music_alist::AlistError::Service(message) => Inspection::new("failed", message),
                        music_alist::AlistError::Http(err) => Inspection::new("failed", match err.status() {
                            Some(code) => format!("网盘取流失败：HTTP {code}"),
                            None => "网盘连接失败，请检查网络和服务地址".into(),
                        }),
                        _ => Inspection::new("failed", "直连失败，请检查网盘配置"),
                    })?
            } else {
                match tokio::time::timeout(Duration::from_secs(10), self.scripts.resolve_stream(source, track, quality)).await {
                    Ok(Ok(Some(stream))) if !stream.url.trim().is_empty() => stream,
                    Ok(Ok(_)) => continue,
                    Err(_) => return Err(Inspection::new("failed", "连接超时")),
                    Ok(Err(e)) => {
                        if matches!((source, &e),
                            ("qq", ScriptError::Provider(1000 | 104400 | 104401))
                            | ("netease", ScriptError::Provider(301))
                            | ("bilibili", ScriptError::Provider(-101)))
                        {
                            return Err(Inspection::new("denied", "平台未认可当前登录，请在「设置 → 平台授权」重新登录"));
                        }
                        let stop = matches!(e, ScriptError::Http(_) | ScriptError::Verification | ScriptError::Credentials)
                            || matches!((source, &e), ("kuwo", ScriptError::Provider(407)) | ("migu", ScriptError::Provider(440001)));
                        let reason = self.probe_error(source, e);
                        if stop { return Err(reason); }
                        probe.failure = Some(reason);
                        continue;
                    }
                }
            };
            if matches!(source, "audius" | "joox" | "jamendo" | "ccmixter") {
                stream.cacheable &= track.extra.get("downloadable").is_some_and(|v| v == "1");
            }
            if download && !stream.cacheable {
                return Err(Inspection::new("denied", "该平台仅允许在线播放"));
            }
            stream.backup_urls.reverse();
            if let Some(ready) = probe.try_urls(self.audio.http_client(), stream).await {
                return Ok(ready);
            }
        }
        Err(probe.failure.take().unwrap_or_else(|| if track.is_vip {
            Inspection::new("denied", "未返回完整音频，请确认会员权限")
        } else {
            Inspection::new("failed", "未返回可播放地址")
        }))
    }

    fn probe_error(&self, source: &str, err: ScriptError) -> Inspection {
        match err {
            ScriptError::Provider(code) if source == "qq" => {
                let hint = if self.storage.get_cookie("qq").ok().flatten().is_some() {
                    "请在「设置 → 平台授权」检查登录状态；登录有效时请确认该曲的网页播放权限"
                } else {
                    "请在「设置 → 平台授权」登录 QQ 音乐"
                };
                Inspection::new("denied", format!("未返回完整音频（{code}），{hint}"))
            }
            ScriptError::Provider(407) if source == "kuwo" => Inspection::new("denied", "当前地区不可用（407）"),
            ScriptError::Provider(440001) if source == "migu" => Inspection::new("denied", "当前地区不可用（440001）"),
            ScriptError::Provider(440003) if source == "migu" => Inspection::new("denied", "该音质需要咪咕授权（440003）"),
            ScriptError::Http(412) | ScriptError::Provider(-412) if source == "bilibili" => {
                Inspection::new("denied", "平台拒绝了播放请求（412），请稍后重试或检查平台授权")
            }
            ScriptError::Verification if source == "joox" => Inspection::new("denied", "直接播放需合作方凭据"),
            ScriptError::Http(0) => Inspection::new("failed", "连接失败"),
            ScriptError::Preview => Inspection::new("preview", "平台仅提供试听片段"),
            ScriptError::Verification | ScriptError::Credentials | ScriptError::Http(401 | 403) => Inspection::new("denied", err.to_string()),
            ScriptError::Provider(_) | ScriptError::Http(_) => Inspection::new("failed", err.to_string()),
            _ => Inspection::new("failed", "接口返回异常"),
        }
    }
}

async fn check_audio(client: &reqwest::Client, stream: &StreamSource) -> std::result::Result<(), Inspection> {
    let request = || {
        let mut req = client.get(&stream.url).timeout(Duration::from_secs(5));
        for (k, v) in &stream.headers { req = req.header(k, v); }
        req
    };
    let network = |_: reqwest::Error| Inspection::new("failed", "音频地址连接失败");
    let mut response = request().header(RANGE, "bytes=0-1023").send().await.map_err(network)?;
    // Some object stores reject Range but serve an ordinary GET. Drop the body after its first chunk.
    if matches!(response.status().as_u16(), 400 | 405 | 416) {
        response = request().send().await.map_err(network)?;
    }
    let code = response.status().as_u16();
    if !matches!(code, 200 | 206) {
        return Err(Inspection::new(if matches!(code, 401 | 403) { "denied" } else { "failed" }, format!("音频地址返回 HTTP {code}")));
    }
    let headers = response.headers();
    let length = if code == 206 {
        headers.get(CONTENT_RANGE).and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit_once('/')).and_then(|(_, total)| total.parse().ok())
    } else { response.content_length() };
    let kind = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if kind.starts_with("text/") || kind.contains("json") || kind.contains("xml") || length.is_some_and(|n| n < 32 * 1024) {
        return Err(Inspection::new("failed", "返回内容不是完整音频"));
    }
    let bytes = response.chunk().await.map_err(network)?.ok_or_else(|| Inspection::new("failed", "音频内容为空"))?;
    if stream.aes_key_hex.is_none() && matches!(bytes.trim_ascii_start().first(), Some(b'<' | b'{' | b'[')) {
        return Err(Inspection::new("failed", "音频地址返回了网页或错误信息"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[test]
    fn range_probe_forwards_headers_and_rejects_denials_and_disguised_pages() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/media", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for (code, body) in [(206, "ID3"), (200, " <html>"), (403, "denied")] {
                let (mut socket, _) = listener.accept().unwrap();
                let mut buf = [0; 2048];
                let size = socket.read(&mut buf).unwrap();
                let request = String::from_utf8_lossy(&buf[..size]).to_lowercase();
                assert!(request.contains("range: bytes=0-1023") && request.contains("referer: https://example.org/"));
                write!(socket, "HTTP/1.1 {code} Media\r\nContent-Range: bytes 0-2/500000\r\nConnection: close\r\n\r\n{body}").unwrap();
            }
        });
        let audio: StreamSource = serde_json::from_value(serde_json::json!({
            "url":url, "headers":{"Referer":"https://example.org/"}, "resolved_from":"test"
        })).unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            check_audio(&client, &audio).await.unwrap();
            assert_eq!(check_audio(&client, &audio).await.unwrap_err().status, "failed");
            assert_eq!(check_audio(&client, &audio).await.unwrap_err().status, "denied");
        });
        server.join().unwrap();
    }
}
