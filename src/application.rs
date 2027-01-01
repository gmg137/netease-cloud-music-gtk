use adw::{prelude::AdwDialogExt, subclass::prelude::*};
use async_channel::{Receiver, Sender, unbounded};
use gettextrs::gettext;
use gio::Settings;
use glib::{WeakRef, clone, source::Priority, timeout_future, timeout_future_seconds};
use gtk::{gio, glib, prelude::*};
use log::*;
use ncm_api::{
    AlbumDetailDynamic, BannersInfo, CookieJar, LoginInfo, PlayListDetailDynamic, SingerInfo,
    SongInfo, SongList, TargetType, TopList,
};
use once_cell::sync::{Lazy, OnceCell};
use std::{
    cell::RefCell,
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::{
    MAINCONTEXT, NeteaseCloudMusicGtk4Window, audio::MprisController, config::VERSION,
    gui::NeteaseCloudMusicGtk4Preferences, model::*, ncmapi::*, path::CACHE, utils::*,
};

// implements Debug for Fn(Targ) using "blanket implementations"
pub trait ActionCallbackTr<TArg>: Fn(TArg) + Sync + Send {}
impl<Targ, Tr: Fn(Targ) + Sync + Send> ActionCallbackTr<Targ> for Tr {}
impl<Targ> std::fmt::Debug for dyn ActionCallbackTr<Targ> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ActionCallback")
    }
}
// wrapper dyn Fn(Targ) => ActionCallback<Targ>
// Note: we can capture glib object with glib::SendWeakRef, but only valied in MainContext thread

// callback is needed as there is no way to lookup the sender object
// alternative methods:
//   unique id for sender object, and store a map
//   sender object create new (sender, receiver) and attach, then action send back
pub type ActionCallback<Targ = ()> = Arc<dyn ActionCallbackTr<Targ>>;

// uid -> 我喜欢的音乐歌单 id 缓存，避免每次点击心动模式都重新拉取歌单
static FAVORITE_PLAYLIST_ID: Lazy<Mutex<Option<(u64, u64)>>> = Lazy::new(|| Mutex::new(None));
// 最近一次已发起歌词请求的歌曲 id，避免同一首歌重复拉取
static LAST_LYRICS_ID: AtomicU64 = AtomicU64::new(0);
// 本地歌曲没有 .lrc 时记住，避免每次位置更新重复读盘
static NO_LOCAL_LYRICS_ID: AtomicU64 = AtomicU64::new(0);

// 本地歌曲在线匹配失败的记录（id -> 时间）：5 分钟内不再重复请求，避免刷接口
static LOCAL_META_FAILED: Lazy<Mutex<std::collections::HashMap<u64, std::time::Instant>>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

fn local_meta_recently_failed(id: u64) -> bool {
    let Ok(mut map) = LOCAL_META_FAILED.lock() else {
        return false;
    };
    match map.get(&id) {
        Some(at) if at.elapsed().as_secs() < 300 => true,
        Some(_) => {
            map.remove(&id);
            false
        }
        None => false,
    }
}

fn mark_local_meta_failed(id: u64) {
    if let Ok(mut map) = LOCAL_META_FAILED.lock() {
        map.insert(id, std::time::Instant::now());
    }
}
// 心动模式开启状态，true 表示已开启，再次点击则关闭
pub(crate) static HEARTBEAT_ACTIVE: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));
// 私人漫游（根据喜好播放）开启状态
pub(crate) static PERSONAL_RADIO_ACTIVE: Lazy<Mutex<bool>> = Lazy::new(|| Mutex::new(false));

// 心动模式追加推荐的来源：列表循环（播完最后一首）或列表播完（不循环模式）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeartbeatExtendMode {
    // 列表循环模式播到最后一首
    ListLoop,
    // 不循环模式播完列表
    ListEnd,
}

// 获取「我喜欢的音乐」歌单 ID（uid 级缓存），失败时返回错误 toast 文案
async fn favorite_playlist_id(ncmapi: &NcmClient, uid: u64) -> Result<u64, &'static str> {
    {
        let cache = *FAVORITE_PLAYLIST_ID.lock().unwrap();
        if let Some(pid) = cache
            .filter(|(cached_uid, _)| *cached_uid == uid)
            .map(|(_, pid)| pid)
        {
            return Ok(pid);
        }
    }
    match ncmapi.client.user_song_list(uid, 0, 100).await {
        Ok(sls) => match sls.into_iter().find(|sl| sl.special_type == 5) {
            Some(sl) => {
                *FAVORITE_PLAYLIST_ID.lock().unwrap() = Some((uid, sl.id));
                Ok(sl.id)
            }
            None => {
                error!("未找到我喜欢的音乐歌单: uid={}", uid);
                Err("No Favorite Songs playlist found!")
            }
        },
        Err(err) => {
            error!("获取用户歌单失败: {:?}", err);
            Err("Request for interface failed, please try again!")
        }
    }
}

// 拉取歌词并写入页面；失败、空歌词都给出明确提示，避免一直停在“正在加载歌词...”
/// 批量补全本地歌曲的歌词与封面：只对还缺东西的歌请求，且只发「歌名+歌手」。
/// 每首之间靠 match_song 内部的节流排队，避免触发网易云限流。
async fn prefetch_local_meta(sender: async_channel::Sender<Action>, ncmapi: &NcmClient) {
    let limit: usize = std::env::var("NCM_PREFETCH_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let songs = crate::local_music::library();
    let mut handled = 0usize;
    let mut ok = 0usize;
    let mut misses = 0usize;
    for si in songs {
        let Some(path) = crate::local_music::local_file_of(&si.song_url) else {
            continue;
        };
        let has_lrc = crate::local_music::lyric_file_of(&path).is_some()
            || crate::local_music::has_lyrics(si.id);
        let has_cover = crate::local_music::local_cover_path(si.id).exists()
            || crate::local_music::net_match(si.id)
                .map(|m| !m.pic_url.is_empty())
                .unwrap_or(false);
        if has_lrc && has_cover {
            continue;
        }
        if limit > 0 && handled >= limit {
            break;
        }
        handled += 1;
        let file_stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string());
        let matched = match crate::local_music::net_match(si.id) {
            Some(matched) => Some(matched),
            None => ncmapi
                .match_song(&si.name, &si.singer, file_stem.as_deref())
                .await,
        };
        let Some(matched) = matched else {
            debug!("补全失败（匹配不到）: {} - {}", si.name, si.singer);
            misses += 1;
            // 连续失败多半是接口被限流，先停下来，等下次再补
            if misses >= 5 {
                debug!("连续 {} 首匹配失败，暂停批量补全（可能被限流）", misses);
                break;
            }
            continue;
        };
        misses = 0;
        crate::local_music::save_net_match(si.id, &matched);
        if !matched.pic_url.is_empty() {
            // 补全跑在后台线程，封面刷新交回 GUI 线程
            sender
                .send(Action::ApplyLocalMeta(
                    si.id,
                    matched.album_id,
                    matched.pic_url.clone(),
                ))
                .await
                .ok();
        }
        if !has_lrc {
            match ncmapi.get_lyrics(matched).await {
                Ok(text) if !text.is_empty() => {
                    crate::local_music::save_net_lyric(si.id, &text);
                    ok += 1;
                }
                _ => debug!("补全失败（无歌词）: {} - {}", si.name, si.singer),
            }
        } else {
            ok += 1;
        }
        if handled % 10 == 0 {
            debug!("补全进度：处理 {} 首，成功 {} 首", handled, ok);
        }
    }
    debug!("补全结束：处理 {} 首，成功 {} 首", handled, ok);
}

async fn load_lyrics(window: &NeteaseCloudMusicGtk4Window, ncmapi: &NcmClient, si: SongInfo) {
    window.update_lyrics_text(&gettext("Loading lyrics..."));
    // 本地歌曲：先读同名 .lrc 与内嵌封面；缺哪个就按「歌名+歌手」去网易云匹配
    // （只把歌名/歌手发出去，不涉及路径），补全歌词与封面。
    if let Some(path) = crate::local_music::local_file_of(&si.song_url) {
        let mut lrc = crate::local_music::lyric_file_of(&path)
            .and_then(|lrc| std::fs::read_to_string(lrc).ok())
            .map(|content| crate::local_music::parse_lrc(&content))
            .unwrap_or_default();
        if lrc.is_empty() {
            // 之前批量补全过的在线歌词
            if let Some(cached) = crate::local_music::load_net_lyric(si.id) {
                lrc = cached;
            }
        }
        let cover_ready = crate::local_music::local_cover_path(si.id).exists();
        if !lrc.is_empty() && cover_ready {
            debug!("读取本地歌词：{} 行", lrc.len());
            window.update_lyrics(lrc);
            return;
        }
        if !lrc.is_empty() {
            // 歌词本地有，只补封面
            window.update_lyrics(lrc.clone());
        }

        let matched = match crate::local_music::net_match(si.id) {
            Some(matched) => Some(matched),
            None if local_meta_recently_failed(si.id) => None,
            None => {
                let file_stem = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string());
                match ncmapi
                    .match_song(&si.name, &si.singer, file_stem.as_deref())
                    .await
                {
                    Some(matched) => Some(matched),
                    None => {
                        mark_local_meta_failed(si.id);
                        None
                    }
                }
            }
        };
        let Some(matched) = matched else {
            if lrc.is_empty() {
                debug!("本地歌曲既没有歌词文件也没有匹配到在线曲目: {:?}", path);
                NO_LOCAL_LYRICS_ID.store(si.id, Ordering::Relaxed);
                window.update_lyrics_text(&gettext("No lyrics available"));
            }
            return;
        };
        crate::local_music::save_net_match(si.id, &matched);
        debug!(
            "本地歌曲匹配到在线曲目: {} - {}（专辑 id {}）",
            matched.name, matched.singer, matched.album_id
        );
        if !matched.pic_url.is_empty() {
            window.apply_local_meta(si.id, matched.album_id, &matched.pic_url);
        }
        if lrc.is_empty() {
            match ncmapi.get_lyrics(matched).await {
                Ok(text) if !text.is_empty() => {
                    debug!("在线歌词：{} 行", text.len());
                    crate::local_music::save_net_lyric(si.id, &text);
                    window.update_lyrics(text);
                    return;
                }
                Ok(_) => debug!("在线歌词为空"),
                Err(err) => debug!("在线歌词获取失败: {}", err),
            }
            NO_LOCAL_LYRICS_ID.store(si.id, Ordering::Relaxed);
            window.update_lyrics_text(&gettext("No lyrics available"));
        }
        return;
    }
    match ncmapi.get_lyrics(si).await {
        Ok(lrc) if !lrc.is_empty() => {
            debug!("获取歌词：{} 行", lrc.len());
            window.update_lyrics(lrc);
        }
        Ok(_) => {
            debug!("歌词为空");
            window.update_lyrics_text(&gettext("No lyrics available"));
        }
        Err(e) => {
            debug!("获取歌词失败: {}", e);
            window.update_lyrics_text(&gettext("No lyrics available"));
        }
    }
}

