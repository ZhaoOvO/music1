use super::{Storage, KEYRING_SERVICE};
use reqwest::{Client, ClientBuilder, Proxy, Url};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::OnceLock;

const KEY: &str = "network";
const SECRET_ERROR: &str = "无法访问 Windows 凭据管理器，请重新输入代理密码或清除密码。";
type Result<T, E = &'static str> = std::result::Result<T, E>;

#[derive(Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Auto,
    Direct,
    Http,
    Https,
}

#[derive(Default, Deserialize, Serialize, PartialEq)]
pub struct Settings {
    mode: Mode,
    host: String,
    port: u16,
    username: String,
    has_password: bool,
}

enum Route {
    Auto,
    Direct,
    Manual(Proxy),
}

impl Route {
    fn builder(&self) -> ClientBuilder {
        let client = Client::builder();
        match self {
            Self::Auto => client,
            Self::Direct => client.no_proxy(),
            Self::Manual(proxy) => client.proxy(proxy.clone()),
        }
    }
}

fn is_local(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let name = host.trim_end_matches('.');
    name == "localhost"
        || name.ends_with(".localhost")
        || host
            .trim_matches(['[', ']'])
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn proxy(endpoint: Url) -> Proxy {
    // Custom auth stays in Proxy-Authorization, never in a URL, log or local request.
    Proxy::custom(move |url| (!is_local(url)).then(|| endpoint.clone()))
}

static ACTIVE: OnceLock<(Route, Option<&'static str>)> = OnceLock::new();

pub fn init(storage: &Storage) {
    ACTIVE.get_or_init(|| match Settings::load(storage).and_then(|s| s.route(storage, None)) {
        Ok(route) => (route, None),
        Err(error) => {
            // Port zero cannot accept TCP connections. Keep local services and settings
            // usable without silently sending remote traffic outside the selected proxy.
            let blocked = proxy(Url::parse("http://127.0.0.1:0").unwrap());
            (Route::Manual(blocked), Some(error))
        }
    });
}

pub fn client() -> ClientBuilder {
    ACTIVE
        .get()
        .map_or_else(Client::builder, |(route, _)| route.builder())
}

impl Settings {
    fn load(storage: &Storage) -> Result<Self> {
        storage
            .setting(KEY)
            .map(Option::unwrap_or_default)
            .map_err(|_| "无法读取代理设置，请重新设置。")
    }

    pub fn current(storage: &Storage) -> (Self, Option<&'static str>) {
        let warning = ACTIVE.get().and_then(|(_, error)| *error);
        match Self::load(storage) {
            Ok(settings) => (settings, warning),
            Err(error) => (Self::default(), Some(error)),
        }
    }

    fn endpoint(&self) -> Result<Url> {
        let invalid = "代理地址只能填写域名或 IP 地址，不含协议、端口或路径。";
        if self.port == 0 {
            return Err("代理端口应为 1 至 65535。");
        }
        let scheme = if self.mode == Mode::Https {
            "https"
        } else {
            "http"
        };
        let host = &self.host;
        let ipv6 = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let address = if let Ok(ip) = ipv6.parse::<Ipv6Addr>() {
            format!("{scheme}://[{ip}]:{}", self.port)
        } else {
            if host.is_empty()
                || host.chars().any(|c| {
                    c.is_whitespace() || c.is_control() || ":/?#@\\%[]".contains(c)
                })
            {
                return Err(invalid);
            }
            format!("{scheme}://{host}:{}", self.port)
        };
        Url::parse(&address).map_err(|_| invalid)
    }

    fn credential(&self, storage: &Storage) -> Result<keyring::Entry> {
        if !storage.use_os_keyring {
            return Err(SECRET_ERROR);
        }
        // Separate from plugin cookies and bind each password to its original destination.
        let account = format!("{}#{}", self.endpoint()?, self.username);
        keyring::Entry::new(&format!("{KEYRING_SERVICE}.proxy"), &account).map_err(|_| SECRET_ERROR)
    }

    fn route(&self, storage: &Storage, password: Option<&str>) -> Result<Route> {
        match self.mode {
            Mode::Auto => return Ok(Route::Auto),
            Mode::Direct => return Ok(Route::Direct),
            Mode::Http | Mode::Https => {}
        }
        let mut proxy = proxy(self.endpoint()?);
        if self.username.contains(':') || self.username.chars().any(char::is_control) {
            return Err("代理用户名不能包含冒号或控制字符。");
        }
        if self.username.trim().is_empty() {
            if self.has_password || password.is_some_and(|s| !s.is_empty()) {
                return Err("请先填写代理用户名。");
            }
        } else {
            let saved;
            let password: &str = match password {
                Some(value) => value,
                None if self.has_password => {
                    saved = self
                        .credential(storage)?
                        .get_password()
                        .map_err(|_| SECRET_ERROR)?;
                    &saved
                }
                None => "",
            };
            proxy = proxy.basic_auth(&self.username, password);
        }
        Ok(Route::Manual(proxy))
    }

    pub fn preview(&self, storage: &Storage, password: Option<&str>) -> Result<ClientBuilder> {
        if self.has_password && password.is_none() && *self != Self::load(storage)? {
            return Err("代理地址或用户名已变更，请重新输入密码。");
        }
        Ok(self.route(storage, password)?.builder())
    }

    pub fn save(mut self, storage: &Storage, password: Option<&str>) -> Result<Self> {
        let old = Self::load(storage).unwrap_or_default();
        if matches!(self.mode, Mode::Direct | Mode::Auto) {
            self = Self {
                mode: self.mode,
                ..Self::default()
            };
        } else {
            if let Some(value) = password {
                self.has_password = !value.is_empty();
            } else if self.has_password && self != old {
                return Err("代理地址或用户名已变更，请重新输入密码。");
            }
            self.route(storage, password)?;
            if let Some(value) = password.filter(|s| !s.is_empty()) {
                self.credential(storage)?
                    .set_password(value)
                    .map_err(|_| SECRET_ERROR)?;
            }
        }
        storage
            .save_setting(KEY, &self)
            .map_err(|_| "无法保存代理设置。")?;
        if old.has_password
            && (!self.has_password
                || old.username != self.username
                || old.endpoint() != self.endpoint())
        {
            if let Ok(entry) = old.credential(storage) {
                let _ = entry.delete_credential();
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manual(host: &str) -> Settings {
        Settings {
            mode: Mode::Http,
            host: host.into(),
            port: 7890,
            ..Settings::default()
        }
    }

    #[test]
    fn bypasses_only_loopback_hosts() {
        for host in ["localhost", "LOCALHOST.", "127.1.2.3", "[::1]", "[::ffff:127.0.0.1]"] {
            assert!(is_local(&Url::parse(&format!("http://{host}:5244")).unwrap()));
        }
        for host in ["localhost.example", "127.0.0.1.example", "192.168.1.1", "[2001:db8::1]"] {
            assert!(!is_local(&Url::parse(&format!("https://{host}")).unwrap()));
        }
    }

    #[test]
    fn proxy_accepts_ipv6_but_rejects_userinfo_paths_and_embedded_ports() {
        for host in ["::1", "[::1]"] {
            assert_eq!(manual(host).endpoint().unwrap().as_str(), "http://[::1]:7890/");
        }
        for host in ["", "https://proxy", "user:secret@host", "proxy:80", "proxy/path", "a\\b", "a?b", "a#b", "a\nb"] {
            assert!(manual(host).endpoint().is_err());
        }
    }

    #[test]
    fn failed_secret_storage_never_overwrites_settings_or_writes_plaintext() {
        let storage = Storage::open_in_memory().unwrap();
        manual("localhost").save(&storage, None).unwrap();
        let mut edit = manual("proxy.example");
        edit.username = "user".into();
        assert!(edit.save(&storage, Some("secret")).is_err());
        assert_eq!(Settings::load(&storage).unwrap().host, "localhost");
        let leaked: bool = storage.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE instr(value, 'secret') > 0)",
            [],
            |row| row.get(0),
        ).unwrap();
        assert!(!leaked);
    }

    #[test]
    fn a_different_proxy_cannot_reuse_the_saved_password() {
        let storage = Storage::open_in_memory().unwrap();
        let mut original = manual("proxy.example");
        original.username = "user".into();
        original.has_password = true;
        storage.save_setting(KEY, &original).unwrap();
        original.host = "other.example".into();
        assert!(original.preview(&storage, None).is_err());
        assert!(original.save(&storage, None).is_err());
        assert_eq!(Settings::load(&storage).unwrap().host, "proxy.example");
    }
}
