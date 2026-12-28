//
// playlist.rs
// Copyright (C) 2022 gmg137 <gmg137 AT live.com>
// Distributed under terms of the GPL-3.0-or-later license.
//

use gtk::glib;
use log::*;
use mpris_server::LoopStatus;
use ncm_api::SongInfo;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use crate::path::CONFIG;

// 播放列表持久化数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PlayListData {
    // 原始歌曲列表
    pub list: Vec<SongInfo>,
    // 随机播放顺序
    pub shuffle: Vec<SongInfo>,
    // 循环模式字符串（none/one/loop/shuffle）
    pub loops: String,
    // 播放状态（true=正在播放）
    pub play_state: bool,
    // 当前歌曲在列表中的索引
    pub position: usize,
    // 播放进度（微秒）
    pub play_position: u64,
    // 当前播放歌曲 ID，用于加载时精确定位
    pub current_song_id: u64,
}

impl Default for PlayListData {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            shuffle: Vec::new(),
            loops: "none".to_string(),
            play_state: false,
            position: 0,
            play_position: 0,
            current_song_id: 0,
        }
    }
}

// 播放列表保存文件路径
fn playlist_file_path() -> PathBuf {
    CONFIG.join("playlist.json")
}

// 原子写入文件，防止写入过程中崩溃导致数据损坏
fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, data)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[derive(Debug)]
pub struct PlayList {
    // 播放列表
    list: Vec<SongInfo>,
    // 随机播放列表
    shuffle: Vec<SongInfo>,
    // 循环状态
    loops: LoopsState,
    // 播放状态
    play_state: bool,
    // 当前播放位置
    position: usize,
    // 当前播放进度（微秒）
    play_position: u64,
}

impl Default for PlayList {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayList {
    pub fn new() -> Self {
        PlayList {
            list: Vec::new(),
            shuffle: Vec::new(),
            loops: LoopsState::None,
            play_state: false,
            position: 0,
            play_position: 0,
        }
    }

    // 从文件加载播放列表
    pub fn load_from_file() -> Self {
        let path = playlist_file_path();
        if !path.exists() {
            return Self::new();
        }
        match fs::read_to_string(&path) {
            Ok(json) => match serde_json::from_str::<PlayListData>(&json) {
                Ok(mut data) => {
                    // 清除保存的URL（会在播放时重新获取）
                    for song in &mut data.list {
                        song.song_url.clear();
                    }
                    for song in &mut data.shuffle {
                        song.song_url.clear();
                    }
                    let loops = LoopsState::from_str(&data.loops);
                    let mut shuffle = data.shuffle;
                    // 确保 shuffle 列表非空
                    if shuffle.is_empty() && !data.list.is_empty() {
                        shuffle = data.list.clone();
                        fastrand::shuffle(&mut shuffle);
                    }
                    // 校验 shuffle 与 list 集合一致性，不一致则以 list 为基准重建，避免残留损坏数据
                    if loops == LoopsState::Shuffle && !data.list.is_empty() {
                        let same_set = shuffle.len() == data.list.len()
                            && shuffle
                                .iter()
                                .all(|s| data.list.iter().any(|l| l.id == s.id));
                        if !same_set {
                            let mut list = data.list.clone();
                            fastrand::shuffle(&mut list);
                            shuffle = list;
                        }
                    }
                    // 约束 position 在有效范围内
                    let max_pos = if loops == LoopsState::Shuffle {
                        shuffle.len().saturating_sub(1)
                    } else {
                        data.list.len().saturating_sub(1)
                    };
                    let position = data.position.min(max_pos);
                    let mut playlist = PlayList {
                        list: data.list,
                        shuffle,
                        loops,
                        play_state: data.play_state,
                        position,
                        play_position: data.play_position,
                    };
                    if data.current_song_id > 0 {
                        playlist.sync_position_with_song_id(data.current_song_id);
                    }
                    playlist
                }
                Err(e) => {
                    warn!("解析播放列表数据失败: {e:?}");
                    Self::new()
                }
            },
            Err(e) => {
                warn!("读取播放列表文件失败: {e:?}");
                Self::new()
            }
        }
    }