// 拉取符合用户喜好的推荐歌曲（私人FM，失败则退回每日推荐），追加到播放列表并播放第一首
async fn personal_radio_append(
    window: &NeteaseCloudMusicGtk4Window,
    ncmapi: &NcmClient,
    sender: &Sender<Action>,
) -> bool {
    let songs = match ncmapi.client.personal_fm().await {
        Ok(list) if !list.is_empty() => list,
        _ => match ncmapi.client.recommend_songs().await {
            Ok(list) if !list.is_empty() => list,
            Ok(_) => {
                debug!("私人漫游没有可用歌曲");
                return false;
            }
            Err(err) => {
                error!("获取私人漫游歌曲失败: {:?}", err);
                return false;
            }
        },
    };

    let mut songs = songs;
    // append_playlist 会过滤灰歌并去重，返回真正追加的歌曲
    let appended = window.append_playlist(&mut songs);
    match appended.first() {
        Some(song) => {
            window.sync_playlist_position(song.id);
            sender.send(Action::Play(song.to_owned())).await.unwrap();
            true
        }
        None => {
            debug!("私人漫游歌曲全部重复或不可播放");
            false
        }
    }
}

// 列表循环模式追加失败/为空时：从头播放列表第一首
async fn playlist_restart(window: &NeteaseCloudMusicGtk4Window, sender: &Sender<Action>) {
    if let Some(first) = window.playlist_first_restart() {
        sender.send(Action::Play(first.to_owned())).await.unwrap();
    }
}

#[derive(Debug, Clone)]
pub enum Action {
    AddToast(String),

    // (关键字，搜索类型，起始点，数量)
    Search(String, SearchType, u16, u16, ActionCallback<SearchResult>),
    // (url,path,width,height)
    DownloadImage(String, PathBuf, u16, u16, Option<ActionCallback>),
    LikeSongList(u64, bool, Option<ActionCallback>),
    LikeAlbum(u64, bool, Option<ActionCallback>),
    LikeSong(u64, bool, Option<ActionCallback>),
    Moved(SongInfo),
    // 心动模式播放完时扩展推荐（参考歌曲，追加来源）
    HeartbeatExtend(SongInfo, HeartbeatExtendMode),

    // play
    AddPlay(SongInfo),
    PlayNextSong,
    PlayPreviousSong,
    Play(SongInfo),
    ChangeQuality(u32),
    // 载入本地音频：文件与目录混排，目录递归扫描
    LoadLocalFiles(Vec<PathBuf>),
    // 扫描完成：追加到播放列表（第二个参数表示是否立即播放）
    AddLocalSongs(Vec<SongInfo>, bool),
    // 重新扫描已记住的本地音乐目录
    RescanLocal,
    // 批量补全本地歌曲的歌词与封面（只发歌名+歌手）
    PrefetchLocalMeta,
    // 后台补全拿到的匹配结果：刷新本地歌曲封面（GUI 线程应用）
    ApplyLocalMeta(u64, u64, String),
    // 重新扫描结果（GUI 线程应用变更）
    ApplyRescan(Vec<SongInfo>),
    // 清空播放列表中的本地歌曲并忘记目录
    ClearLocal,
    // 本地歌曲收藏切换
    ToggleLocalFav(SongInfo),
    // 从喜爱推荐里移除
    BlockRecommend(SongInfo),
    // 本地音乐页刷新（收藏/推荐变化后）
    RefreshLocalPage,
    PlayStart(SongInfo),
    TogglePlayPause,
    // (歌单, 是否立即播放)
    AddPlayList(Vec<SongInfo>, bool),
    PlayListStart,
    PersistVolume(f64),
    GetSongUrl(SongInfo),
    SetSongUrl(SongInfo),

    // login
    CheckLogin(UserMenuChild, CookieJar),
    Logout,
    InitUserInfo(LoginInfo),
    SwitchUserMenuToPhone,
    SwitchUserMenuToQr,
    SwitchUserMenuToUser(LoginInfo, UserMenuChild),
    GetCaptcha(String, String),
    CaptchaLogin(String, String, String),

    // Qr
    TryUpdateQrCode,
    SetQrImage(PathBuf),
    CheckQrTimeout(String),
    CheckQrTimeoutCb(String),
    SetQrImageTimeout,

    // discover
    InitCarousel,
    InitTopPicks,
    SetupTopPicks(Vec<SongList>),
    InitNewAlbums,
    SetupNewAlbums(Vec<SongList>),
    BannerTo(BannersInfo),

    // toplist
    GetToplist,
    GetToplistSongsList(u64),
    InitTopList(Vec<TopList>),
    UpdateTopList(Vec<SongInfo>),

    // my
    InitMyPage,
    InitMyPageRecSongList(Vec<SongList>),

    // playlist
    ToPlayListLyricsPage(Vec<SongInfo>, SongInfo),
    UpdateLyrics(SongInfo, u64),
    RemoveFromPlayList(SongInfo),

    // 官方风格的大封面歌词页
    ToLyricsPage(SongInfo),
    // 强制重新拉取指定歌曲的歌词
    LoadLyrics(SongInfo),
    // 歌词页右键：重新匹配歌词（清掉旧缓存后重新走多种搜索方式）
    LyricsRematch(SongInfo),
    // 歌词页右键：手动搜索歌词（关键词、当前歌曲、结果回调）
    LyricsSearch(String, SongInfo, ActionCallback<Vec<SongInfo>>),
    LyricsSearchDone(Vec<SongInfo>, ActionCallback<Vec<SongInfo>>),
    // 歌词页右键：应用人工选定的曲目歌词（当前歌曲、选中的在线曲目）
    LyricsApply(SongInfo, SongInfo),
    // 歌词页右键：清除在线歌词匹配/缓存，恢复默认歌词
    LyricsClear(SongInfo),
    // 应用歌词覆盖结果（当前歌曲、选中的曲目、歌词行；歌词行 None = 没拿到）
    ApplyLyricsOverride(SongInfo, Option<SongInfo>, Option<Vec<(u64, String)>>),
    // 根据喜好播放（私人漫游）：开启/关闭切换
    PersonalRadio,
    // 私人漫游续播：当前批次播完时追加新的推荐歌曲
    PersonalRadioExtend,
    // 点击歌词行跳转，单位微秒
    SeekTo(u64),

    // page routing
    ToTopPicksPage,
    ToAllAlbumsPage,
    ToSongListPage(SongList),
    ToAlbumPage(SongList),
    ToRadioPage(SongList),
    ToSingerSongsPage(SingerInfo),
    ToMyPageDailyRec,
    ToMyPageHeartbeat,
    ToMyPageRadio,
    ToMyPageCloudDisk,
    ToMyPageAlbums,
    ToMyPageSonglist,
    PageBack,

    // gst
    GstDurationChanged(u64),
    GstStateChanged(gstreamer_play::PlayState),
    GstVolumeChanged(f64),
    // 播放错误（错误信息, 详细结构, 是否资源忙）：独占输出打不开声卡时由播放条自行回退
    GstPlaybackError(String, String, bool),
    GstCacheDownloadComplete(String),
    ScaleSeekUpdate(u64),
    ScaleValueUpdate,

    InitMpris(MprisController),

    Quit,

    // system tray
    UpdateTrayPlaying(bool),
    UpdateTraySongTitle(String, String, u64),
    ShowMainWindow,
    ShowPlayerBar,
}

mod imp {

    use std::sync::{Arc, RwLock};

    use super::*;

    pub struct NeteaseCloudMusicGtk4Application {
        pub window: OnceCell<WeakRef<NeteaseCloudMusicGtk4Window>>,
        pub sender: Sender<Action>,
        pub receiver: RefCell<Option<Receiver<Action>>>,
        pub unikey: Arc<RwLock<String>>,
        pub ncmapi: RefCell<Option<NcmClient>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for NeteaseCloudMusicGtk4Application {
        const NAME: &'static str = "NeteaseCloudMusicGtk4Application";
        type Type = super::NeteaseCloudMusicGtk4Application;
        type ParentType = adw::Application;
        fn new() -> Self {
            let (sender, r) = unbounded();
            let receiver = RefCell::new(Some(r));
            let window = OnceCell::new();
            let unikey = Arc::new(RwLock::new(String::new()));
            let ncmapi = RefCell::new(None);

            Self {
                window,
                sender,
                receiver,
                unikey,
                ncmapi,
            }
        }
    }

