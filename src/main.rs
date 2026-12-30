mod api;
mod app;
mod audio;
mod auth;
mod hotkeys;
mod library;
mod online;
mod player;
mod stats;
mod store;
mod ui;

use anyhow::{bail, Result};
use ratatui::{
    crossterm::{
        cursor::Show,
        terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
        event::{
            self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture, Event,
        },
        execute,
    },
};
use std::{io::stdout, thread::sleep, time::Duration};

const HELP: &str = "nocturne - YouTube Music in your terminal

  nocturne              start the player
  nocturne login        choose how to sign in
  nocturne logout       forget the sign-in
  nocturne doctor       check that everything works (silent)";

fn main() {
    let arg = std::env::args().nth(1);
    let result = match arg.as_deref() {
        // Started by the browser extension, not by you.
        Some(a) if a.starts_with("chrome-extension://") => auth::receive(),
        None => run(),
        Some("login") => auth::login(),
        Some("logout") => {
            auth::logout();
            store::forget_lists();
            println!("Signed out. You can also remove the extension in your browser.");
            Ok(())
        }
        Some("doctor") => doctor(),
        _ => {
            println!("{HELP}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

/// The session last received from your browser, if YouTube still accepts it.
fn connect() -> Result<(api::Yt, bool)> {
    if let Some(cookie) = auth::saved_cookie() {
        let yt = api::Yt::new(Some(cookie))?;
        if yt.signed_in()? {
            return Ok((yt, true));
        }
    }
    Ok((api::Yt::new(None)?, false))
}

fn run() -> Result<()> {
    // Nothing goes online before the screen is up, except the very first sign-in.
    if auth::saved_cookie().is_none() && store::library().is_none() {
        if let Err(e) = auth::login() {
            println!("{e}. Starting without an account (search still works).");
        }
    }

    auth::repair_link();
    online::watch();
    let settings = load_settings();
    let player = player::Player::new(settings.0)?;
    let mut app = app::App::new(Some(player));
    app.shuffle = settings.1;
    app.visualizer = settings.2;
    app.repeat = settings.3;
    if auth::saved_cookie().is_some() || store::library().is_some() {
        app.start();
    } else {
        app.say("Not signed in: press f to search");
    }

    drop(ratatui::init()); // raw mode, alternate screen, panic hook
    classic_console_font();
    // One console write per frame instead of one per KiB.
    let out = std::io::BufWriter::with_capacity(32 * 1024, stdout());
    app.listen();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(out))?;
    let _ = execute!(stdout(), EnableMouseCapture, EnableFocusChange);
    let result = event_loop(&mut terminal, &mut app);
    let _ = execute!(stdout(), DisableMouseCapture, DisableFocusChange);
    ratatui::restore();

    if let Some(p) = &app.player {
        save_settings(p.volume(), app.shuffle, app.visualizer, app.repeat);
    }
    result
}

fn event_loop(terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::BufWriter<std::io::Stdout>>>, app: &mut app::App) -> Result<()> {
    while !app.quit {
        while let Ok(msg) = app.rx.try_recv() {
            app.receive(msg);
        }
        app.tick();
        app.global_keys();
        app.stats.update();
        if let Some(player) = app.player.as_ref().filter(|_| app.visualizer) {
            let width = terminal.size()?.width as usize;
            ui::update_bars(&mut app.bars, &player.recent_samples(), player.rate, width.saturating_sub(4) / 3);
            if player.paused {
                app.bars.iter_mut().for_each(|b| *b = 0.0);
            }
        }
        if app.wants_login {
            app.wants_login = false;
            sign_in(terminal)?;
            app.signed_in_again();
        }
        terminal.draw(|f| ui::draw(f, app))?;

        let end = std::time::Instant::now() + app.frame_time().min(Duration::from_millis(100));
        let mut changed = false;
        while event::poll(if changed { Duration::ZERO } else { end.saturating_duration_since(std::time::Instant::now()) })? {
            match event::read()? {
                // Mouse motion changes nothing: do not redraw for it.
                Event::Mouse(m) if m.kind == event::MouseEventKind::Moved => continue,
                Event::Key(key) => app.key(key),
                Event::Mouse(mouse) => app.mouse(mouse),
                Event::FocusGained => app.focused = true,
                Event::FocusLost => app.focused = false,
                _ => {}
            }
            changed = true;
        }
    }
    Ok(())
}

/// Leave the player screen for the sign-in menu, then come back. Music goes on.
fn sign_in(terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::BufWriter<std::io::Stdout>>>) -> Result<()> {
    let _ = execute!(stdout(), DisableMouseCapture, DisableFocusChange, LeaveAlternateScreen, Show);
    disable_raw_mode()?;
    if let Err(e) = auth::login() {
        println!("{e}");
    }
    println!("\nPress Enter to go back to the player.");
    let _ = std::io::stdin().read_line(&mut String::new());
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableMouseCapture, EnableFocusChange)?;
    terminal.clear()?;
    Ok(())
}

/// The classic console's default font lacks the block and arrow symbols.
/// Windows Terminal sets WT_SESSION and is left alone.
fn classic_console_font() {
    #[cfg(windows)]
    if std::env::var_os("WT_SESSION").is_none() {
        #[repr(C)]
        struct FontInfo {
            size: u32,
            index: u32,
            width: i16,
            height: i16,
            family: u32,
            weight: u32,
            face: [u16; 32],
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetStdHandle(which: u32) -> *mut core::ffi::c_void;
            fn SetCurrentConsoleFontEx(out: *mut core::ffi::c_void, max: i32, font: *const FontInfo) -> i32;
        }
        let mut font = FontInfo {
            size: std::mem::size_of::<FontInfo>() as u32,
            index: 0,
            width: 0,
            height: 18,
            family: 54,
            weight: 400,
            face: [0; 32],
        };
        for (to, from) in font.face.iter_mut().zip("Cascadia Mono".encode_utf16()) {
            *to = from;
        }
        // -11 is the standard output handle.
        unsafe { SetCurrentConsoleFontEx(GetStdHandle(-11i32 as u32), 0, &font) };
    }
}

fn load_settings() -> (u32, bool, bool, app::Repeat) {
    let text = std::fs::read_to_string(auth::data_dir().join("settings.json")).unwrap_or_default();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or_default();
    (
        v["volume"].as_u64().unwrap_or(70).min(100) as u32,
        v["shuffle"].as_bool().unwrap_or(false),
        v["spectrum"].as_bool().unwrap_or(false),
        match v["repeat"].as_str() {
            Some("all") => app::Repeat::All,
            Some("one") => app::Repeat::One,
            _ => app::Repeat::Off,
        },
    )
}

fn save_settings(volume: u32, shuffle: bool, visualizer: bool, repeat: app::Repeat) {
    let repeat = match repeat {
        app::Repeat::All => "all",
        app::Repeat::One => "one",
        app::Repeat::Off => "off",
    };
    let dir = auth::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let text = serde_json::json!({"volume": volume, "shuffle": shuffle, "spectrum": visualizer, "repeat": repeat}).to_string();
    let _ = std::fs::write(dir.join("settings.json"), text);
}

/// Play the same song again, which should now come from disk.
fn replay(player: &mut player::Player, id: &str) -> Result<()> {
    player.play(id); // a full download, kept on disk
    player.downloader().fetch(id)?;
    let started = std::time::Instant::now();
    player.play(id);
    while player.position() == 0.0 && started.elapsed() < Duration::from_secs(10) {
        sleep(Duration::from_millis(5));
    }
    if let Some(e) = player.take_error() {
        bail!("cached playback: {e}");
    }
    let file = store::best_song(id).and_then(|p| std::fs::metadata(p).ok());
    let Some(file) = file else { bail!("the song was not saved") };
    println!("Length on disk: {}s", player.secs());
    println!(
        "From disk     : sound after {:.2}s ({:.1} MB saved)",
        started.elapsed().as_secs_f32(),
        file.len() as f32 / 1e6
    );
    sleep(Duration::from_millis(500));
    player.seek(100.0);
    sleep(Duration::from_millis(1500));
    if player.position() < 100.5 {
        bail!("seeking in the saved file did not work");
    }
    println!("Seek on disk  : ok");
    Ok(())
}

/// Exercise the whole chain with the volume at zero.
fn doctor() -> Result<()> {
    let (yt, signed_in) = connect()?;
    println!("YouTube Music : reachable");
    println!("Signed in     : {}", if signed_in { "yes" } else { "no (run: nocturne login)" });
    if signed_in {
        let library = yt.library()?;
        println!("Playlists     : {}", library.len());
        println!("Liked songs   : {}", yt.playlist("VLLM")?.len());
    }
    let found = yt.search("Daft Punk Around the World")?;
    let Some(track) = found.first() else { bail!("search returned nothing") };
    println!("Search        : {} results, first: {} - {}", found.len(), track.title, track.artist);
    let shelves = yt.home()?;
    println!("Home          : {} sections", shelves.len());
    for s in &shelves {
        println!("                {} ({} lists, {} songs)", s.title, s.lists.len(), s.songs.len());
    }
    if let Some(album) = shelves.iter().flat_map(|s| &s.lists).find(|l| l.id.starts_with("MPRE")) {
        let tracks = yt.playlist(&album.id)?;
        let by = tracks.first().map_or("", |t| t.artist.as_str());
        println!("Album         : {} - {} songs by {by}", album.name, tracks.len());
    }
    if let Some(mix) = shelves.iter().find(|s| s.title == "Mixed for you").and_then(|s| s.lists.first()) {
        println!("Mix           : {} - {} songs", mix.name, yt.playlist(&mix.id)?.len());
    }
    println!("Radio         : {} songs", yt.radio(&track.id)?.len());
    let suggested = yt.related(&track.id)?;
    let names: Vec<&str> = suggested.iter().take(4).map(|p| p.name.as_str()).collect();
    println!("Suggestions   : {} playlists ({})", suggested.len(), names.join(", "));
    let mut player = player::Player::new(0)?;
    let started = std::time::Instant::now();
    player.play(&track.id);
    for _ in 0..600 {
        sleep(Duration::from_millis(100));
        if let Some(e) = player.take_error() {
            bail!("playback: {e}");
        }
        if player.position() > 2.0 {
            println!(
                "Playback      : ok ({} Hz), sound after {:.1}s",
                player.rate,
                started.elapsed().as_secs_f32() - player.position() as f32
            );
            let started = std::time::Instant::now();
            let target = (track.secs as f64 * 0.8).max(60.0);
            player.seek(target);
            for _ in 0..600 {
                sleep(Duration::from_millis(100));
                if let Some(e) = player.take_error() {
                    bail!("seeking: {e}");
                }
                if player.position() > target + 3.0 {
                    println!(
                        "Seeking       : ok (to {target:.0}s of {}s) in {:.1}s",
                        track.secs,
                        started.elapsed().as_secs_f32() - 3.0
                    );
                    return replay(&mut player, &track.id);
                }
            }
            bail!("seeking did not work");
        }
    }
    bail!(
        "no sound after 60 seconds (track {}, audio received: {}, played: {:.1}s, output {} Hz)",
        track.id,
        !player.loading(),
        player.position(),
        player.rate
    )
}
