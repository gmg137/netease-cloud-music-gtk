//
// ncmapi.rs
// Copyright (C) 2022 gmg137 <gmg137 AT live.com>
// Distributed under terms of the GPL-3.0-or-later license.
//
use anyhow::Result;
use cookie_store::{CookieStore, serde};
use isahc::prelude::*;
use ncm_api::{
    CookieBuilder, CookieJar, MusicApi, SongCopyright, SongInfo, SongQuality, SongQualityState,
    SongUrl,
};

use crate::path::{CACHE, LYRICS};
use log::{debug, error};
use std::{fs, io, path::PathBuf};

const COOKIE_FILE: &str = "cookies.json";
const MAX_CONS: usize = 32;

pub const BASE_URL_LIST: [&str; 12] = [
    "https://music.163.com/",
    "https://music.163.com/eapi/clientlog",
    "https://music.163.com/eapi/feedback",
    "https://music.163.com/api/clientlog",
    "https://music.163.com/api/feedback",
    "https://music.163.com/neapi/clientlog",
    "https://music.163.com/neapi/feedback",
    "https://music.163.com/weapi/clientlog",
    "https://music.163.com/weapi/feedback",
    "https://music.163.com/wapi/clientlog",
    "https://music.163.com/wapi/feedback",
    "https://music.163.com/openapi/clientlog",
];

#[derive(Clone)]
pub struct NcmClient {
    pub client: MusicApi,
}

impl NcmClient {
    pub fn new() -> Self {
        Self {
            client: MusicApi::new(MAX_CONS),
        }
    }

    pub fn from_cookie_jar(cookie_jar: CookieJar) -> Self {
        Self {
            client: MusicApi::from_cookie_jar(cookie_jar, MAX_CONS),
        }
    }

    pub fn set_proxy(&mut self, proxy: String) -> Result<()> {
        self.client.set_proxy(&proxy)
    }

    pub fn get_api_rate(item: u32) -> u32 {
        match item {
            0 => 128000,
            1 => 192000,
            2 => 320000,
            3 => 999000,
            4 => 1900000,
            5 => 804505,
            6 => 2695684,
            7 => 4532511,
            _ => 320000,
        }
    }

    pub fn get_quality(item: u32) -> SongQuality {
        match item {
            0 => SongQuality::Standard,
            1 => SongQuality::Higher,
            2 => SongQuality::Extreme,
            3 => SongQuality::Lossless,
            4 => SongQuality::HiRes,
            5 => SongQuality::Surround,
            6 => SongQuality::AudioVivid,
            7 => SongQuality::Master,
            _ => SongQuality::Extreme,
        }
    }

    pub fn get_quality_index(quality: SongQuality) -> u32 {
        match quality {
            SongQuality::Standard => 0,
            SongQuality::Higher => 1,
            SongQuality::Extreme => 2,
            SongQuality::Lossless => 3,
            SongQuality::HiRes => 4,
            SongQuality::Surround => 5,
            SongQuality::AudioVivid => 6,
            SongQuality::Master => 7,
        }
    }

    /*
    pub fn set_cookie_jar_to_global(&self) {
        if let Some(cookie_jar) = self.client.cookie_jar() {
            match COOKIE_JAR.get() {
                Some(global_jar) => {
                    for base_url in BASE_URL_LIST {
                        let url = base_url.parse().unwrap();
                        cookie_jar.get_for_uri(&url).into_iter().for_each(|c| {
                            global_jar.set(c, &url).unwrap();
                        });
                    }
                }
                None => {
                    COOKIE_JAR.set(cookie_jar.to_owned()).unwrap();
                }
            }
        }
    }
    */

    pub fn cookie_file_path() -> PathBuf {
        crate::path::DATA.clone().join(COOKIE_FILE)
    }

    pub fn load_cookie_jar_from_file() -> Option<CookieJar> {
        match fs::File::open(Self::cookie_file_path()) {
            Err(err) => match err.kind() {
                io::ErrorKind::NotFound => (),
                other => error!("{:?}", other),
            },
            Ok(file) => match serde::json::load(io::BufReader::new(file)) {
                Err(err) => error!("{:?}", err),
                Ok(cookie_store) => {
                    let cookie_jar = CookieJar::default();
                    for base_url in BASE_URL_LIST {
                        let url = base_url.parse().unwrap();
                        for c in cookie_store.matches(&url) {
                            let cookie = CookieBuilder::new(c.name(), c.value())
                                .domain("music.163.com")
                                .path(c.path().unwrap_or("/"))
                                .build()
                                .unwrap();
                            cookie_jar.set(cookie, &base_url.parse().unwrap()).unwrap();
                        }
                    }
                    return Some(cookie_jar);
                }
            },
        };
        None
    }

