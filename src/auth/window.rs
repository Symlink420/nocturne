//! A browser window with a profile that only nocturne uses. The user signs in
//! once; the browser is closed as soon as the session is there.
use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};
use std::{
    fs,
    net::TcpStream,
    path::PathBuf,
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
use tungstenite::{Message, WebSocket};

const BROWSERS: [(&str, &str); 3] = [
    ("BraveHTML", "BraveSoftware/Brave-Browser/Application/brave.exe"),
    ("ChromeHTML", "Google/Chrome/Application/chrome.exe"),
    ("MSEdgeHTM", "Microsoft/Edge/Application/msedge.exe"),
];

/// The registry name of the default browser.
fn default_browser() -> String {
    let base = r"HKCU\Software\Microsoft\Windows\Shell\Associations\UrlAssociations\https";
    [r"UserChoiceLatest\ProgId", "UserChoice"]
        .iter()
        .find_map(|key| {
            let out = Command::new("reg")
                .args(["query", &format!(r"{base}\{key}"), "/v", "ProgId"])
                .output()
                .ok()?;
            String::from_utf8_lossy(&out.stdout).split_whitespace().last().map(str::to_string).filter(|_| out.status.success())
        })
        .unwrap_or_default()
}

/// The default browser if it can do this, otherwise any that can.
fn find_browser() -> Result<PathBuf> {
    let preferred = default_browser();
    let mut choices = BROWSERS;
    choices.sort_by_key(|(id, _)| !preferred.starts_with(id));
    for (_, app) in choices {
        for root in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(path) = std::env::var_os(root).map(|r| PathBuf::from(r).join(app)) {
                if path.exists() {
                    return Ok(path);
                }
            }
        }
    }
    bail!("Chrome, Edge or Brave is needed for this way of signing in")
}

struct Browser {
    child: Child,
    socket: Option<WebSocket<TcpStream>>,
    next_id: u64,
}

impl Browser {
    fn launch(hidden: bool) -> Result<Self> {
        let profile = super::data_dir().join("browser");
        fs::create_dir_all(&profile)?;
        let port_file = profile.join("DevToolsActivePort");
        let _ = fs::remove_file(&port_file);

        let mut command = Command::new(find_browser()?);
        command
            .arg(format!("--user-data-dir={}", profile.display()))
            // Port 0: a random port, reachable from this PC only, gone with the window.
            .arg("--remote-debugging-port=0")
            .args(["--no-first-run", "--no-default-browser-check"]);
        if hidden {
            command.arg("--headless=new");
        }
        command
            .arg("https://music.youtube.com")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut browser = Browser { child: command.spawn()?, socket: None, next_id: 0 };

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let text = fs::read_to_string(&port_file).unwrap_or_default();
            let mut lines = text.lines();
            if let (Some(port), Some(path)) = (lines.next(), lines.next()) {
                let address = format!("127.0.0.1:{port}");
                let stream = TcpStream::connect(&address)?;
                stream.set_read_timeout(Some(Duration::from_secs(10)))?;
                let (socket, _) = tungstenite::client(format!("ws://{address}{path}"), stream)
                    .map_err(|e| anyhow!("cannot talk to the browser: {e}"))?;
                browser.socket = Some(socket);
                return Ok(browser);
            }
            sleep(Duration::from_millis(200));
        }
        bail!("the sign-in browser did not start (is a sign-in window already open?)")
    }

    fn call(&mut self, method: &str) -> Result<Value> {
        self.next_id += 1;
        let socket = self.socket.as_mut().ok_or_else(|| anyhow!("no browser"))?;
        socket.send(Message::text(json!({"id": self.next_id, "method": method}).to_string()))?;
        loop {
            let Message::Text(text) = socket.read()? else { continue };
            let v: Value = serde_json::from_str(text.as_str())?;
            if v["id"] == self.next_id {
                return Ok(v["result"].clone());
            }
        }
    }

    /// The youtube.com Cookie header, once the profile is signed in.
    fn cookie(&mut self) -> Result<Option<String>> {
        let result = self.call("Storage.getCookies")?;
        let pairs: Vec<(&str, &str)> = result["cookies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["domain"] == ".youtube.com" || c["domain"] == "music.youtube.com")
            .filter_map(|c| Some((c["name"].as_str()?, c["value"].as_str()?)))
            .collect();
        let signed = ["SAPISID", "LOGIN_INFO"].iter().all(|n| pairs.iter().any(|(k, _)| k == n));
        Ok(signed.then(|| pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")))
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        let _ = self.call("Browser.close"); // lets the profile be saved
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            sleep(Duration::from_millis(100));
        }
        let _ = self.child.kill();
    }
}

/// `hidden` renews the session of a profile that signed in before, unseen.
pub fn sign_in(hidden: bool) -> Result<String> {
    if hidden && !super::data_dir().join("browser").exists() {
        bail!("never signed in this way");
    }
    let limit = Duration::from_secs(if hidden { 20 } else { 600 });
    let mut browser = Browser::launch(hidden)?;
    let start = Instant::now();
    while start.elapsed() < limit {
        sleep(Duration::from_secs(2));
        let cookie = browser.cookie().map_err(|_| anyhow!("the window was closed before sign-in finished"))?;
        if let Some(cookie) = cookie {
            if crate::api::Yt::new(Some(cookie.clone()))?.signed_in()? {
                return Ok(cookie);
            }
        }
    }
    bail!("timed out waiting for sign-in")
}

#[cfg(test)]
mod tests {
    /// Needs Chrome, Edge or Brave. Run with APPDATA pointing at a throwaway folder.
    #[test]
    #[ignore]
    fn talks_to_the_browser() {
        std::fs::create_dir_all(super::super::data_dir().join("browser")).unwrap();
        assert_eq!(super::sign_in(true).unwrap_err().to_string(), "timed out waiting for sign-in");
    }
}