    impl ObjectImpl for NeteaseCloudMusicGtk4Application {
        fn constructed(&self) {
            let obj = self.obj();
            self.parent_constructed();

            obj.setup_gactions();
            obj.setup_cache_clear();
            obj.set_accels_for_action("app.quit", &["<primary>q"]);
            obj.set_accels_for_action("win.search-button", &["<primary>f", "slash"]);
            obj.set_accels_for_action("win.back-button", &["<primary>BackSpace", "Escape"]);
        }
    }

    impl ApplicationImpl for NeteaseCloudMusicGtk4Application {
        // We connect to the activate callback to create a window when the application
        // has been launched. Additionally, this callback notifies us when the user
        // tries to launch a "second instance" of the application. When they try
        // to do that, we'll just present any existing window.
        fn activate(&self) {
            let obj = self.obj();
            let app = obj
                .downcast_ref::<super::NeteaseCloudMusicGtk4Application>()
                .unwrap();

            if let Some(weak_window) = self.window.get() {
                weak_window.upgrade().unwrap().present();
                return;
            }

            let window = app.create_window();
            let _ = self.window.set(window.downgrade());

            // Setup action channel
            let receiver = self.receiver.borrow_mut().take().unwrap();
            MAINCONTEXT.spawn_local_with_priority(
                Priority::HIGH,
                clone!(
                    #[strong]
                    app,
                    async move {
                        while let Ok(action) = receiver.recv().await {
                            app.process_action(action);
                        }
                    }
                ),
            );

            // Ask the window manager/compositor to present the window
            window.present();
        }
    }

    impl GtkApplicationImpl for NeteaseCloudMusicGtk4Application {}
    impl AdwApplicationImpl for NeteaseCloudMusicGtk4Application {}
}

glib::wrapper! {
    pub struct NeteaseCloudMusicGtk4Application(ObjectSubclass<imp::NeteaseCloudMusicGtk4Application>)
        @extends gio::Application, gtk::Application, adw::Application,
        @implements gio::ActionGroup, gio::ActionMap;
}

impl NeteaseCloudMusicGtk4Application {
    pub fn new(application_id: &str, flags: &gio::ApplicationFlags) -> Self {
        glib::Object::builder()
            .property("application-id", application_id)
            .property("flags", flags)
            .build()
    }

    fn create_window(&self) -> NeteaseCloudMusicGtk4Window {
        let imp = self.imp();
        let window = NeteaseCloudMusicGtk4Window::new(&self.clone(), imp.sender.clone());

        window.present();
        window
    }

    pub fn graceful_quit(&self) {
        if let Some(window) = self.imp().window.get().and_then(WeakRef::upgrade) {
            window.imp().graceful_quitting.set(true);
            window.imp().player_controls.save_current_state();
            window.imp().tray_handle.borrow_mut().stop();
        }
        self.quit();
    }

    fn init_ncmapi(&self, cli: NcmClient) -> NcmClient {
        let window = self.imp().window.get().unwrap().upgrade().unwrap();
        let mut ncmapi = cli;
        let proxy_address = window.settings().string("proxy-address").to_string();
        if !proxy_address.is_empty() && ncmapi.set_proxy(proxy_address).is_err() {
            // do nothing
        }
        ncmapi
    }

