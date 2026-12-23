use super::{AlistConnector, AlistEnvelope, AlistError::Service as Error, Result};
use music_model::AppConfig;
use reqwest::{redirect::Policy, Client, Url};
use serde::Deserialize;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tokio::net::TcpSocket;
use tokio::time::{sleep, timeout};

#[derive(Default)]
pub(super) struct Service {
    client: tokio::sync::OnceCell<Client>,
    gate: tokio::sync::Mutex<()>,
    process: Mutex<Process>,
}

#[derive(Default)]
struct Process {
    child: Option<Child>,
    closed: bool,
}

impl Process {
    fn running(&mut self) -> Result<bool> {
        if self.closed {
            return Err(Error("Music1 正在退出，无法启动 Alist".into()));
        }
        let Some(child) = &mut self.child else {
            return Ok(false);
        };
        let status = child
            .try_wait()
            .map_err(|e| Error(format!("无法检查 Alist 进程：{e}")))?;
        if status.is_some() {
            self.child = None;
        }
        Ok(self.child.is_some())
    }

    fn launch(&mut self, command: &mut Command) -> Result<()> {
        if self.running()? {
            return Err(Error(
                "Music1 已启动 Alist，但当前地址不可用，请检查配置或重启 Music1".into(),
            ));
        }
        let child = command
            .spawn()
            .map_err(|e| Error(format!("无法启动 alist.exe：{e}")))?;
        self.child = Some(child);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if child.kill().is_ok() {
                let _ = child.wait();
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stop();
    }
}

// Cancellation during readiness polling must not leave a server behind.
struct Starting<'a> {
    process: &'a Mutex<Process>,
    ready: bool,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        if !self.ready {
            self.process.lock().unwrap().stop();
        }
    }
}

fn managed(cfg: &AppConfig) -> Result<bool> {
    match cfg.alist_mode.as_str() {
        "external" => Ok(false),
        "demand" | "startup" => Ok(true),
        _ => Err(Error("无效的 Alist 服务模式".into())),
    }
}

fn loopback(url: &Url) -> Option<IpAddr> {
    match url.host_str()? {
        "localhost" => Some(Ipv4Addr::LOCALHOST.into()),
        host => host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .ok()
            .filter(IpAddr::is_loopback),
    }
}

#[derive(Deserialize)]
struct Config {
    scheme: Scheme,
}

#[derive(Deserialize)]
struct Scheme {
    address: String,
    http_port: i32,
    #[serde(default)]
    https_port: i32,
    #[serde(default)]
    force_https: bool,
}

fn validate_endpoint(base: &str, scheme: &Scheme) -> Result<SocketAddr> {
    let invalid = || {
        Error(
            "本地 Alist 地址须为回环地址，例如 http://127.0.0.1:5244，不能包含账号、路径或参数"
                .into(),
        )
    };
    let url = Url::parse(base).map_err(|_| invalid())?;
    let ip = loopback(&url).ok_or_else(invalid)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    let expected = match url.scheme() {
        "http" if scheme.force_https => {
            return Err(Error("Alist 已强制使用 HTTPS，请改用 HTTPS 地址".into()))
        }
        "http" => scheme.http_port,
        "https" => scheme.https_port,
        _ => return Err(invalid()),
    };
    let port = url
        .port_or_known_default()
        .filter(|p| *p != 0)
        .ok_or_else(invalid)?;
    if expected != i32::from(port) {
        return Err(Error(
            "Alist 地址端口与 data/config.json 中的服务端口不一致".into(),
        ));
    }
    let bind_ip = match scheme.address.as_str() {
        "localhost" => Ipv4Addr::LOCALHOST.into(),
        "" => ip,
        addr => addr
            .parse::<IpAddr>()
            .map_err(|_| Error("无法识别 Alist 配置中的监听地址".into()))?,
    };
    if bind_ip != ip && !(bind_ip.is_unspecified() && bind_ip.is_ipv4() == ip.is_ipv4()) {
        return Err(Error("Alist 配置中的监听地址不支持此回环地址".into()));
    }
    Ok(SocketAddr::new(bind_ip, port))
}

fn installation(dir: &Path, base: &str) -> Result<SocketAddr> {
    if !dir.is_absolute() {
        return Err(Error("请选择本机 Alist 安装目录的绝对路径".into()));
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(dir.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return Err(Error("不支持从网络共享目录启动 Alist".into()));
        }
    }
    if !dir.join("alist.exe").is_file() {
        return Err(Error("Alist 安装目录中未找到 alist.exe".into()));
    }
    let config = std::fs::read(dir.join("data").join("config.json"))
        .map_err(|e| Error(format!("无法读取 Alist 的 data/config.json：{e}")))?;
    let config: Config = serde_json::from_slice(&config)
        .map_err(|e| Error(format!("Alist 的 data/config.json 配置无效：{e}")))?;
    validate_endpoint(base, &config.scheme)
}

