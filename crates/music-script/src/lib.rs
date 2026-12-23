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
    ("kugou", include_str!("../../../plugins/kugou.js"), &[
        "ffe9a0ca5e46679c0f56d23fc1f1724fd555c62d95e5d573fee4d89dbefc0c96",
        "c9da285486a0b4090357db10f6b0c94c4af23199581172485587cb1b5d75c764",
    ]),
    ("migu", include_str!("../../../plugins/migu.js"), &["010666c9e8e79f67c0cb66a8206827fc3a430e030ee5901e0cd74ef1ec7527d3"]),
    ("qianqian", include_str!("../../../plugins/qianqian.js"), &["2dec8ce164ffa4100092a7fb0adc311c1d70281f468fa7b35a55917e4933dd55"]),
    ("fivesing", include_str!("../../../plugins/fivesing.js"), &[
        "085677ef9b6d6a61f8ae6c1159668cf2d72e94fccc0725fa78e32e7280319579",
        "cc4d08c41cee2ad780f3ee38cee50d0c430e623957cc6266ee1477539336f2b0",
    ]),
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
          "0b04c35c2f109b3f984942ce87e0140f1f65c46eb12ed06ca101604afb025d92",
          "a9afa800217d06f95dd41d6c255264a400dd87f576d739885172477350d26d99"],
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
          "21edcd2ab47a1d8ba465b36f84fd55b7f10bb1bca4f91bfda99d87a18b70cc8b",
          "48ce2b258f0d4311016a76a7bd48a78184262d5b87def78e059d033b8900e963"],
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