    // 保存播放列表到文件
    pub fn save_to_file(&self) {
        let data = PlayListData {
            list: self.list.clone(),
            shuffle: self.shuffle.clone(),
            loops: self.loops.to_string(),
            play_state: self.play_state,
            position: self.position,
            play_position: self.play_position,
            current_song_id: self.current_song().map(|s| s.id).unwrap_or(0),
        };
        match serde_json::to_string_pretty(&data) {
            Ok(json) => {
                if let Err(e) = atomic_write(&playlist_file_path(), json.as_bytes()) {
                    warn!("保存播放列表失败: {e:?}");
                }
            }
            Err(e) => {
                warn!("序列化播放列表数据失败: {e:?}");
            }
        }
    }

    // 获取播放进度（微秒）
    pub fn get_play_position(&self) -> u64 {
        self.play_position
    }

    // 设置播放进度（微秒）
    pub fn set_play_position(&mut self, position: u64) {
        self.play_position = position;
    }

    // 获取原始歌曲列表（克隆）
    pub fn get_list(&self) -> Vec<SongInfo> {
        self.list.clone()
    }

    pub fn current_song(&self) -> Option<&SongInfo> {
        if let LoopsState::Shuffle = self.loops {
            if let Some(song) = self.shuffle.get(self.position) {
                return Some(song);
            } else {
                return None;
            }
        }
        if let Some(song) = self.list.get(self.position) {
            Some(song)
        } else {
            None
        }
    }

