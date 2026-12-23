use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyInit, KeyIvInit};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use music_model::{
    LyricBundle, Playlist, QrLoginPoll, QrLoginSession, Quality, StreamSource, TopList, Track,
};
use music_storage::Storage;
use reqwest::{redirect::Policy, Client, Url};
use rquickjs::{Context, Function, Runtime};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::Sha256;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug, thiserror::Error)]
pub enum ScriptError {
    #[error("plugin '{0}' not found")]
    NotFound(String),
    #[error("js engine error: {0}")]
    Js(String),
    #[error("{0}")]
    User(String),
    #[error("平台未提供音频（{0}）")]
    Provider(i32),
    #[error("平台仅提供试听片段")]
    Preview,
    #[error("平台要求验证，请在官网完成验证后重试或检查平台授权")]
    Verification,
    #[error("无法读取或保存登录凭据，请重新授权或检查系统凭据管理器")]
    Credentials,
    #[error("平台请求失败（HTTP {0}）")]
    Http(u16),
    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("task join error: {0}")]
    Join(String),
}

pub type Result<T> = std::result::Result<T, ScriptError>;

const PUBLIC_CATALOG: &str = include_str!("../../../plugins/catalogs.js");
// Only exact copies of a previously bundled script are eligible for automatic updates.
const BUILTIN_PLUGINS: &[(&str, &str, &[&str])] = &[
    ("kugou", include_str!("../../../plugins/kugou.js"), &["ffe9a0ca5e46679c0f56d23fc1f1724fd555c62d95e5d573fee4d89dbefc0c96"]),
    ("migu", include_str!("../../../plugins/migu.js"), &[]),
    ("qianqian", include_str!("../../../plugins/qianqian.js"), &["2dec8ce164ffa4100092a7fb0adc311c1d70281f468fa7b35a55917e4933dd55"]),
    ("fivesing", include_str!("../../../plugins/fivesing.js"), &["085677ef9b6d6a61f8ae6c1159668cf2d72e94fccc0725fa78e32e7280319579"]),
    ("joox", include_str!("../../../plugins/joox.js"), &[]),
    ("jamendo", include_str!("../../../plugins/jamendo.js"), &[]),
    ("spotify", include_str!("../../../plugins/spotify.js"), &[]),
    ("deezer", include_str!("../../../plugins/deezer.js"), &[]),
    ("audius", include_str!("../../../plugins/audius.js"), &[]),
    ("ccmixter", include_str!("../../../plugins/ccmixter.js"), &[]),
    ("streetvoice", include_str!("../../../plugins/streetvoice.js"), &[]),
    ("moov", include_str!("../../../plugins/moov.js"), &[]),
    ("bodian", include_str!("../../../plugins/bodian.js"), &[]),
    ("jiosaavn", include_str!("../../../plugins/jiosaavn.js"), &[]),
    ("suno", include_str!("../../../plugins/suno.js"), &[]),
    ("tidal", include_str!("../../../plugins/tidal.js"), &[]),
    ("qobuz", include_str!("../../../plugins/qobuz.js"), &[]),
    ("soundcloud", include_str!("../../../plugins/soundcloud.js"), &[]),
    ("youtube", include_str!("../../../plugins/youtube.js"), &[]),
    ("fma", include_str!("../../../plugins/fma.js"), &[]),
    ("opengameart", include_str!("../../../plugins/opengameart.js"), &[]),
    ("wikimedia", include_str!("../../../plugins/wikimedia.js"), &[]),
    ("ximalaya", include_str!("../../../plugins/ximalaya.js"), &[]),
    ("itunes", include_str!("../../../plugins/itunes.js"), &[]),
    ("lizhi", include_str!("../../../plugins/lizhi.js"), &[]),
    ("qingting", include_str!("../../../plugins/qingting.js"), &[]),
    ("lrts", include_str!("../../../plugins/lrts.js"), &[]),
    ("gdstudio", include_str!("../../../plugins/gdstudio.js"), &[]),
    ("myfreemp3", PUBLIC_CATALOG, &[]),
    ("buguyy", PUBLIC_CATALOG, &[]),
    ("xiageba", PUBLIC_CATALOG, &[]),
    ("yinyueku", PUBLIC_CATALOG, &[]),
    ("htqyy", PUBLIC_CATALOG, &[]),
    ("fangpi", PUBLIC_CATALOG, &[]),
    ("gequbao", PUBLIC_CATALOG, &[]),
    ("gequke", PUBLIC_CATALOG, &[]),
    ("gequhai", PUBLIC_CATALOG, &[]),
    ("fivesong", PUBLIC_CATALOG, &[]),
    ("heishan", PUBLIC_CATALOG, &[]),
    ("sgogo", PUBLIC_CATALOG, &[]),
    ("xmfwav", PUBLIC_CATALOG, &[]),
    ("kkws", PUBLIC_CATALOG, &[]),
    ("yinyuedao", PUBLIC_CATALOG, &[]),
    ("leedodo", PUBLIC_CATALOG, &[]),
    (
        "apple",
        include_str!("../../../plugins/apple.js"),
        &["6366f4bc9ea9d73d27d26f56001ac68fe875ed9cac2db24b85a07820faec1092"],
    ),
    (
        "netease",
        include_str!("../../../plugins/netease.js"),
        &["1dd015c5dc8f9353c31908b119310a362be7e36be79dd8e9216354074853bee9",
          "3949c1bedbb80f17b0d3b773ee6f19b4ecccdd024957c5364f973fd4ed52e18a",
          "d93f18128027e67c91bed336f63245039bae8bba56e701217f094d2e5d8b5287",
          "0b04c35c2f109b3f984942ce87e0140f1f65c46eb12ed06ca101604afb025d92"],
    ),
    (
        "qq",
        include_str!("../../../plugins/qq.js"),
        &[
            "5baa9e412f04e3305cebfe5544e53d613ca07bd52cd78237382d525bb198a101",
            "b2631a45680b5174533d9ca6fe9f67c76598231678521c1aec1e9bd962166edd",
            "944cc9f23cc22df694a64323d1da71071c0e4833a514739ee49d731e5264dffa",
            "ba5e6a700afe0a991ec8cdc99d18e7f7c0ffe572078e6f2a335083ca121b17f0",
            "a9c4f6b2873b88b53d565b5459ba08a54f2d9aa6382d25eb383be240ba5f979e",
        ],
    ),
    (
        "bilibili",
        include_str!("../../../plugins/bilibili.js"),
        &["868a36b4e7d0c41f8f9e64dd6932a2eab98bdc201fb109a76fd716a448a7a2ee",
          "ae38ceb6c2d0ae87b0cb8c9a5e2629fa2215c63dac4e11effc088b0352023a34",
          "b96091941e0b60c8870662f4056a1321d2673eb4b4c8c892af39930a9ebb348f",
          "7806af76e82b26c985067ccdf160e742b379d919fdf1374cbb8f28b4a112b086"],
    ),
    (
        "kuwo",
        include_str!("../../../plugins/kuwo.js"),
        &["133118bffc6fbfa6d5eaa6c1d7f21cc9acb19796f5f0c3f310831feb1842a6dc",
          "49ef20b44bc535bbf57915a7a88c2bc49ef9247d7be6deda64796f75c2b44930"],
    ),
    (
        "qishui",
        include_str!("../../../plugins/qishui.js"),
        &["81bf86c1658201c02420d3a2ec0727b4640ff20d4bd3df4ef44579bfaa5e7014",
          "21edcd2ab47a1d8ba465b36f84fd55b7f10bb1bca4f91bfda99d87a18b70cc8b"],
    ),
];