    pub fn save_cookie_jar_to_file(&self) {
        if let Some(cookie_jar) = self.client.cookie_jar() {
            match fs::File::create(Self::cookie_file_path()) {
                Err(err) => error!("{:?}", err),
                Ok(mut file) => {
                    let mut cookie_store = CookieStore::default();
                    for base_url in BASE_URL_LIST {
                        let uri = &base_url.parse().unwrap();
                        let url = &base_url.parse().unwrap();
                        for c in cookie_jar.get_for_uri(url) {
                            let cookie = cookie_store::Cookie::parse(
                                format!(
                                    "{}={}; Path={}; Domain=music.163.com; Max-Age=31536000",
                                    c.name(),
                                    c.value(),
                                    url.path()
                                ),
                                uri,
                            )
                            .unwrap();
                            cookie_store.insert(cookie, uri).unwrap();
                        }
                    }
                    serde::json::save(&cookie_store, &mut file).unwrap();
                }
            }
        }
    }

    pub fn clean_cookie_file() {
        if let Err(err) = fs::remove_file(crate::path::DATA.clone().join(COOKIE_FILE)) {
            match err.kind() {
                io::ErrorKind::NotFound => (),
                other => error!("{:?}", other),
            }
        }
    }

    pub async fn create_qrcode(&self) -> Result<(PathBuf, String)> {
        let (qr_url, unikey) = self.client.login_qr_create().await?;
        let mut path = CACHE.clone();
        path.push("qrimage.png");
        qrcode_generator::to_png_to_file(qr_url, qrcode_generator::QrCodeEcc::Low, 140, &path)?;
        Ok((path, unikey))
    }

    pub async fn songs_url(&self, ids: &[u64], rate: u32) -> Result<Vec<SongUrl>> {
        self.client
            .songs_url_v1(ids, Self::get_quality(rate))
            .await
    }

    /// 歌曲搜索（供本地歌曲匹配用）。
    ///
    /// ncm-api 的 `search_song` 走 `/weapi/cloudsearch/get/web` 加密链路，在当前环境里
    /// 服务端一直返回非 200 的响应体，被上游解析成 `Err("none")`，导致本地补全全军覆没。
    /// 匹配只需要「歌名 + 歌手 + 专辑 + 时长」，不需要登录态，所以直接走公开的
    /// `/api/search/get/web`，绕开 weapi。
    ///
    /// 该接口有 IP 级频率限制（返回 code=405「操作频繁」），命中后必须长退避，
    /// 否则后面的歌会被一路连带判成「匹配不到」。
    async fn search_with_retry(&self, keywords: String) -> Option<Vec<ncm_api::SongInfo>> {
        use std::time::{Duration, Instant};
        for attempt in 0..3u32 {
            // 全局节流：相邻两次请求至少隔 SEARCH_INTERVAL，别撞频率限制
            let wait = Duration::from_millis(SEARCH_INTERVAL_MS)
                .saturating_sub(SEARCH_GATE.lock().unwrap().elapsed());
            if !wait.is_zero() {
                crate::glib::timeout_future(wait).await;
            }
            *SEARCH_GATE.lock().unwrap() = Instant::now();
            match search_web(&keywords, 10).await {
                WebSearch::Songs(list) if !list.is_empty() => return Some(list),
                // 接口正常但确实没这首歌：换下一组候选，别在同一组上空转
                WebSearch::Songs(_) => {
                    eprintln!("NCM_SEARCH_ERR [{}] 接口返回空结果", keywords);
                    return None;
                }
                WebSearch::RateLimited => {
                    // 5s / 10s / 15s 指数退避，限流是会累积的，急不来
                    let backoff = 5000 * (u64::from(attempt) + 1);
                    eprintln!(
                        "NCM_SEARCH_ERR [{}] 第{}次被限流，退避 {}ms",
                        keywords,
                        attempt + 1,
                        backoff
                    );
                    crate::glib::timeout_future(Duration::from_millis(backoff)).await;
                }
                WebSearch::Failed => {
                    eprintln!("NCM_SEARCH_ERR [{}] 第{}次请求失败", keywords, attempt + 1);
                    crate::glib::timeout_future(Duration::from_millis(
                        1000 * (u64::from(attempt) + 1),
                    ))
                    .await;
                }
            }
        }
        None
    }