    pub fn add_song(&mut self, song: SongInfo) {
        if self.list.is_empty() {
            if let LoopsState::Shuffle = self.loops {
                self.shuffle.push(song.clone());
            }
            self.list.push(song);
            return;
        }
        if !self.list.contains(&song) {
            if let LoopsState::Shuffle = self.loops {
                self.shuffle.insert(self.position + 1, song.clone())
            }
            self.list.insert(self.position + 1, song);
            self.position += 1;
        } else if let LoopsState::Shuffle = self.loops {
            for (i, v) in self.shuffle.iter().enumerate() {
                if v.id == song.id {
                    self.position = i;
                    break;
                }
            }
        } else {
            for (i, v) in self.list.iter().enumerate() {
                if v.id == song.id {
                    self.position = i;
                    break;
                }
            }
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        match self.loops {
            LoopsState::Shuffle => self.shuffle.len(),
            _ => self.list.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn remove_song(&mut self, song: SongInfo) {
        if self.list.is_empty() || !self.list.contains(&song) {
            return;
        }

        let mut shuffle_index = 0;
        let mut list_index = 0;

        if let Some(idx) = self.shuffle.iter().position(|s| s.id == song.id) {
            self.shuffle.remove(idx);
            shuffle_index = idx;
        }

        if let Some(idx) = self.list.iter().position(|s| s.id == song.id) {
            self.list.remove(idx);
            list_index = idx;
        }

        if let LoopsState::Shuffle = self.loops {
            if self.position > shuffle_index {
                self.position -= 1;
            }
        } else if self.position > list_index {
            self.position -= 1;
        }
    }

    pub fn add_list(&mut self, list: Vec<SongInfo>) {
        self.list = list.clone();
        let mut list = list;
        if let LoopsState::Shuffle = self.loops {
            fastrand::shuffle(&mut list);
            self.shuffle = list;
        }
        self.position = 0;
    }

    // 追加歌曲列表到队尾（已存在的歌曲自动跳过），返回实际追加的歌曲
    pub fn append_list(&mut self, mut list: Vec<SongInfo>) -> Vec<SongInfo> {
        let old_len = self.list.len();
        list.retain(|si| !self.list.iter().any(|s| s.id == si.id));
        if !list.is_empty() {
            let appended = list.clone();
            self.list.append(&mut list);
            if let LoopsState::Shuffle = self.loops {
                let mut list = self.list[old_len..].to_vec();
                fastrand::shuffle(&mut list);
                self.shuffle.append(&mut list);
            }
            appended
        } else {
            vec![]
        }
    }

    pub fn set_song_url(&mut self, si: SongInfo) {
        if let Some(si_old) = self.list.iter_mut().find(|s| s.id == si.id) {
            si_old.song_url = si.song_url.clone();
            si_old.quality = si.quality.clone();
        }
        if let LoopsState::Shuffle = self.loops {
            if let Some(si_old) = self.shuffle.iter_mut().find(|s| s.id == si.id) {
                si_old.song_url = si.song_url;
                si_old.quality = si.quality;
            }
        }
    }

    // 设置播放状态
    pub fn set_play_state(&mut self, state: bool) {
        self.play_state = state;
    }

    // 获取播放状态（true=正在播放）
    pub fn get_play_state(&self) -> bool {
        self.play_state
    }

    pub fn get_loops(&self) -> LoopsState {
        self.loops
    }

    pub fn set_loops(&mut self, loops: LoopsState) {
        if let LoopsState::Shuffle = loops {
            // 当前播放歌曲（按当前模式正确定位），不会越界
            let current = self.current_song().cloned();
            let mut list = self.list.clone();
            // 按歌曲 id 查找真实索引再移除，避免用 shuffle 索引误索引 list 导致越界
            if let Some(song) = &current {
                if let Some(idx) = list.iter().position(|s| s.id == song.id) {
                    list.remove(idx);
                }
            }
            fastrand::shuffle(&mut list);
            if let Some(song) = current {
                list.insert(0, song);
            }
            self.shuffle = list;
            self.position = 0;
        }
        self.loops = loops;
    }

    pub fn get_position(&self) -> usize {
        if let LoopsState::Shuffle = self.loops {
            if let Some(song) = self.current_song() {
                for (p, si) in self.list.iter().enumerate() {
                    if si.id == song.id {
                        return p;
                    }
                }
            }
        }
        self.position
    }

    pub fn set_position(&mut self, position: usize) {
        self.position = position;
    }

    // 根据 song_id 定位当前播放位置（防止歌单变更后位置偏移）
    pub fn sync_position_with_song_id(&mut self, song_id: u64) {
        let list = match self.loops {
            LoopsState::Shuffle => &self.shuffle,
            _ => &self.list,
        };
        if let Some(pos) = list.iter().position(|s| s.id == song_id) {
            self.position = pos;
        } else if let Some(pos) = self.list.iter().position(|s| s.id == song_id) {
            self.position = pos;
        }
    }

    // 私人FM是否需要追加歌曲：当前歌曲是播放顺序中的最后一首（单曲循环除外）。
    // 随机模式下 get_position() 返回原始列表中的索引，不能用于此判断
    pub fn needs_fm_extend(&self) -> bool {
        self.loops != LoopsState::Track && !self.is_empty() && self.position + 1 == self.len()
    }

    // 查询下一曲
    pub fn get_next_song(&mut self) -> Option<&SongInfo> {
        match self.loops {
            LoopsState::Shuffle => {
                if let Some(song) = self.shuffle.get(self.position + 1) {
                    Some(song)
                } else {
                    self.shuffle.first()
                }
            }
            LoopsState::Playlist => {
                if let Some(song) = self.list.get(self.position + 1) {
                    Some(song)
                } else {
                    self.list.first()
                }
            }
            LoopsState::Track => self.list.get(self.position),
            LoopsState::None => {
                if let Some(song) = self.list.get(self.position + 1) {
                    Some(song)
                } else {
                    None
                }
            }
        }
    }

    // 获取下一曲
    pub fn next_song(&mut self) -> Option<&SongInfo> {
        match self.loops {
            LoopsState::Shuffle => {
                if let Some(song) = self.shuffle.get(self.position + 1) {
                    self.position += 1;
                    Some(song)
                } else {
                    self.position = 0;
                    self.shuffle.first()
                }
            }
            LoopsState::Playlist => {
                if let Some(song) = self.list.get(self.position + 1) {
                    self.position += 1;
                    Some(song)
                } else {
                    self.position = 0;
                    self.list.first()
                }
            }
            LoopsState::Track => self.list.get(self.position),
            LoopsState::None => {
                if let Some(song) = self.list.get(self.position + 1) {
                    self.position += 1;
                    Some(song)
                } else {
                    None
                }
            }
        }
    }

    // 获取上一曲
    pub fn prev_song(&mut self) -> Option<&SongInfo> {
        let position = if self.position == 0 {
            0
        } else {
            self.position - 1
        };
        match self.loops {
            LoopsState::Shuffle => {
                if let Some(song) = self.shuffle.get(position) {
                    self.position = position;
                    Some(song)
                } else {
                    None
                }
            }
            LoopsState::Playlist => {
                let position = if self.position == 0 {
                    self.list.len().saturating_sub(1)
                } else {
                    self.position - 1
                };
                if let Some(song) = self.list.get(position) {
                    self.position = position;
                    Some(song)
                } else {
                    self.position = 0;
                    self.list.first()
                }
            }
            LoopsState::Track => self.list.get(self.position),
            LoopsState::None => {
                if let Some(song) = self.list.get(position) {
                    self.position = position;
                    Some(song)
                } else {
                    None
                }
            }
        }
    }
}

#[allow(clippy::upper_case_acronyms)]
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy, glib::Enum)]
#[enum_type(name = "LoopsState")]
pub enum LoopsState {
    // 随机
    Shuffle,
    // 列表循环
    Playlist,
    // 单曲循环
    Track,
    // 不循环
    #[default]
    None,
}

impl LoopsState {
    pub fn from_str(s: &str) -> Self {
        <Self as FromStr>::from_str(s).unwrap_or_default()
    }
}

impl FromStr for LoopsState {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "none" => Ok(LoopsState::None),
            "one" => Ok(LoopsState::Track),
            "loop" => Ok(LoopsState::Playlist),
            "shuffle" => Ok(LoopsState::Shuffle),
            _ => Err(()),
        }
    }
}

