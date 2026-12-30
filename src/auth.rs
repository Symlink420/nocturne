//! Three ways to sign in, chosen by the user:
//! a separate browser window, a tiny extension in their own browser, or Firefox.
mod firefox;
mod window;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const HOST: &str = "com.nocturne.cookies";
/// Fixed by the "key" in the extension's manifest.
const EXTENSION: &str = "chrome-extension://blpkckglcipohjamaijkjeffmfpamppj/";
const FILES: [(&str, &[u8]); 5] = [
    ("manifest.json", include_bytes!("../extension/manifest.json")),
    ("background.js", include_bytes!("../extension/background.js")),
    ("popup.html", include_bytes!("../extension/popup.html")),
    ("popup.js", include_bytes!("../extension/popup.js")),
    ("icon.png", include_bytes!("../extension/icon.png")),
];
const BROWSERS: [&str; 3] = [
    r"BraveSoftware\Brave-Browser",
    r"Google\Chrome",
    r"Microsoft\Edge",
];

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("nocturne")
}

fn cookie_file() -> PathBuf {
    data_dir().join("cookie.txt")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Method {
    Window,
    Extension,
    Firefox,
}

fn method_file() -> PathBuf {
    data_dir().join("method")
}

/// How the user chose to sign in (the extension, for setups made before the choice).
pub fn method() -> Method {
    match fs::read_to_string(method_file()).unwrap_or_default().trim() {
        "window" => Method::Window,
        "firefox" => Method::Firefox,
        _ => Method::Extension,
    }
}

fn remember(method: Method) -> Result<()> {
    fs::create_dir_all(data_dir())?;
    let name = match method {
        Method::Window => "window",
        Method::Extension => "extension",
        Method::Firefox => "firefox",
    };
    fs::write(method_file(), name)?;
    Ok(())
}

fn keep(cookie: &str) -> Result<()> {
    fs::create_dir_all(data_dir())?;
    let partial = data_dir().join("cookie.tmp");
    fs::write(&partial, cookie)?;
    fs::rename(partial, cookie_file())?;
    Ok(())
}

/// Ask again for a session that stopped working, without bothering the user.
pub fn renew() -> bool {
    match method() {
        Method::Window => window::sign_in(true).and_then(|c| keep(&c)).is_ok(),
        Method::Firefox => firefox::cookie().and_then(|c| keep(&c)).is_ok(),
        Method::Extension => false, // the extension sends it by itself
    }
}

pub fn saved_cookie() -> Option<String> {
    // Firefox keeps renewing its session: follow it when its file has changed.
    if method() == Method::Firefox {
        let ours = fs::metadata(cookie_file()).and_then(|m| m.modified()).ok();
        if firefox::changed_since(ours) {
            if let Ok(cookie) = firefox::cookie() {
                let _ = keep(&cookie);
            }
        }
    }
    let c = fs::read_to_string(cookie_file()).ok()?.trim().to_string();
    (!c.is_empty()).then_some(c)
}

fn registry_key(browser: &str) -> String {
    format!(r"HKCU\Software\{browser}\NativeMessagingHosts\{HOST}")
}

fn reg(args: &[&str]) -> bool {
    Command::new("reg")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Write the extension to disk and tell the browsers where this program is.
/// When the saved session last changed.
pub fn session_stamp() -> Option<std::time::SystemTime> {
    fs::metadata(cookie_file()).and_then(|m| m.modified()).ok()
}

/// The browser starts the program named in host.json. If this one has been moved,
/// renamed or updated since, point the link at it, or the extension talks to a
/// file that is gone or old.
pub fn repair_link() {
    let host = data_dir().join("host.json");
    let Ok(text) = fs::read_to_string(&host) else { return };
    let Ok(mut link) = serde_json::from_str::<serde_json::Value>(&text) else { return };
    let Ok(exe) = std::env::current_exe() else { return };
    if link["path"].as_str().map(std::path::Path::new) != Some(exe.as_path()) {
        link["path"] = json!(exe);
        let _ = fs::write(host, link.to_string());
    }
}

fn install() -> Result<PathBuf> {
    let extension = data_dir().join("extension");
    fs::create_dir_all(&extension)?;
    for (name, content) in FILES {
        fs::write(extension.join(name), content)?;
    }
    let host = data_dir().join("host.json");
    let description = json!({
        "name": HOST,
        "description": "nocturne sign-in",
        "path": std::env::current_exe()?,
        "type": "stdio",
        "allowed_origins": [EXTENSION],
    });
    fs::write(&host, description.to_string())?;
    let host = host.to_string_lossy();
    for browser in BROWSERS {
        if !reg(&["add", &registry_key(browser), "/ve", "/d", &host, "/f"]) {
            bail!("could not write the registry entry for {browser}");
        }
    }
    Ok(extension)
}

fn to_clipboard(text: &str) -> Result<()> {
    let mut clip = Command::new("clip").stdin(Stdio::piped()).spawn()?;
    clip.stdin.take().ok_or_else(|| anyhow!("no clipboard"))?.write_all(text.as_bytes())?;
    clip.wait()?;
    Ok(())
}

fn ask(question: &str) -> String {
    print!("{question}");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    line.trim().to_lowercase()
}

/// Let the user pick how to sign in, then do it.
pub fn login() -> Result<()> {
    println!();
    println!("How do you want to sign in to YouTube Music?");
    println!("  1  A sign-in window     log in once, nothing to install (easiest)");
    println!("  2  My browser          add a small extension, no password to type");
    let firefox = if firefox::found() { "no password to type" } else { "(not found on this PC)" };
    println!("  3  Firefox             {firefox}");
    match ask("Type 1, 2 or 3 (or Enter to skip): ").as_str() {
        "1" => window_login(),
        "2" => extension_login(),
        "3" => firefox_login(),
        _ => {
            println!("Skipped. Search still works; sign in any time with: nocturne login");
            Ok(())
        }
    }
}

/// A session from another account must not show the previous one's lists.
fn switch_to(method: Method) -> Result<()> {
    let _ = fs::remove_file(cookie_file());
    crate::store::forget_lists();
    remember(method)
}

fn window_login() -> Result<()> {
    switch_to(Method::Window)?;
    println!("A browser window is opening. Sign in to YouTube Music there.");
    println!("It closes by itself once you are in.");
    keep(&window::sign_in(false)?)?;
    println!("Signed in.");
    Ok(())
}

fn firefox_login() -> Result<()> {
    println!();
    println!("nocturne will read the youtube.com cookies (only those) from Firefox on this PC.");
    println!("They stay on this PC and are used only to talk to YouTube.");
    if ask("Allow it? (y/N): ") != "y" {
        bail!("nothing was read");
    }
    let cookie = firefox::cookie()?;
    if !crate::api::Yt::new(Some(cookie.clone()))?.signed_in()? {
        bail!("Firefox is not signed in to YouTube Music. Sign in there, then try again");
    }
    switch_to(Method::Firefox)?;
    keep(&cookie)?;
    println!("Signed in.");
    Ok(())
}

fn extension_login() -> Result<()> {
    let extension = install()?;
    switch_to(Method::Extension)?;
    let path = extension.to_string_lossy();
    let copied = to_clipboard(&path).is_ok();
    println!();
    println!("Link your browser (once). In Brave, Chrome or Edge:");
    println!("  1. Open   brave://extensions   (or chrome://, edge://)");
    println!("  2. Turn on \"Developer mode\" (top right)");
    println!("  3. Click \"Load unpacked\", paste this folder, press Enter, then Select Folder:");
    println!("     {path}{}", if copied { "   (already copied)" } else { "" });
    println!();
    println!("Already added before? Click the \"nocturne sign-in\" icon in the toolbar.");
    println!("You must be signed in on music.youtube.com. Waiting… (Ctrl+C to cancel)");

    let start = Instant::now();
    let mut tried = String::new();
    while start.elapsed() < Duration::from_secs(600) {
        sleep(Duration::from_secs(1));
        match saved_cookie() {
            Some(cookie) if cookie != tried => {
                if crate::api::Yt::new(Some(cookie.clone()))?.signed_in()? {
                    println!("Signed in.");
                    return Ok(());
                }
                println!("Received a session, but YouTube says it is signed out.");
                tried = cookie;
            }
            _ => {}
        }
    }
    bail!("nothing received from the browser")
}

/// Run by the browser: read one message from the extension and keep the cookie.
pub fn receive() -> Result<()> {
    let mut input = std::io::stdin().lock();
    let mut len = [0u8; 4];
    input.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > 1 << 20 {
        bail!("message too large");
    }
    let mut body = vec![0; len];
    input.read_exact(&mut body)?;
    let message: Value = serde_json::from_slice(&body)?;
    let cookie = message["cookie"].as_str().unwrap_or("");
    let ok = cookie.contains("SAPISID=") && cookie.contains("LOGIN_INFO=") && !cookie.contains(['\r', '\n']);
    // Ignored if the user has since chosen another way to sign in.
    if ok && method() == Method::Extension && saved_cookie().as_deref() != Some(cookie) {
        keep(cookie)?;
    }
    // Asked for by the popup: check with YouTube, so the confirmation is real.
    let signed_in = (ok && message["verify"] == true)
        .then(|| crate::api::Yt::new(Some(cookie.to_string())).and_then(|yt| yt.signed_in()).ok())
        .flatten();
    let reply = json!({ "ok": ok, "signedIn": signed_in }).to_string();
    let mut output = std::io::stdout().lock();
    output.write_all(&(reply.len() as u32).to_le_bytes())?;
    output.write_all(reply.as_bytes())?;
    output.flush()?;
    Ok(())
}

pub fn logout() {
    for browser in BROWSERS {
        reg(&["delete", &registry_key(browser), "/f"]);
    }
    let _ = fs::remove_dir_all(data_dir());
}