    /// 用车载信息 + 文件名在网易云里匹配曲目，用于本地歌曲补全歌词与封面。
    ///
    /// 本地文件的标签经常把歌名/歌手写反，文件名又常是「歌手 - 歌名」，
    /// 所以把这些组合都当候选试一遍；评分也不区分名字/歌手朝向。
    /// 匹配不可信时返回 None（宁可不匹配，也不要贴错歌词）。
    pub async fn match_song(
        &self,
        name: &str,
        singer: &str,
        file_stem: Option<&str>,
    ) -> Option<SongInfo> {
        let pairs = search_candidates(name, singer, file_stem);

        let mut ranked: Vec<(i32, SongInfo)> = Vec::new();
        for (title, artist) in pairs.into_iter().take(MAX_MATCH_QUERIES) {
            let keywords = format!("{} {}", title, artist).trim().to_string();
            // 搜索偶尔被限流（非 200 响应），串行 + 退避重试，别把整首歌判成“匹配不到”
            let Some(list) = self.search_with_retry(keywords).await else {
                continue;
            };
            for song in list {
                // 歌名对不上直接丢掉：只有歌手对上（比如搜人的名字返回他的其他歌）不算命中
                let Some(mut score) = score_match(&song.name, &song.singer, &title, &artist) else {
                    continue;
                };
                if !song.pic_url.is_empty() {
                    score += 1;
                }
                match ranked.iter_mut().find(|(_, existing)| existing.id == song.id) {
                    Some(entry) => {
                        if score > entry.0 {
                            *entry = (score, song);
                        }
                    }
                    None => ranked.push((score, song)),
                }
            }
            // 歌名和歌手都对上就不用再往下试，避免刷接口
            if ranked.iter().any(|(score, _)| *score >= 9) {
                break;
            }
        }
        if ranked.is_empty() {
            eprintln!("NCM_MATCH_MISS 无搜索结果");
            return None;
        }
        // 按分数从高到低排，最多验证几个候选
        ranked.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        ranked.truncate(5);

        // 至少歌名和歌手之一要真正对上（>=6 分）。3 分只是「歌名互相包含」，
        // 很容易命中别人的同名上传（标题里带歌手名、歌词却是另一首歌），
        // 宁可不匹配，也不要贴错歌词。
        let (top_score, top_song) = &ranked[0];
        if *top_score < 6 {
            eprintln!(
                "NCM_MATCH_MISS 分数不足({}) 最佳结果: {} - {}",
                top_score, top_song.name, top_song.singer
            );
            return None;
        }
        // 优先取「有歌词」的候选：同名上传/伴奏版经常没有歌词，换了它仍然
        // 显示「无歌词」；全部没有歌词时退回最高分那条（封面还能用）。
        let mut song = ranked[0].1.clone();
        for (score, candidate) in ranked.into_iter() {
            if score < 6 {
                break;
            }
            match self.client.song_lyric(candidate.id).await {
                // 歌词接口明确返回空 → 这条没歌词，试下一条
                Ok(lyrics) if lyrics.lyric.is_empty() => {
                    debug!("候选无歌词，换下一条: {} - {}", candidate.name, candidate.singer);
                    continue;
                }
                // 网络/接口报错时不否决候选，按分数取
                _ => {
                    song = candidate;
                    break;
                }
            }
        }
        // 搜索接口常常不带封面图，用详情接口补齐（本地歌曲的封面靠它）
        if song.pic_url.is_empty() || song.album.is_empty() || song.album_id == 0 {
            if let Ok(list) = self.client.songs_detail(&[song.id]).await {
                if let Some(detail) = list.into_iter().next() {
                    if song.pic_url.is_empty() {
                        song.pic_url = detail.pic_url;
                    }
                    if song.album.is_empty() {
                        song.album = detail.album;
                    }
                    if song.album_id == 0 {
                        song.album_id = detail.album_id;
                    }
                }
            }
        }
        Some(song)
    }

    pub async fn get_lyrics(&self, si: SongInfo) -> Result<Vec<(u64, String)>> {
        // 歌词文件位置（歌手/专辑里常带 "/"（如 成龙/金善喜），不转义会把路径写成子目录导致写盘失败）
        let lyric_path = lyric_cache_file(&si.name, &si.singer, &si.album);
        // 翻译歌词文件位置
        let mut tlyric_path = LYRICS.clone();
        tlyric_path.push(format!("{}.tlrc", si.id));
        // 替换歌词时间
        let re = regex::Regex::new(r"\[\d+:\d+.\d+\]").unwrap();
        // 修正不正常的时间戳 [00:11:22]
        let re_abnormal_ts = regex::Regex::new(r"^\[(\d+):(\d+):(\d+)\]").unwrap();
        if !lyric_path.exists() {
            if let Ok(lyr) = self.client.song_lyric(si.id).await {
                debug!("歌词: {:?}", lyr);
                // 添加歌词翻译
                let mut lt = Vec::new();
                for l in lyr.lyric.iter() {
                    let mut time = 0;
                    if l.len() >= 10 && re.is_match(l) {
                        // 时间戳可能是 [00:11:22] 这类异常格式，直接 unwrap 会 panic
                        let ts = |r: std::ops::Range<usize>| {
                            l.get(r)
                                .and_then(|s| s.parse::<u64>().ok())
                                .unwrap_or(0)
                        };
                        time = (ts(1..3) * 60 + ts(4..6)) * 1000 + ts(7..9) * 10;
                        let mut nl = re.replace_all(l, "").to_string();
                        nl.push('\n');
                        lt.push((time, nl));
                    }
                    for t in lyr.tlyric.iter() {
                        if t.len() >= 10 && l.len() >= 10 && t.starts_with(&l[0..10]) {
                            let mut nt = re.replace_all(t, "").to_string();
                            nt.push('\n');
                            lt.push((time, nt));
                        }
                    }
                }
                // 保存歌词文件
                let lyric = lyr
                    .lyric
                    .into_iter()
                    .map(|x| re_abnormal_ts.replace_all(&x, "[$1:$2.$3]").to_string())
                    .collect::<Vec<String>>()
                    .join("\n");
                fs::write(&lyric_path, lyric)?;
                if !lyr.tlyric.is_empty() {
                    // 保存翻译歌词文件
                    let tlyric = lyr
                        .tlyric
                        .into_iter()
                        .map(|x| re_abnormal_ts.replace_all(&x, "[$1:$2.$3]").to_string())
                        .collect::<Vec<String>>()
                        .join("\n");
                    fs::write(&tlyric_path, tlyric)?;
                }
                // 组织歌词+翻译
                Ok(lt)
            } else {
                anyhow::bail!("No lyrics found!")
            }
        } else {
            let lyric = fs::read_to_string(&lyric_path)?;
            let lyrics: Vec<String> = lyric
                .split('\n')
                .collect::<Vec<&str>>()
                .iter()
                .map(|s| s.to_string())
                .collect();
            let mut tlyrics = vec![];
            if tlyric_path.exists() {
                let tlyric = fs::read_to_string(&tlyric_path)?;
                tlyrics = tlyric
                    .split('\n')
                    .collect::<Vec<&str>>()
                    .iter()
                    .map(|s| s.to_string())
                    .collect();
            }
            // 添加歌词翻译
            let mut lt = Vec::new();
            for l in lyrics.iter() {
                let mut time = 0;
                if l.len() >= 10 && re.is_match(l) {
                    time = (l[1..3].parse::<u64>().unwrap() * 60 + l[4..6].parse::<u64>().unwrap())
                        * 1000
                        + l[7..9].parse::<u64>().unwrap_or(0) * 10;
                    let mut nl = re.replace_all(l, "").to_string();
                    nl.push('\n');
                    lt.push((time, nl));
                }
                for t in tlyrics.iter() {
                    if t.len() >= 10 && l.len() >= 10 && t.starts_with(&l[0..10]) {
                        let mut nt = re.replace_all(t, "").to_string();
                        nt.push('\n');
                        lt.push((time, nt));
                    }
                }
            }
            // 组织歌词+翻译
            Ok(lt)
        }
    }