#[derive(Deserialize)]
struct PublicSettings {
    version: String,
    site_title: String,
}

async fn probe(client: &Client, base: &str) -> Result<bool> {
    let conflict = || Error("本地端口已占用或 Alist 公共接口不可用，请检查地址及端口".into());
    let response = match client
        .get(format!("{base}/api/public/settings"))
        .timeout(Duration::from_millis(1500))
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => response,
        Err(e) if e.is_connect() || e.is_timeout() => return Ok(false),
        _ => return Err(conflict()),
    };
    let settings: AlistEnvelope<PublicSettings> = response.json().await.map_err(|_| conflict())?;
    if settings.code != 200
        || !settings
            .data
            .is_some_and(|s| !s.version.is_empty() && !s.site_title.is_empty())
    {
        return Err(conflict());
    }
    Ok(true)
}

impl Service {
    async fn client(&self) -> Result<&Client> {
        self.client
            .get_or_try_init(|| async {
                Client::builder()
                    .no_proxy()
                    .redirect(Policy::none())
                    .resolve("localhost", SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
                    .timeout(Duration::from_secs(15))
                    .build()
                    .map_err(|e| Error(format!("无法初始化本机 Alist 连接：{e}")))
            })
            .await
    }

    async fn ensure(&self, cfg: &AppConfig, start: bool) -> Result<&'static str> {
        let _gate = timeout(Duration::from_secs(15), self.gate.lock())
            .await
            .map_err(|_| Error("正在检查或启动 Alist，请稍后再试".into()))?;
        let base = cfg.alist_url.trim().trim_end_matches('/');
        let dir = Path::new(cfg.alist_dir.trim());
        let bind = installation(dir, base)?;
        let client = self.client().await?;
        if probe(client, base).await? {
            return Ok("本地 Alist 已在运行");
        }
        // A timeout or TLS failure does not prove the port is free.
        let socket = if bind.is_ipv4() {
            TcpSocket::new_v4()
        } else {
            TcpSocket::new_v6()
        };
        socket
            .and_then(|socket| socket.bind(bind))
            .map_err(|e| Error(format!("Alist 端口 {} 不可用：{e}", bind.port())))?;
        if !start {
            return Ok("本地 Alist 未运行");
        }
        let mut command = Command::new(dir.join("alist.exe"));
        command
            .arg("server")
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        self.process.lock().unwrap().launch(&mut command)?;
        let mut starting = Starting {
            process: &self.process,
            ready: false,
        };
        timeout(Duration::from_secs(12), async {
            loop {
                sleep(Duration::from_millis(200)).await;
                let ready = probe(client, base).await?;
                if !self.process.lock().unwrap().running()? {
                    return Err(Error("Alist 启动后退出，请检查配置和 Alist 日志".into()));
                }
                if ready {
                    starting.ready = true;
                    return Ok("已启动本地 Alist");
                }
            }
        })
        .await
        .map_err(|_| Error("Alist 启动超时，请检查地址、端口和 Alist 日志".into()))?
    }
}

impl AlistConnector {
    /// Checks settings without starting a process or contacting the configured address.
    pub fn validate_service(cfg: &AppConfig) -> Result<()> {
        if managed(cfg)? {
            installation(
                Path::new(cfg.alist_dir.trim()),
                cfg.alist_url.trim().trim_end_matches('/'),
            )?;
        }
        Ok(())
    }

    pub async fn service_status(&self, cfg: &AppConfig, start: bool) -> Result<String> {
        if !managed(cfg)? {
            if start {
                return Err(Error("请先选择按需启动或随 Music1 启动 Alist".into()));
            }
            return Ok("外部服务模式，Music1 不管理 Alist 进程".into());
        }
        self.service.ensure(cfg, start).await.map(String::from)
    }

    /// Terminal shutdown shared by all connector clones. Never stops an existing server.
    pub fn stop_owned(&self) {
        let mut process = self.service.process.lock().unwrap();
        process.closed = true;
        process.stop();
    }