impl From<LoopStatus> for LoopsState {
    fn from(status: LoopStatus) -> Self {
        match status {
            LoopStatus::None => LoopsState::None,
            LoopStatus::Track => LoopsState::Track,
            LoopStatus::Playlist => LoopsState::Playlist,
        }
    }
}

impl std::fmt::Display for LoopsState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoopsState::None => write!(f, "none"),
            LoopsState::Track => write!(f, "one"),
            LoopsState::Playlist => write!(f, "loop"),
            LoopsState::Shuffle => write!(f, "shuffle"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ncm_api::{SongCopyright, SongQualityState};

    fn song(id: u64) -> SongInfo {
        SongInfo {
            id,
            name: format!("song {id}"),
            singer: String::new(),
            album: String::new(),
            album_id: 0,
            pic_url: String::new(),
            duration: 0,
            song_url: String::new(),
            quality: SongQualityState {
                available: Vec::new(),
                selected: None,
                actual: None,
            },
            copyright: SongCopyright::Free,
        }
    }

    fn playlist(len: u64, loops: LoopsState) -> PlayList {
        let mut playlist = PlayList::new();
        playlist.add_list((1..=len).map(song).collect());
        playlist.set_loops(loops);
        playlist
    }

    // 按播放顺序走完整个队列，只有最后一首需要追加
    fn assert_extends_only_at_end(playlist: &mut PlayList) {
        let len = playlist.len();
        for step in 1..len {
            assert!(!playlist.needs_fm_extend(), "extended early at song {step}");
            playlist.next_song();
        }
        assert!(playlist.needs_fm_extend());
    }

    #[test]
    fn empty_playlist_never_extends() {
        assert!(!PlayList::new().needs_fm_extend());
    }

    #[test]
    fn extends_only_on_last_song_in_list_order() {
        assert_extends_only_at_end(&mut playlist(5, LoopsState::None));
        assert_extends_only_at_end(&mut playlist(5, LoopsState::Playlist));
    }

    #[test]
    fn extends_only_on_last_song_in_shuffle_order() {
        for seed in 0..20 {
            fastrand::seed(seed);
            assert_extends_only_at_end(&mut playlist(5, LoopsState::Shuffle));
        }
    }

    #[test]
    fn single_song_repeat_does_not_extend() {
        assert!(!playlist(1, LoopsState::Track).needs_fm_extend());
    }

    #[test]
    fn append_skips_songs_already_queued() {
        let mut playlist = playlist(3, LoopsState::None);
        let appended = playlist.append_list(vec![song(3), song(4)]);
        assert_eq!(appended, vec![song(4)]);
        assert_eq!(playlist.len(), 4);
        assert!(playlist.append_list(vec![song(1)]).is_empty());
    }

    #[test]
    fn appended_songs_play_next_after_the_last_one() {
        for loops in [LoopsState::None, LoopsState::Playlist, LoopsState::Shuffle] {
            let mut playlist = playlist(3, loops);
            assert_extends_only_at_end(&mut playlist);
            playlist.append_list(vec![song(4)]);
            assert!(!playlist.needs_fm_extend());
            assert_eq!(playlist.next_song(), Some(&song(4)));
        }
    }
}
