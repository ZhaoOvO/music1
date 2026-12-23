use super::CmdResult;
use music_model::Track;
use tauri::{Manager, Url};

// Reconstruct official links from validated song IDs. Never launch a URL supplied by a plugin.
fn destination(track: Option<&Track>) -> CmdResult<Url> {
    let Some(t) = track else { return Ok(Url::parse("https://music.apple.com/cn/").unwrap()) };
    let id = &t.id;
    let numeric = |id: &str| (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
    let slug = |s: &str| (1..=191).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    let invalid = "没有可用的官方链接";
    let original = || t.extra.get("track_view_url").map(String::as_str).ok_or(invalid);
    let link = match t.source.as_str() {
        "apple" => {
            let original = t.extra.get("track_view_url").and_then(|s| Url::parse(s).ok());
            let store = original.as_ref().and_then(|u| u.path_segments()?.next())
                .filter(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic())).unwrap_or("cn");
            if !numeric(id) {
                let mut url = Url::parse(&format!("https://music.apple.com/{store}/search")).unwrap();
                url.query_pairs_mut().append_pair("term", &format!("{} {}", t.title, t.artist));
                return Ok(url);
            }
            format!("https://music.apple.com/{store}/song/{id}")
        }
        "spotify" if id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()) => format!("https://open.spotify.com/track/{id}"),
        "deezer" if numeric(id) => format!("https://www.deezer.com/track/{id}"),
        "qianqian" if id.strip_prefix('T').is_some_and(numeric) => format!("https://music.91q.com/song/{id}"),
        "joox" if id.len() == 24 && id.strip_suffix("==").is_some_and(|s| s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+_".contains(&b))) => format!("https://www.joox.com/hk/single/{id}"),
        "moov" if (8..=24).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()) =>
            format!("https://moov.hk/share/appshare.jsp?pageid=121&profileId={id}"),
        "bodian" if numeric(id) => format!("https://h5app.kuwo.cn/m/bodian/playMusic.html?musicId={id}"),
        "streetvoice" if numeric(id) => {
            let user = original()?.strip_prefix("https://streetvoice.com/")
                .and_then(|s| s.strip_suffix(&format!("/songs/{id}/"))).filter(|s| slug(s)).ok_or(invalid)?;
            format!("https://streetvoice.com/{user}/songs/{id}/")
        }
        "jiosaavn" if id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-,".contains(&b)) => {
            let title = original()?.strip_prefix("https://www.jiosaavn.com/song/")
                .and_then(|s| s.strip_suffix(&format!("/{id}"))).filter(|s| slug(s)).ok_or(invalid)?;
            format!("https://www.jiosaavn.com/song/{title}/{id}")
        }
        "soundcloud" if slug(id) => {
            let (artist, title) = original()?.strip_prefix("https://soundcloud.com/").and_then(|s| s.split_once('/'))
                .filter(|(a, t)| slug(a) && slug(t)).ok_or(invalid)?;
            format!("https://soundcloud.com/{artist}/{title}")
        }
        "suno" if id.len() == 36 && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() }
        }) => format!("https://suno.com/song/{id}"),
        "tidal" if numeric(id) => format!("https://tidal.com/track/{id}"),
        "qobuz" if numeric(id) => format!("https://open.qobuz.com/track/{id}"),
        "youtube" if id.len() == 11 && slug(id) => format!("https://www.youtube.com/watch?v={id}"),
        "gdstudio" if numeric(id) => format!("https://music.163.com/song?id={id}"),
        "ximalaya" if numeric(id) => format!("https://www.ximalaya.com/sound/{id}"),
        "lizhi" if numeric(id) => format!("https://www.lizhi.fm/voice/{id}"),
        "lrts" if numeric(id) => format!("https://www.lanrentingshu.com/book/{id}"),
        "qingting" => {
            let (channel, program) = id.split_once('_').filter(|(c, p)| numeric(c) && numeric(p)).ok_or(invalid)?;
            format!("https://www.qtfm.cn/channels/{channel}/programs/{program}/")
        }
        "itunes" if numeric(id) => {
            let collection = t.extra.get("collection").filter(|s| numeric(s)).ok_or(invalid)?;
            format!("https://podcasts.apple.com/cn/podcast/id{collection}?i={id}")
        }
        "opengameart" if slug(id) => format!("https://opengameart.org/content/{id}"),
        "wikimedia" if numeric(id) => format!("https://commons.wikimedia.org/wiki/Special:Redirect/page/{id}"),
        "fma" => {
            let (album, _) = id.split_once('/').filter(|(s, _)| {
                !s.is_empty() && !s.starts_with('.') && s.len() <= 100 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            }).ok_or(invalid)?;
            format!("https://archive.org/details/{album}")
        }
        _ => return Err(invalid.into()),
    };
    Url::parse(&link).map_err(|_| "官方歌曲链接无效".into())
}