    pub(super) async fn api_client(&self, base: &str) -> Result<&Client> {
        let cfg = self.storage.get_config()?;
        if managed(&cfg)? {
            if cfg.alist_url.trim().trim_end_matches('/') != base {
                return Err(Error("Alist 地址已更改，请重试".into()));
            }
            self.service.ensure(&cfg, true).await?;
        } else if Url::parse(base).ok().as_ref().and_then(loopback).is_none() {
            return Ok(&self.client);
        }
        self.service.client().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_url_must_match_the_configured_listener() {
        let config: Config = serde_json::from_str(
            r#"{"scheme":{"address":"0.0.0.0","http_port":5244,"https_port":-1}}"#,
        )
        .unwrap();
        let mut scheme = config.scheme;
        for url in ["http://127.0.0.1:5244", "http://localhost:5244/"] {
            assert_eq!(
                validate_endpoint(url, &scheme).unwrap(),
                SocketAddr::from(([0, 0, 0, 0], 5244))
            );
        }
        for url in [
            "http://localhost.example:5244",
            "http://127.0.0.1@evil.example:5244",
            "http://user:pass@localhost:5244",
            "http://0.0.0.0:5244",
            "http://[::1]:5244",
            "http://localhost:5245",
            "http://localhost:5244/path",
            "http://localhost:5244/?query",
            "http://localhost:5244/#fragment",
            "https://localhost:5244",
        ] {
            assert!(validate_endpoint(url, &scheme).is_err(), "{url}");
        }
        scheme.address = "::1".into();
        scheme.https_port = 443;
        assert!(validate_endpoint("https://[::1]", &scheme).is_ok());
        let mut cfg = AppConfig {
            alist_mode: "external".into(),
            alist_dir: "relative".into(),
            alist_url: "http://localhost:5244".into(),
            ..AppConfig::default()
        };
        AlistConnector::validate_service(&cfg).unwrap();
        for mode in ["demand", "startup", "unknown"] {
            cfg.alist_mode = mode.into();
            assert!(AlistConnector::validate_service(&cfg).is_err());
        }
    }

    #[tokio::test]
    async fn server_is_reused_and_only_the_owner_can_stop_it() {
        use std::fs;
        use std::io::{BufRead, BufReader, Write};
        use std::net::{TcpListener, TcpStream};

        let exe = std::env::current_exe().unwrap();
        // `alist.exe server` selects this test in the isolated copy of the test binary.
        if exe.file_name().unwrap() == "alist.exe" {
            let config: Config =
                serde_json::from_slice(&fs::read("data/config.json").unwrap()).unwrap();
            let listener =
                TcpListener::bind(("127.0.0.1", config.scheme.http_port as u16)).unwrap();
            for connection in listener.incoming() {
                let mut socket = connection.unwrap();
                let mut lines = BufReader::new(&socket).lines();
                assert_eq!(
                    lines.next().unwrap().unwrap(),
                    "GET /api/public/settings HTTP/1.1"
                );
                while !lines.next().unwrap().unwrap().is_empty() {}
                socket.write_all(
                    b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n\
                      {\"code\":200,\"message\":\"success\",\"data\":{\"version\":\"v3\",\"site_title\":\"Test\"}}",
                ).unwrap();
            }
            return;
        }

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let dir = exe
            .parent()
            .unwrap()
            .join(format!("alist-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let fixture = Fixture(dir);
        let dir = &fixture.0;
        fs::create_dir(dir.join("data")).unwrap();
        // A running image can lock all of its hard links on Windows.
        fs::copy(&exe, dir.join("alist.exe")).unwrap();
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let config =
            serde_json::json!({"scheme": {"address": "127.0.0.1", "http_port": addr.port()}});
        fs::write(dir.join("data").join("config.json"), config.to_string()).unwrap();
        let cfg = AppConfig {
            alist_mode: "demand".into(),
            alist_dir: dir.to_str().unwrap().into(),
            alist_url: format!("http://{addr}"),
            ..AppConfig::default()
        };
        AlistConnector::validate_service(&cfg).unwrap();
        let storage = std::sync::Arc::new(music_storage::Storage::open_in_memory().unwrap());
        let owner = AlistConnector::new(storage.clone());
        let other = AlistConnector::new(storage);
        assert_eq!(
            owner.service_status(&cfg, false).await.unwrap(),
            "本地 Alist 未运行"
        );
        assert_eq!(
            owner.service_status(&cfg, true).await.unwrap(),
            "已启动本地 Alist"
        );
        assert_eq!(
            other.service_status(&cfg, true).await.unwrap(),
            "本地 Alist 已在运行"
        );
        other.stop_owned();
        assert_eq!(
            owner.service_status(&cfg, false).await.unwrap(),
            "本地 Alist 已在运行"
        );
        owner.clone().stop_owned();
        assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_err());
    }

    #[test]
    fn cancelled_start_releases_child_and_shutdown_prevents_relaunch() {
        // The child runs only this test and waits for its parent's stdin pipe.
        const FIXTURE: &str = "MUSIC1_ALIST_TEST_CHILD";
        if std::env::var_os(FIXTURE).is_some() {
            std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
            return;
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .arg("cancelled_start_releases_child_and_shutdown_prevents_relaunch")
            .env(FIXTURE, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null());
        let process = Mutex::new(Process::default());
        process.lock().unwrap().launch(&mut command).unwrap();
        {
            let _starting = Starting {
                process: &process,
                ready: false,
            };
            assert!(process.lock().unwrap().launch(&mut command).is_err());
        }
        let mut state = process.lock().unwrap();
        assert!(state.child.is_none());
        state.closed = true;
        assert!(state.launch(&mut command).is_err());
    }
}
