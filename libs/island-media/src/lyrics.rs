//! 参考 LDDC 的多源匹配规则。这里只请求逐行 LRC，下载与解析不占用播控线程。
use std::{
    ffi::CString,
    fmt::Write,
    sync::Arc,
    thread::{self, JoinHandle},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use windows::{
    Foundation::{IUriRuntimeClassFactory, Uri},
    Web::Http::{
        Filters::{HttpBaseProtocolFilter, HttpCookieUsageBehavior, IHttpFilter},
        HttpClient, HttpCompletionOption, HttpStatusCode, IHttpClientFactory,
    },
    Win32::{Foundation::E_FAIL, System::Com::COINIT_MULTITHREADED},
    core::{HSTRING, Interface, Result, factory, h, imp::IGenericFactory},
};

use crate::{
    callbacks::Callbacks,
    lua::Host,
    media::{Target, factory_call, read_stream},
    players,
    runtime::{Apartment, Event, Wait, wait_op},
};

pub(crate) struct Lookup {
    stop: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Lookup {
    pub fn start(
        host: Host,
        name: CString,
        target: Target,
        duration: f64,
        online: bool,
    ) -> Result<Self> {
        let stop = Event::new(true)?;
        let cancel = stop.clone();
        let thread = thread::Builder::new()
            .name("island.media.lyrics".into())
            .spawn(move || {
                let result = lookup(&target, duration, online, &cancel);
                if !cancel.signaled() {
                    host.post_lyrics(&name, result.as_deref().unwrap_or_default());
                }
            })?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Lookup {
    fn drop(&mut self) {
        self.stop.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Qq,
    Kugou,
    Netease,
    Lrclib,
}

fn sources(track: &Target) -> [Source; 4] {
    let mut sources = [Source::Qq, Source::Kugou, Source::Netease, Source::Lrclib];
    if track.title.is_ascii() && track.artist.is_ascii() {
        sources.rotate_right(1);
    }
    // 播放器自己的曲库优先，其余来源沿用语言排序，每个来源只查一次。
    if let Some(preferred) = players::preferred_lyrics(&track.app_id)
        && let Some(index) = sources.iter().position(|&source| source == preferred)
    {
        sources[..=index].rotate_right(1);
    }
    sources
}

fn lookup(track: &Target, duration: f64, online: bool, stop: &Event) -> Result<String> {
    let _apartment = Apartment::init(COINIT_MULTITHREADED)?;
    let callbacks = Callbacks::new()?;
    // 本地命中不外发曲目信息。禁止联网时，即使缓存缺失或损坏也在此结束。
    if let Some(read) = players::cached_lyrics(&track.app_id)
        && let Some(lrc) = read(track, duration, &Wait::new(&callbacks, Some(stop)))
        && synced(&lrc)
    {
        return Ok(lrc);
    }
    if !online {
        return Ok(String::new());
    }
    // 每个源的搜索和取词共用一次超时预算；命中即停，切歌或卸载时可中断等待。
    for source in sources(track) {
        let wait = Wait::new(&callbacks, Some(stop));
        wait.check()?;
        if let Some(lrc) = source.fetch(track, duration, &wait)
            && synced(&lrc)
        {
            return Ok(lrc.trim_start_matches('\u{feff}').to_owned());
        }
    }
    Ok(String::new())
}

// 与插件的逐行解析保持一致；重复时间戳和空的逐字时间轴都不算正文。
fn timed_line(mut line: &str) -> bool {
    let original = line.len();
    while let Some((stamp, rest)) = line.strip_prefix('[').and_then(|s| s.split_once(']')) {
        let Some((m, s)) = stamp.split_once(':') else {
            break;
        };
        let (s, fraction) = s.split_once('.').unwrap_or((s, ""));
        if !(1..=3).contains(&m.len())
            || !matches!(s.as_bytes(), [b'0'..=b'5', b'0'..=b'9'])
            || !m
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            break;
        }
        line = rest;
    }
    if line.len() == original || line.len() > 1024 {
        return false;
    }
    while let Some((tag, rest)) = line
        .trim_start()
        .strip_prefix('<')
        .and_then(|s| s.split_once('>'))
    {
        if !tag.contains(':') || !tag.contains('.') {
            break;
        }
        line = rest;
    }
    !line.trim().is_empty()
}

// 部分来源会返回只有 [ar:...]、[ti:...] 标签或一行「纯音乐」的 LRC，继续尝试其他来源。
fn synced(lrc: &str) -> bool {
    lrc.len() <= 128 * 1024
        && lrc
            .trim_start_matches('\u{feff}')
            .split(['\r', '\n'])
            .filter(|line| timed_line(line))
            .nth(1)
            .is_some()
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            write!(out, "%{b:02X}").unwrap();
        }
    }
    out
}

fn normalized(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl Source {
    fn best<'a>(self, list: &'a Value, track: &Target, duration: f64) -> Option<&'a Value> {
        let title = normalized(&track.title);
        let artist = normalized(&track.artist);
        let album = normalized(&track.album);
        let lead = normalized(track.artist.split(['、', '/', ',', '&', ';']).next()?);
        // 同分时保留服务端排序靠前的版本（max_by_key 在同分时取最后一项）。
        list.as_array()?
            .iter()
            .take(30)
            .rev()
            .filter_map(|s| {
                let (name, singer, record, seconds) = match self {
                    Self::Qq => (
                        &s["songname"],
                        &s["singer"][0]["name"],
                        &s["albumname"],
                        s["interval"].as_f64()?,
                    ),
                    Self::Kugou => (
                        &s["song"],
                        &s["singer"],
                        &Value::Null,
                        s["duration"].as_f64()? / 1000.,
                    ),
                    Self::Netease => (
                        &s["name"],
                        &s["artists"][0]["name"],
                        &s["album"]["name"],
                        s["duration"].as_f64()? / 1000.,
                    ),
                    Self::Lrclib => {
                        if !synced(s["syncedLyrics"].as_str()?) {
                            return None;
                        }
                        (
                            &s["trackName"],
                            &s["artistName"],
                            &s["albumName"],
                            s["duration"].as_f64()?,
                        )
                    }
                };
                // 同名翻唱和现场版不能只按搜索顺序选。先排除时长差超过四秒的版本，再优先原专辑和近似时长。
                let diff = (seconds - duration).abs();
                let singer = normalized(singer.as_str()?);
                if diff > 4.
                    || title.is_empty()
                    || title != normalized(name.as_str()?)
                    || singer.is_empty()
                    || (singer != artist && singer != lead)
                {
                    return None;
                }
                let album_match =
                    !album.is_empty() && normalized(record.as_str().unwrap_or("")) == album;
                Some(((singer == artist, album_match, -(diff * 1000.) as i32), s))
            })
            .max_by_key(|(score, _)| *score)
            .map(|(_, item)| item)
    }

    fn fetch(self, track: &Target, duration: f64, wait: &Wait) -> Option<String> {
        let title = encode(&track.title);
        let artist = encode(&track.artist);
        let get = |url: String, referer| get_json(&url, referer, wait).ok();
        match self {
            Self::Qq => {
                let origin = "https://y.qq.com/";
                let data = get(
                    format!(
                        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?format=json&w={artist}%20{title}&p=1&n=10"
                    ),
                    origin,
                )?;
                let song = self.best(&data["data"]["song"]["list"], track, duration)?;
                let mid = encode(song["songmid"].as_str()?);
                let data = get(
                    format!(
                        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={mid}&format=json&nobase64=1"
                    ),
                    origin,
                )?;
                Some(data["lyric"].as_str()?.to_owned())
            }
            Self::Kugou => {
                let origin = "https://www.kugou.com/";
                let ms = (duration * 1000.).round() as u64;
                let data = get(
                    format!(
                        "https://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={artist}%20-%20{title}&duration={ms}&hash="
                    ),
                    origin,
                )?;
                let song = self.best(&data["candidates"], track, duration)?;
                let id = encode(song["id"].as_str()?);
                let key = encode(song["accesskey"].as_str()?);
                let data = get(
                    format!(
                        "https://lyrics.kugou.com/download?ver=1&client=pc&fmt=lrc&charset=utf8&id={id}&accesskey={key}"
                    ),
                    origin,
                )?;
                String::from_utf8(STANDARD.decode(data["content"].as_str()?).ok()?).ok()
            }
            Self::Netease => {
                let origin = "https://music.163.com/";
                let data = get(
                    format!("{origin}api/search/get?s={artist}%20{title}&type=1&limit=10&offset=0"),
                    origin,
                )?;
                let song = self.best(&data["result"]["songs"], track, duration)?;
                let id = song["id"].as_u64()?;
                let data = get(format!("{origin}api/song/lyric?id={id}&lv=-1"), origin)?;
                Some(data["lrc"]["lyric"].as_str()?.to_owned())
            }
            Self::Lrclib => {
                let data = get(
                    format!(
                        "https://lrclib.net/api/search?track_name={title}&artist_name={artist}"
                    ),
                    "",
                )?;
                let song = self.best(&data, track, duration)?;
                Some(song["syncedLyrics"].as_str()?.to_owned())
            }
        }
    }
}

fn get_json(url: &str, referer: &str, wait: &Wait) -> Result<Value> {
    wait.check()?;
    let filter: HttpBaseProtocolFilter =
        factory::<HttpBaseProtocolFilter, IGenericFactory>()?.ActivateInstance()?;
    filter.SetAllowUI(false)?;
    filter.SetAllowAutoRedirect(false)?;
    filter.SetCookieUsageBehavior(HttpCookieUsageBehavior::NoCookies)?;
    let filter: IHttpFilter = filter.cast()?;
    let client_factory = factory::<HttpClient, IHttpClientFactory>()?;
    let uri_factory = factory::<Uri, IUriRuntimeClassFactory>()?;
    let url = HSTRING::from(url);
    // SAFETY: 与生成的 Create / CreateUri 使用相同的接口和 HSTRING；局部工厂随请求释放，避免热重载泄漏。
    let (client, uri) = unsafe {
        let client = factory_call(
            || HttpClient::Create(&filter),
            |out| (client_factory.vtable().Create)(client_factory.as_raw(), filter.as_raw(), out),
        )?;
        let uri = factory_call(
            || Uri::CreateUri(&url),
            |out| {
                (uri_factory.vtable().CreateUri)(
                    uri_factory.as_raw(),
                    std::mem::transmute_copy(&url),
                    out,
                )
            },
        )?;
        (client, uri)
    };
    let headers = client.DefaultRequestHeaders()?;
    headers.Append(
        h!("User-Agent"),
        h!("Island-Media/0.2.2 (https://island.nodelane.net/)"),
    )?;
    if !referer.is_empty() {
        headers.Append(h!("Referer"), &HSTRING::from(referer))?;
    }
    let response = wait_op!(
        wait,
        client.GetWithOptionAsync(&uri, HttpCompletionOption::ResponseHeadersRead)
    )?;
    if response.StatusCode()? != HttpStatusCode::Ok {
        return Err(E_FAIL.into());
    }
    let input = wait_op!(wait, response.Content()?.ReadAsInputStreamAsync())?;
    let bytes = read_stream(&input, 1024 * 1024, wait)?.ok_or(E_FAIL)?;
    serde_json::from_slice(&bytes).map_err(|_| E_FAIL.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song() -> Target {
        Target {
            title: "晴天".into(),
            artist: "周杰伦".into(),
            album: "叶惠美".into(),
            session_id: 1,
            app_id: String::new(),
            status: "playing".into(),
            liked: None,
        }
    }

    #[test]
    fn qq_uses_its_catalog_even_for_english_songs() {
        use Source::*;
        let mut track = Target {
            title: "Yellow".into(),
            artist: "Coldplay".into(),
            ..song()
        };
        for app in ["Tencent.QQMusic", r"C:\Music\QQMusic.EXE", "QQ音乐"] {
            track.app_id = app.into();
            assert_eq!(sources(&track), [Qq, Lrclib, Kugou, Netease]);
        }
        track.app_id = "other.QQMusic.exe".into();
        assert_eq!(sources(&track), [Lrclib, Qq, Kugou, Netease]);
        assert_eq!(sources(&song()), [Qq, Kugou, Netease, Lrclib]);
    }

    #[test]
    fn only_displayable_timed_lines_stop_fallback() {
        assert!(!synced(
            "[0:1]甲\n[0:2]乙\n[00:60]丙\n[00:01][00:02] \n[00:03]<00:03.00>"
        ));
        assert!(synced("[0:01.25][01:03]甲\r[00:02]<00:02.1>乙"));
    }

    #[test]
    fn rejects_covers_and_wrong_versions_before_ranking_album_and_duration() {
        let mut list = serde_json::json!([
            {"trackName":"晴天", "artistName":"另一位歌手", "duration":270},
            {"trackName":"晴天", "artistName":"周杰伦", "duration":280, "albumName":"叶惠美"},
            {"trackName":"晴天", "artistName":"周杰伦", "duration":270},
            {"trackName":"晴天", "artistName":"周杰伦", "duration":269, "albumName":"叶惠美"},
            {"trackName":"晴天 (Live)", "artistName":"周杰伦", "duration":270},
            {"trackName":"晴天", "artistName":"周杰伦", "duration":270, "albumName":"叶惠美", "syncedLyrics":"[ar:周杰伦]\n[00:00.00]纯音乐\n[00:20.00]"}
        ]);
        for item in &mut list.as_array_mut().unwrap()[..5] {
            item["syncedLyrics"] = "\u{feff}[00:00.10]第一句\n[00:03]第二句".into();
        }
        assert_eq!(Source::Lrclib.best(&list, &song(), 270.), Some(&list[3]));
        assert!(Source::Lrclib.best(&list, &song(), 300.).is_none());
        assert_eq!(encode("A&B #1/岛"), "A%26B%20%231%2F%E5%B2%9B");
    }

    #[test]
    #[ignore = "手动验证在线歌词服务，不依赖具体歌词内容"]
    fn live_lyrics() -> Result<()> {
        let _apt = Apartment::init(COINIT_MULTITHREADED)?;
        let callbacks = Callbacks::new()?;
        let mut hits = 0;
        // 网易云的《晴天》搜索结果可能只有翻唱；另选有原唱的曲目验证该来源。
        let yellow = Target {
            artist: "Coldplay".into(),
            title: "Yellow".into(),
            album: "Parachutes".into(),
            ..song()
        };
        for (source, track, seconds) in [
            (Source::Qq, &song(), 270.),
            (Source::Kugou, &song(), 270.),
            (Source::Netease, &yellow, 267.),
            (Source::Lrclib, &yellow, 267.),
        ] {
            let lrc = source.fetch(track, seconds, &Wait::new(&callbacks, None));
            let lines = lrc
                .unwrap_or_default()
                .lines()
                .filter(|l| l.starts_with("[0"))
                .count();
            eprintln!("{source:?}: {lines} timed lines");
            hits += usize::from(lines > 10);
        }
        assert!(hits >= 2);
        Ok(())
    }
}
