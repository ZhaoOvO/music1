use music_model::{AppConfig, Track};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("请先在设置页配置大模型 API Key（支持 OpenAI / Gemini / DeepSeek / 本地 Ollama）")]
    NotConfigured,
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("llm error: {0}")]
    Llm(String),
}

pub type Result<T> = std::result::Result<T, AgentError>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScrapedMeta {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjRecommendation {
    pub playlist_name: String,
    pub summary: String,
    pub suggestions: Vec<DjSongQuery>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DjSongQuery {
    pub title: String,
    pub artist: String,
}

#[derive(Clone)]
pub struct AgentCopilot {
    client: Client,
}

impl Default for AgentCopilot {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentCopilot {
    pub fn new() -> Self {
        let client = music_storage::network::client()
            .timeout(Duration::from_secs(45))
            .build()
            .expect("初始化 AI 网络连接失败");
        Self { client }
    }

    pub fn is_configured(cfg: &AppConfig) -> bool {
        let base = cfg.llm_base_url.trim();
        if base.is_empty() {
            return false;
        }
        // Local Ollama does not require a non-empty API key
        base.contains("127.0.0.1") || base.contains("localhost") || !cfg.llm_api_key.trim().is_empty()
    }

    async fn chat_text(&self, cfg: &AppConfig, system: &str, user: &str) -> Result<String> {
        if !Self::is_configured(cfg) {
            return Err(AgentError::NotConfigured);
        }
        let base = cfg.llm_base_url.trim_end_matches('/');
        let model = if cfg.llm_model.trim().is_empty() {
            "gpt-4o-mini"
        } else {
            cfg.llm_model.trim()
        };

        let mut req = self
            .client
            .post(format!("{base}/chat/completions"))
            .json(&serde_json::json!({
                "model": model,
                "temperature": 0.2,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user }
                ]
            }));

        if !cfg.llm_api_key.trim().is_empty() {
            req = req.bearer_auth(cfg.llm_api_key.trim());
        }

        let mut resp: serde_json::Value = req.send().await?.error_for_status()?.json().await?;
        if let Some(err_msg) = resp.pointer("/error/message").and_then(|v| v.as_str()) {
            return Err(AgentError::Llm(err_msg.to_string()));
        }
        match resp.pointer_mut("/choices/0/message/content").map(serde_json::Value::take) {
            Some(serde_json::Value::String(content)) if !content.trim().is_empty() => Ok(content),
            _ => Err(AgentError::Llm("模型未返回有效文本".into())),
        }
    }

    async fn chat_json<T: serde::de::DeserializeOwned>(&self, cfg: &AppConfig, system: &str, user: &str) -> Result<T> {
        let text = self.chat_text(cfg, system, user).await?;
        parse_reply(&text)
    }

    /// 1. Zero-download Alist dirty filename batch scraper:
    /// Cleans `[Hi-Res] 03_Track_晴天(日版)_提取码.flac` into standard `{title, artist, album}` without reading cloud files.
    pub async fn scrape_alist_filenames(
        &self,
        cfg: &AppConfig,
        raw_paths: &[String],
    ) -> Result<Vec<ScrapedMeta>> {
        if raw_paths.is_empty() {
            return Ok(Vec::new());
        }
        let sys = "你是一个专业的音乐元数据清洗引擎。请根据用户给出的网盘音频文件路径列表，推断出准确的歌曲名(title)、歌手(artist)与专辑名(album)，去除音质标签、序号、网站水印与提取码。只输出纯 JSON 数组：[{\"path\":\"原路径\",\"title\":\"歌名\",\"artist\":\"歌手\",\"album\":\"专辑\"}]，禁止输出任何解释。";
        let user = serde_json::to_string(&raw_paths[..raw_paths.len().min(40)])?;
        self.chat_json(cfg, sys, &user).await
    }

    /// 2. Cross-language / alias semantic track matcher when deterministic matching scores low
    /// (e.g. Apple Music Japanese/Romaji/English title vs Chinese domestic catalog).
    pub async fn pick_cross_language_match(
        &self,
        cfg: &AppConfig,
        target: &Track,
        candidates: &[Track],
    ) -> Result<Option<usize>> {
        if candidates.is_empty() || !Self::is_configured(cfg) {
            return Ok(None);
        }
        let compact: Vec<serde_json::Value> = candidates
            .iter()
            .take(15)
            .enumerate()
            .map(|(idx, c)| {
                serde_json::json!({
                    "index": idx,
                    "source": c.source,
                    "title": c.title,
                    "artist": c.artist,
                    "album": c.album,
                    "duration_sec": c.duration_sec
                })
            })
            .collect();

        let sys = "你是跨语种音乐曲目对齐裁判。请判断候选列表中哪一首与目标曲目是同一录音版本（注意中日英译名对应，若目标不是 Live/伴奏，绝不能选 Live/伴奏/翻唱，且时长需接近）。只输出 JSON：{\"match_index\": 数字或null}。";
        let user = serde_json::json!({
            "target": {
                "title": target.title,
                "artist": target.artist,
                "album": target.album,
                "duration_sec": target.duration_sec
            },
            "candidates": compact
        })
        .to_string();

        #[derive(Deserialize)]
        struct Decision {
            match_index: serde_json::Value,
        }
        let result: Decision = self.chat_json(cfg, sys, &user).await?;
        Ok(result.match_index.as_u64().filter(|&i| i < compact.len() as u64).map(|i| i as usize))
    }

    /// 3. Natural-language DJ across user's Alist/local library + global streaming sources.
    pub async fn curate_playlist(
        &self,
        cfg: &AppConfig,
        prompt: &str,
        local_library_sample: &[Track],
    ) -> Result<DjRecommendation> {
        let local_hint: Vec<String> = local_library_sample
            .iter()
            .take(60)
            .map(|t| format!("{} - {}", t.artist, t.title))
            .collect();

        let sys = "你是用户的私人跨平台音乐 DJ。根据用户的自然语言听歌诉求（情绪、场景、年代、曲风）以及用户本地/Alist网盘已有的部分曲库样本，编排一份 10~15 首歌的精选歌单（优先复用契合主题的网盘已有曲目，再补齐全网契合曲目）。只输出纯 JSON：{\"playlist_name\":\"歌单标题\",\"summary\":\"一句话推荐理由\",\"suggestions\":[{\"title\":\"歌名\",\"artist\":\"歌手\"}]}。";
        let user = serde_json::json!({
            "request": prompt,
            "user_alist_and_local_sample": local_hint
        })
        .to_string();

        self.chat_json(cfg, sys, &user).await
    }

    /// 4. Script Doctor: diagnoses broken JS provider scripts when upstream API JSON changes.
    pub async fn diagnose_plugin_script(
        &self,
        cfg: &AppConfig,
        source: &str,
        script_code: &str,
        error_message: &str,
    ) -> Result<String> {
        let sys = "你是 QuickJS 音源插件诊断专家（宿主提供 host.http, host.md5, host.aes128EcbHex, host.qs 等同步 API）。请分析插件脚本报错原因并给出简明修复建议与替换代码片段。";
        let user = format!(
            "音源ID: {source}\n报错信息: {error_message}\n\n当前脚本代码:\n```js\n{script_code}\n```"
        );
        self.chat_text(cfg, sys, &user).await
    }
}

// Parse one complete, correctly shaped reply; brackets in surrounding prose are not delimiters.
fn parse_reply<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    for (start, _) in text.match_indices(['{', '[']) {
        if let Ok(value) = T::deserialize(&mut serde_json::Deserializer::from_str(&text[start..])) {
            return Ok(value);
        }
    }
    Err(AgentError::Llm("模型回复中没有符合要求的 JSON，请重试".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_ignores_text_brackets_and_preserves_nested_json() {
        let result: DjRecommendation = parse_reply(
            "说明 [提示] {标题}：\n```json\n{\"playlist_name\":\"晚安 ]\",\"summary\":\"a } b\",\"suggestions\":[{\"title\":\"晴天\",\"artist\":\"周杰伦\"}]}\n``` [结束]",
        ).unwrap();
        assert_eq!(result.suggestions[0].title, "晴天");
        assert_eq!(result.summary, "a } b");
        let songs: Vec<DjSongQuery> = parse_reply("示例 [x]：[{\"title\":\"晴天\",\"artist\":\"周杰伦\"}]。").unwrap();
        assert_eq!(songs[0].artist, "周杰伦");
        assert!(parse_reply::<DjRecommendation>("出错了 [500]").is_err());
    }
}
