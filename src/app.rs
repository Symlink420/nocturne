//! Application state and input handling.
use crate::{
    api::{Playlist, Shelf, Track, Yt},
    auth,
    hotkeys::{self, Action, Bindings, Hotkeys},
    library::{self, Played, Recs},
    online,
    player::Player,
    store,
};
use ratatui::{
    crossterm::event::{
        KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    },
    layout::{Position, Rect},
    widgets::ListState,
};
use std::{
    sync::{
        mpsc::{channel, Receiver, Sender},
        atomic::{AtomicBool, Ordering::SeqCst},
        Arc, Mutex,
    },
    collections::HashSet,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// The connection to YouTube, made only when something really needs it.
#[derive(Default)]
pub struct Net(Mutex<Option<(Option<String>, Arc<Yt>)>>);

impl Net {
    fn get(&self) -> Result<Arc<Yt>, String> {
        let mut slot = self.0.lock().unwrap();
        let cookie = auth::saved_cookie(); // the browser extension keeps it fresh
        match slot.as_ref() {
            Some((used, yt)) if *used == cookie => Ok(yt.clone()),
            _ => {
                let yt = Arc::new(Yt::new(cookie.clone()).map_err(|e| e.to_string())?);
                *slot = Some((cookie, yt.clone()));
                Ok(yt)
            }
        }
    }

    /// For your own lists: a signed-out answer must never replace the saved ones.
    fn account(&self) -> Result<Arc<Yt>, String> {
        let mut yt = self.get()?;
        if matches!(yt.signed_in(), Ok(false)) && auth::renew() {
            yt = self.get()?;
        }
        match yt.signed_in() {
            Ok(true) => {
                EXPIRED.store(false, SeqCst);
                Ok(yt)
            }
            Ok(false) => {
                EXPIRED.store(true, SeqCst);
                Err("Session expired: press g to sign in".into())
            }
            Err(e) => Err(e.to_string()),
        }
    }
}

/// Network errors are long and technical: say what they mean.
fn plain(text: String) -> String {
    const NETWORK: [&str; 4] = ["Dns Failed", "Network Error", "Connection Failed", "timed out reading"];
    if NETWORK.iter().any(|sign| text.contains(sign)) {
        "No internet connection".into()
    } else {
        text
    }
}

pub fn songs(count: usize) -> String {
    format!("{count} song{}", if count == 1 { "" } else { "s" })
}

/// Set when YouTube stops accepting the saved session.
static EXPIRED: AtomicBool = AtomicBool::new(false);

pub enum Msg {
    Library(Result<Vec<Playlist>, String>),
    Tracks(u64, String, Result<Vec<Track>, String>),
    Refreshed(String, Result<Vec<Track>, String>),
    Radio(String, Result<Vec<Track>, String>),
    Notice(String),
    Checked,
    Recs(Result<Recs, String>),
    Home(Result<Vec<Shelf>, String>),
}

#[derive(PartialEq, Clone, Copy)]
pub enum Pane {
    Library,
    Tracks,
}

#[derive(PartialEq, Clone, Copy)]
pub enum Input {
    None,
    Search,
    Filter,
}

#[derive(PartialEq, Clone, Copy)]
pub enum Repeat {
    Off,
    All,
    One,
}

/// Screen areas from the last draw, for mouse clicks.
#[derive(Default, Clone, Copy)]
pub struct Areas {
    pub library: Rect,
    pub tracks: Rect,
    pub progress: Rect,
}

pub struct App {
    net: Arc<Net>,
    /// The playlist on screen (not set for search results).
    shown: Option<String>,
    pub saved: HashSet<String>,
    scanned: Instant,
    downloading: Option<Arc<AtomicBool>>,
    pub player: Option<Player>,
    pub tx: Sender<Msg>,
    pub rx: Receiver<Msg>,

    pub playlists: Vec<Playlist>,
    pub sidebar: Vec<Playlist>,
    history: Vec<Played>,
    recs: Option<Recs>,
    recs_at: Option<Instant>,
    home: Vec<Shelf>,
    home_asked: Option<Instant>,
    /// What the screen last knew about the connection.
    pub offline: bool,
    /// The saved session no longer works.
    pub expired: bool,
    /// The "sign in again" box is on screen.
    pub ask_login: bool,
    /// The screen is about to be handed to the sign-in menu.
    pub wants_login: bool,
    session_stamp: Option<SystemTime>,
    hotkeys: Option<Hotkeys>,
    pressed: Option<Receiver<Action>>,
    taken_rx: Option<Receiver<Vec<usize>>>,
    pub bindings: Bindings,
    /// Shortcuts that another program already owns.
    pub taken: Vec<usize>,
    /// The shortcut screen: the selected row, and whether it waits for a key.
    pub editor: Option<(usize, bool)>,
    /// Whether the current song is already in the history.
    counted: bool,
    pub library_state: ListState,
    pub title: String,
    pub tracks: Vec<Track>,
    pub track_state: ListState,
    pub pane: Pane,
    pub input: Input,
    pub text: String,
    pub filter: String,

    pub queue: Vec<Track>,
    pub order: Vec<usize>,
    pub at: usize,
    pub shuffle: bool,
    pub repeat: Repeat,

    pub status: String,
    pub status_at: Instant,
    pub loading: bool,
    pub help: bool,
    pub quit: bool,
    pub bars: Vec<f32>,
    pub visualizer: bool,
    pub stats: crate::stats::Stats,
    pub focused: bool,
    pub areas: Areas,
    request: u64,
    failures: u32,
    prefetched: bool,
    seed: u64,
}

impl App {
    pub fn new(player: Option<Player>) -> Self {
        let (tx, rx) = channel();
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64)
            | 1;
        Self {
            net: Arc::default(),
            shown: None,
            saved: HashSet::new(),
            scanned: Instant::now(),
            downloading: None,
            player,
            tx,
            rx,
            playlists: Vec::new(),
            sidebar: Vec::new(),
            history: Vec::new(),
            recs: None,
            recs_at: None,
            home: Vec::new(),
            home_asked: None,
            offline: false,
            expired: false,
            ask_login: false,
            wants_login: false,
            session_stamp: None,
            hotkeys: None,
            pressed: None,
            taken_rx: None,
            bindings: Bindings::default(),
            taken: Vec::new(),
            editor: None,
            counted: false,
            library_state: ListState::default(),
            title: "Welcome".into(),
            tracks: Vec::new(),
            track_state: ListState::default(),
            pane: Pane::Library,
            input: Input::None,
            text: String::new(),
            filter: String::new(),
            queue: Vec::new(),
            order: Vec::new(),
            at: 0,
            shuffle: false,
            repeat: Repeat::Off,
            status: String::new(),
            status_at: Instant::now(),
            loading: false,
            help: false,
            quit: false,
            bars: Vec::new(),
            visualizer: false,
            stats: Default::default(),
            focused: true,
            areas: Areas::default(),
            request: 0,
            failures: 0,
            prefetched: false,
            seed,
        }
    }

    pub fn say(&mut self, text: impl Into<String>) {
        self.status = plain(text.into());
        self.status_at = Instant::now();
    }

    /// Start listening for shortcuts pressed while another window is in front.
    pub fn listen(&mut self) {
        let (press_tx, press_rx) = channel();
        let (taken_tx, taken_rx) = channel();
        self.bindings = Bindings::load();
        self.hotkeys = hotkeys::listen(press_tx, taken_tx);
        self.pressed = Some(press_rx);
        self.taken_rx = Some(taken_rx);
        self.register(true);
    }

    fn register(&self, on: bool) {
        if let Some(h) = &self.hotkeys {
            h.apply(on.then(|| self.bindings.clone()));
        }
    }

    pub fn global_keys(&mut self) {
        if let Some(taken) = self.taken_rx.as_ref().and_then(|rx| rx.try_iter().last()) {
            self.taken = taken;
        }
        let pressed: Vec<Action> = self.pressed.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for action in pressed {
            match action {
                Action::PlayPause => {
                    if let Some(p) = &mut self.player {
                        p.toggle();
                    }
                }
                Action::Next => self.next(false),
                Action::Previous => self.previous(),
                Action::VolumeUp => self.volume_by(5),
                Action::VolumeDown => self.volume_by(-5),
                Action::Like => self.like(),
            }
        }
    }

    fn edit_key(&mut self, key: KeyEvent, row: usize, waiting: bool) {
        let count = hotkeys::ACTIONS.len();
        if waiting {
            if key.code != KeyCode::Esc {
                let Some(text) = hotkeys::describe(key) else {
                    self.say("Use Ctrl or Alt with a key, or an F key");
                    return;
                };
                self.bindings.set(row, text);
                self.bindings.save();
            }
            self.editor = Some((row, false));
            self.register(true);
            return;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'K') => self.editor = None,
            KeyCode::Up => self.editor = Some(((row + count - 1) % count, false)),
            KeyCode::Down => self.editor = Some(((row + 1) % count, false)),
            KeyCode::Enter => {
                self.editor = Some((row, true));
                self.register(false); // so the keys reach this window
            }
            KeyCode::Delete | KeyCode::Backspace => {
                self.bindings.set(row, String::new());
                self.bindings.save();
                self.register(true);
            }
            KeyCode::Char('r') => {
                self.bindings = Bindings::default();
                self.bindings.save();
                self.register(true);
            }
            _ => {}
        }
    }

    fn like(&mut self) {
        let Some(t) = self.playing().cloned() else { return };
        self.spawn(move |net| {
            let done = net.account().and_then(|yt| yt.like(&t.id).map_err(|e| e.to_string()));
            match done {
                Ok(()) => {
                    // Fetch the list again, keeping the old copy until then.
                    let _ = Self::fetch_tracks(net, "VLLM");
                    Msg::Notice(format!("♥ Liked {}", t.title))
                }
                Err(e) => Msg::Notice(format!("Could not like: {e}")),
            }
        });
    }

    /// The song after this one.
    pub fn up_next(&self) -> Option<&Track> {
        self.queue.get(*self.order.get(self.at + 1)?)
    }

    pub fn playing(&self) -> Option<&Track> {
        self.queue.get(*self.order.get(self.at)?)
    }

    /// Indexes of the tracks that pass the filter.
    pub fn visible(&self) -> Vec<usize> {
        let f = self.filter.to_lowercase();
        (0..self.tracks.len())
            .filter(|&i| {
                let t = &self.tracks[i];
                f.is_empty()
                    || t.title.to_lowercase().contains(&f)
                    || t.artist.to_lowercase().contains(&f)
            })
            .collect()
    }

    fn spawn(&self, work: impl FnOnce(&Net) -> Msg + Send + 'static) {
        let (net, tx) = (self.net.clone(), self.tx.clone());
        thread::spawn(move || {
            let _ = tx.send(work(&net));
        });
    }

    /// Show what is on disk at once; go online only if there is nothing or it is old.
    pub fn start(&mut self) {
        self.check_session();
        self.saved = store::saved_songs();
        self.history = store::history();
        self.recs = store::recs();
        self.home = store::home();
        self.update_home(false);
        match store::library() {
            Some(list) => {
                self.playlists = list;
                self.rebuild();
                self.open();
                self.first_suggestions();
                if store::library_is_old() {
                    self.fetch_library();
                }
            }
            None => {
                self.rebuild();
                self.loading = true;
                self.say("Loading your library…");
                self.fetch_library();
            }
        }
    }

    /// Find out in the background whether the saved session still works.
    fn check_session(&mut self) {
        self.session_stamp = auth::session_stamp();
        if self.session_stamp.is_none() || online::offline() {
            return;
        }
        self.spawn(|net| {
            let _ = net.account(); // records the answer
            Msg::Checked
        });
    }

    /// Back from the sign-in menu: the account may be another one.
    pub fn signed_in_again(&mut self) {
        self.playlists = store::library().unwrap_or_default();
        self.home = store::home();
        self.recs = store::recs();
        self.recs_at = None;
        self.home_asked = None;
        self.rebuild();
        self.check_session();
        self.fetch_library();
        self.update_home(true);
    }

    /// Fetch the home page when it is due (or at once if `forced`).
    fn update_home(&mut self, forced: bool) {
        let recently = self.home_asked.is_some_and(|at| at.elapsed() < Duration::from_secs(600));
        let due = library::home_is_stale(store::home_saved_at(), library::now(), &self.history);
        if online::offline() || (!forced && (recently || !due)) {
            return;
        }
        self.home_asked = Some(Instant::now());
        self.spawn(|net| {
            Msg::Home(net.account().and_then(|yt| {
                let shelves = yt.home().map_err(|e| e.to_string())?;
                if !shelves.is_empty() {
                    store::save_home(&shelves);
                }
                Ok(shelves)
            }))
        });
    }

    /// With nothing played yet, suggest from your newest like.
    fn first_suggestions(&mut self) {
        let empty = self.recs.as_ref().is_none_or(|r| r.playlists.is_empty());
        if empty && self.history.is_empty() {
            if let Some(seed) = store::tracks("VLLM").and_then(|t| t.into_iter().next()) {
                self.suggest(seed);
            }
        }
    }

    /// Redo the sidebar, keeping the same row selected.
    pub fn rebuild(&mut self) {
        let selected = self.library_state.selected().and_then(|i| self.sidebar.get(i)).map(|r| r.id.clone());
        self.sidebar = library::sidebar(&self.playlists, &self.history, self.recs.as_ref(), &self.home);
        let index = selected
            .and_then(|id| self.sidebar.iter().position(|r| r.id == id))
            .or_else(|| self.sidebar.iter().position(|r| !library::is_title(r)));
        self.library_state.select(index);
    }

    /// New suggestions for the song being heard, at most every ten minutes.
    fn suggest(&mut self, seed: Track) {
        if online::offline() {
            return;
        }
        if self.recs_at.is_some_and(|at| at.elapsed() < Duration::from_secs(600)) {
            return;
        }
        self.recs_at = Some(Instant::now());
        let mine: Vec<String> = self.playlists.iter().map(|p| p.id.clone()).collect();
        // Not every song comes with playlists, so have a few others ready.
        let liked = store::tracks("VLLM").unwrap_or_default();
        let others: Vec<String> = self
            .history
            .iter()
            .map(|p| &p.track.id)
            .chain(liked.iter().map(|t| &t.id))
            .filter(|id| **id != seed.id)
            .take(5)
            .cloned()
            .collect();
        let before = self.recs.as_ref().map(|r| r.playlists.clone()).unwrap_or_default();
        self.spawn(move |net| {
            Msg::Recs(net.get().and_then(|yt| {
                let mut playlists = Vec::new();
                for id in std::iter::once(&seed.id).chain(&others) {
                    playlists = yt.related(id).map_err(|e| e.to_string())?;
                    playlists.retain(|p| !mine.contains(&p.id));
                    if !playlists.is_empty() {
                        break;
                    }
                }
                playlists.truncate(8);
                if playlists.is_empty() {
                    playlists = before;
                }
                let recs = Recs { seed, playlists };
                store::save_recs(&recs);
                Ok(recs)
            }))
        });
    }

    fn fetch_library(&self) {
        self.spawn(|net| {
            Msg::Library(net.account().and_then(|yt| {
                let list = yt.library().map_err(|e| e.to_string())?;
                store::save_library(&list);
                Ok(list)
            }))
        });
    }

    fn fetch_tracks(net: &Net, id: &str) -> Result<Vec<Track>, String> {
        let tracks = net.account()?.playlist(id).map_err(|e| e.to_string())?;
        store::save_tracks(id, &tracks);
        Ok(tracks)
    }

    fn show(&mut self, title: String, tracks: Vec<Track>) {
        if title.starts_with("Search:") {
            self.say(format!("{}. Esc goes back", songs(tracks.len())));
        } else {
            self.say(format!("{title}: {}", songs(tracks.len())));
        }
        self.title = title;
        self.tracks = tracks;
        self.filter.clear();
        self.track_state = ListState::default();
        self.track_state.select((!self.tracks.is_empty()).then_some(0));
        self.pane = Pane::Tracks;
    }

    fn open(&mut self) {
        let Some(p) = self.library_state.selected().and_then(|i| self.sidebar.get(i)).cloned() else {
            return;
        };
        if library::is_title(&p) {
            return;
        }
        self.request += 1;
        if p.id.starts_with("local:") {
            self.shown = None;
            self.loading = false;
            let tracks = library::local(&p.id, &self.history);
            return self.show(p.name, tracks);
        }
        if let Some(seed) = p.id.strip_prefix(library::RADIO) {
            self.shown = None;
            self.loading = true;
            self.say("Building a radio…");
            let (seed, request) = (seed.to_string(), self.request);
            return self.spawn(move |net| {
                let result = net.get().and_then(|yt| yt.radio(&seed).map_err(|e| e.to_string()));
                Msg::Tracks(request, p.name, result)
            });
        }
        if let Some(n) = p.id.strip_prefix(library::SONGS) {
            self.shown = None;
            self.loading = false;
            let Some(shelf) = n.parse().ok().and_then(|n: usize| self.home.get(n)) else { return };
            let (title, songs) = (shelf.title.clone(), shelf.songs.clone());
            return self.show(title, songs);
        }
        self.shown = Some(p.id.clone());
        match store::tracks(&p.id) {
            Some(tracks) => {
                self.loading = false;
                self.show(p.name, tracks);
                if store::tracks_are_old(&p.id) {
                    self.refresh(p.id);
                }
            }
            None => {
                self.loading = true;
                self.say(format!("Opening {}…", p.name));
                let request = self.request;
                self.spawn(move |net| Msg::Tracks(request, p.name, Self::fetch_tracks(net, &p.id)));
            }
        }
    }

    fn refresh(&self, id: String) {
        if online::offline() {
            return;
        }
        self.spawn(move |net| {
            let result = Self::fetch_tracks(net, &id);
            Msg::Refreshed(id, result)
        });
    }

    fn search(&mut self, query: String) {
        if online::offline() {
            self.say("Offline: search needs internet");
            return;
        }
        self.request += 1;
        self.shown = None;
        self.loading = true;
        self.say(format!("Searching “{query}”…"));
        let request = self.request;
        self.spawn(move |net| {
            let result = net.get().and_then(|yt| yt.search(&query).map_err(|e| e.to_string()));
            Msg::Tracks(request, format!("Search: {query}"), result)
        });
    }

    /// Save every song of the list on screen, or stop doing so.
    fn download_list(&mut self) {
        if let Some(stop) = self.downloading.take() {
            if !stop.swap(true, SeqCst) {
                self.say("Download stopped");
                return;
            }
        }
        let Some(downloader) = self.player.as_ref().map(Player::downloader) else { return };
        let ids: Vec<String> = self
            .tracks
            .iter()
            .filter(|t| store::best_song(&t.id).is_none())
            .map(|t| t.id.clone())
            .collect();
        if online::offline() {
            self.say("Offline: saving needs a connection");
            return;
        }
        if ids.is_empty() {
            self.say("Already saved: this list plays offline");
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.downloading = Some(stop.clone());
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (total, mut failed, mut in_a_row) = (ids.len(), 0, 0);
            for (i, id) in ids.iter().enumerate() {
                if stop.load(SeqCst) {
                    return;
                }
                let _ = tx.send(Msg::Notice(format!("Saving {}/{total} (d to stop)", i + 1)));
                if downloader.fetch(id).is_ok() {
                    in_a_row = 0;
                } else {
                    failed += 1;
                    in_a_row += 1;
                }
                if in_a_row == 5 {
                    let _ = tx.send(Msg::Notice("Saving stopped: 5 failures in a row, try later".into()));
                    stop.store(true, SeqCst);
                    return;
                }
                thread::sleep(Duration::from_secs(1)); // go easy on YouTube
            }
            stop.store(true, SeqCst);
            let _ = tx.send(Msg::Notice(format!("Saved {}, {failed} failed", songs(total - failed))));
        });
    }

    pub fn receive(&mut self, msg: Msg) {
        match msg {
            Msg::Library(Ok(list)) => {
                let first = self.playlists.is_empty();
                self.playlists = list;
                if first {
                    self.library_state.select(None);
                }
                self.rebuild();
                if first {
                    self.open();
                }
            }
            Msg::Library(Err(e)) => {
                self.loading = false;
                self.say(e);
            }
            Msg::Refreshed(id, Ok(tracks)) => {
                if self.shown.as_ref() == Some(&id) && self.tracks != tracks {
                    self.tracks = tracks;
                    let last = self.visible().len().checked_sub(1);
                    let selected = self.track_state.selected().zip(last).map(|(s, l)| s.min(l));
                    self.track_state.select(selected.or(last.map(|_| 0)));
                    self.say("List updated");
                }
            }
            Msg::Refreshed(_, Err(_)) if online::offline() => {}
            Msg::Refreshed(_, Err(e)) => self.say(e),
            Msg::Tracks(request, title, result) if request == self.request => {
                // The first launch gets here once the liked songs have arrived.
                self.first_suggestions();
                self.loading = false;
                match result {
                    Ok(tracks) => self.show(title, tracks),
                    Err(e) => self.say(e),
                }
            }
            Msg::Tracks(..) => {} // answer to a request that was replaced
            Msg::Radio(seed, Ok(tracks)) => {
                if self.playing().is_some_and(|t| t.id == seed) && tracks.len() > 1 {
                    let current = self.playing().cloned();
                    self.queue = current.into_iter().chain(tracks.into_iter().filter(|t| t.id != seed)).collect();
                    self.order = (0..self.queue.len()).collect();
                    self.at = 0;
                    self.say(format!("Radio: {} similar songs play next", self.queue.len() - 1));
                    self.prefetched = false;
                }
            }
            Msg::Radio(_, Err(e)) => self.say(format!("Radio: {e}")),
            Msg::Notice(text) => self.say(text),
            Msg::Checked => {}
            Msg::Recs(Ok(recs)) => {
                self.recs = Some(recs);
                self.rebuild();
            }
            Msg::Recs(Err(_)) => {} // not worth interrupting anyone for
            Msg::Home(Ok(shelves)) if !shelves.is_empty() => {
                self.home = shelves;
                self.rebuild();
            }
            Msg::Home(Ok(_)) => {}
            Msg::Home(Err(_)) if online::offline() => {}
            Msg::Home(Err(e)) => self.say(format!("Home page: {e}")),
        }
    }

    fn random(&mut self, below: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed % below.max(1) as u64) as usize
    }

    /// Rebuild the play order, keeping queue item `first` as the current one.
    fn reorder(&mut self, first: usize) {
        self.order = (0..self.queue.len()).collect();
        self.at = first;
        if self.shuffle && !self.order.is_empty() {
            self.order.swap(0, first);
            for i in (2..self.order.len()).rev() {
                let j = 1 + self.random(i);
                self.order.swap(i, j);
            }
            self.at = 0;
        }
    }

    fn start_current(&mut self) {
        let Some(track) = self.playing().cloned() else { return };
        if let Some(p) = &mut self.player {
            p.play(&track.id);
        }
        self.prefetched = false;
        self.counted = false;
    }

    fn prefetch(&self) {
        let next = self.order.get(self.at + 1).and_then(|&i| self.queue.get(i));
        if let (Some(p), Some(t)) = (&self.player, next) {
            p.prefetch(&t.id);
        }
    }

    fn play_selected(&mut self) {
        let visible = self.visible();
        let Some(row) = self.track_state.selected().filter(|&row| row < visible.len()) else { return };
        let index = visible[row];
        if online::offline() && !self.tracks.get(index).is_some_and(|t| store::has_song(&t.id)) {
            self.say("Offline: that song is not saved on this PC");
            return;
        }
        self.queue = visible.iter().map(|&i| self.tracks[i].clone()).collect();
        self.failures = 0;
        self.reorder(row);
        self.start_current();
    }

    /// Offline, only the songs saved on this PC can be played.
    fn playable(&self, at: usize) -> bool {
        !online::offline()
            || self.order.get(at).and_then(|&i| self.queue.get(i)).is_some_and(|t| store::has_song(&t.id))
    }

    pub fn next(&mut self, automatic: bool) {
        if self.queue.is_empty() {
            return;
        }
        if automatic && self.repeat == Repeat::One && self.playable(self.at) {
            return self.start_current();
        }
        let after = (self.at + 1..self.order.len()).find(|&i| self.playable(i));
        let around = || (self.repeat == Repeat::All).then(|| (0..=self.at).find(|&i| self.playable(i))).flatten();
        let Some(to) = after.or_else(around) else {
            if let Some(p) = &mut self.player {
                p.stop();
            }
            self.say(if online::offline() {
                "No more saved songs in this list."
            } else {
                "End of the list. Press r for similar songs."
            });
            return;
        };
        self.at = to;
        self.start_current();
    }

    fn previous(&mut self) {
        let restart = self.player.as_ref().is_some_and(|p| p.position() > 4.0);
        if !restart {
            if let Some(to) = (0..self.at).rev().find(|&i| self.playable(i)) {
                self.at = to;
            }
        }
        if self.playable(self.at) {
            self.start_current();
        }
    }

    /// Called regularly: move to the next song when one ends or fails.
    pub fn tick(&mut self) {
        if self.offline != online::offline() {
            self.offline = online::offline();
            if !self.offline {
                self.say("Back online");
                self.home_asked = None;
                self.update_home(false);
                if self.playlists.is_empty() {
                    self.fetch_library();
                }
            }
        }
        let expired = EXPIRED.load(SeqCst);
        if expired != self.expired {
            self.expired = expired;
            self.ask_login = expired; // ask once, the warning line stays
            if !expired {
                self.say("Signed in again");
                self.home_asked = None;
                self.fetch_library();
                self.update_home(false);
            }
        }
        if self.scanned.elapsed() > Duration::from_secs(3) {
            // The browser extension may have sent a new session by itself.
            if self.expired && auth::session_stamp() != self.session_stamp {
                self.check_session();
            }
            self.scanned = Instant::now();
            self.saved = store::saved_songs();
        }
        let Some(player) = &mut self.player else { return };
        player.recover_device();
        if !player.loading() && player.position() > 3.0 {
            self.failures = 0;
        }
        // Look up the next song only once this one is comfortably playing.
        let ready = !self.prefetched && player.position() > 1.0;
        // Some lists do not say how long a song is: the audio itself does.
        let secs = player.secs();
        if let Some(t) = self.order.get(self.at).and_then(|&i| self.queue.get_mut(i)) {
            if t.secs == 0 && secs > 0 {
                t.secs = secs;
            }
        }
        // Half the song, or 30 seconds, counts as listened.
        let position = player.position();
        let heard = self
            .order
            .get(self.at)
            .and_then(|&i| self.queue.get(i))
            .filter(|t| !self.counted && position > f64::from((t.secs / 2).clamp(5, 30)))
            .cloned();
        if let Some(track) = heard {
            self.counted = true;
            library::record(&mut self.history, &track);
            store::save_history(&self.history);
            if self.history.len() == 1 {
                self.recs_at = None; // your first listen beats the starting guess
            }
            self.rebuild();
            self.suggest(track);
            self.update_home(false);
        }
        let Some(player) = &mut self.player else { return };
        if player.take_finished() {
            self.next(true);
        } else if let Some(error) = player.take_error() {
            self.failures += 1;
            if self.failures >= 3 {
                player.stop();
                self.say(format!("Stopped after 3 failures: {error}"));
            } else {
                self.say(format!("Skipped: {error}"));
                self.next(false);
            }
        } else if ready && !online::offline() {
            self.prefetched = true;
            self.prefetch();
        }
    }

    fn move_by(&mut self, delta: isize) {
        if self.pane == Pane::Tracks {
            let len = self.visible().len() as isize;
            if len > 0 {
                let now = self.track_state.selected().unwrap_or(0) as isize;
                self.track_state.select(Some((now + delta).clamp(0, len - 1) as usize));
            }
            return;
        }
        let rows: Vec<usize> =
            (0..self.sidebar.len()).filter(|&i| !library::is_title(&self.sidebar[i])).collect();
        if rows.is_empty() {
            return;
        }
        let now = self.library_state.selected().and_then(|s| rows.iter().position(|&r| r == s)).unwrap_or(0);
        let to = (now as isize + delta).clamp(0, rows.len() as isize - 1) as usize;
        if to == 0 {
            *self.library_state.offset_mut() = 0; // keep the first title in view
        }
        self.library_state.select(Some(rows[to]));
    }

    /// Select the first entry of the next or previous sidebar section.
    fn jump(&mut self, forward: bool) {
        let starts: Vec<usize> = (1..self.sidebar.len())
            .filter(|&i| library::is_title(&self.sidebar[i - 1]) && !library::is_title(&self.sidebar[i]))
            .collect();
        let now = self.library_state.selected().unwrap_or(0);
        let to = if forward {
            starts.iter().find(|&&s| s > now)
        } else {
            starts.iter().rev().find(|&&s| s < now)
        };
        if let Some(&to) = to {
            // Scroll so that the section and its title sit at the top.
            *self.library_state.offset_mut() = to - 1;
            self.library_state.select(Some(to));
            self.pane = Pane::Library;
        }
    }

    fn seek_by(&mut self, secs: f64) {
        let length = self.playing().map_or(0, |t| t.secs) as f64;
        if let Some(p) = &mut self.player {
            let mut to = p.position() + secs;
            if length > 0.0 {
                to = to.min(length - 1.0);
            }
            p.seek(to);
        }
    }

    fn volume_by(&mut self, delta: i32) {
        if let Some(p) = &self.player {
            p.set_volume(p.volume() as i32 + delta);
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c' | 'd')) {
            self.quit = true;
            return;
        }
        if self.ask_login {
            self.ask_login = false;
            match key.code {
                KeyCode::Enter | KeyCode::Char('g') => self.wants_login = true,
                KeyCode::Char('q') => self.quit = true,
                _ => {}
            }
            return;
        }
        if let Some((row, waiting)) = self.editor {
            return self.edit_key(key, row, waiting);
        }
        if self.input != Input::None {
            return self.type_key(key.code);
        }
        if self.help {
            self.help = false;
            return;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.help = true,
            KeyCode::Tab | KeyCode::BackTab => {
                self.pane = if self.pane == Pane::Library { Pane::Tracks } else { Pane::Library }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-15),
            KeyCode::PageDown => self.move_by(15),
            KeyCode::Home => self.move_by(-100_000),
            KeyCode::End => self.move_by(100_000),
            KeyCode::Enter => match self.pane {
                Pane::Library => self.open(),
                Pane::Tracks => self.play_selected(),
            },
            KeyCode::Char(' ') => {
                if let Some(p) = &mut self.player {
                    p.toggle();
                }
            }
            KeyCode::Right if ctrl => self.next(false),
            KeyCode::Left if ctrl => self.previous(),
            KeyCode::Char('n') => self.next(false),
            KeyCode::Char('p') => self.previous(),
            KeyCode::Right => self.seek_by(5.0),
            KeyCode::Left => self.seek_by(-5.0),
            KeyCode::Char('+' | '=') => self.volume_by(5),
            KeyCode::Char('-') => self.volume_by(-5),
            KeyCode::Char('f' | 's') => {
                self.input = Input::Search;
                self.text.clear();
            }
            KeyCode::Char('/') => {
                self.input = Input::Filter;
                self.filter.clear();
                self.pane = Pane::Tracks;
                self.track_state.select(Some(0));
            }
            KeyCode::Esc | KeyCode::Backspace => {
                if self.title.starts_with("Search:") {
                    self.open();
                }
                self.filter.clear();
                self.pane = Pane::Library;
            }
            KeyCode::Char('v') => {
                self.visualizer = !self.visualizer;
                self.say(if self.visualizer { "Visualizer on" } else { "Visualizer off (lightest)" });
            }
            KeyCode::Char('z') => {
                self.shuffle = !self.shuffle;
                if let Some(&current) = self.order.get(self.at) {
                    self.reorder(current);
                    self.prefetched = false;
                }
                self.say(if self.shuffle { "Shuffle on" } else { "Shuffle off" });
            }
            KeyCode::Char('t') => {
                self.repeat = match self.repeat {
                    Repeat::Off => Repeat::All,
                    Repeat::All => Repeat::One,
                    Repeat::One => Repeat::Off,
                };
            }
            KeyCode::Char('r') if online::offline() => self.say("Offline: radio needs internet"),
            KeyCode::Char('r') => {
                if let Some(id) = self.playing().map(|t| t.id.clone()) {
                    self.say("Building a radio…");
                    self.spawn(move |net| {
                        let result = net.get().and_then(|yt| yt.radio(&id).map_err(|e| e.to_string()));
                        Msg::Radio(id, result)
                    });
                }
            }
            KeyCode::Char('l') => self.like(),
            KeyCode::Char('g') => self.wants_login = true,
            KeyCode::Char('K') => self.editor = Some((0, false)),
            KeyCode::Char('d') => self.download_list(),
            KeyCode::Char(']') => self.jump(true),
            KeyCode::Char('[') => self.jump(false),
            KeyCode::Char('u') => {
                self.say("Updating from YouTube…");
                self.fetch_library();
                self.recs_at = None;
                self.update_home(true);
                if let Some(seed) = self.history.first().map(|p| p.track.clone()) {
                    self.suggest(seed);
                }
                if let Some(id) = self.shown.clone() {
                    self.refresh(id);
                }
            }
            _ => {}
        }
    }

    fn type_key(&mut self, code: KeyCode) {
        let filtering = self.input == Input::Filter;
        let text = if filtering { &mut self.filter } else { &mut self.text };
        match code {
            KeyCode::Char(c) => text.push(c),
            KeyCode::Backspace => {
                text.pop();
            }
            KeyCode::Esc => {
                text.clear();
                self.input = Input::None;
            }
            KeyCode::Enter => {
                self.input = Input::None;
                if !filtering && !self.text.trim().is_empty() {
                    self.search(self.text.trim().to_string());
                }
                return;
            }
            KeyCode::Up => return self.move_by(-1),
            KeyCode::Down => return self.move_by(1),
            _ => return,
        }
        if filtering {
            self.track_state.select(Some(0));
        }
    }

    pub fn mouse(&mut self, m: MouseEvent) {
        let p = Position::new(m.column, m.row);
        let areas = self.areas;
        let pane = if areas.library.contains(p) {
            Some((Pane::Library, areas.library))
        } else if areas.tracks.contains(p) {
            Some((Pane::Tracks, areas.tracks))
        } else {
            None
        };
        match (m.kind, pane) {
            (MouseEventKind::ScrollUp, Some((pane, _))) => {
                self.pane = pane;
                self.move_by(-3);
            }
            (MouseEventKind::ScrollDown, Some((pane, _))) => {
                self.pane = pane;
                self.move_by(3);
            }
            (MouseEventKind::Down(MouseButton::Left), Some((pane, area))) => {
                self.pane = pane;
                let (offset, len) = match pane {
                    Pane::Library => (self.library_state.offset(), self.sidebar.len()),
                    Pane::Tracks => (self.track_state.offset(), self.visible().len()),
                };
                let row = offset + (m.row - area.y) as usize;
                if row < len {
                    match pane {
                        Pane::Library if library::is_title(&self.sidebar[row]) => {}
                        Pane::Library => {
                            self.library_state.select(Some(row));
                            self.open();
                        }
                        // Click once to select, click again to play.
                        Pane::Tracks if self.track_state.selected() == Some(row) => self.play_selected(),
                        Pane::Tracks => self.track_state.select(Some(row)),
                    }
                }
            }
            (MouseEventKind::Down(MouseButton::Left), None) if areas.progress.contains(p) => {
                let length = self.playing().map_or(0, |t| t.secs) as f64;
                let ratio = (m.column - areas.progress.x) as f64 / areas.progress.width.max(1) as f64;
                if let Some(player) = &mut self.player {
                    if length > 0.0 {
                        player.seek(length * ratio);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn frame_time(&self) -> Duration {
        let animating = self.player.as_ref().is_some_and(|p| p.active());
        // Slow down when nothing moves, to stay close to 0% CPU.
        let smooth = animating && self.visualizer && self.focused;
        Duration::from_millis(if smooth { 125 } else if self.loading { 120 } else { 500 })
    }
}
