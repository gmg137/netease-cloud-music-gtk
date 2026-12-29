//
// system_tray.rs
// Copyright (C) 2022 gmg137 <gmg137 AT live.com>
// Distributed under terms of the GPL-3.0-or-later license.
//

use async_channel::Sender;
use gettextrs::gettext;
use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use ksni::{Icon, MenuItem, Tray, blocking::TrayMethods, menu::StandardItem};
use log::*;
use std::io::Cursor;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{SyncSender, sync_channel},
};
use std::thread::{self, JoinHandle};

use crate::application::Action;

const APP_ICON: &[u8] = include_bytes!("../../data/icons/hicolor/512x512@2x.png");

fn pixbuf_to_argb32(pixbuf: &Pixbuf) -> (Vec<u8>, i32, i32) {
    let width = pixbuf.width();
    let height = pixbuf.height();
    let rowstride = pixbuf.rowstride() as usize;
    let n_channels = pixbuf.n_channels() as usize;
    let pixels = unsafe { pixbuf.pixels() };

    let mut argb_data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let offset = (y as usize) * rowstride + (x as usize) * n_channels;
            let r = pixels[offset];
            let g = pixels[offset + 1];
            let b = pixels[offset + 2];
            let a = if n_channels >= 4 { pixels[offset + 3] } else { 255 };
            argb_data.push(a);
            argb_data.push(r);
            argb_data.push(g);
            argb_data.push(b);
        }
    }
    (argb_data, width, height)
}

fn load_app_icon() -> Vec<Icon> {
    match Pixbuf::from_read(Cursor::new(APP_ICON)) {
        Ok(pixbuf) => {
            let (argb_data, width, height) = pixbuf_to_argb32(&pixbuf);
            vec![Icon { width, height, data: argb_data }]
        }
        Err(e) => {
            warn!("加载托盘图标失败: {}", e);
            vec![]
        }
    }
}

pub fn load_default_cover_pixbuf() -> Option<Pixbuf> {
    const APP_ICON: &[u8] = include_bytes!("../../data/icons/hicolor/512x512@2x.png");
    match Pixbuf::from_read(Cursor::new(APP_ICON)) {
        Ok(pixbuf) => pixbuf.scale_simple(140, 140, InterpType::Bilinear),
        Err(e) => {
            warn!("加载默认封面图标失败: {}", e);
            None
        }
    }
}

fn load_cover_icon_data(album_id: u64) -> Vec<u8> {
    let mut path = crate::path::CACHE.clone();
    path.push(format!("{}-songlist.jpg", album_id));

    let pixbuf = if album_id != 0 && path.exists() {
        Pixbuf::from_file_at_scale(&path, 140, 140, true).ok()
    } else {
        None
    }
    .or_else(load_default_cover_pixbuf);

    pixbuf
        .as_ref()
        .and_then(|pixbuf| pixbuf.save_to_bufferv("png", &[]).ok())
        .unwrap_or_default()
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let truncated: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        format!("{}...", truncated)
    } else {
        truncated
    }
}

#[derive(Clone)]
pub struct TrayState {
    playing: Arc<Mutex<bool>>,
    song_title: Arc<Mutex<String>>,
    song_artist: Arc<Mutex<String>>,
    cover_icon_data: Arc<Mutex<Vec<u8>>>,
}