fn apple_site(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(|h| h == "apple.com" || h.ends_with(".apple.com"))
}

#[tauri::command]
pub async fn open_web_player(app: tauri::AppHandle, track: Option<Track>, browser: bool) -> CmdResult<()> {
    let url = destination(track.as_ref())?;
    if browser || track.as_ref().is_some_and(|t| t.source != "apple") {
        #[cfg(windows)]
        let program = "explorer.exe";
        #[cfg(target_os = "macos")]
        let program = "open";
        #[cfg(not(any(windows, target_os = "macos")))]
        let program = "xdg-open";
        return std::process::Command::new(program).arg(url.as_str()).spawn()
            .map(|_| ()).map_err(|e| format!("无法打开系统浏览器：{e}"));
    }
    const LABEL: &str = "apple-music-web";
    if let Some(window) = app.get_webview_window(LABEL) {
        if track.is_some() { window.navigate(url).map_err(|e| e.to_string())?; }
        window.unminimize().map_err(|e| e.to_string())?;
        return window.set_focus().map_err(|e| e.to_string());
    }
    tauri::WebviewWindowBuilder::new(&app, LABEL, tauri::WebviewUrl::External(url))
        .title("Apple Music · 官方网页版")
        .inner_size(1100.0, 740.0)
        .on_navigation(apple_site)
        .on_new_window(|url, _| if apple_site(&url) {
            tauri::webview::NewWindowResponse::Allow
        } else {
            tauri::webview::NewWindowResponse::Deny
        })
        .build().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn web_player_never_trusts_imported_hosts_or_ids() {
        let mut t = Track { source: "apple".into(), id: "123".into(), ..Default::default() };
        t.extra.insert("track_view_url".into(), "https://not-apple.com/us/song/456".into());
        assert_eq!(destination(Some(&t)).unwrap().as_str(), "https://music.apple.com/us/song/123");
        assert!(!apple_site(&Url::parse("https://apple.com.example.org/").unwrap()));
        assert!(apple_site(&Url::parse("https://account.apple.com/").unwrap()));
        t.id = "pltrack_1".into();
        t.title = "A & B".into();
        assert_eq!(destination(Some(&t)).unwrap().query_pairs().next().unwrap().1, "A & B ");
        t.source = "deezer".into();
        t.id = "123?redirect=evil".into();
        assert!(destination(Some(&t)).is_err());
        t.source = "qingting".into();
        t.id = "123_456".into();
        assert_eq!(destination(Some(&t)).unwrap().as_str(), "https://www.qtfm.cn/channels/123/programs/456/");
        t.id = "123_456?url=evil".into();
        assert!(destination(Some(&t)).is_err());
        t.source = "streetvoice".into();
        t.id = "456".into();
        for user in ["..", "name?url=evil", "A/B", "%2f"] {
            t.extra.insert("track_view_url".into(), format!("https://streetvoice.com/{user}/songs/456/"));
            assert!(destination(Some(&t)).is_err());
        }
        t.extra.insert("track_view_url".into(), "https://streetvoice.com/A_B/songs/456/".into());
        assert_eq!(destination(Some(&t)).unwrap().as_str(), "https://streetvoice.com/A_B/songs/456/");
        t.source = "itunes".into();
        t.extra.insert("collection".into(), "123".into());
        assert_eq!(destination(Some(&t)).unwrap().as_str(), "https://podcasts.apple.com/cn/podcast/id123?i=456");
    }
}
