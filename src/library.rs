//! The sidebar: your playlists, lists built from what you play, and suggestions.
use crate::{
    api::{Playlist, Shelf, Track},
    store,
};
use std::{
    collections::HashSet,
    time::{SystemTime, UNIX_EPOCH},
};

const KEPT: usize = 500;
const SHOWN: usize = 100;

pub const RECENT: &str = "local:recent";
pub const MOST: &str = "local:most";
pub const OFFLINE: &str = "local:offline";
pub const RADIO: &str = "radio:";
pub const SONGS: &str = "shelf:";
const PER_SHELF: usize = 6;

/// When to fetch the home page again: after 3 hours, or sooner (but not within
/// 30 minutes) once you have listened to 10 songs, as your taste has moved.
pub fn home_is_stale(saved_at: u64, now: u64, history: &[Played]) -> bool {
    let age = now.saturating_sub(saved_at);
    let listens = history.iter().filter(|p| p.last > saved_at).count();
    age > 3 * 3600 || (age > 30 * 60 && listens >= 10)
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[derive(Clone)]
pub struct Played {
    pub track: Track,
    pub count: u32,
    pub last: u64,
}

/// Suggestions that go with the last song you listened to.
#[derive(Clone)]
pub struct Recs {
    pub seed: Track,
    pub playlists: Vec<Playlist>,
}

/// A sidebar row with no id is a section title.
pub fn is_title(row: &Playlist) -> bool {
    row.id.is_empty()
}

pub fn sidebar(
    playlists: &[Playlist],
    history: &[Played],
    recs: Option<&Recs>,
    home: &[Shelf],
) -> Vec<Playlist> {
    let row = |id: &str, name: &str| Playlist { id: id.into(), name: name.into() };
    let title = |name: &str| row("", name);
    let mut rows = Vec::new();
    if !playlists.is_empty() {
        rows.push(title("Your library"));
        rows.extend_from_slice(playlists);
    }
    rows.push(title("On this PC"));
    if !history.is_empty() {
        rows.push(row(RECENT, "Recently played"));
        rows.push(row(MOST, "Most played"));
    }
    rows.push(row(OFFLINE, "Saved offline"));
    if let Some(recs) = recs {
        rows.push(title("For you"));
        rows.push(row(&format!("{RADIO}{}", recs.seed.id), &format!("Like {}", recs.seed.title)));
        rows.extend(recs.playlists.iter().cloned());
    }
    // The home page, minus what your own library already shows.
    for (i, shelf) in home.iter().enumerate() {
        let lists: Vec<&Playlist> = shelf
            .lists
            .iter()
            .filter(|l| !playlists.iter().any(|p| p.id == l.id))
            .take(PER_SHELF)
            .collect();
        if lists.is_empty() && shelf.songs.is_empty() {
            continue;
        }
        rows.push(title(&shelf.title));
        if !shelf.songs.is_empty() {
            rows.push(row(&format!("{SONGS}{i}"), &format!("{} songs", shelf.songs.len())));
        }
        rows.extend(lists.into_iter().cloned());
    }
    rows
}

/// Count a listen; the newest song goes first.
pub fn record(history: &mut Vec<Played>, track: &Track) {
    let now = now();
    let count = match history.iter().position(|p| p.track.id == track.id) {
        Some(i) => history.remove(i).count + 1,
        None => 1,
    };
    history.insert(0, Played { track: track.clone(), count, last: now });
    history.truncate(KEPT);
}

/// The songs of a list that is built from this PC alone.
pub fn local(id: &str, history: &[Played]) -> Vec<Track> {
    match id {
        RECENT => history.iter().take(SHOWN).map(|p| p.track.clone()).collect(),
        MOST => {
            let mut all: Vec<&Played> = history.iter().collect();
            all.sort_by(|a, b| b.count.cmp(&a.count).then(b.last.cmp(&a.last)));
            all.iter().take(SHOWN).map(|p| p.track.clone()).collect()
        }
        OFFLINE => {
            // Names come from the history and from every list kept on disk.
            let mut wanted: HashSet<String> = store::saved_songs();
            history
                .iter()
                .map(|p| p.track.clone())
                .chain(store::all_tracks())
                .filter(|t| wanted.remove(&t.id))
                .collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), artist: "a".into(), secs: 100 }
    }

    #[test]
    fn history_counts_and_sorts() {
        let mut history = Vec::new();
        for id in ["a", "b", "a", "c"] {
            record(&mut history, &song(id));
        }
        let ids = |list: Vec<Track>| list.into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(local(RECENT, &history)), ["c", "a", "b"]);
        assert_eq!(ids(local(MOST, &history))[0], "a");
    }

    #[test]
    fn home_refreshes_by_age_or_listening() {
        let mut history = Vec::new();
        assert!(home_is_stale(0, 4 * 3600, &history));
        assert!(!home_is_stale(1000, 1000 + 3600, &history));
        for i in 0..10 {
            record(&mut history, &song(&i.to_string()));
        }
        let saved = history[9].last - 1;
        assert!(home_is_stale(saved, saved + 3600, &history));
        assert!(!home_is_stale(saved, saved + 600, &history));
    }

    #[test]
    fn sidebar_has_titles_before_each_part() {
        let rows = sidebar(&[Playlist { id: "VLLM".into(), name: "Liked".into() }], &[], None, &[]);
        let titles: Vec<_> = rows.iter().filter(|r| is_title(r)).map(|r| r.name.as_str()).collect();
        assert_eq!(titles, ["Your library", "On this PC"]);
        assert!(!is_title(&rows[1]));
    }
}