    fn process_action(&self, action: Action) -> glib::ControlFlow {
        let imp = self.imp();
        if matches!(action, Action::Quit) {
            self.graceful_quit();
            return glib::ControlFlow::Continue;
        }
        if self.active_window().is_none() {
            return glib::ControlFlow::Continue;
        }

        let window = imp.window.get().unwrap().upgrade().unwrap();
        let ncmapi = {
            let ncmapi_opt = { imp.ncmapi.borrow().as_ref().cloned() };
            if let Some(ncmapi) = ncmapi_opt {
                ncmapi
            } else {
                let ncmapi = self.init_ncmapi(NcmClient::new());
                imp.ncmapi.replace(Some(ncmapi.clone()));
                ncmapi
            }
        };

        match action {
            Action::CheckLogin(user_menu, logined_cookie_jar) => {
                let sender = imp.sender.clone();
                let ncmapi = self.init_ncmapi(NcmClient::from_cookie_jar(logined_cookie_jar));
                let s = self.clone();

                MAINCONTEXT.spawn_local_with_priority(Priority::HIGH_IDLE, async move {
                    if !window.is_logined() {
                        match ncmapi.client.login_status().await {
                            Ok(login_info) => {
                                debug!("获取用户信息成功: {:?}", login_info);
                                window.set_uid(login_info.uid);

                                ncmapi.save_cookie_jar_to_file();
                                s.imp().ncmapi.replace(Some(ncmapi));

                                sender
                                    .send(Action::InitUserInfo(login_info.to_owned()))
                                    .await
                                    .unwrap();
                                sender
                                    .send(Action::SwitchUserMenuToUser(login_info, user_menu))
                                    .await
                                    .unwrap();
                                sender.send(Action::InitMyPage).await.unwrap();
                                // 隐藏开关：NCM_PREFETCH=1 启动后自动跑一次批量补全（便于验证）
                                if std::env::var("NCM_PREFETCH").is_ok() {
                                    sender.send(Action::PrefetchLocalMeta).await.unwrap();
                                }
                                sender
                                    .send(Action::AddToast(gettext("Login successful!")))
                                    .await
                                    .unwrap();
                            }
                            Err(err) => {
                                error!("获取用户信息失败！{:?}", err);
                                sender
                                    .send(Action::AddToast(gettext("Login failed!")))
                                    .await
                                    .unwrap();

                                s.imp().ncmapi.replace(None);
                                NcmClient::clean_cookie_file();
                            }
                        }
                    }
                });
            }
            Action::Logout => {
                let sender = imp.sender.clone();
                let s = self.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    ncmapi.client.logout().await;

                    s.imp().ncmapi.replace(None);
                    NcmClient::clean_cookie_file();

                    window.logout();
                    window.switch_my_page_to_logout();
                    sender.send(Action::SwitchUserMenuToQr).await.unwrap();
                    sender
                        .send(Action::AddToast(gettext("Logout!")))
                        .await
                        .unwrap();
                });
            }
            Action::InitUserInfo(login_info) => {
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.user_song_id_list(login_info.uid).await {
                        Ok(song_ids) => {
                            window.set_user_like_songs(&song_ids);
                        }
                        Err(err) => error!("{:?}", err),
                    }
                });
            }
            Action::TryUpdateQrCode => {
                if !window.is_logined() && window.is_user_menu_active(UserMenuChild::Qr) {
                    let sender = imp.sender.clone();
                    MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                        if let Ok((path, unikey)) = ncmapi.create_qrcode().await {
                            sender.send(Action::SetQrImage(path)).await.unwrap();
                            sender.send(Action::CheckQrTimeout(unikey)).await.unwrap();
                        }
                    });
                }
            }
            Action::SetQrImage(path) => {
                window.set_user_qrimage(path);
            }
            Action::CheckQrTimeout(unikey) => {
                if let Ok(key) = imp.unikey.read() {
                    if unikey != *key {
                        let sender = imp.sender.clone();
                        sender
                            .send_blocking(Action::CheckQrTimeoutCb(unikey))
                            .unwrap();
                    }
                }
            }
            Action::CheckQrTimeoutCb(unikey) => {
                debug!("检查登录二维码状态，unikey={}", unikey);
                {
                    let mut key = imp.unikey.write().unwrap();
                    *key = unikey.clone();
                }
                let sender = imp.sender.clone();
                let key = imp.unikey.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let mut send_toast = true;
                    loop {
                        {
                            let key = key.read().unwrap();
                            if *key != unikey {
                                warn!("unikey 已失效，unikey={}", unikey);
                                break;
                            }
                        }
                        match  ncmapi.client.login_qr_check(unikey.to_owned()).await {
                            Ok(msg) => {
                                match msg.code {
                                    // 已过期
                                    800 => {
                                        debug!("二维码已过期，unikey={}", unikey);
                                        sender.send(Action::SetQrImageTimeout).await.unwrap();
                                        break;
                                    }
                                    // 等待扫码
                                    801 => {
                                        debug!("等待扫码，unikey={}", unikey);
                                    },
                                    // 等待确认
                                    802 => {
                                        debug!("等待app端确认，unikey={}", unikey);
                                        if send_toast {
                                            sender
                                                .send(Action::AddToast(gettext("Have scanned the QR code, waiting for confirmation!")))
                                                .await.unwrap();
                                            send_toast = false;
                                        }
                                    }
                                    // 登录成功
                                    803 => {
                                        debug!("扫码登录成功，unikey={}", unikey);
                                        let cookie_jar = ncmapi.client.cookie_jar().cloned().unwrap_or_else(|| {
                                            error!("No login cookie found");
                                            CookieJar::new()
                                        });
                                        sender.send(Action::CheckLogin(UserMenuChild::Qr, cookie_jar)).await.unwrap();
                                        break;
                                    }
                                    _ => break,
                                }
                            },
                            Err(err) => error!("{:?}", err),
                        }
                        timeout_future_seconds(1).await;
                    }
                });
            }
            Action::SetQrImageTimeout => {
                window.set_user_qrimage_timeout();
            }
            Action::SwitchUserMenuToPhone => {
                window.switch_user_menu_to_phone();
            }
            Action::SwitchUserMenuToQr => {
                window.switch_user_menu_to_qr();
            }
            Action::GetCaptcha(ctcode, phone) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.captcha(ctcode, phone).await {
                        Ok(..) => {
                            debug!("发送获取验证码请求...");
                            sender
                            .send(Action::AddToast(gettext(
                                "Please pay attention to check the cell phone verification code!",
                            )))
                            .await.unwrap();
                        }
                        Err(err) => {
                            warn!("获取验证码失败! {:?}", err);
                            sender
                                .send(Action::AddToast(gettext(
                                    "Failed to get verification code!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::CaptchaLogin(ctcode, phone, captcha) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    debug!("使用验证码登录：{}", captcha);
                    if let Ok(_login_info) =
                        ncmapi.client.login_cellphone(ctcode, phone, captcha).await
                    {
                        let cookie_jar = ncmapi.client.cookie_jar().cloned().unwrap_or_else(|| {
                            error!("No login cookie found");
                            CookieJar::new()
                        });
                        sender
                            .send(Action::CheckLogin(UserMenuChild::Phone, cookie_jar))
                            .await
                            .unwrap();
                    } else {
                        error!("登录失败！");
                        sender
                            .send(Action::AddToast(gettext("Login failed!")))
                            .await
                            .unwrap();
                    }
                });
            }
            Action::SwitchUserMenuToUser(login_info, menu) => {
                window.switch_user_menu_to_user(login_info.clone(), menu);
                let avatar_url = login_info.avatar_url;
                let mut path = CACHE.clone();
                path.push("avatar.jpg");
                window.set_avatar(avatar_url, path);
            }
            Action::AddToast(mes) => {
                window.add_toast(mes);
            }
            Action::InitCarousel => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.banners().await {
                        Ok(banners) => {
                            debug!("获取轮播信息: {:?}", banners);
                            for banner in banners {
                                window.add_carousel(banner);
                            }

                            // auto check login after banners
                            // https://github.com/Binaryify/NeteaseCloudMusicApi/issues/1217
                            if let Some(cookie_jar) = NcmClient::load_cookie_jar_from_file() {
                                sender
                                    .send(Action::CheckLogin(UserMenuChild::Qr, cookie_jar))
                                    .await
                                    .unwrap();
                            }
                        }
                        Err(err) => {
                            error!("获取首页轮播信息失败！{:?}", err);
                            timeout_future(Duration::from_millis(500)).await;
                            sender.send(Action::InitCarousel).await.unwrap();
                        }
                    }
                });
            }
            Action::InitTopPicks => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.top_song_list("全部", "hot", 0, 8).await {
                        Ok(song_list) => {
                            debug!("获取热门推荐信息：{:?}", song_list);
                            sender.send(Action::SetupTopPicks(song_list)).await.unwrap();
                        }
                        Err(err) => {
                            error!("获取热门推荐信息失败！{:?}", err);
                            timeout_future(Duration::from_millis(500)).await;
                            sender.send(Action::InitTopPicks).await.unwrap();
                        }
                    }
                });
            }
            Action::ToTopPicksPage => {
                let page = window.init_picks_songlist();
                window.page_new(&page, gettext("all top picks").as_str(), "ToTopPicksPage");
                let page = page.downgrade();

                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if let Some(SearchResult::SongLists(sls)) = window
                        .action_search(ncmapi, String::new(), SearchType::TopPicks, 0, 50)
                        .await
                    {
                        if let Some(page) = page.upgrade() {
                            page.update_songlist(&sls);
                        }
                    }
                });
            }
            Action::DownloadImage(url, path, width, height, callback) => {
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if ncmapi
                        .client
                        .download_img(url, path, width, height)
                        .await
                        .is_ok()
                    {
                        if let Some(cb) = callback {
                            cb(());
                        }
                    }
                });
            }
            Action::SetupTopPicks(song_list) => {
                window.setup_top_picks(song_list);
            }
            Action::InitNewAlbums => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.new_albums("ALL", 0, 8).await {
                        Ok(song_list) => {
                            debug!("获取新碟上架信息：{:?}", song_list);
                            sender
                                .send(Action::SetupNewAlbums(song_list))
                                .await
                                .unwrap();
                        }
                        Err(err) => {
                            error!("获取新碟上架信息失败！{:?}", err);
                            timeout_future(Duration::from_millis(500)).await;
                            sender.send(Action::InitNewAlbums).await.unwrap();
                        }
                    }
                });
            }
            Action::ToAllAlbumsPage => {
                let page = window.init_all_albums();

                window.page_new(&page, gettext("all new albums").as_str(), "ToAllAlbumsPage");
                let page = page.downgrade();

                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if let Some(SearchResult::SongLists(sls)) = window
                        .action_search(ncmapi, String::new(), SearchType::AllAlbums, 0, 50)
                        .await
                    {
                        if let Some(page) = page.upgrade() {
                            page.update_songlist(&sls);
                        }
                    }
                });
            }
            Action::SetupNewAlbums(song_list) => {
                window.setup_new_albums(song_list);
            }
            Action::BannerTo(banner) => {
                let sender = imp.sender.clone();
                match banner.target_type {
                    TargetType::Song => {
                        MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                            match ncmapi.client.songs_detail(&[banner.target_id]).await {
                                Ok(songs) => {
                                    debug!("获取轮播歌曲信息：{:?}", songs);
                                    if let Some(song) = songs.first() {
                                        sender.send(Action::AddPlay(song.clone())).await.unwrap();
                                    }
                                }
                                Err(err) => {
                                    error!("获取轮播歌曲信息失败！{:?}", err);
                                }
                            }
                        });
                    }
                    TargetType::Album => {
                        MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                            match ncmapi.client.album(banner.target_id).await {
                                Ok(album) => {
                                    debug!("获取轮播专辑信息：{:?}", album);
                                    let page = window.init_songlist_page(
                                        &SongList {
                                            id: album.id,
                                            name: album.name.to_owned(),
                                            cover_img_url: album.pic_url.to_owned(),
                                            author: album.artist_name.to_owned(),
                                            special_type: 0,
                                        },
                                        true,
                                    );
                                    window.page_new(&page, &album.name, "Album");
                                    let page = page.downgrade();
                                    let detal_dynamic_as =
                                        ncmapi.client.album_detail_dynamic(album.id);
                                    let dy = detal_dynamic_as.await.unwrap_or_else(|err| {
                                        error!("{:?}", err);
                                        AlbumDetailDynamic::default()
                                    });
                                    let detail = SongListDetail::Album(album, dy);
                                    if let Some(page) = page.upgrade() {
                                        window.update_songlist_page(page, &detail);
                                    }
                                }
                                Err(err) => {
                                    error!("获取轮播专辑信息失败！{:?}", err);
                                }
                            }
                        });
                    }
                    TargetType::Unknown => (),
                }
            }
            Action::AddPlay(song_info) => {
                window.add_play(song_info.clone());
                let sender = imp.sender.clone();
                sender.send_blocking(Action::Play(song_info)).unwrap();
            }
            Action::PlayNextSong => {
                window.play_next();
            }
            Action::PlayPreviousSong => {
                window.play_prev();
            }
            Action::Play(song_info) if crate::local_music::is_local(&song_info.song_url) => {
                // 本地歌曲直接播放，不请求接口；文件已不存在则移除条目并跳下一首
                let exists = crate::local_music::local_file_of(&song_info.song_url)
                    .map(|path| path.is_file())
                    .unwrap_or(false);
                let sender = imp.sender.clone();
                if exists {
                    window.sync_playlist_position(song_info.id);
                    sender.send_blocking(Action::PlayStart(song_info)).unwrap();
                } else {
                    MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                        sender
                            .send(Action::AddToast(gettext_f(
                                "Local file not found: {name}",
                                &[("name", &song_info.name)],
                            )))
                            .await
                            .unwrap();
                        window.remove_from_playlist(song_info);
                        timeout_future_seconds(2).await;
                        sender.send(Action::PlayNextSong).await.unwrap();
                    });
                }
            }
            Action::Play(song_info) => {
                let sender = imp.sender.clone();
                let music_rate = song_info
                    .quality
                    .selected
                    .map(NcmClient::get_quality_index)
                    .unwrap_or_else(|| window.settings().uint("music-rate"));
                let path = crate::path::get_music_cache_path(song_info.id, music_rate);

                if !path.exists() {
                    MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                        if song_info.song_url.is_empty() {
                            if let Ok(song_url) =
                                ncmapi.songs_url(&[song_info.id], music_rate).await
                            {
                                debug!("获取歌曲播放链接: {:?}", song_url);
                                if let Some(song_url) = song_url.first() {
                                    let mut song_info = song_info;
                                    song_info.song_url = song_url.url.to_owned();
                                    song_info.quality.actual = Some(song_url.quality);
                                    if !song_info.quality.available.contains(&song_url.quality) {
                                        song_info.quality.available.push(song_url.quality);
                                    }
                                    if song_info.quality.selected.is_none() {
                                        song_info.quality.selected = Some(song_url.quality);
                                    }
                                    sender.send(Action::PlayStart(song_info)).await.unwrap();
                                } else {
                                    error!("获取歌曲播放链接失败: {:?}", &[song_info.id]);
                                    sender
                                        .send(Action::AddToast(gettext_f(
                                            "Get [{name}] Playback link failed!",
                                            &[("name", &song_info.name)],
                                        )))
                                        .await
                                        .unwrap();
                                    timeout_future_seconds(2).await;
                                    sender.send(Action::PlayNextSong).await.unwrap();
                                }
                            } else {
                                error!("获取歌曲播放链接失败: {:?}", &[song_info.id]);
                                sender
                                    .send(Action::AddToast(gettext_f(
                                        "Get [{name}] Playback link failed!",
                                        &[("name", &song_info.name)],
                                    )))
                                    .await
                                    .unwrap();
                                timeout_future_seconds(2).await;
                                sender.send(Action::PlayNextSong).await.unwrap();
                            }
                        } else {
                            sender.send(Action::PlayStart(song_info)).await.unwrap();
                        }
                    });
                } else {
                    let song_info = SongInfo {
                        song_url: format!("file://{}", path.to_str().unwrap().to_owned()),
                        ..song_info
                    };
                    sender.send_blocking(Action::PlayStart(song_info)).unwrap();
                }
            }
            Action::PlayStart(song_info) => {
                // 启用桌面歌词
                if window.settings().boolean("desktop-lyrics") {
                    let sender = imp.sender.clone();
                    sender
                        .send_blocking(Action::UpdateLyrics(song_info.to_owned(), 0))
                        .unwrap();
                };
                debug!("播放歌曲: {:?}", song_info);

                let sender = imp.sender.clone();
                sender
                    .send_blocking(Action::UpdateTraySongTitle(
                        song_info.name.clone(),
                        song_info.singer.clone(),
                        song_info.album_id,
                    ))
                    .unwrap();
                sender
                    .send_blocking(Action::UpdateTrayPlaying(true))
                    .unwrap();

                window.play(song_info);
            }
            Action::ChangeQuality(music_rate) => {
                window.settings().set_uint("music-rate", music_rate).ok();
                if let Some(mut song_info) = window.prepare_quality_change() {
                    if song_info.id != 0 {
                        let sender = imp.sender.clone();
                        MAINCONTEXT.spawn_local_with_priority(
                            Priority::DEFAULT_IDLE,
                            async move {
                                match ncmapi.songs_url(&[song_info.id], music_rate).await {
                                    Ok(song_url) if !song_url.is_empty() => {
                                        let song_url = &song_url[0];
                                        debug!("切换音质获取播放链接: {:?}", song_url);
                                        song_info.song_url = song_url.url.to_owned();
                                        song_info.quality.actual = Some(song_url.quality);
                                        song_info.quality.selected = Some(song_url.quality);
                                        if !song_info.quality.available.contains(&song_url.quality)
                                        {
                                            song_info.quality.available.push(song_url.quality);
                                        }
                                        // 服务端降级（多为账号没有对应音质权益）时说明原因
                                        let requested = NcmClient::get_quality(music_rate);
                                        if NcmClient::get_quality_index(song_url.quality)
                                            < NcmClient::get_quality_index(requested)
                                        {
                                            let toast = gettext_f(
                                                "Quality limited to {actual} (no {requested} entitlement)",
                                                &[
                                                    ("actual", &quality_name(song_url.quality)),
                                                    ("requested", &quality_name(requested)),
                                                ],
                                            );
                                            sender.send(Action::AddToast(toast)).await.unwrap();
                                        }
                                        sender.send(Action::PlayStart(song_info)).await.unwrap();
                                    }
                                    _ => {
                                        error!(
                                            "切换音质获取播放链接失败: {:?}",
                                            &[song_info.id]
                                        );
                                        sender
                                            .send(Action::AddToast(gettext(
                                                "This quality is not available, keep the current one.",
                                            )))
                                            .await
                                            .unwrap();
                                    }
                                }
                            },
                        );
                    }
                }
            }
            Action::ToSongListPage(songlist) => {
                let page = window.init_songlist_page(&songlist, false);
                window.page_new(&page, &songlist.name, "ToSongListPage");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let detal_dynamic_as = ncmapi.client.songlist_detail_dynamic(songlist.id);
                    match ncmapi.client.song_list_detail(songlist.id).await {
                        Ok(detail) => {
                            debug!("获取歌单详情: {:?}", detail);
                            let dy = detal_dynamic_as.await.unwrap_or_else(|err| {
                                error!("{:?}", err);
                                PlayListDetailDynamic::default()
                            });
                            let detail = SongListDetail::PlayList(detail, dy);
                            if let Some(page) = page.upgrade() {
                                window.update_songlist_page(page, &detail);
                            }
                        }
                        Err(err) => {
                            error!("获取歌单详情失败: {:?}", err);
                            if let Some(page) = page.upgrade() {
                                page.set_property("loading", false);
                            }
                            sender
                                .send(Action::AddToast(gettext(
                                    "Failed to get song list details!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::PersistVolume(value) => {
                window.persist_volume(value);
            }
            Action::GetSongUrl(song_info) => {
                let sender = imp.sender.clone();
                let music_rate = song_info
                    .quality
                    .selected
                    .map(NcmClient::get_quality_index)
                    .unwrap_or_else(|| window.settings().uint("music-rate"));
                let path = crate::path::get_music_cache_path(song_info.id, music_rate);

                if !path.exists() {
                    MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                        if let Ok(song_url) = ncmapi.songs_url(&[song_info.id], music_rate).await {
                            debug!("获取歌曲播放链接: {:?}", song_url);
                            if let Some(song_url) = song_url.first() {
                                let mut song_info = song_info;
                                song_info.song_url = song_url.url.to_owned();
                                song_info.quality.actual = Some(song_url.quality);
                                if !song_info.quality.available.contains(&song_url.quality) {
                                    song_info.quality.available.push(song_url.quality);
                                }
                                if song_info.quality.selected.is_none() {
                                    song_info.quality.selected = Some(song_url.quality);
                                }
                                sender.send(Action::SetSongUrl(song_info)).await.unwrap();
                            }
                        }
                    });
                } else {
                    let song_info = SongInfo {
                        song_url: format!("file://{}", path.to_str().unwrap().to_owned()),
                        ..song_info
                    };
                    window.set_song_url(song_info);
                }
            }
            Action::SetSongUrl(song_info) => {
                window.set_song_url(song_info);
            }
            Action::ToAlbumPage(songlist) => {
                let page = window.init_songlist_page(&songlist, true);
                window.page_new(&page, &songlist.name, "ToAlbumPage");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let detal_dynamic_as = ncmapi.client.album_detail_dynamic(songlist.id);
                    match ncmapi.client.album(songlist.id).await {
                        Ok(detail) => {
                            debug!("获取专辑详情: {:?}", detail);
                            let dy = detal_dynamic_as.await.unwrap_or_else(|err| {
                                error!("{:?}", err);
                                AlbumDetailDynamic::default()
                            });
                            let detail = SongListDetail::Album(detail, dy);
                            if let Some(page) = page.upgrade() {
                                window.update_songlist_page(page, &detail);
                            }
                        }
                        Err(err) => {
                            error!("获取专辑详情失败: {:?}", err);
                            if let Some(page) = page.upgrade() {
                                page.set_property("loading", false);
                            }
                            sender
                                .send(Action::AddToast(gettext("Failed to get album details!")))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::ToRadioPage(songlist) => {
                let page = window.init_songlist_page(&songlist, true);
                window.page_new(&page, &songlist.name, "ToRadioPage");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.radio_program(songlist.id, 0, 1001).await {
                        Ok(detail) => {
                            debug!("获取电台详情: {:?}", detail);
                            let detail = SongListDetail::Radio(detail);
                            if let Some(page) = page.upgrade() {
                                window.update_songlist_page(page, &detail);
                            }
                        }
                        Err(err) => {
                            error!("获取电台详情失败: {:?}", err);
                            if let Some(page) = page.upgrade() {
                                page.set_property("loading", false);
                            }
                            sender
                                .send(Action::AddToast(gettext("Failed to get radio details!")))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::AddPlayList(sis, is_play) => {
                window.add_playlist(sis, is_play);
            }
            Action::LoadLocalFiles(paths) => {
                let sender = imp.sender.clone();
                // 目录可能很大，扫描与标签解析放后台线程，避免卡住界面
                std::thread::spawn(move || {
                    let mut files: Vec<PathBuf> = Vec::new();
                    let mut dirs = 0;
                    for path in paths {
                        if path.is_dir() {
                            crate::local_music::remember_dir(&path);
                            dirs += 1;
                            files.extend(crate::local_music::scan_dir(&path));
                        } else if crate::local_music::is_audio_file(&path) {
                            files.push(path);
                        }
                    }
                    files.sort();
                    files.dedup();
                    let songs: Vec<SongInfo> = files
                        .iter()
                        .filter_map(|file| crate::local_music::song_info_from_path(file))
                        .collect();
                    debug!(
                        "本地扫描：目录 {} 个，候选文件 {} 个，可播放 {} 首",
                        dirs,
                        files.len(),
                        songs.len()
                    );
                    sender.send_blocking(Action::AddLocalSongs(songs, true)).ok();
                });
            }
            Action::AddLocalSongs(songs, play) => {
                let sender = imp.sender.clone();
                if songs.is_empty() {
                    MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                        sender
                            .send(Action::AddToast(gettext(
                                "No playable audio file found in the selection.",
                            )))
                            .await
                            .unwrap();
                    });
                } else {
                    crate::local_music::merge_library(&songs);
                    let window = window.clone();
                    MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                        let added = window.append_local(songs, play);
                        let message = if added == 0 {
                            gettext("These songs are already in the playlist.").to_string()
                        } else {
                            gettext_f(
                                "Added {count} local songs",
                                &[("count", &added.to_string())],
                            )
                        };
                        sender.send(Action::AddToast(message)).await.unwrap();
                    });
                }
            }
            Action::PrefetchLocalMeta => {
                let ncmapi_ = ncmapi.clone();
                let sender = imp.sender.clone();
                // 补全要连网、会退避重试，跑在 GTK 主上下文里会把整个界面冻住：
                // 用独立的 MainContext 在后台线程里驱动这些 future，结果经 sender 回投。
                std::thread::spawn(move || {
                    let ctx = crate::glib::MainContext::new();
                    if let Err(err) = ctx.with_thread_default(|| {
                        ctx.block_on(prefetch_local_meta(sender, &ncmapi_));
                    }) {
                        error!("批量补全线程未能设置 MainContext：{}", err);
                    }
                });
            }
            Action::ApplyLocalMeta(id, album_id, pic_url) => {
                window.apply_local_meta(id, album_id, &pic_url);
            }
            Action::RescanLocal => {
                let sender = imp.sender.clone();
                std::thread::spawn(move || {
                    if crate::local_music::local_dirs().is_empty() {
                        sender
                            .send_blocking(Action::AddToast(gettext(
                                "No local music folder remembered yet.",
                            )))
                            .ok();
                        return;
                    }
                    let files = crate::local_music::scan_all();
                    let songs: Vec<SongInfo> = files
                        .iter()
                        .filter_map(|file| crate::local_music::song_info_from_path(file))
                        .collect();
                    debug!("重新扫描本地音乐：{} 首", songs.len());
                    sender.send_blocking(Action::ApplyRescan(songs)).ok();
                });
            }
            Action::ApplyRescan(songs) => {
                let sender = imp.sender.clone();
                let window = window.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let (added, removed, total) = window.apply_rescan(songs);
                    sender
                        .send(Action::AddToast(gettext_f(
                            "Local library: {added} added, {removed} removed, {total} in playlist",
                            &[
                                ("added", &added.to_string()),
                                ("removed", &removed.to_string()),
                                ("total", &total.to_string()),
                            ],
                        )))
                        .await
                        .unwrap();
                });
            }
            Action::ClearLocal => {
                let sender = imp.sender.clone();
                let window = window.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let removed = window.clear_local();
                    sender
                        .send(Action::AddToast(gettext_f(
                            "Removed {count} local songs",
                            &[("count", &removed.to_string())],
                        )))
                        .await
                        .unwrap();
                });
            }
            Action::ToggleLocalFav(song_info) => {
                let path = crate::local_music::local_file_of(&song_info.song_url)
                    .map(|path| path.to_string_lossy().to_string())
                    .unwrap_or_default();
                let fav = crate::local_stats::toggle_fav(song_info.id, &path);
                window.refresh_local_page();
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let msg = if fav {
                        gettext_f("Added to local favorites: {name}", &[("name", &song_info.name)])
                    } else {
                        gettext_f(
                            "Removed from local favorites: {name}",
                            &[("name", &song_info.name)],
                        )
                    };
                    sender.send(Action::AddToast(msg)).await.unwrap();
                });
            }
            Action::BlockRecommend(song_info) => {
                crate::local_stats::block_recommend(song_info.id);
                window.refresh_local_page();
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    sender
                        .send(Action::AddToast(gettext_f(
                            "Won't recommend again: {name}",
                            &[("name", &song_info.name)],
                        )))
                        .await
                        .unwrap();
                });
            }
            Action::RefreshLocalPage => {
                window.refresh_local_page();
            }
            Action::PlayListStart => {
                window.playlist_start();
            }
            Action::TogglePlayPause => {
                window.toggle_play_pause();
            }
            Action::LikeSongList(id, is_like, callback) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if ncmapi.client.song_list_like(is_like, id).await {
                        debug!("收藏/取消收藏歌单: {:?}", id);
                        if let Some(callback) = callback {
                            callback(());
                        }
                        sender
                            .send(Action::AddToast(if is_like {
                                gettext("Song list have been collected!")
                            } else {
                                gettext("Song list have been uncollected!")
                            }))
                            .await
                            .unwrap();
                    } else {
                        error!("收藏/取消收藏歌单失败: {:?}", id);
                        sender
                            .send(Action::AddToast(if is_like {
                                gettext("Failed to collect song list!")
                            } else {
                                gettext("Failed to uncollect song list!")
                            }))
                            .await
                            .unwrap();
                    }
                });
            }
            Action::LikeAlbum(id, is_like, callback) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if ncmapi.client.album_like(is_like, id).await {
                        debug!("收藏/取消收藏专辑: {:?}", id);
                        if let Some(callback) = callback {
                            callback(());
                        }
                        sender
                            .send(Action::AddToast(if is_like {
                                gettext("Album have been collected!")
                            } else {
                                gettext("Album have been uncollected!")
                            }))
                            .await
                            .unwrap();
                    } else {
                        error!("收藏/取消收藏专辑失败: {:?}", id);
                        sender
                            .send(Action::AddToast(if is_like {
                                gettext("Failed to collect album!")
                            } else {
                                gettext("Failed to uncollect album!")
                            }))
                            .await
                            .unwrap();
                    }
                });
            }
            Action::LikeSong(id, _, _) if crate::local_music::is_local_id(id) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    sender
                        .send(Action::AddToast(gettext(
                            "Local songs can't be collected to your account.",
                        )))
                        .await
                        .unwrap();
                });
            }
            Action::LikeSong(id, is_like, callback) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if ncmapi.client.like_v1(is_like, id).await {
                        debug!("收藏/取消收藏歌曲: {:?}", id);
                        window.set_like_song(id, is_like);
                        sender
                            .send(Action::AddToast(if is_like {
                                gettext("Songs have been collected!")
                            } else {
                                gettext("Songs have been uncollected!")
                            }))
                            .await
                            .unwrap();
                        if let Some(callback) = callback {
                            callback(());
                        }
                    } else {
                        error!("收藏/取消收藏歌曲失败: {:?}", id);
                        sender
                            .send(Action::AddToast(if is_like {
                                gettext("Failed to collect songs!")
                            } else {
                                gettext("Failed to uncollect songs!")
                            }))
                            .await
                            .unwrap();
                    }
                });
            }
            Action::Moved(si) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    // toggle：已开启则直接关闭，不再拉取/追加
                    let is_active = { *HEARTBEAT_ACTIVE.lock().unwrap() };
                    if is_active {
                        *HEARTBEAT_ACTIVE.lock().unwrap() = false;
                        window.set_heartbeat_active(false);
                        sender
                            .send(Action::AddToast(gettext("Intelligent Mode Off")))
                            .await
                            .unwrap();
                        return;
                    }

                    let uid = window.get_uid();
                    if uid == 0 {
                        sender
                            .send(Action::AddToast(gettext("Please log in first!")))
                            .await
                            .unwrap();
                        return;
                    }

                    let playlist_id = match favorite_playlist_id(&ncmapi, uid).await {
                        Ok(pid) => pid,
                        Err(toast) => {
                            sender.send(Action::AddToast(gettext(toast))).await.unwrap();
                            return;
                        }
                    };

                    match ncmapi
                        .client
                        .playmode_intelligence_list(si.id, playlist_id)
                        .await
                    {
                        Ok(mut pl) => {
                            debug!("获取心动歌曲：{:?}", pl);
                            *HEARTBEAT_ACTIVE.lock().unwrap() = true;
                            window.set_heartbeat_active(true);
                            let mut pla = vec![si];
                            pla.append(&mut pl);
                            sender.send(Action::AddPlayList(pla, false)).await.unwrap();
                            sender
                                .send(Action::AddToast(gettext("Intelligent Mode")))
                                .await
                                .unwrap();
                        }
                        Err(err) => {
                            error!("获取心动歌曲 {} 失败! {:?}", si.name, err);
                            *HEARTBEAT_ACTIVE.lock().unwrap() = false;
                            window.set_heartbeat_active(false);
                            sender
                                .send(Action::AddToast(gettext("Intelligent mode failed!")))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::HeartbeatExtend(si, ext_mode) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if !*HEARTBEAT_ACTIVE.lock().unwrap() {
                        return;
                    }
                    let uid = window.get_uid();
                    if uid == 0 {
                        return;
                    }
                    let playlist_id = match favorite_playlist_id(&ncmapi, uid).await {
                        Ok(pid) => pid,
                        Err(toast) => {
                            sender.send(Action::AddToast(gettext(toast))).await.unwrap();
                            return;
                        }
                    };
                    match ncmapi
                        .client
                        .playmode_intelligence_list(si.id, playlist_id)
                        .await
                    {
                        Ok(pl) => {
                            debug!("追加心动歌曲：{:?}", pl);
                            let mut new_list = pl;
                            let appended = window.append_playlist(&mut new_list);
                            if let Some(song) = appended.first() {
                                // 追加成功：自动播放追加的第一首并同步播放位置
                                window.sync_playlist_position(song.id);
                                sender.send(Action::Play(song.to_owned())).await.unwrap();
                            } else if ext_mode == HeartbeatExtendMode::ListLoop {
                                // 追加为空（全部重复）：列表循环恢复从头播放
                                playlist_restart(&window, &sender).await;
                            }
                        }
                        Err(err) => {
                            error!("获取心动歌曲失败! {:?}", err);
                            if ext_mode == HeartbeatExtendMode::ListLoop {
                                // 追加失败：列表循环恢复从头播放
                                playlist_restart(&window, &sender).await;
                            }
                        }
                    }
                });
            }
            Action::PersonalRadio => {
                let sender = imp.sender.clone();
                debug!("私人漫游：切换请求");
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    // 已开启则关闭，不再拉取
                    if *PERSONAL_RADIO_ACTIVE.lock().unwrap() {
                        *PERSONAL_RADIO_ACTIVE.lock().unwrap() = false;
                        window.set_personal_radio_active(false);
                        sender
                            .send(Action::AddToast(gettext("Personal Radio Off")))
                            .await
                            .unwrap();
                        return;
                    }

                    if window.get_uid() == 0 {
                        sender
                            .send(Action::AddToast(gettext("Please log in first!")))
                            .await
                            .unwrap();
                        return;
                    }

                    if personal_radio_append(&window, &ncmapi, &sender).await {
                        *PERSONAL_RADIO_ACTIVE.lock().unwrap() = true;
                        window.set_personal_radio_active(true);
                        sender
                            .send(Action::AddToast(gettext("Personal Radio")))
                            .await
                            .unwrap();
                    } else {
                        *PERSONAL_RADIO_ACTIVE.lock().unwrap() = false;
                        window.set_personal_radio_active(false);
                        sender
                            .send(Action::AddToast(gettext(
                                "Failed to get recommended songs!",
                            )))
                            .await
                            .unwrap();
                    }
                });
            }
            Action::PersonalRadioExtend => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if !*PERSONAL_RADIO_ACTIVE.lock().unwrap() {
                        return;
                    }
                    if !personal_radio_append(&window, &ncmapi, &sender).await {
                        // 取不到新歌时回到列表开头，避免播放卡死
                        playlist_restart(&window, &sender).await;
                    }
                });
            }
            Action::GetToplist => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.toplist().await {
                        Ok(toplist) => {
                            debug!("获取排行榜: {:?}", toplist);
                            sender.send(Action::InitTopList(toplist)).await.unwrap();
                        }
                        Err(err) => {
                            error!("获取排行榜失败! {:?}", err);
                            timeout_future(Duration::from_millis(500)).await;
                            sender.send(Action::GetToplist).await.unwrap();
                        }
                    }
                });
            }
            Action::GetToplistSongsList(id) => {
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.song_list_detail(id).await {
                        Ok(detail) => {
                            debug!("获取榜单 {} 详情：{:?}", id, detail);
                            sender
                                .send(Action::UpdateTopList(detail.songs))
                                .await
                                .unwrap();
                        }
                        Err(err) => {
                            error!("获取榜单 {} 失败! {:?}", id, err);
                            sender
                                .send(Action::AddToast(gettext(
                                    "Request for interface failed, please try again!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::InitTopList(toplist) => {
                window.init_toplist(toplist);
            }
            Action::UpdateTopList(sis) => {
                window.update_toplist(sis);
            }
            Action::Search(text, search_type, offset, limit, callback) => {
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let res = window
                        .action_search(ncmapi, text, search_type, offset, limit)
                        .await;
                    if let Some(res) = res {
                        callback(res);
                    }
                });
            }
            Action::ToSingerSongsPage(singer) => {
                let title = &singer.name;
                let page = window.init_search_song_page(title, SearchType::SingerSongs);
                window.page_new(&page, title, "ToSingerSongsPage");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.singer_songs(singer.id).await {
                        Ok(sis) => {
                            debug!("获取歌手单曲：{:?}", sis);
                            if let Some(page) = page.upgrade() {
                                window.update_search_song_page(page, sis);
                            }
                        }
                        Err(err) => {
                            error!("{:?}", err);
                            sender
                                .send(Action::AddToast(gettext(
                                    "Request for interface failed, please try again!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::ToMyPageDailyRec => {
                let title = gettext("Daily Recommendation");
                let page = window.init_search_song_page(&title, SearchType::DailyRec);
                window.page_new(&page, &title, "ToMyPageDailyRec");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.recommend_songs().await {
                        Ok(sis) => {
                            debug!("获取每日推荐：{:?}", sis);
                            if let Some(page) = page.upgrade() {
                                window.update_search_song_page(page, sis);
                            }
                        }
                        Err(err) => {
                            error!("{:?}", err);
                            if let Some(p) = page.upgrade() {
                                p.set_property("loading", false);
                            }
                            sender
                                .send(Action::AddToast(gettext(
                                    "Request for interface failed, please try again!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::ToMyPageHeartbeat => {
                let title = gettext("Favorite Songs");
                let page = window.init_search_song_page(&title, SearchType::Heartbeat);
                window.page_new(&page, &title, "ToMyPageHeartbeat");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let uid = window.get_uid();
                    match ncmapi.client.user_song_list(uid, 0, 1).await {
                        Ok(sls) => {
                            debug!("获取心动歌单：{:?}", sls);
                            if !sls.is_empty() {
                                match ncmapi.client.song_list_detail(sls[0].id).await {
                                    Ok(detail) => {
                                        if let Some(page) = page.upgrade() {
                                            window.update_search_song_page(page, detail.songs);
                                        }
                                    }
                                    Err(err) => {
                                        error!("{:?}", err);
                                        if let Some(p) = page.upgrade() {
                                            p.set_property("loading", false);
                                        }
                                        sender
                                            .send(Action::AddToast(gettext(
                                                "Failed to get song list details!",
                                            )))
                                            .await
                                            .unwrap();
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            error!("{:?}", err);
                            if let Some(p) = page.upgrade() {
                                p.set_property("loading", false);
                            }
                            sender
                                .send(Action::AddToast(gettext(
                                    "Request for interface failed, please try again!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::ToMyPageCloudDisk => {
                let title = gettext("Cloud Music");
                let page = window.init_search_song_page(&title, SearchType::CloudDisk);
                window.page_new(&page, &title, "ToMyPageCloudDisk");
                let page = page.downgrade();

                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.user_cloud_disk().await {
                        Ok(sis) => {
                            debug!("获取云盘音乐：{:?}", sis);
                            if let Some(page) = page.upgrade() {
                                window.update_search_song_page(page, sis);
                            }
                        }
                        Err(err) => {
                            error!("{:?}", err);
                            if let Some(p) = page.upgrade() {
                                p.set_property("loading", false);
                            }
                            sender
                                .send(Action::AddToast(gettext(
                                    "Request for interface failed, please try again!",
                                )))
                                .await
                                .unwrap();
                        }
                    }
                });
            }
            Action::ToMyPageRadio => {
                let title = gettext("My Radio");
                let page = window.init_search_songlist_page(&title, SearchType::Radio);
                window.page_new(&page, &title, "ToMyPageRadio");
                let page = page.downgrade();

                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let res = window
                        .action_search(ncmapi, String::new(), SearchType::Radio, 0, 1001)
                        .await;
                    if let Some(page) = page.upgrade() {
                        if let Some(SearchResult::SongLists(sls)) = res {
                            page.update_songlist(&sls);
                        }
                    }
                });
            }
            Action::ToMyPageAlbums => {
                let title = gettext("Favorite Album");
                let page = window.init_search_songlist_page(&title, SearchType::LikeAlbums);
                window.page_new(&page, &title, "ToMyPageAlbums");
                let page = page.downgrade();

                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let res = window
                        .action_search(ncmapi, String::new(), SearchType::LikeAlbums, 0, 50)
                        .await;
                    if let Some(page) = page.upgrade() {
                        if let Some(SearchResult::SongLists(sls)) = res {
                            page.update_songlist(&sls);
                        }
                    }
                });
            }
            Action::ToMyPageSonglist => {
                let title = gettext("Favorite Song List");
                let page = window.init_search_songlist_page(&title, SearchType::LikeSongList);
                window.page_new(&page, &title, "ToMyPageSonglist");
                let page = page.downgrade();

                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    let res = window
                        .action_search(ncmapi, String::new(), SearchType::LikeSongList, 0, 1001)
                        .await;
                    if let Some(page) = page.upgrade() {
                        if let Some(SearchResult::SongLists(sls)) = res {
                            page.update_songlist(&sls[1..]);
                        }
                    }
                });
            }
            Action::InitMyPage => {
                window.switch_my_page_to_login();
                let sender = imp.sender.clone();
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    match ncmapi.client.recommend_resource().await {
                        Ok(sls) => {
                            debug!("获取推荐歌单：{:?}", sls);
                            sender
                                .send(Action::InitMyPageRecSongList(sls))
                                .await
                                .unwrap();
                        }
                        Err(err) => {
                            error!("{:?}", err);
                            sender.send(Action::InitMyPage).await.unwrap();
                        }
                    }
                });
            }
            Action::InitMyPageRecSongList(sls) => {
                window.init_my_page(sls);
            }
            Action::ToPlayListLyricsPage(sis, si) => {
                let sender = imp.sender.clone();
                if !window.page_cur_playlist_lyrics_page() {
                    window.init_playlist_lyrics_page(sis, si.to_owned());
                } else {
                    sender.send_blocking(Action::PageBack).unwrap();
                }
            }
            Action::ToLyricsPage(si) => {
                let sender = imp.sender.clone();
                if !window.page_cur_lyrics_page() {
                    window.init_lyrics_page(si);
                } else {
                    sender.send_blocking(Action::PageBack).unwrap();
                }
            }
            Action::UpdateLyrics(si, time) => {
                // 切歌后首个位置更新不一定是 0，按歌曲 id 兜底，避免漏取歌词；
                // 本地歌曲没有 .lrc 时不再重复读盘
                let need_fetch = (time == 0 || LAST_LYRICS_ID.load(Ordering::Relaxed) != si.id)
                    && NO_LOCAL_LYRICS_ID.load(Ordering::Relaxed) != si.id;
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    if need_fetch {
                        LAST_LYRICS_ID.store(si.id, Ordering::Relaxed);
                        load_lyrics(&window, &ncmapi, si).await;
                    }
                    // 更新歌词高亮位置
                    window.update_lyrics_timestamp(time);
                });
            }
            Action::LoadLyrics(si) => {
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    LAST_LYRICS_ID.store(si.id, Ordering::Relaxed);
                    load_lyrics(&window, &ncmapi, si).await;
                });
            }
            Action::LyricsRematch(si) => {
                let sender = imp.sender.clone();
                if crate::local_music::is_local(&si.song_url) {
                    // 清掉旧的匹配与歌词，重新按「歌名+歌手 → 单字段 → 文件名」匹配
                    crate::local_music::remove_net_match(si.id);
                    crate::local_music::remove_net_lyric(si.id);
                    NO_LOCAL_LYRICS_ID.store(0, Ordering::Relaxed);
                    let ncmapi_ = ncmapi.clone();
                    std::thread::spawn(move || {
                        let ctx = crate::glib::MainContext::new();
                        let _ = ctx.with_thread_default(|| {
                            ctx.block_on(async {
                                let path = crate::local_music::local_file_of(&si.song_url);
                                let stem = path.and_then(|p| {
                                    p.file_stem().map(|s| s.to_string_lossy().to_string())
                                });
                                let matched = ncmapi_
                                    .match_song(&si.name, &si.singer, stem.as_deref())
                                    .await;
                                let Some(matched) = matched else {
                                    sender
                                        .send(Action::ApplyLyricsOverride(si, None, None))
                                        .await
                                        .ok();
                                    return;
                                };
                                let lines = ncmapi_
                                    .fetch_lyrics_lines(&matched)
                                    .await
                                    .ok()
                                    .filter(|lines| !lines.is_empty());
                                sender
                                    .send(Action::ApplyLyricsOverride(
                                        si,
                                        Some(matched),
                                        lines,
                                    ))
                                    .await
                                    .ok();
                            })
                        });
                    });
                } else {
                    ncmapi.remove_lyric_cache(&si);
                    LAST_LYRICS_ID.store(0, Ordering::Relaxed);
                    sender.try_send(Action::LoadLyrics(si)).ok();
                }
            }
            Action::LyricsSearch(keyword, _si, callback) => {
                let sender = imp.sender.clone();
                let ncmapi_ = ncmapi.clone();
                std::thread::spawn(move || {
                    let ctx = crate::glib::MainContext::new();
                    let _ = ctx.with_thread_default(|| {
                        ctx.block_on(async {
                            let list = ncmapi_
                                .search_song_candidates(&keyword)
                                .await
                                .unwrap_or_default();
                            sender
                                .send(Action::LyricsSearchDone(list, callback))
                                .await
                                .ok();
                        })
                    });
                });
            }
            Action::LyricsSearchDone(list, callback) => {
                callback(list);
            }
            Action::LyricsApply(si, chosen) => {
                let sender = imp.sender.clone();
                let ncmapi_ = ncmapi.clone();
                std::thread::spawn(move || {
                    let ctx = crate::glib::MainContext::new();
                    let _ = ctx.with_thread_default(|| {
                        ctx.block_on(async {
                            let lines = ncmapi_
                                .fetch_lyrics_lines(&chosen)
                                .await
                                .ok()
                                .filter(|lines| !lines.is_empty());
                            sender
                                .send(Action::ApplyLyricsOverride(si, Some(chosen), lines))
                                .await
                                .ok();
                        })
                    });
                });
            }
            Action::LyricsClear(si) => {
                if crate::local_music::is_local(&si.song_url) {
                    crate::local_music::remove_net_match(si.id);
                    crate::local_music::remove_net_lyric(si.id);
                } else {
                    ncmapi.remove_lyric_cache(&si);
                }
                LAST_LYRICS_ID.store(0, Ordering::Relaxed);
                NO_LOCAL_LYRICS_ID.store(0, Ordering::Relaxed);
                let sender = imp.sender.clone();
                sender.try_send(Action::LoadLyrics(si)).ok();
            }
            Action::ApplyLyricsOverride(si, chosen, lines) => {
                let sender = imp.sender.clone();
                let local = crate::local_music::is_local(&si.song_url);
                match (chosen, lines) {
                    (Some(matched), Some(lines)) => {
                        if local {
                            crate::local_music::save_net_match(si.id, &matched);
                            crate::local_music::save_net_lyric(si.id, &lines);
                            if !matched.pic_url.is_empty() {
                                // 会刷新封面并重置歌词区，必须先于 update_lyrics
                                window.apply_local_meta(
                                    si.id,
                                    matched.album_id,
                                    &matched.pic_url,
                                );
                            }
                        } else {
                            ncmapi.write_lyric_cache(&si, &lines);
                        }
                        debug!(
                            "歌词页应用歌词: {} - {}（{} 行）",
                            matched.name,
                            matched.singer,
                            lines.len()
                        );
                        window.update_lyrics(lines);
                        sender.try_send(Action::AddToast(gettext("Lyrics applied"))).ok();
                    }
                    (chosen, _) => {
                        if let (true, Some(matched)) = (local, chosen) {
                            crate::local_music::save_net_match(si.id, &matched);
                            if !matched.pic_url.is_empty() {
                                window.apply_local_meta(
                                    si.id,
                                    matched.album_id,
                                    &matched.pic_url,
                                );
                            }
                        }
                        NO_LOCAL_LYRICS_ID.store(si.id, Ordering::Relaxed);
                        window.update_lyrics_text(&gettext("No lyrics available"));
                        sender.try_send(Action::AddToast(gettext("No lyrics found"))).ok();
                    }
                }
            }
            Action::RemoveFromPlayList(song_info) => {
                MAINCONTEXT.spawn_local_with_priority(Priority::DEFAULT_IDLE, async move {
                    window.remove_from_playlist(song_info);
                });
            }
            Action::GstDurationChanged(sec) => {
                window.gst_duration_changed(sec);
            }
            Action::GstStateChanged(state) => {
                window.gst_state_changed(state);
            }
            Action::GstPlaybackError(err, details, busy) => {
                if !window
                    .imp()
                    .player_controls
                    .get()
                    .handle_exclusive_error(&err, &details, busy)
                {
                    window.add_toast(gettext_f("Playback error:{err}", &[("err", &err)]));
                    window.play_next();
                }
            }
            Action::GstVolumeChanged(volume) => {
                window.gst_volume_changed(volume);
            }
            Action::GstCacheDownloadComplete(loc) => {
                window.gst_cache_download_complete(loc);
            }
            Action::ScaleSeekUpdate(sec) => {
                window.scale_seek_update(sec);
            }
            Action::ScaleValueUpdate => {
                window.scale_value_update();
            }
            Action::SeekTo(usec) => {
                window.seek_to(usec);
            }

            Action::PageBack => {
                window.page_back();
            }
            Action::InitMpris(mpris) => {
                window.init_mpris(mpris);
            }
            Action::UpdateTrayPlaying(playing) => {
                window.update_tray_playing(playing);
            }
            Action::UpdateTraySongTitle(title, artist, album_id) => {
                window.update_tray_song_title(title, artist, album_id);
            }
            Action::ShowMainWindow => {
                window.present();
            }
            Action::ShowPlayerBar => {
                window.show_player_bar();
            }
            Action::Quit => unreachable!("quit is handled before window lookup"),
        }
        glib::ControlFlow::Continue
    }

    fn setup_gactions(&self) {
        let preferences_action = gio::SimpleAction::new("preferences", None);
        preferences_action.connect_activate(clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| {
                app.show_prefrerences();
            }
        ));
        self.add_action(&preferences_action);

        let quit_action = gio::SimpleAction::new("quit", None);
        quit_action.connect_activate(clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| {
                app.graceful_quit();
            }
        ));
        self.add_action(&quit_action);

        let about_action = gio::SimpleAction::new("about", None);
        about_action.connect_activate(clone!(
            #[weak(rename_to = app)]
            self,
            move |_, _| {
                app.show_about();
            }
        ));
        self.add_action(&about_action);
    }

    fn show_prefrerences(&self) {
        let window = self.active_window().unwrap();
        let preferences = NeteaseCloudMusicGtk4Preferences::new();

        let (size, unit) = crate::path::get_cache_size();
        preferences.set_cache_size_label(size, unit);

        preferences.present(Some(&window));
    }

    fn show_about(&self) {
        let window = self.active_window().unwrap();
        let dialog = adw::AboutDialog::builder()
            .application_name(gettext(crate::APP_NAME))
            .application_icon(crate::APP_ID)
            .version(VERSION)
            .developer_name("gmg137")
            .developers(vec![
                "gmg137",
                "catsout",
                "fplust",
                "outloudvi",
                "CyrusYip",
                "Integral-Tech",
                "NOBLES5E",
                "atzlinux",
                "mokurin000",
                "onlymash",
                "An-n-ya",
                "MarvelousBlack",
                "langzime",
                "h0cheung",
                "weilinfox",
                "xyzhou-1",
                "liuyujielol",
                "heddxh",
                "fungaren",
                "xen0n",
                "arkuna23",
                "wngtk",
                "zyw271828",
            ])
            .website("https://github.com/gmg137/netease-cloud-music-gtk")
            .issue_url("https://github.com/gmg137/netease-cloud-music-gtk/issues")
            .license_type(gtk::License::Gpl30)
            .copyright("© 2025 gmg137")
            .build();

        dialog.present(Some(&window));
    }

    fn setup_cache_clear(&self) {
        let sender = self.imp().sender.clone();
        let settings = Settings::new(crate::APP_ID);
        let cache_clear = settings.uint("cache-clear");
        let flag = settings.boolean("cache-clear-flag");
        let cache_path = CACHE.clone();
        MAINCONTEXT.spawn_local_with_priority(Priority::LOW, async move {
            match cache_clear {
                1 => {
                    if remove_all_file(cache_path).is_ok() {
                        sender
                            .send(Action::AddToast(gettext("Cache cleared.")))
                            .await
                            .unwrap();
                    }
                }
                2 => {
                    if let Ok(datetime) = glib::DateTime::now_local() {
                        if datetime.day_of_week() == 1 && !flag {
                            if remove_all_file(cache_path).is_ok() {
                                sender
                                    .send(Action::AddToast(gettext("Cache cleared.")))
                                    .await
                                    .unwrap();
                            }
                            settings.set_boolean("cache-clear-flag", true).unwrap();
                        } else if datetime.day_of_week() != 1 {
                            settings.set_boolean("cache-clear-flag", false).unwrap();
                        }
                    }
                }
                3 => {
                    if let Ok(datetime) = glib::DateTime::now_local() {
                        if datetime.day_of_month() == 1 && !flag {
                            if remove_all_file(cache_path).is_ok() {
                                sender
                                    .send(Action::AddToast(gettext("Cache cleared.")))
                                    .await
                                    .unwrap();
                            }
                            settings.set_boolean("cache-clear-flag", true).unwrap();
                        } else if datetime.day_of_month() != 1 {
                            settings.set_boolean("cache-clear-flag", false).unwrap();
                        }
                    }
                }
                _ => {
                    settings.set_boolean("cache-clear-flag", false).unwrap();
                }
            }
        });
    }
}

impl Default for NeteaseCloudMusicGtk4Application {
    fn default() -> Self {
        gio::Application::default()
            .expect("Could not get default GApplication")
            .downcast()
            .unwrap()
    }
}

fn remove_all_file(path: PathBuf) -> anyhow::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}