    /// 歌词页「手动搜索」：按用户输入的关键词搜候选曲目
    pub async fn search_song_candidates(&self, keyword: &str) -> Option<Vec<SongInfo>> {
        self.search_with_retry(keyword.to_string()).await
    }

    /// 拉取任意曲目的歌词行（不写缓存，给「手动搜索歌词」与「重新匹配」用）
    pub async fn fetch_lyrics_lines(&self, si: &SongInfo) -> Result<Vec<(u64, String)>> {
        let lyr = self.client.song_lyric(si.id).await?;
        Ok(collect_lyrics(&lyr.lyric, &lyr.tlyric))
    }

    /// 把人工选定的歌词写进当前歌曲的歌词缓存（覆盖默认歌词；在线歌曲走这里）
    pub fn write_lyric_cache(&self, si: &SongInfo, lines: &[(u64, String)]) {
        let path = lyric_cache_file(&si.name, &si.singer, &si.album);
        if let Err(err) = fs::write(&path, format_lrc(lines)) {
            debug!("写入歌词缓存失败 {:?}: {}", path, err);
        }
        // 旧的翻译歌词属于原曲目，留着会和新歌词时间戳错位
        let mut tlyric_path = LYRICS.clone();
        tlyric_path.push(format!("{}.tlrc", si.id));
        let _ = fs::remove_file(tlyric_path);
    }

    /// 删除当前歌曲的歌词缓存与翻译缓存（重新拉取歌词前用）
    pub fn remove_lyric_cache(&self, si: &SongInfo) {
        let _ = fs::remove_file(lyric_cache_file(&si.name, &si.singer, &si.album));
        let mut tlyric_path = LYRICS.clone();
        tlyric_path.push(format!("{}.tlrc", si.id));
        let _ = fs::remove_file(tlyric_path);
    }
}

impl Default for NcmClient {
    fn default() -> Self {
        Self::new()
    }
}

// 搜索节流：记录上一次真正发出请求的时间
static SEARCH_GATE: once_cell::sync::Lazy<std::sync::Mutex<std::time::Instant>> =
    once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::time::Instant::now()));

// 相邻两次搜索的最小间隔。联想接口实测 400ms 连发也不限流，这里留一倍余量
const SEARCH_INTERVAL_MS: u64 = 800;

// 公开搜索接口必须带浏览器 UA 与 Referer，否则返回 403
const WEB_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
     Chrome/120.0.0.0 Safari/537.36";

// 独立的小客户端：不复用 ncm-api 内部的 client（拿不到），10 秒超时防挂住补全任务
static WEB_CLIENT: once_cell::sync::Lazy<isahc::HttpClient> = once_cell::sync::Lazy::new(|| {
    isahc::HttpClient::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .expect("创建搜索用 HTTP 客户端失败")
});

/// 搜索结果：必须把「确实没这首歌」和「被限流」分开，
/// 否则限流会被当成匹配失败，一路连带后面的歌全部放弃。
enum WebSearch {
    Songs(Vec<SongInfo>),
    RateLimited,
    Failed,
}