fn install_builtin(path: &Path, code: &str, previous_hashes: &[&str]) -> std::io::Result<()> {
    if path.is_symlink() {
        return Ok(());
    }
    match std::fs::read(path) {
        Ok(old) => {
            if old == code.as_bytes() || !previous_hashes.contains(&hex::encode(Sha256::digest(&old)).as_str()) {
                return Ok(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::write(path, code)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginMeta {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub supports_qr_login: bool,
    #[serde(default)]
    pub supports_toplists: bool,
}

#[derive(Deserialize)]
struct HostHttpReq {
    url: String,
    #[serde(default = "default_get")]
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    timeout_ms: Option<u64>,
    #[serde(default)]
    anonymous: bool,
    #[serde(default = "default_true")]
    follow_redirects: bool,
}

fn default_get() -> String {
    "GET".to_string()
}
fn default_true() -> bool {
    true
}

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const PLUGIN_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Default, Serialize)]
struct HostHttpResp {
    status: u16,
    headers: HashMap<String, String>,
    set_cookie: String,
    body: String,
    final_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct HttpCall {
    request: reqwest::RequestBuilder,
    reply: oneshot::Sender<std::result::Result<HostHttpResp, String>>,
    base64: bool,
}

fn cookie_allowed(source: &str, url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            (source, url.host_str().unwrap_or_default()),
            ("qq", "u.y.qq.com" | "c.y.qq.com")
                | ("netease", "music.163.com" | "interface3.music.163.com")
                | ("bilibili", "api.bilibili.com" | "passport.bilibili.com")
                | ("kuwo", "search.kuwo.cn" | "mobi.kuwo.cn" | "antiserver.kuwo.cn" | "m.kuwo.cn")
                | ("qishui", "www.qishui.com" | "api.qishui.com")
                | ("lrts", "www.lanrentingshu.com")
        )
}

const BOOTSTRAP_SHIM: &str = r#"
globalThis.host = {
  source: __host_source,
  http(opts) {
    const response = JSON.parse(__host_http(JSON.stringify(opts || {})));
    host.httpStatus = response.status;
    return response;
  },
  previewOnly() {
    this.preview = true;
    return null;
  },
  unavailable(code) {
    if (Number.isInteger(Number(code))) this.providerCode = Number(code);
    return null;
  },
  httpBytesBase64(opts) {
    const raw = __host_http_b64(JSON.stringify(opts || {}));
    return JSON.parse(raw);
  },
  cookie() {
    return __host_cookie();
  },
  isPreview(item) {
    if (!item) return false;
    // A preview privilege or a VIP flag does not imply the returned URL is a preview.
    if (item.freeTrialInfo) return true;
    return [item.is_preview, item.isPreview, item.preview, item.is_trial, item.isTrial,
            item.is_try, item.isTry, item.is_try_play, item.isTryPlay, item.is_try_listen, item.isTryListen]
      .some(v => v === true || v === 1 || v === "1" || v === "true");
  },
  kbps(rate) {
    const value = parseInt(rate, 10);
    return value >= 10000 ? value / 1000 : value;
  },
  md5(s) {
    return __host_md5(String(s ?? ""));
  },
  sha256(s) {
    return __host_sha256(String(s ?? ""));
  },
  hmacSha256(key, msg) {
    return __host_hmac_sha256(String(key ?? ""), String(msg ?? ""));
  },
  aes128EcbHex(key, plain) {
    return __host_aes128_ecb_hex(String(key ?? ""), String(plain ?? ""));
  },
  aes128CbcBase64(key, iv, plain) {
    return __host_aes128_cbc_b64(String(key ?? ""), String(iv ?? ""), String(plain ?? ""));
  },
  base64Encode(s) {
    return __host_b64_enc(String(s ?? ""));
  },
  base64Decode(s) {
    return __host_b64_dec(String(s ?? ""));
  },
  qs(obj) {
    return Object.entries(obj || {})
      .filter(([, v]) => v !== undefined && v !== null)
      .map(([k, v]) => encodeURIComponent(k) + "=" + encodeURIComponent(String(v)))
      .join("&");
  }
};
"#;

#[derive(Clone)]
pub struct ScriptHost {
    plugins_dir: PathBuf,
    storage: Arc<Storage>,
    client: Client,
    no_redirect_client: Client,
}

impl ScriptHost {
    pub fn new(plugins_dir: impl AsRef<Path>, storage: Arc<Storage>) -> Result<Self> {
        let dir = plugins_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        for (id, code, previous_hashes) in BUILTIN_PLUGINS {
            install_builtin(&dir.join(format!("{id}.js")), code, previous_hashes)?;
        }

        let builder = || {
            music_storage::network::client()
                .timeout(PLUGIN_TIMEOUT)
                .connect_timeout(Duration::from_secs(5))
        };
        let client = builder()
            .build()
            .map_err(|e| ScriptError::Js(e.to_string()))?;

        let no_redirect_client = builder()
            .redirect(Policy::none())
            .build()
            .map_err(|e| ScriptError::Js(e.to_string()))?;

        Ok(Self {
            plugins_dir: dir,
            storage,
            client,
            no_redirect_client,
        })
    }

    /// Resets a single built-in plugin script (or all) back to the bundled version.
    pub fn reset_builtin_plugins(&self) -> Result<()> {
        for (id, code, _) in BUILTIN_PLUGINS {
            std::fs::write(self.plugins_dir.join(format!("{id}.js")), code)?;
        }
        Ok(())
    }

    pub fn list_plugin_ids(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        for entry in std::fs::read_dir(&self.plugins_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some("js") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    ids.push(stem.to_string());
                }
            }
        }
        ids.sort();
        Ok(ids)
    }

    pub fn read_plugin_code(&self, source: &str) -> Result<String> {
        let safe: String = source
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let path = self.plugins_dir.join(format!("{safe}.js"));
        if path.exists() {
            return Ok(std::fs::read_to_string(path)?);
        }
        if let Some((_, code, _)) = BUILTIN_PLUGINS.iter().find(|(id, _, _)| *id == safe) {
            return Ok((*code).to_string());
        }
        Err(ScriptError::NotFound(source.to_string()))
    }

    pub fn save_plugin_code(&self, source: &str, code: &str) -> Result<()> {
        let safe: String = source
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        if safe.is_empty() {
            return Err(ScriptError::NotFound(source.to_string()));
        }
        std::fs::write(self.plugins_dir.join(format!("{safe}.js")), code)?;
        Ok(())
    }

    async fn call_plugin<T: DeserializeOwned>(
        &self,
        source: &str,
        method: &str,
        args: serde_json::Value,
    ) -> Result<T> {
        let deadline = Instant::now() + PLUGIN_TIMEOUT;
        let host = self.clone();
        let src = source.to_string();
        let m = method.to_string();
        // Dropping this future cancels the in-flight HTTP read and wakes the blocking JS callback.
        let (http, mut requests) = mpsc::unbounded_channel::<HttpCall>();
        let worker = tokio::task::spawn_blocking(move || host.run_plugin(&src, &m, args, deadline, http));
        while let Some(call) = requests.recv().await {
            let result = execute_host_http(call.request, call.base64, deadline).await;
            let _ = call.reply.send(result);
        }
        let json = worker.await.map_err(|e| ScriptError::Join(e.to_string()))??;
        Ok(serde_json::from_str(&json)?)
    }

    pub fn call_plugin_sync<T: DeserializeOwned>(
        &self,
        source: &str,
        method: &str,
        args: serde_json::Value,
    ) -> Result<T> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(self.call_plugin(source, method, args))
    }

    fn run_plugin(
        &self,
        source: &str,
        method: &str,
        args: serde_json::Value,
        deadline: Instant,
        http: mpsc::UnboundedSender<HttpCall>,
    ) -> Result<String> {
        let cancelled = || http.is_closed() || Instant::now() >= deadline;
        if cancelled() {
            return Err(ScriptError::Js("插件执行超时或已取消".into()));
        }
        let script = self.read_plugin_code(source)?;
        let builtin = BUILTIN_PLUGINS.iter().any(|&(id, code, _)| source == id && script == code);
        let stored_cookie = self.storage.get_cookie(source)
            .map_err(|_| ScriptError::Credentials)?.unwrap_or_default();

        let rt = Runtime::new().map_err(|e| ScriptError::Js(e.to_string()))?;
        rt.set_memory_limit(32 * 1024 * 1024);
        rt.set_max_stack_size(256 * 1024);
        let caller = http.clone();
        rt.set_interrupt_handler(Some(Box::new(move || caller.is_closed() || Instant::now() >= deadline)));
        let ctx = Context::full(&rt).map_err(|e| ScriptError::Js(e.to_string()))?;

        let result = ctx.with(|ctx| -> Result<String> {
            let globals = ctx.globals();
            globals.set("__host_source", source).map_err(|e| ScriptError::Js(e.to_string()))?;
            // Raw tokens can be embedded in arbitrary data. Never expose them to edited JS.
            let cookie_for_http = if builtin { stored_cookie.clone() } else { String::new() };

            globals
                .set(
                    "__host_cookie",
                    Function::new(ctx.clone(), move || cookie_for_http.clone())
                        .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            for (name, base64) in [("__host_http", false), ("__host_http_b64", true)] {
                let client = self.client.clone();
                let no_redir = self.no_redirect_client.clone();
                let source = source.to_owned();
                let cookie = stored_cookie.clone();
                let http = http.clone();
                let request = move |raw: String| -> String {
                    let response = prepare_request(&client, &no_redir, &source, &cookie, &raw)
                        .and_then(|request| {
                            let (reply, result) = oneshot::channel();
                            http.send(HttpCall { request, reply, base64 }).map_err(|_| "cancelled")?;
                            result.blocking_recv().map_err(|_| "cancelled")?
                        })
                        .unwrap_or_else(|error| HostHttpResp { error: Some(error), ..Default::default() });
                    serde_json::to_string(&response).unwrap_or_else(|_| "{}".to_string())
                };
                globals.set(name, Function::new(ctx.clone(), request).map_err(|e| ScriptError::Js(e.to_string()))?)
                    .map_err(|e| ScriptError::Js(e.to_string()))?;
            }

            globals
                .set(
                    "__host_md5",
                    Function::new(ctx.clone(), |s: String| -> String {
                        let mut hasher = Md5::new();
                        hasher.update(s.as_bytes());
                        hex::encode(hasher.finalize())
                    })
                    .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            globals
                .set(
                    "__host_sha256",
                    Function::new(ctx.clone(), |s: String| -> String {
                        let mut hasher = Sha256::new();
                        hasher.update(s.as_bytes());
                        hex::encode(hasher.finalize())
                    })
                    .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            globals
                .set(
                    "__host_hmac_sha256",
                    Function::new(ctx.clone(), |key: String, msg: String| -> String {
                        type HmacSha256 = Hmac<Sha256>;
                        let Ok(mut mac) = <HmacSha256 as Mac>::new_from_slice(key.as_bytes())
                        else {
                            return String::new();
                        };
                        mac.update(msg.as_bytes());
                        hex::encode(mac.finalize().into_bytes())
                    })
                    .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            globals
                .set(
                    "__host_aes128_ecb_hex",
                    Function::new(ctx.clone(), |key: String, plain: String| -> String {
                        type Aes128EcbEnc = ecb::Encryptor<aes::Aes128>;
                        let mut key_bytes = [0u8; 16];
                        let src = key.as_bytes();
                        let n = src.len().min(16);
                        key_bytes[..n].copy_from_slice(&src[..n]);
                        let enc = Aes128EcbEnc::new(&key_bytes.into());
                        let out = enc.encrypt_padded_vec_mut::<Pkcs7>(plain.as_bytes());
                        hex::encode_upper(out)
                    })
                    .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            globals
                .set(
                    "__host_aes128_cbc_b64",
                    Function::new(
                        ctx.clone(),
                        |key: String, iv: String, plain: String| -> String {
                            type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
                            let mut key_bytes = [0u8; 16];
                            let mut iv_bytes = [0u8; 16];
                            let ks = key.as_bytes();
                            let is = iv.as_bytes();
                            key_bytes[..ks.len().min(16)].copy_from_slice(&ks[..ks.len().min(16)]);
                            iv_bytes[..is.len().min(16)].copy_from_slice(&is[..is.len().min(16)]);
                            let enc = Aes128CbcEnc::new(&key_bytes.into(), &iv_bytes.into());
                            let out = enc.encrypt_padded_vec_mut::<Pkcs7>(plain.as_bytes());
                            B64.encode(out)
                        },
                    )
                    .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            globals
                .set(
                    "__host_b64_enc",
                    Function::new(ctx.clone(), |s: String| -> String { B64.encode(s.as_bytes()) })
                        .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            globals
                .set(
                    "__host_b64_dec",
                    Function::new(ctx.clone(), |s: String| -> String {
                        B64.decode(s.trim())
                            .ok()
                            .and_then(|b| String::from_utf8(b).ok())
                            .unwrap_or_default()
                    })
                    .map_err(|e| ScriptError::Js(e.to_string()))?,
                )
                .map_err(|e| ScriptError::Js(e.to_string()))?;

            ctx.eval::<(), _>(BOOTSTRAP_SHIM)
                .map_err(|e| ScriptError::Js(format!("bootstrap error: {e}")))?;
            ctx.eval::<(), _>(script.as_str())
                .map_err(|e| ScriptError::Js(format!("plugin {source} load error: {e}")))?;

            let args_json = serde_json::to_string(&args)?;
            globals
                .set("__invoke_args", args_json)
                .map_err(|e| ScriptError::Js(e.to_string()))?;
            globals.set("__invoke_method", method).map_err(|e| ScriptError::Js(e.to_string()))?;
            let call_expr = r#"(function() {
                const p = globalThis.plugin;
                if (!p) throw new Error("globalThis.plugin is undefined");
                if (__invoke_method === "__meta") return JSON.stringify(p.meta || {});
                const fn = p[__invoke_method];
                if (typeof fn !== "function") throw new Error("method not supported by plugin");
                const parsed = JSON.parse(__invoke_args);
                const res = fn.apply(p, Array.isArray(parsed) ? parsed : [parsed]);
                if (__invoke_method === "getStream" && host.isPreview(res)) return JSON.stringify(host.previewOnly());
                return JSON.stringify(res ?? null);
            })()"#;
            let json = ctx.eval::<String, _>(call_expr).map_err(|e| {
                if builtin && e.is_exception() && matches!(method, "getPlaylistDetail" | "getTopLists" | "search") {
                    let message = ctx.catch().as_exception().and_then(|ex| ex.message());
                    if let Some(hint) = message.as_deref().and_then(|s| s.strip_prefix("[用户提示]")) {
                        return ScriptError::User(hint.to_owned());
                    }
                }
                ScriptError::Js(format!("plugin {source}.{method} error: {e}"))
            })?;
            if (method == "getStream" && json == "null") || (method == "search" && json == "[]") {
                if let Ok(status @ (0 | 300..=599)) = ctx.eval::<u16, _>("host.httpStatus") {
                    return Err(ScriptError::Http(status));
                }
                if ctx.eval::<bool, _>("host.verificationRequired === true").unwrap_or(false) {
                    return Err(ScriptError::Verification);
                }
                if ctx.eval::<bool, _>("host.preview === true").unwrap_or(false) {
                    return Err(ScriptError::Preview);
                }
                if let Ok(code) = ctx.eval::<i32, _>("host.providerCode") {
                    return Err(ScriptError::Provider(code));
                }
            }
            Ok(json)
        });
        if cancelled() {
            return Err(ScriptError::Js("插件执行超时或已取消".into()));
        }
        result
    }

    pub async fn plugin_meta(&self, source: &str) -> Result<PluginMeta> {
        self.call_plugin(source, "__meta", serde_json::json!([])).await
    }

    pub async fn search(&self, source: &str, query: &str, limit: usize) -> Result<Vec<Track>> {
        self.call_plugin(source, "search", serde_json::json!([query, limit]))
            .await
    }

    // Unknown includes network failures, verification challenges and older custom plugins.
    pub async fn check_login(&self, source: &str) -> Option<bool> {
        if !matches!(source, "qq" | "netease" | "bilibili") {
            return None;
        }
        self.call_plugin::<Option<bool>>(source, "checkLogin", serde_json::json!([])).await.ok().flatten()
    }

    pub async fn resolve_stream(
        &self,
        source: &str,
        track: &Track,
        quality: Quality,
    ) -> Result<Option<StreamSource>> {
        self.call_plugin(
            source,
            "getStream",
            serde_json::json!([track, quality.as_str()]),
        )
        .await
    }

    pub async fn get_lyric(&self, source: &str, track: &Track) -> Result<LyricBundle> {
        self.call_plugin(source, "getLyric", serde_json::json!([track]))
            .await
    }

    pub async fn get_toplists(&self, source: &str) -> Result<Vec<TopList>> {
        self.call_plugin(source, "getTopLists", serde_json::json!([]))
            .await
    }

    pub async fn get_playlist_detail(&self, source: &str, id_or_url: &str) -> Result<Playlist> {
        self.call_plugin(source, "getPlaylistDetail", serde_json::json!([id_or_url]))
            .await
    }

    pub async fn qr_login_create(
        &self,
        source: &str,
        channel: Option<&str>,
    ) -> Result<QrLoginSession> {
        self.call_plugin(
            source,
            "qrLoginCreate",
            serde_json::json!([channel.unwrap_or("default")]),
        )
        .await
    }

    pub async fn qr_login_poll(&self, source: &str, key: &str) -> Result<QrLoginPoll> {
        let poll: QrLoginPoll = self
            .call_plugin(source, "qrLoginPoll", serde_json::json!([key]))
            .await?;
        if let QrLoginPoll::Authorized { ref cookie, .. } = poll {
            self.storage.save_cookie(source, cookie).map_err(|_| ScriptError::Credentials)?;
        }
        Ok(poll)
    }
}

fn prepare_request(
    client: &Client,
    no_redir: &Client,
    source: &str,
    stored_cookie: &str,
    req_raw: &str,
) -> std::result::Result<reqwest::RequestBuilder, String> {
    let req: HostHttpReq = serde_json::from_str(req_raw).map_err(|e| e.to_string())?;
    let url = Url::parse(&req.url).map_err(|e| e.to_string())?;
    let allowed = cookie_allowed(source, &url);
    let has_cookie = req.headers.keys().any(|k| k.eq_ignore_ascii_case("cookie"));
    let inject = allowed && !req.anonymous && !has_cookie && !stored_cookie.is_empty();
    // Never let a redirect resend cookies, authorization or a signed request body.
    let sensitive = inject || has_cookie || req.headers.keys().any(|k| k.eq_ignore_ascii_case("authorization"));
    let active_client = if req.follow_redirects && !sensitive { client } else { no_redir };
    let method = req.method.to_ascii_uppercase().parse().unwrap_or(reqwest::Method::GET);
    let mut builder = active_client.request(method, url);
    if let Some(ms) = req.timeout_ms {
        builder = builder.timeout(Duration::from_millis(ms).min(PLUGIN_TIMEOUT));
    }
    let mut has_ua = false;
    for (k, v) in req.headers {
        if k.eq_ignore_ascii_case("host") || (k.eq_ignore_ascii_case("cookie") && !allowed) {
            continue;
        }
        has_ua |= k.eq_ignore_ascii_case("user-agent");
        builder = builder.header(k, v);
    }
    if !has_ua {
        builder = builder.header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        );
    }
    if inject {
        builder = builder.header("Cookie", stored_cookie);
    }
    if let Some(body) = req.body {
        builder = builder.body(body);
    }
    Ok(builder)
}

async fn execute_host_http(
    request: reqwest::RequestBuilder,
    body_as_base64: bool,
    deadline: Instant,
) -> std::result::Result<HostHttpResp, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("plugin timeout".into());
    }
    let (client, request) = request.build_split();
    let mut request = request.map_err(|e| e.to_string())?;
    let timeout = request.timeout().copied().unwrap_or(PLUGIN_TIMEOUT).min(remaining);
    *request.timeout_mut() = Some(timeout);
    let mut resp = client.execute(request).await.map_err(|e| e.without_url().to_string())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        if chunk.len() > MAX_BODY_BYTES - bytes.len() {
            return Err("response exceeds 8 MiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = if body_as_base64 {
        B64.encode(bytes)
    } else {
        String::from_utf8(bytes).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    };
    let mut headers = HashMap::new();
    let mut cookies = Vec::new();
    for (name, val) in resp.headers() {
        if let Ok(s) = val.to_str() {
            if name == reqwest::header::SET_COOKIE {
                if let Some(pair) = s.split(';').next() {
                    cookies.push(pair.trim());
                }
            } else {
                headers.insert(name.to_string(), s.to_string());
            }
        }
    }
    Ok(HostHttpResp {
        status: resp.status().as_u16(),
        headers,
        set_cookie: cookies.join("; "),
        body,
        final_url: resp.url().to_string(),
        error: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_cookies_require_the_real_source_and_official_https_origin() {
        let client = Client::builder().no_proxy().build().unwrap();
        let cookie = |source: &str, req: serde_json::Value| {
            let request = prepare_request(&client, &client, source, "session=test", &req.to_string())
                .unwrap().build().unwrap();
            request.headers().get("cookie").map(|v| v.to_str().unwrap().to_owned())
        };
        for (source, url) in [
            ("qq", "https://u.y.qq.com/"),
            ("netease", "https://music.163.com/"),
            ("bilibili", "https://api.bilibili.com/"),
            ("kuwo", "https://mobi.kuwo.cn/"),
            ("qishui", "https://www.qishui.com/"),
        ] {
            assert_eq!(cookie(source, serde_json::json!({ "url": url })).as_deref(), Some("session=test"));
            assert_eq!(cookie(source, serde_json::json!({ "url": url, "anonymous": true })), None);
        }
        for (source, url) in [
            ("qq", "http://u.y.qq.com/"),
            ("qq", "https://u.y.qq.com.example.org/"),
            ("qq", "https://u.y.qq.com@example.org/"),
            ("qq", "https://u.y.qq.com:444/"),
            ("qq", "https://api.bilibili.com/"),
            ("edited", "https://u.y.qq.com/"),
            ("spotify", "https://api.spotify.com/"),
        ] {
            assert_eq!(cookie(source, serde_json::json!({ "url": url, "source": "qq" })), None);
            assert_eq!(cookie(source, serde_json::json!({ "url": url, "headers": { "cOOKIE": "session=explicit" } })), None);
        }
        let lrts = serde_json::json!({
            "url": "https://www.lanrentingshu.com/", "anonymous": true, "headers": {"Cookie": "session=explicit"}
        });
        assert_eq!(cookie("lrts", lrts).as_deref(), Some("session=explicit"));
    }

    #[test]
    fn sandbox_edited_scripts_cannot_read_credentials_or_publish_exception_text() {
        let dir = std::env::temp_dir().join(format!("music1-edited-{}", std::process::id()));
        let store = Arc::new(Storage::open_in_memory().unwrap());
        store.save_cookie("netease", "MUSIC_U=test").unwrap();
        let host = ScriptHost::new(&dir, store).unwrap();
        for method in ["getPlaylistDetail", "search"] {
            let error = host.call_plugin_sync::<serde_json::Value>(
                "netease", method, serde_json::json!(["https://example.invalid/"]),
            ).unwrap_err();
            assert!(matches!(error, ScriptError::User(msg) if msg == "不支持此链接，请检查平台和链接类型"));
        }
        host.save_plugin_code("netease", r#"
            globalThis.plugin = {
                read() { return [host.cookie(), __host_cookie()]; },
                search() { throw new Error("[用户提示]private"); }
            };
        "#).unwrap();
        let credentials: Vec<String> = host.call_plugin_sync("netease", "read", serde_json::json!([])).unwrap();
        assert_eq!(credentials, ["", ""]);
        let error = host.call_plugin_sync::<Vec<Track>>("netease", "search", serde_json::json!([])).unwrap_err();
        assert!(!error.to_string().contains("private"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sandbox_interrupts_loops_and_cancels_waiting_requests() {
        let dir = std::env::temp_dir().join(format!("music1-interrupt-{}", std::process::id()));
        let host = ScriptHost::new(&dir, Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        host.save_plugin_code("demo", r#"
            globalThis.plugin = {
                spin() { for (;;) {} },
                wait() { host.http({url:"https://example.invalid/"}); for (;;) {} }
            };
        "#).unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let deadline = Instant::now() + Duration::from_millis(25);
        let error = host.run_plugin("demo", "spin", serde_json::json!([]), deadline, tx).unwrap_err();
        assert!(error.to_string().contains("超时"));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let deadline = Instant::now() + Duration::from_secs(2);
        let worker = std::thread::spawn(move || host.run_plugin("demo", "wait", serde_json::json!([]), deadline, tx));
        let pending = rx.blocking_recv().unwrap();
        drop(rx);
        drop(pending);
        let error = worker.join().unwrap().unwrap_err();
        assert!(error.to_string().contains("已取消"));
        assert!(Instant::now() < deadline);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sandbox_caps_unannounced_text_and_binary_responses_and_stops_cookie_redirects() {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let server = std::thread::spawn(move || {
            for redirect in [true, false, false] {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() { break; }
                }
                if redirect {
                    stream.write_all(b"HTTP/1.1 307 Temporary Redirect\r\nLocation: /next\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").unwrap();
                    std::io::copy(&mut std::io::repeat(b'x').take(MAX_BODY_BYTES as u64 + 1), &mut stream).unwrap();
                }
            }
        });
        let dir = std::env::temp_dir().join(format!("music1-body-{}", std::process::id()));
        let mut host = ScriptHost::new(&dir, Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        host.client = Client::builder().no_proxy().build().unwrap();
        let builder = prepare_request(&host.client, &host.no_redirect_client, "qq", "session=test",
            r#"{"url":"https://u.y.qq.com/"}"#).unwrap();
        // Exercise the selected redirect policy on loopback, without contacting a real provider.
        let (client, request) = builder.build_split();
        let mut request = request.unwrap();
        *request.url_mut() = url.clone();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let response = runtime.block_on(async { client.execute(request).await }).unwrap();
        assert_eq!(response.status(), 307);
        host.save_plugin_code("demo", r#"
            globalThis.plugin = { read(url) {
                return [host.http({url}), host.httpBytesBase64({url})].map(r => [r.status, r.body, r.error]);
            }};
        "#).unwrap();
        let result: Vec<(u16, String, String)> = host.call_plugin_sync("demo", "read", serde_json::json!([url.as_str()])).unwrap();
        for (status, body, error) in result {
            assert_eq!(status, 0);
            assert!(body.is_empty());
            assert!(error.contains("8 MiB"));
        }
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn sandbox_limits_paginated_searches_to_three_pages() {
        let tracks: Vec<Track> = fixture("qianqian", r#"
            respond('window.__NUXT__=(function(a){return {data:[{songsData:{typeTrack:[{TSID:a,title:"Rain",artist:[]}],haveMore:1}}]}}("T1"));</script>');
            return plugin.search("Rain", 20);
        "#);
        assert_eq!(tracks.len(), 3);
        let tracks: Vec<Track> = fixture("fivesing", r#"
            respond({list:[{typeEname:"yc",songId:1,songName:"Rain",status:1}],pageInfo:{totalPages:100}});
            return plugin.search("Rain", 20);
        "#);
        assert_eq!(tracks.len(), 3);
    }

    #[test]
    fn distinguishes_platform_denial_from_empty_results() {
        let dir = std::env::temp_dir().join(format!("music1-denial-{}", std::process::id()));
        let host = ScriptHost::new(&dir, Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        host.save_plugin_code("demo", r#"
            globalThis.plugin = {
                search() { return []; },
                getStream() { return host.unavailable(407); }
            };
        "#).unwrap();
        let empty: Vec<Track> = host.call_plugin_sync("demo", "search", serde_json::json!([])).unwrap();
        assert!(empty.is_empty());
        let denied = host.call_plugin_sync::<Option<StreamSource>>("demo", "getStream", serde_json::json!([]));
        assert!(matches!(denied, Err(ScriptError::Provider(407))));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_upgrades_an_unmodified_builtin() {
        let path = std::env::temp_dir().join(format!("music1-upgrade-{}.js", std::process::id()));
        let previous_hash = hex::encode(Sha256::digest(b"previous"));
        std::fs::write(&path, "previous").unwrap();
        install_builtin(&path, "new", &["older", &previous_hash]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");

        std::fs::write(&path, "previous\n// user edit").unwrap();
        install_builtin(&path, "new", &["older", &previous_hash]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous\n// user edit");
        std::fs::remove_file(path).unwrap();
    }

    // Exercise the bundled source and its Rust wire types without binding any network functions.
    fn fixture<T: DeserializeOwned>(id: &str, test: &str) -> T {
        let (_, script, _) = BUILTIN_PLUGINS.iter().find(|p| p.0 == id).unwrap();
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        ctx.with(|ctx| {
            ctx.globals().set("__host_source", id).unwrap();
            ctx.eval::<(), _>(BOOTSTRAP_SHIM).unwrap();
            ctx.eval::<(), _>(*script).unwrap();
            let js = format!(r#"JSON.stringify((() => {{
                host.cookie = () => "";
                const track = {{id: "42", extra: {{cid: "7"}}}};
                function respond(data) {{
                    const body = typeof data === "string" ? data : JSON.stringify(data);
                    host.http = () => ({{status: 200, body}});
                }}
                {test}
            }})())"#);
            let json = ctx.eval::<String, _>(js).unwrap();
            serde_json::from_str(&json).unwrap()
        })
    }

    #[test]
    fn public_indexes_preserve_the_selected_source_and_strip_search_highlights() {
        for source in ["sgogo", "xmfwav"] {
            let tracks: Vec<Track> = fixture(source, r#"
                respond('<a href="/song/123" class="srcsong-item"><div><span class="srcsong-name">A &amp; B</span>- <span class="srcsinger-name"><span class="srcact">Beyond</span></span></div></a>');
                return plugin.search("Beyond");
            "#);
            assert_eq!(tracks[0].source, source);
            assert_eq!(tracks[0].artist, "Beyond");
            assert_eq!(tracks[0].title, "A & B");
        }
        let tracks: Vec<Track> = fixture("buguyy", r#"
            respond({success:true, data:[{id:"../", title:"x"}, {id:"MTIz", title:"Rain", singer:"A"}]});
            return plugin.search("Rain");
        "#);
        assert_eq!(tracks[0].key(), "buguyy:MTIz");
        let tracks: Vec<Track> = fixture("xiageba", r#"
            respond({data:[{id:"a123", title:"Rain", artist:"A", album:"Sky", quality:["FLAC"]}]});
            return plugin.search("Rain");
        "#);
        assert_eq!(tracks[0].key(), "xiageba:a123");
        assert_eq!(tracks[0].artist, "A");
        assert_eq!(tracks[0].album, "Sky");
        assert!(tracks[0].extra.is_empty());
        let tracks: Vec<Track> = fixture("yinyueku", r#"
            respond({items:[{id:42, name:"Rain", artist:["A","B"], sign:"temporary", quark_ref:"private"}]});
            return plugin.search("Rain");
        "#);
        assert_eq!(tracks[0].artist, "A / B");
        assert!(tracks[0].extra.is_empty());
        let tracks: Vec<Track> = fixture("htqyy", r#"
            respond('<span class="title"><a href="/play/13" target="play" title="追梦" sid="13">追梦 (Dream)</a></span> <span class="artistName"><a href="/artist/3">雅尼</a></span><span class="mTitle"><a href="/play/2">推荐</a></span>');
            return plugin.search("Dream");
        "#);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "追梦");
    }

    #[test]
    fn episode_lookup_rechecks_the_collection_and_does_not_cache_feed_urls() {
        let result: (Vec<Track>, Option<StreamSource>, Option<StreamSource>) = fixture("itunes", r#"
            const item = { kind: "podcast-episode", episodeContentType: "audio", trackName: "Morning",
                trackId: 123, collectionId: 456, episodeFileExtension: "m4a", episodeUrl: "https://a.xmcdn.com/file.m4a" };
            respond({results:[item, {...item, trackId: 124, episodeUrl: "https://xmcdn.com.invalid/file.m4a"}]});
            const hits = plugin.search("Morning");
            const audio = plugin.getStream(hits[0], "standard");
            respond({results:[{...item, collectionId: 999}]});
            return [hits, audio, plugin.getStream(hits[0], "standard")];
        "#);
        assert_eq!(result.0[1].extra["web_only"], "1");
        assert!(!result.0[0].extra.values().any(|v| v.contains("https:")));
        assert!(!result.1.unwrap().cacheable);
        assert!(result.2.is_none());
    }

    #[test]
    fn youtube_public_links_need_no_key_and_gateway_lyrics_keep_their_track_id() {
        let tracks: Vec<Track> = fixture("youtube", r#"
            respond({type:"video", title:"Rain", author_name:"A - Topic"});
            return plugin.search("https://youtu.be/abcdefghijk?si=private");
        "#);
        assert_eq!(tracks[0].artist, "A");
        assert_eq!(tracks[0].extra["track_view_url"], "https://www.youtube.com/watch?v=abcdefghijk");
        let lyrics: LyricBundle = fixture("gdstudio", r#"
            respond([{source:"netease", id:23, name:"Rain", artist:["A"]}]);
            const [hit] = plugin.search("Rain");
            host.http = ({url}) => ({status:200, body:JSON.stringify({lyric:url.includes("id=23") ? "[00:01]Rain" : ""})});
            return plugin.getLyric(hit);
        "#);
        assert_eq!(lyrics.lrc, "[00:01]Rain");
    }

    #[test]
    fn apple_web_catalog_handles_itunes_denial_without_returning_album_cards() {
        let tracks: Vec<Track> = fixture("apple", r#"
            const item = {title:"海阔天空", subtitleLinks:[{title:"Beyond"}], artwork:{dictionary:{url:"https://example.org/{w}x{h}bb.{f}"}},
                contentDescriptor:{kind:"song", identifiers:{storeAdamID:"123"}}};
            const sections = [{itemKind:"squareLockup", items:[item]}, {itemKind:"trackLockup", items:[item]}];
            host.http = ({url}) => url.includes("itunes.apple.com") ? {status:403} :
                {status:200, body:'<script id="serialized-server-data">'+JSON.stringify({data:[{data:{sections}}]})+'</script>'};
            return plugin.search("海阔天空",20);
        "#);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].id, "123");
        assert_eq!(tracks[0].artist, "Beyond");
        assert_eq!(tracks[0].cover_url.as_deref(), Some("https://example.org/600x600bb.jpg"));
    }

    #[test]
    fn login_checks_distinguish_expiration_from_inconclusive_responses() {
        for (id, valid, invalid) in [
            ("qq", r#"{"req_0":{"code":0,"data":{"uin":"22"}}}"#, r#"{"req_0":{"code":104401}}"#),
            ("netease", r#"{"code":200,"account":{"id":22}}"#, r#"{"code":200,"account":null}"#),
            ("bilibili", r#"{"code":0,"data":{"isLogin":true}}"#, r#"{"code":-101}"#),
        ] {
            let statuses: Vec<Option<bool>> = fixture(id, &format!(r#"
                host.cookie = () => "qqmusic_uin=22; qm_keyst=example";
                return [{valid}, {invalid}, {{code: 403}}, {{}}].map(data => {{
                    respond(data);
                    return plugin.checkLogin();
                }});
            "#));
            assert_eq!(statuses, [Some(true), Some(false), None, None], "{id}");
        }
    }

    #[test]
    fn qq_retains_distinct_media_servers_without_forwarding_the_login() {
        let stream: StreamSource = fixture("qq", r#"
            host.cookie = () => "uin=22; qm_keyst=example";
            respond({req_0:{data:{sip:["http://a.stream.qqmusic.qq.com/", "https://a.stream.qqmusic.qq.com/",
                "https://qq.com@other.test/", "https://b.stream.qqmusic.qq.com/"],
                midurlinfo:[{purl:"M500song.mp3?token=t"}]}}});
            return plugin.getStream(track, "standard");
        "#);
        assert_eq!(stream.url, "https://a.stream.qqmusic.qq.com/M500song.mp3?token=t");
        assert_eq!(stream.backup_urls, ["https://b.stream.qqmusic.qq.com/M500song.mp3?token=t"]);
        assert!(!stream.headers.keys().any(|k| k.eq_ignore_ascii_case("cookie")));
    }

    #[test]
    fn qq_handles_music_authorization_and_reports_denial() {
        let (account, code): (String, i32) = fixture("qq", r#"
            host.cookie = () => "uin=o11; qqmusic_uin=22; qm_keyst=example";
            let account;
            musicu = req => {
                if (req.comm.authst !== "example" || req.req_0.param.loginflag !== 1) throw Error("not authorized");
                account = req.req_0.param.uin;
                return {req_0:{data:{midurlinfo:[{result:104003}]}}};
            };
            plugin.getStream(track,"standard");
            return [account, host.providerCode];
        "#);
        assert_eq!((account.as_str(), code), ("22", 104003));
    }

    #[test]
    fn qq_uses_media_id_and_reports_the_granted_format() {
        let (files, streams): (Vec<String>, Vec<StreamSource>) = fixture("qq", r#"
            const song = {songmid: "song", songname: "下沙", media_mid: "media", pay: {payplay: 1}, singer: [{name: "游鸿明"}]};
            respond({code: 0, data: {song: {list: [song]}}});
            const hit = plugin.search("下沙", 1)[0];
            if (hit.title !== "下沙" || hit.artist !== "游鸿明" || hit.id !== "song") throw Error("wrong song");
            const files = [];
            musicu = req => {
                files.push(req.req_0.param.filename[0]);
                const purl = "https://cdn.example/M500media.mp3?key=test";
                return {req_0: {data: {midurlinfo: [{purl, isPreview: "0"}]}}};
            };
            return [files, ["hires", "lossless", "high", "standard"].map(q => plugin.getStream(hit, q))];
        "#);
        assert_eq!(files, ["RS01media.flac", "F000media.flac", "M800media.mp3", "M500media.mp3"]);
        for stream in streams {
            assert_eq!(stream.quality, Quality::Standard);
            assert_eq!(stream.ext, "mp3");
            assert_eq!(stream.url, "https://cdn.example/M500media.mp3?key=test");
        }
    }

    #[test]
    fn qq_empty_catalog_is_distinct_from_blocked_or_malformed_responses() {
        let result: (Vec<Track>, i32, bool) = fixture("qq", r#"
            respond({code: 0, data: {song: {list: []}}});
            const empty = plugin.search("none", 20);
            respond({code: 403});
            plugin.search("denied", 20);
            respond({code: 0, data: {}});
            try { plugin.search("broken", 20); } catch (_) { return [empty, host.providerCode, true]; }
            return [empty, host.providerCode, false];
        "#);
        assert!(result.0.is_empty());
        assert_eq!(result.1, 403);
        assert!(result.2);
    }

    #[test]
    fn netease_distinguishes_requested_and_returned_levels() {
        let (requests, streams): (Vec<String>, Vec<StreamSource>) = fixture("netease", r#"
            const requests = [];
            eapiRequest = (_, path, p) => {
                requests.push(p.level + "/" + p.encodeType);
                const level = p.level === "exhigh" ? "standard" : p.level;
                return {data: [{level, type: p.encodeType, url: "https://cdn.example/full", fee: 1}]};
            };
            return [requests, ["hires", "lossless", "high", "standard"].map(q => plugin.getStream(track, q))];
        "#);
        assert_eq!(requests, ["hires/flac", "lossless/flac", "exhigh/mp3", "standard/mp3"]);
        assert_eq!(streams[0].quality, Quality::HiRes);
        assert_eq!(streams[1].quality, Quality::Lossless);
        assert_eq!(streams[2].quality, Quality::Standard);
        assert_eq!(streams[3].quality, Quality::Standard);
    }

    #[test]
    fn bilibili_challenge_is_not_an_empty_search_or_missing_audio() {
        let dir = std::env::temp_dir().join(format!("music1-verification-{}", std::process::id()));
        let host = ScriptHost::new(&dir, Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        let mut code = host.read_plugin_code("bilibili").unwrap();
        code.push_str(r#"
            host.http = () => ({status:200, body:'{"code":0,"data":{"v_voucher":"challenge"}}'});
        "#);
        host.save_plugin_code("bilibili", &code).unwrap();
        let search = host.call_plugin_sync::<Vec<Track>>("bilibili", "search", serde_json::json!(["test", 1]));
        assert!(matches!(search, Err(ScriptError::Verification)));
        let stream = host.call_plugin_sync::<Option<StreamSource>>(
            "bilibili", "getStream", serde_json::json!([{"id":"video"}, "standard"]),
        );
        assert!(matches!(stream, Err(ScriptError::Verification)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn bilibili_keeps_the_session_for_video_details_but_not_the_audio_cdn() {
        let stream: StreamSource = fixture("bilibili", r#"
            signWbiParams = host.qs;
            host.cookie = () => "SESSDATA=example";
            host.http = ({url,headers}) => {
                const result = data => ({status:200, body:JSON.stringify({data})});
                if (url.endsWith("/spi")) return result({b_3:"device"});
                if (headers.Cookie !== "SESSDATA=example; buvid3=device") return {status:412};
                if (url.includes("/view?")) return result({cid:7});
                return result({dash:{audio:[{baseUrl:"https://cdn.example/song", bandwidth:128000}]}});
            };
            return plugin.getStream({id:"video"}, "standard");
        "#);
        assert_eq!(stream.url, "https://cdn.example/song");
        assert!(!stream.headers.keys().any(|k| k.eq_ignore_ascii_case("cookie")));
    }

    #[test]
    fn dash_honors_standard_and_skips_preview_renditions() {
        let streams: Vec<StreamSource> = fixture("bilibili", r#"
            signWbiParams = host.qs;
            respond({data: {dash: {
                flac: {audio: {baseUrl: "https://cdn.example/preview", is_preview: 1}},
                audio: [
                    {baseUrl: "https://cdn.example/high", bandwidth: 192000},
                    {base_url: "https://cdn.example/standard", bandwidth: 128000,
                     backup_url: ["https://a.bilivideo.com/standard", "https://b.bilivideo.com@other.test/standard"]},
                    {baseUrl: "https://cdn.example/low", bandwidth: 64000}
                ]
            }}});
            return ["lossless", "standard"].map(q => plugin.getStream(track, q));
        "#);
        assert_eq!(streams[0].quality, Quality::High);
        assert_eq!(streams[1].quality, Quality::Standard);
        assert_eq!(streams[1].url, "https://cdn.example/standard");
        assert_eq!(streams[1].backup_urls, ["https://a.bilivideo.com/standard"]);
    }

    #[test]
    fn kuwo_preserves_apostrophes_and_requests_standard_directly() {
        let (hits, url, stream): (Vec<Track>, String, StreamSource) = fixture("kuwo", r#"
            respond({abslist: [{MUSICRID: "MUSIC_42", SONGNAME: "Don't"}]});
            const hits = plugin.search("Don't", 1);
            respond("{'abslist':[{'RID':'33','SONGNAME':'It\\'s'}]}");
            hits.push(...plugin.search("It's", 1));
            let url;
            host.http = req => {
                url = req.url;
                return {status: 200, body: '{"data":{"url":"https://cdn.example/file.mp3","br":"128kmp3"}}'};
            };
            const stream = plugin.getStream(hits[0], "standard");
            return [hits, url, stream];
        "#);
        assert_eq!(hits[0].title, "Don't");
        assert_eq!(hits[1].title, "It's");
        assert!(url.contains("br=128kmp3"));
        assert!(url.contains("rid=42"));
        assert_eq!(stream.quality, Quality::Standard);
    }

    #[test]
    fn qishui_empty_track_group_prefers_artist_playlist_over_unrelated_cover() {
        let tracks: Vec<Track> = fixture("qishui", r#"
            host.http = ({url}) => {
                const data = url.includes("search/track") ? {result_groups:[{id:"tracks", data:[]}]} :
                    url.includes("/sug?") ? {sugs:[
                        {content_type:"artist", suggestion:"Beyond"},
                        {content_type:"playlist", entity:{playlist:{id:"101"}}},
                        {content_type:"track", entity:{track:{id:"42"}}}
                    ]} :
                    {loaderData:{playlist_page:{medias:["Beyond","其他歌手"].map((name, i) =>
                        ({entity:{track:{id:String(i+1),name:"海阔天空",artists:[{name}]}}}))}}};
                return {status:200,body:JSON.stringify(data)};
            };
            return plugin.search("beyond",20);
        "#);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].artist, "Beyond");
    }

    #[test]
    fn qishui_keeps_large_ids_and_rejects_previews_even_without_a_duration() {
        let (hit, preview, full): (Track, Option<StreamSource>, StreamSource) = fixture("qishui", r#"
            host.http = ({url}) => ({status:url.includes("search/track") ? 404 : 200, body: url.includes("search/track") ? "" :
                url.includes("/sug?") ? '{"sugs":[{"content_type":"track","entity":{"track":{"id":7036274230471712007}}}]}' :
                '{"seo_track":{"track":{"id":"7036274230471712007","name":"song","artists":[{"name":"singer"}]}}}'});
            const hit = plugin.search("song", 1)[0];
            const audio = {url: "https://cdn.example/song.m4a", bitrate: 256000, offsetDuration: 30, duration: 300};
            respond('_ROUTER_DATA=' + JSON.stringify({loaderData:{track_layout:null,track_page:{audioWithLyricsOption:audio}}}) + ';\nfunction runWindowFn(){}');
            const preview = plugin.getStream(hit);
            if (!host.preview) throw Error("preview not detected");
            delete audio.offsetDuration;
            respond({loaderData: {track_page: {audioWithLyricsOption: audio}}});
            return [hit, preview, plugin.getStream(hit)];
        "#);
        assert_eq!(hit.id, "7036274230471712007");
        assert_eq!(hit.artist, "singer");
        assert!(preview.is_none());
        assert_eq!(full.quality, Quality::High);
    }

    #[test]
    fn quickjs_crypto_and_plugin_runtime_works() {
        let store = Arc::new(Storage::open_in_memory().unwrap());
        let dir = std::env::temp_dir().join("music1_script_test");
        let _ = std::fs::remove_dir_all(&dir);
        let host = ScriptHost::new(&dir, store).unwrap();

        host.save_plugin_code(
            "demo",
            r#"
            globalThis.plugin = {
                meta: { id: "demo", name: "Demo", version: "1.0.0" },
                search(q, limit) {
                    const hash = host.md5(q);
                    const cipher = host.aes128EcbHex("e82ckenh8dichen8", "hello");
                    return [{
                        id: hash.slice(0, 8),
                        source: "demo",
                        title: q,
                        artist: cipher.slice(0, 8),
                        album: "Test",
                        duration_sec: 200
                    }];
                }
            };
            "#,
        )
        .unwrap();

        let tracks: Vec<Track> = host
            .call_plugin_sync("demo", "search", serde_json::json!(["晴天", 5]))
            .unwrap();
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].title, "晴天");
        assert!(!tracks[0].artist.is_empty());

        for &id in music_model::ONLINE_SOURCES {
            let meta: PluginMeta = host
                .call_plugin_sync(id, "__meta", serde_json::json!([]))
                .unwrap_or_else(|e| panic!("builtin plugin {id} failed to load: {e}"));
            assert_eq!(meta.id, id);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
