//! What is kept on disk: songs you have played (audio only) and your library lists.
use crate::{
    api::{Playlist, Shelf, Track},
    library::{Played, Recs},
};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub fn dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(crate::auth::data_dir);
    base.join("nocturne").join("cache")
}

/// Ids come from the network and become file names, so only accept plain ones.
fn safe(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Saved songs are YouTube's own file, byte for byte: Opus (webm), or AAC (m4a)
/// for the few without it. `.aac` is what earlier versions wrote.
const BEST: [&str; 2] = ["webm", "m4a"];
const OLD: &str = "aac";

pub fn song_path(id: &str, extension: &str) -> Option<PathBuf> {
    safe(id).then(|| dir().join(format!("{id}.{extension}")))
}

fn existing(id: &str, extensions: &[&str]) -> Option<PathBuf> {
    extensions.iter().filter_map(|e| song_path(id, e)).find(|p| p.exists())
}

/// The saved song in full quality.
pub fn best_song(id: &str) -> Option<PathBuf> {
    existing(id, &BEST)
}

/// A copy from an earlier version, good enough when offline.
pub fn old_song(id: &str) -> Option<PathBuf> {
    existing(id, &[OLD])
}

pub fn has_song(id: &str) -> bool {
    best_song(id).is_some() || old_song(id).is_some()
}

pub fn saved_songs() -> HashSet<String> {
    fs::read_dir(dir())
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let name = e.ok()?.file_name().into_string().ok()?;
            let (id, extension) = name.split_once('.')?;
            (BEST.contains(&extension) || extension == OLD).then(|| id.to_string())
        })
        .collect()
}

fn write(name: &str, value: Value) {
    let path = dir().join(name);
    let partial = path.with_extension("tmp");
    if fs::create_dir_all(dir()).is_ok() && fs::write(&partial, value.to_string()).is_ok() {
        let _ = fs::rename(partial, path);
    }
}

fn read(name: &str) -> Option<Vec<Value>> {
    serde_json::from_str(&fs::read_to_string(dir().join(name)).ok()?).ok()
}

/// Lists older than a day are refreshed quietly; missing ones count as old.
fn old(name: &str) -> bool {
    fs::metadata(dir().join(name))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|age| age > Duration::from_secs(24 * 3600))
}

pub fn save_library(list: &[Playlist]) {
    write("library.json", list.iter().map(|p| json!([p.id, p.name])).collect());
}

pub fn library() -> Option<Vec<Playlist>> {
    read("library.json")?
        .iter()
        .map(|v| Some(Playlist { id: v[0].as_str()?.into(), name: v[1].as_str()?.into() }))
        .collect()
}

pub fn library_is_old() -> bool {
    old("library.json")
}

fn list_name(id: &str) -> Option<String> {
    safe(id).then(|| format!("list_{id}.json"))
}

pub fn save_tracks(id: &str, tracks: &[Track]) {
    if let Some(name) = list_name(id) {
        write(&name, tracks.iter().map(|t| json!([t.id, t.title, t.artist, t.secs])).collect());
    }
}

pub fn tracks(id: &str) -> Option<Vec<Track>> {
    read(&list_name(id)?)?
        .iter()
        .map(|v| {
            Some(Track {
                id: v[0].as_str()?.into(),
                title: v[1].as_str()?.into(),
                artist: v[2].as_str()?.into(),
                secs: v[3].as_u64()? as u32,
            })
        })
        .collect()
}

pub fn tracks_are_old(id: &str) -> bool {
    list_name(id).is_none_or(|n| old(&n))
}

/// Lists are personal; the audio files are not tied to the account.
pub fn forget_lists() {
    for entry in fs::read_dir(dir()).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().ends_with(".json") {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn track_json(t: &Track) -> Value {
    json!([t.id, t.title, t.artist, t.secs])
}

fn track_from(v: &Value) -> Option<Track> {
    Some(Track {
        id: v[0].as_str()?.into(),
        title: v[1].as_str()?.into(),
        artist: v[2].as_str()?.into(),
        secs: v[3].as_u64()? as u32,
    })
}

/// Every song named in any saved list.
pub fn all_tracks() -> Vec<Track> {
    fs::read_dir(dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            (name.starts_with("list_") && name.ends_with(".json")).then(|| read(&name)).flatten()
        })
        .flatten()
        .filter_map(|v| track_from(&v))
        .collect()
}

pub fn save_history(history: &[Played]) {
    write("history.json", history.iter().map(|p| json!([track_json(&p.track), p.count, p.last])).collect());
}

pub fn history() -> Vec<Played> {
    read("history.json")
        .unwrap_or_default()
        .iter()
        .filter_map(|v| {
            Some(Played { track: track_from(&v[0])?, count: v[1].as_u64()? as u32, last: v[2].as_u64()? })
        })
        .collect()
}

pub fn save_recs(recs: &Recs) {
    let lists: Vec<Value> = recs.playlists.iter().map(|p| json!([p.id, p.name])).collect();
    write("recs.json", json!([track_json(&recs.seed), lists]));
}

pub fn recs() -> Option<Recs> {
    let v = read("recs.json")?;
    Some(Recs {
        seed: track_from(v.first()?)?,
        playlists: v
            .get(1)?
            .as_array()?
            .iter()
            .filter_map(|p| Some(Playlist { id: p[0].as_str()?.into(), name: p[1].as_str()?.into() }))
            .collect(),
    })
}

pub fn save_home(shelves: &[Shelf]) {
    let all: Vec<Value> = shelves
        .iter()
        .map(|s| {
            let lists: Vec<Value> = s.lists.iter().map(|p| json!([p.id, p.name])).collect();
            let songs: Vec<Value> = s.songs.iter().map(track_json).collect();
            json!([s.title, lists, songs])
        })
        .collect();
    write("home.json", all.into());
}

pub fn home() -> Vec<Shelf> {
    read("home.json")
        .unwrap_or_default()
        .iter()
        .filter_map(|v| {
            Some(Shelf {
                title: v[0].as_str()?.into(),
                lists: v[1]
                    .as_array()?
                    .iter()
                    .filter_map(|p| Some(Playlist { id: p[0].as_str()?.into(), name: p[1].as_str()?.into() }))
                    .collect(),
                songs: v[2].as_array()?.iter().filter_map(track_from).collect(),
            })
        })
        .collect()
}

/// When the home page was last fetched, in seconds since 1970 (0: never).
pub fn home_saved_at() -> u64 {
    fs::metadata(dir().join("home.json"))
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t: SystemTime| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}