/// 搜索接口：`/api/search/get/web`（正式搜索）有很紧的 IP 频控（返回 code=405「操作频繁」，
/// 惩罚窗口长达十几分钟），而网页搜索框用的联想接口 `/api/search/suggest/web` 配额宽松得多、
/// 返回结构一致。本地补全只需要「歌名 → 歌曲 id」，用联想接口足够，且不会被限到不可用。
async fn search_web(keywords: &str, limit: u16) -> WebSearch {
    let body = format!("s={}&limit={}", url_encode(keywords), limit);
    let Ok(request) = isahc::Request::post("https://music.163.com/api/search/suggest/web")
        .header("User-Agent", WEB_UA)
        .header("Referer", "https://music.163.com/")
        .header(
            "Content-Type",
            "application/x-www-form-urlencoded;charset=utf-8",
        )
        .body(body)
    else {
        return WebSearch::Failed;
    };
    let mut response = match WEB_CLIENT.send_async(request).await {
        Ok(response) => response,
        Err(err) => {
            eprintln!("NCM_SEARCH_ERR [{}] {:?}", keywords, err);
            return WebSearch::Failed;
        }
    };
    let status = response.status();
    let text = match response.text().await {
        Ok(text) => text,
        Err(err) => {
            eprintln!("NCM_SEARCH_ERR [{}] 读取响应失败 {:?}", keywords, err);
            return WebSearch::Failed;
        }
    };
    if status.as_u16() == 429 {
        return WebSearch::RateLimited;
    }
    if !status.is_success() {
        eprintln!("NCM_SEARCH_ERR [{}] HTTP {}", keywords, status.as_u16());
        return WebSearch::Failed;
    }
    parse_web_search(&text)
}