impl TrayState {
    pub fn new() -> Self {
        Self {
            playing: Arc::new(Mutex::new(false)),
            song_title: Arc::new(Mutex::new(gettext("NetEase Cloud Music"))),
            song_artist: Arc::new(Mutex::new(String::new())),
            cover_icon_data: Arc::new(Mutex::new(load_cover_icon_data(0))),
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if let Ok(mut p) = self.playing.lock() {
            *p = playing;
        }
    }

    pub fn set_song_title(&self, title: String) {
        if let Ok(mut t) = self.song_title.lock() {
            *t = title;
        }
    }

    pub fn set_song_artist(&self, artist: String) {
        if let Ok(mut a) = self.song_artist.lock() {
            *a = artist;
        }
    }

    pub fn set_cover_icon_data(&self, cover_icon_data: Vec<u8>) {
        if let Ok(mut icon) = self.cover_icon_data.lock() {
            *icon = cover_icon_data;
        }
    }

    #[allow(dead_code)]
    pub fn get_playing(&self) -> bool {
        self.playing.lock().ok().map(|p| *p).unwrap_or(false)
    }

    pub fn get_song_title(&self) -> String {
        self.song_title.lock().ok().map(|t| t.clone()).unwrap_or_else(|| gettext("NetEase Cloud Music"))
    }

    pub fn get_song_artist(&self) -> String {
        self.song_artist.lock().ok().map(|a| a.clone()).unwrap_or_default()
    }

    pub fn get_cover_icon_data(&self) -> Vec<u8> {
        self.cover_icon_data
            .lock()
            .ok()
            .map(|data| data.clone())
            .unwrap_or_default()
    }
}

pub struct SystemTray {
    sender: Sender<Action>,
    state: TrayState,
    active: Arc<AtomicBool>,
}

impl SystemTray {
    fn new(sender: Sender<Action>, state: TrayState, active: Arc<AtomicBool>) -> Self {
        Self { sender, state, active }
    }

    fn send_action(&self, action: Action) {
        if self.active.load(Ordering::Acquire) {
            let _ = self.sender.try_send(action);
        }
    }
}

impl Tray for SystemTray {
    fn id(&self) -> String {
        env!("CARGO_PKG_NAME").to_string()
    }

    fn title(&self) -> String {
        let title = truncate_text(&self.state.get_song_title(), 9);
        let artist = truncate_text(&self.state.get_song_artist(), 9);
        if artist.is_empty() {
            title
        } else {
            format!("{} - {}", title, artist)
        }
    }