/// 解析 /api/search/get/web 的返回体（结构与 weapi 版基本一致）
fn parse_web_search(text: &str) -> WebSearch {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        error!(
            "搜索响应不是 JSON：{}",
            text.chars().take(120).collect::<String>()
        );
        return WebSearch::Failed;
    };
    let code = value.get("code").and_then(|v| v.as_i64()).unwrap_or(0);
    // 405 = 操作频繁（IP 级频控），429 = 标准限流，两者都该退避重试
    if code == 405 || code == 429 {
        return WebSearch::RateLimited;
    }
    if code != 200 {
        error!(
            "搜索响应 code = {}：{}",
            code,
            text.chars().take(120).collect::<String>()
        );
        return WebSearch::Failed;
    }
    let Some(songs) = value
        .get("result")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.as_array())
    else {
        return WebSearch::Songs(Vec::new());
    };
    let mut list = Vec::with_capacity(songs.len());
    for song in songs {
        let Some(id) = song.get("id").and_then(|v| v.as_u64()) else {
            continue;
        };
        let name = song
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let singer = song
            .get("artists")
            .and_then(|v| v.as_array())
            .map(|artists| {
                artists
                    .iter()
                    .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
                    .collect::<Vec<&str>>()
                    .join("/")
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        let album = song.get("album");
        let album_name = album
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let album_id = album
            .and_then(|a| a.get("id"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        // 老接口常常只有 picId 没有 picUrl，交给 match_song 用 songs_detail 补
        let pic_url = album
            .and_then(|a| a.get("picUrl"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let duration = song.get("duration").and_then(|v| v.as_u64()).unwrap_or(0);
        list.push(SongInfo {
            id,
            name,
            singer,
            album: album_name,
            album_id,
            pic_url,
            duration,
            song_url: String::new(),
            quality: SongQualityState {
                available: vec![SongQuality::Standard],
                selected: None,
                actual: None,
            },
            copyright: SongCopyright::Unknown,
        });
    }
    WebSearch::Songs(list)
}

/// URL 百分号编码（只用于拼搜索关键字，避免为此引入 url crate）
fn url_encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for byte in value.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// 往候选列表里加一组 (歌名, 歌手)，去重、跳过空歌名
fn push_pair(pairs: &mut Vec<(String, String)>, title: &str, artist: &str) {
    let title = title.trim();
    let artist = artist.trim();
    if title.is_empty() {
        return;
    }
    if pairs.iter().any(|(t, a)| t == title && a == artist) {
        return;
    }
    pairs.push((title.to_string(), artist.to_string()));
}

/// 去掉文件名里的曲目序号（"01." / "01 - " / "01、" / "01_ "）
fn strip_track_prefix(stem: &str) -> String {
    let s = stem.trim();
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits > 3 {
        return s.to_string();
    }
    let rest = &s[digits..];
    let trimmed = rest.trim_start_matches(|c: char| matches!(c, '.' | '-' | '、' | '_' | ' '));
    if trimmed.len() == rest.len() || trimmed.is_empty() {
        return s.to_string();
    }
    trimmed.trim().to_string()
}

/// 去掉歌名里的括号补充说明（"（《电视原声》主题曲）"、" (Live)"、"[Remix]"），只留主标题
fn simplify_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth = 0i32;
    for c in title.chars() {
        match c {
            '(' | '（' | '[' | '【' | '{' => depth += 1,
            ')' | '）' | ']' | '】' | '}' => {
                if depth > 0 {
                    depth -= 1;
                }
            }
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let out = out.trim().trim_end_matches('-').trim();
    if out.is_empty() {
        title.trim().to_string()
    } else {
        out.to_string()
    }
}

/// 把接口返回的歌词原文转成 (毫秒, 带换行文本) 行，格式与 get_lyrics 一致
fn collect_lyrics(lyric: &[String], tlyric: &[String]) -> Vec<(u64, String)> {
    let re = regex::Regex::new(r"\[\d+:\d+.\d+\]").unwrap();
    let mut lt = Vec::new();
    for l in lyric {
        let mut time = 0;
        if l.len() >= 10 && re.is_match(l) {
            let ts = |r: std::ops::Range<usize>| {
                l.get(r)
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            time = (ts(1..3) * 60 + ts(4..6)) * 1000 + ts(7..9) * 10;
            let mut nl = re.replace_all(l, "").to_string();
            nl.push('\n');
            lt.push((time, nl));
        }
        for t in tlyric {
            if t.len() >= 10 && l.len() >= 10 && t.starts_with(&l[0..10]) {
                let mut nt = re.replace_all(t, "").to_string();
                nt.push('\n');
                lt.push((time, nt));
            }
        }
    }
    lt
}

/// (毫秒, 文本) 歌词行 → LRC 文本
fn format_lrc(lines: &[(u64, String)]) -> String {
    let mut out = String::with_capacity(lines.len() * 32);
    for (ms, text) in lines {
        let min = ms / 60_000;
        let sec = (ms % 60_000) / 1000;
        let cs = (ms % 1000) / 10;
        out.push_str(&format!(
            "[{:02}:{:02}.{:02}]{}\n",
            min,
            sec,
            cs,
            text.trim_end_matches('\n')
        ));
    }
    out
}

/// 歌词缓存文件路径：把歌名/歌手/专辑里的路径分隔符换成全角字符，
/// 否则「成龙/金喜善」这种歌手名会把文件名拆出一个不存在的子目录，写盘报 ENOENT。
fn lyric_cache_file(name: &str, singer: &str, album: &str) -> PathBuf {
    fn sanitize(value: &str) -> String {
        value
            .chars()
            .map(|c| match c {
                '/' | '\\' | '\0' => '／',
                other => other,
            })
            .collect()
    }
    let mut path = LYRICS.clone();
    path.push(format!(
        "{}-{}-{}.lrc",
        sanitize(name),
        sanitize(singer),
        sanitize(album)
    ));
    path
}

/// 一首歌最多试几组搜索关键词；高置信度（歌名+歌手都对上）会提前结束
const MAX_MATCH_QUERIES: usize = 12;

/// 生成搜索候选 (歌名, 歌手)，按置信度从高到低：
///
/// 1. 歌曲 + 歌手（标签正常时最可靠）
/// 2. 歌手 + 歌曲（标签里歌名/歌手顺序写反）
/// 3. 只搜歌曲（歌手信息不对、或是垃圾标签）
/// 4. 只搜歌手（顺序写反时歌手字段里放的其实是歌名）
/// 5. 多歌手标签取第一位、去掉括注后的主标题
/// 6. 文件名「A - B」/「A-B」的两种顺序与单字段兜底
fn search_candidates(name: &str, singer: &str, file_stem: Option<&str>) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    let name = name.trim();
    let singer = singer.trim();
    let unknown_singer = singer.is_empty() || singer.contains("未知");
    let artist = if unknown_singer { "" } else { singer };

    // 1. 歌曲 + 歌手
    push_pair(&mut pairs, name, artist);
    // 2. 歌名/歌手写反：歌手 + 歌曲
    if !artist.is_empty() && artist != name {
        push_pair(&mut pairs, artist, name);
    }
    // 3. 只搜歌曲
    push_pair(&mut pairs, name, "");
    // 4. 只搜歌手（写反时这里其实是歌名）
    push_pair(&mut pairs, artist, "");
    // 5. 多歌手标签（"A、B" / "A/B" / "A& B"）取第一位配歌名
    if let Some(first) = first_artist(artist) {
        if first != artist {
            push_pair(&mut pairs, name, first);
        }
    }
    // 去掉括注（Live / Remix / 影视原声）后的主标题
    let simple_name = simplify_title(name);
    if simple_name != name {
        push_pair(&mut pairs, &simple_name, "");
        push_pair(&mut pairs, &simple_name, artist);
    }
    // 6. 文件名兜底：常见「歌名 - 歌手」或「歌名-歌手」，也可能反过来
    if let Some(stem) = file_stem {
        let stem = strip_track_prefix(stem);
        let simple_stem = simplify_title(&stem);
        if let Some((left, right)) = split_name_pair(&stem) {
            push_pair(&mut pairs, &left, &right);
            push_pair(&mut pairs, &right, &left);
            push_pair(&mut pairs, &left, "");
            push_pair(&mut pairs, &right, "");
        } else {
            push_pair(&mut pairs, &stem, "");
        }
        if simple_stem != stem {
            push_pair(&mut pairs, &simple_stem, "");
            if let Some((left, right)) = split_name_pair(&simple_stem) {
                push_pair(&mut pairs, &left, &right);
                push_pair(&mut pairs, &right, &left);
                push_pair(&mut pairs, &left, "");
                push_pair(&mut pairs, &right, "");
            }
        }
    }
    pairs
}

/// 多歌手标签只取第一位（分隔符 / 、 , ， & ; ；）
fn first_artist(artist: &str) -> Option<&str> {
    artist
        .split(|c| matches!(c, '/' | '、' | ',' | '，' | '&' | ';' | '；'))
        .map(str::trim)
        .find(|s| !s.is_empty())
}

/// 把「A - B」「A-B」这类文件名拆成两段；拆不出返回 None
fn split_name_pair(stem: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — ", "-", "–", "—", "－"] {
        if let Some((left, right)) = stem.split_once(sep) {
            let left = left.trim();
            let right = right.trim();
            if !left.is_empty() && !right.is_empty() {
                return Some((left.to_string(), right.to_string()));
            }
        }
    }
    None
}

/// 给一条搜索结果打分；返回 `None` 表示歌名完全对不上，这条结果不能用。
///
/// 正向（候选歌名 ↔ 歌曲名、候选歌手 ↔ 歌手）与反向（候选歌手 ↔ 歌曲名、候选歌名 ↔ 歌手）
/// 取高分；反向只在候选歌手非空时才算，否则「按歌名搜出来的同歌手其他歌」会被误当成命中。
fn score_match(song_name: &str, song_singer: &str, wanted_title: &str, wanted_artist: &str) -> Option<i32> {
    let song_name = song_name.to_lowercase();
    let song_singer = song_singer.to_lowercase();
    let title = wanted_title.trim().to_lowercase();
    let artist = wanted_artist.trim().to_lowercase();

    let title_score = |wanted: &str| -> Option<i32> {
        if wanted.is_empty() {
            return None;
        }
        if song_name == wanted {
            Some(6)
        } else if song_name.contains(wanted) || wanted.contains(&song_name) {
            Some(3)
        } else {
            None
        }
    };
    let artist_score = |wanted: &str| -> i32 {
        if !wanted.is_empty() && (song_singer.contains(wanted) || wanted.contains(&song_singer)) {
            4
        } else {
            0
        }
    };

    let mut best = title_score(&title).map(|score| score + artist_score(&artist));
    if !artist.is_empty() {
        if let Some(score) = title_score(&artist) {
            let swapped = score + artist_score(&title);
            best = Some(best.map_or(swapped, |current| current.max(swapped)));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(pairs: &[(String, String)], title: &str, artist: &str) -> bool {
        pairs.iter().any(|(t, a)| t == title && a == artist)
    }

    #[test]
    fn candidates_prefer_song_plus_artist() {
        let c = search_candidates("千千阙歌", "陈慧娴", Some("03. 千千阙歌-陈慧娴"));
        assert_eq!(c[0], ("千千阙歌".to_string(), "陈慧娴".to_string()));
        assert!(has(&c, "陈慧娴", "千千阙歌"));
        assert!(has(&c, "千千阙歌", ""));
        assert!(has(&c, "陈慧娴", ""));
        // 文件名两种顺序 + 单字段都在候选里
        assert!(has(&c, "千千阙歌", "陈慧娴"));
        assert!(has(&c, "千千阙歌", ""));
    }

    #[test]
    fn candidates_cover_swapped_tags_and_unknown_singer() {
        // 标签写反（歌名=贺一航，歌手=一个人的寂寞两个人的错）
        let c = search_candidates("贺一航", "一个人的寂寞两个人的错", None);
        assert_eq!(c[0], ("贺一航".to_string(), "一个人的寂寞两个人的错".to_string()));
        assert!(has(&c, "一个人的寂寞两个人的错", "贺一航"));
        assert!(has(&c, "一个人的寂寞两个人的错", ""));

        // 歌手未知：仍然单搜歌名 + 拆文件名
        let c = search_candidates("Alone-Alan Walker", "未知歌手", Some("Alone-Alan Walker"));
        assert!(has(&c, "Alone-Alan Walker", ""));
        assert!(has(&c, "Alone", "Alan Walker"));
        assert!(has(&c, "Alan Walker", "Alone"));
        assert!(has(&c, "Alone", ""));
        assert!(has(&c, "Alan Walker", ""));
    }

    #[test]
    fn candidates_handle_spaceless_and_spaced_dash_and_track_prefix() {
        let c = search_candidates("track01", "未知歌手", Some("01 一生有你 - 水木年华"));
        assert!(has(&c, "一生有你", "水木年华"));
        assert!(has(&c, "水木年华", "一生有你"));
        assert!(has(&c, "一生有你", ""));

        let c = search_candidates("色白", "未知歌手", Some("色白-张三"));
        assert!(has(&c, "色白", "张三"));
        assert!(has(&c, "张三", "色白"));
        assert!(has(&c, "张三", ""));
    }

    #[test]
    fn candidates_trim_brackets_and_multi_artists() {
        let c = search_candidates("月牙湾", "丫蛋蛋、沈虫虫", None);
        assert!(has(&c, "月牙湾", "丫蛋蛋、沈虫虫"));
        assert!(has(&c, "月牙湾", "丫蛋蛋"));
        assert!(has(&c, "月牙湾", ""));

        let c = search_candidates("年轮说 (原作者版)", "万万小宇宙", None);
        assert!(has(&c, "年轮说", "万万小宇宙"));
        assert!(has(&c, "年轮说", ""));
    }

    #[test]
    fn scoring_rejects_artist_only_hits() {
        // 只搜歌手名时返回他的其他歌，歌名对不上 → 不能算命中
        assert_eq!(score_match("海棠花开", "贺一航", "贺一航", ""), None);
        assert_eq!(score_match("布拉格广场", "蔡依林/周杰伦", "周杰伦", ""), None);
        // 歌名对上、歌手不对 → 低分但不是 None
        assert_eq!(score_match("嚣张", "李艺皓", "嚣张", "en"), Some(6));
        // 歌名+歌手都对上
        assert_eq!(score_match("一生有你", "水木年华", "一生有你", "水木年华"), Some(10));
        // 反向：候选是「歌手 + 歌名」（标签写反）
        assert_eq!(
            score_match("一不小心(我觉得自己好傻)", "颜小健/Estrella", "颜小健", "一不小心"),
            Some(7)
        );
    }

    #[test]
    fn scoring_allows_substring_title_match() {
        assert_eq!(score_match("一帘幽梦（《一帘幽梦》主题曲）", "许茹芸", "一帘幽梦", "许茹芸"), Some(7));
        assert_eq!(score_match("千千阙歌", "陈慧娴", "千千阙歌（陈慧娴）", ""), Some(3));
        assert_eq!(score_match("不相干的歌", "路人", "千千阙歌", ""), None);
    }

    /// 歌词行格式化成 LRC：毫秒单位（与播放位置一致），不能按微秒除
    #[test]
    fn format_lrc_uses_milliseconds() {
        let lines = vec![
            (0, "作词 : 某人\n".to_string()),
            (121_500, "第一句\n".to_string()),
            (3_661_230, "最后一句\n".to_string()),
        ];
        let text = format_lrc(&lines);
        assert_eq!(
            text,
            "[00:00.00]作词 : 某人\n[02:01.50]第一句\n[61:01.23]最后一句\n"
        );
    }

    /// 歌词缓存路径不能把「成龙/金喜善」这种带斜杠的歌手名当成子目录
    #[test]
    fn lyric_cache_path_sanitizes_separators() {
        let path = lyric_cache_file("美丽的神话", "成龙/金喜善", "神话 电影原声带");
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            "美丽的神话-成龙／金喜善-神话 电影原声带.lrc"
        );
        assert_eq!(path.parent().unwrap(), LYRICS.as_path());
    }

    /// 真实接口回归（cargo test -- --ignored --nocapture）：
    /// 覆盖 标签写反 / 文件名「歌名-歌手」/ 歌手信息错误 三种情况。
    #[test]
    #[ignore = "需要联网访问 music.163.com"]
    fn live_match_song_cases() {
        let ctx = crate::glib::MainContext::new();
        let result = ctx.with_thread_default(|| {
            ctx.block_on(async {
                let mut ncm = NcmClient::new();
                let _ = ncm.set_proxy("http://127.0.0.1:7890".to_string());
                let cases: [(&str, &str, Option<&str>, bool, &str); 6] = [
                    ("贺一航", "一个人的寂寞两个人的错", Some("一个人的寂寞两个人的错-贺一航"), true, "一个人的寂寞两个人的错"),
                    // 联想接口搜不到 周杰伦 的七里香，只能搜到同名上传（歌词是别的歌），应判为不匹配
                    ("周杰伦", "七里香", Some("七里香-周杰伦"), false, ""),
                    ("Alone-Alan Walker", "未知歌手", Some("Alone-Alan Walker"), true, "Alone"),
                    ("我爱他", "丁当", Some("丁当 - 我爱他"), true, "我爱他"),
                    ("嚣张", "en", Some("en - 嚣张"), true, "嚣张"),
                    // 匹配时优先挑有歌词的候选（旧的同名上传没歌词，会显示“无歌词”）
                    ("半糖主义", "S.H.E", Some("半糖主义 - S.H.E"), true, "半糖主义"),
                ];
                for (name, singer, stem, should_match, expect) in cases {
                    let matched = ncm.match_song(name, singer, stem).await;
                    let got = matched.map(|s| format!("{} - {}", s.name, s.singer));
                    println!("[{name} / {singer}] => {got:?}");
                    if !should_match {
                        assert!(got.is_none(), "期望不匹配，实际 {got:?}");
                        continue;
                    }
                    let ok = got
                        .as_deref()
                        .map(|g| g.to_lowercase().contains(&expect.to_lowercase()))
                        .unwrap_or(false);
                    assert!(ok, "期望歌名含「{expect}」，实际 {got:?}");
                }

                // 歌词页右键「手动搜索」用到的两个接口：关键词搜候选 + 拉取指定曲目歌词
                let candidates = ncm
                    .search_song_candidates("千千阙歌 陈慧娴")
                    .await
                    .unwrap_or_default();
                println!(
                    "手动搜索候选: {:?}",
                    candidates
                        .iter()
                        .map(|s| format!("{} - {}", s.name, s.singer))
                        .collect::<Vec<_>>()
                );
                assert!(!candidates.is_empty(), "手动搜索应有候选");
                let chosen = candidates
                    .iter()
                    .find(|s| s.name.contains("千千阙歌"))
                    .expect("候选里应有千千阙歌")
                    .clone();
                let lines = ncm
                    .fetch_lyrics_lines(&chosen)
                    .await
                    .expect("拉取指定曲目歌词");
                println!("手动选词歌词行数: {}", lines.len());
                assert!(!lines.is_empty(), "选中的曲目应有歌词");
            })
        });
        assert!(result.is_ok(), "设置线程 MainContext 失败");
    }
}