    fn icon_name(&self) -> String {
        crate::APP_ID.to_string()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        load_app_icon()
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let title = truncate_text(&self.state.get_song_title(), 9);
        let artist = truncate_text(&self.state.get_song_artist(), 9);
        let info_label = if artist.is_empty() {
            title
        } else {
            format!("{} - {}", title, artist)
        };
        let playing = self.state.get_playing();
        let play_label = if playing {
            gettext("Pause")
        } else {
            gettext("Play")
        };
        let play_icon = if playing {
            "media-playback-pause-symbolic"
        } else {
            "media-playback-start-symbolic"
        };

        vec![
            StandardItem {
                label: info_label,
                icon_data: self.state.get_cover_icon_data(),
                activate: Box::new(|tray: &mut Self, _token| {
                    tray.send_action(Action::ShowMainWindow);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: gettext("Previous"),
                icon_name: "media-skip-backward-symbolic".to_string(),
                activate: Box::new(|tray: &mut Self, _token| {
                    tray.send_action(Action::PlayPreviousSong);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: play_label,
                icon_name: play_icon.to_string(),
                activate: Box::new(|tray: &mut Self, _token| {
                    tray.send_action(Action::TogglePlayPause);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: gettext("Next"),
                icon_name: "media-skip-forward-symbolic".to_string(),
                activate: Box::new(|tray: &mut Self, _token| {
                    tray.send_action(Action::PlayNextSong);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: gettext("Quit"),
                activate: Box::new(|tray: &mut Self, _token| {
                    tray.send_action(Action::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }

    fn activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        self.send_action(Action::ShowMainWindow);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32, _token: Option<String>) {
        self.send_action(Action::ShowMainWindow);
    }
}

// ksni 0.4's blocking API waits for D-Bus during startup, refresh and shutdown.
// Keep those waits on one worker for each tray generation, never on the GTK thread.
struct TrayWorker {
    active: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    refresh: SyncSender<()>,
    thread: JoinHandle<()>,
}

impl TrayWorker {
    fn start<S, E>(
        active: Arc<AtomicBool>,
        open: impl FnOnce() -> Result<S, E> + Send + 'static,
        refresh: impl Fn(&S) -> bool + Send + 'static,
        shutdown: impl FnOnce(S) + Send + 'static,
    ) -> std::io::Result<Self>
    where
        S: 'static,
        E: std::fmt::Display,
    {
        // At most one pending refresh: the service reads the latest shared tray state.
        let (tx, rx) = sync_channel(1);
        let ready = Arc::new(AtomicBool::new(false));
        let worker_active = active.clone();
        let worker_ready = ready.clone();
        let thread = thread::Builder::new().name("system-tray".into()).spawn(move || {
            if !worker_active.load(Ordering::Acquire) {
                return;
            }
            match open() {
                Ok(service) => {
                    worker_ready.store(true, Ordering::Release);
                    while worker_active.load(Ordering::Acquire) && rx.recv().is_ok() {
                        if !worker_active.load(Ordering::Acquire) || !refresh(&service) {
                            break;
                        }
                    }
                    worker_ready.store(false, Ordering::Release);
                    worker_active.store(false, Ordering::Release);
                    shutdown(service);
                }
                Err(err) => {
                    worker_active.store(false, Ordering::Release);
                    warn!("启动系统托盘失败: {}", err);
                }
            }
        })?;
        Ok(Self { active, ready, refresh: tx, thread })
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire) && !self.thread.is_finished()
    }

    fn is_running(&self) -> bool {
        self.is_active() && self.ready.load(Ordering::Acquire)
    }

    fn refresh(&self) {
        if self.is_active() {
            let _ = self.refresh.try_send(());
        }
    }
}

impl Drop for TrayWorker {
    fn drop(&mut self) {
        // Invalidate callbacks and discard queued refreshes; dropping the sender wakes the
        // worker. If startup or a refresh is in flight, it will shut down that generation
        // when the call returns. Dropping the JoinHandle detaches it rather than joining.
        self.active.store(false, Ordering::Release);
    }
}

pub struct TrayHandle {
    state: Option<TrayState>,
    worker: Option<TrayWorker>,
}

impl TrayHandle {
    pub fn new() -> Self {
        Self {
            state: None,
            worker: None,
        }
    }

    pub fn start(&mut self, sender: Sender<Action>) {
        if self.worker.as_ref().is_some_and(TrayWorker::is_active) {
            info!("系统托盘已在运行或启动中");
            return;
        }

        self.stop();
        info!("启动系统托盘");
        let state = TrayState::new();
        let active = Arc::new(AtomicBool::new(true));
        let tray = SystemTray::new(sender, state.clone(), active.clone());
        match TrayWorker::start(
            active,
            move || tray.assume_sni_available(true).spawn(),
            |handle| handle.update(|_| {}).is_some(),
            |handle| handle.shutdown().wait(),
        ) {
            Ok(worker) => {
                self.state = Some(state);
                self.worker = Some(worker);
            }
            Err(err) => warn!("启动系统托盘线程失败: {}", err),
        }
    }

    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            info!("请求停止系统托盘");
            drop(worker);
        }
        self.state.take();
    }

    pub fn update_playing(&self, playing: bool) {
        if let Some(state) = &self.state {
            state.set_playing(playing);
            self.refresh();
        }
    }

    pub fn update_song_title(&self, title: String, artist: String, album_id: u64) {
        if let Some(state) = &self.state {
            state.set_song_title(title);
            state.set_song_artist(artist);
            state.set_cover_icon_data(load_cover_icon_data(album_id));
            self.refresh();
        }
    }

    fn refresh(&self) {
        if let Some(worker) = &self.worker {
            worker.refresh();
        }
    }

    pub fn is_running(&self) -> bool {
        self.worker.as_ref().is_some_and(TrayWorker::is_running)
    }
}

impl Default for TrayHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;
    use std::{sync::mpsc::channel, time::Duration};

    const WAIT: Duration = Duration::from_secs(3);

    #[test]
    fn stop_during_stalled_start_does_not_block_or_reactivate_old_generation() {
        let active = Arc::new(AtomicBool::new(true));
        let start_active = active.clone();
        let (opened_tx, opened_rx) = channel();
        let (release_tx, release_rx) = channel();
        let (closed_tx, closed_rx) = channel();
        let (worker_tx, worker_rx) = channel();
        thread::spawn(move || {
            let worker = TrayWorker::start(
                start_active,
                move || {
                    opened_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    Ok::<_, &str>("old")
                },
                |_| panic!("cancelled generation must not refresh"),
                move |service| closed_tx.send(service).unwrap(),
            ).unwrap();
            worker_tx.send(worker).unwrap();
        });
        opened_rx.recv_timeout(WAIT).unwrap();
        let worker = worker_rx.recv_timeout(WAIT).expect("start must not wait for D-Bus");
        assert!(worker.is_active());
        assert!(!worker.is_running());
        worker.refresh();

        let (stopped_tx, stopped_rx) = channel();
        thread::spawn(move || {
            drop(worker);
            stopped_tx.send(()).unwrap();
        });
        stopped_rx.recv_timeout(WAIT).expect("stop must not wait for D-Bus");
        assert!(!active.load(Ordering::Acquire));

        let next_active = Arc::new(AtomicBool::new(true));
        let (next_refreshed_tx, next_refreshed_rx) = channel();
        let (next_closed_tx, next_closed_rx) = channel();
        let next = TrayWorker::start(
            next_active.clone(),
            || Ok::<_, &str>("new"),
            move |service| {
                next_refreshed_tx.send(*service).unwrap();
                true
            },
            move |service| next_closed_tx.send(service).unwrap(),
        ).unwrap();
        next.refresh();
        assert_eq!(next_refreshed_rx.recv_timeout(WAIT).unwrap(), "new");
        assert!(next.is_running());

        release_tx.send(()).unwrap();
        assert_eq!(closed_rx.recv_timeout(WAIT).unwrap(), "old");
        assert!(!active.load(Ordering::Acquire));
        assert!(next.is_running());
        drop(next);
        assert_eq!(next_closed_rx.recv_timeout(WAIT).unwrap(), "new");
    }

    #[test]
    fn stalled_refresh_coalesces_requests_and_stop_does_not_join() {
        let active = Arc::new(AtomicBool::new(true));
        let (refresh_tx, refresh_rx) = channel();
        let (release_tx, release_rx) = channel();
        let (closed_tx, closed_rx) = channel();
        let (close_release_tx, close_release_rx) = channel();
        let (finished_tx, finished_rx) = channel();
        let worker = TrayWorker::start(
            active.clone(),
            || Ok::<_, &str>(()),
            move |_| {
                refresh_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                true
            },
            move |_| {
                closed_tx.send(()).unwrap();
                close_release_rx.recv().unwrap();
                finished_tx.send(()).unwrap();
            },
        ).unwrap();
        worker.refresh();
        refresh_rx.recv_timeout(WAIT).unwrap();

        let (burst_tx, burst_rx) = channel();
        thread::spawn(move || {
            for _ in 0..100 {
                worker.refresh();
            }
            burst_tx.send(worker).unwrap();
        });
        let worker = burst_rx.recv_timeout(WAIT).expect("refresh must not wait for D-Bus");
        release_tx.send(()).unwrap();
        refresh_rx.recv_timeout(WAIT).unwrap(); // only one coalesced pending request
        release_tx.send(()).unwrap();
        assert!(refresh_rx.recv_timeout(Duration::from_millis(100)).is_err());

        // Make a third request stall in the fake D-Bus service, then queue another.
        worker.refresh();
        refresh_rx.recv_timeout(WAIT).unwrap();
        worker.refresh();
        let (stopped_tx, stopped_rx) = channel();
        thread::spawn(move || {
            drop(worker);
            stopped_tx.send(()).unwrap();
        });
        stopped_rx.recv_timeout(WAIT).expect("stop must not join the stalled worker");
        assert!(!active.load(Ordering::Acquire));
        release_tx.send(()).unwrap();
        closed_rx.recv_timeout(WAIT).unwrap();
        assert!(refresh_rx.try_recv().is_err(), "cancelled pending refresh was processed");
        close_release_tx.send(()).unwrap();
        finished_rx.recv_timeout(WAIT).unwrap();
    }
}
