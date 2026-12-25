# nocturne

A tiny, fast YouTube Music player for the Windows terminal.

- One small `.exe`. No web browser engine, no Python, Node, yt-dlp or ffmpeg.
- A new song starts in under a second; a song you already played starts at once, offline.
- A few MB of memory, shown live next to the name, with CPU and network use.
- Your playlists, liked songs, home page sections, radio and history.
- Works offline with saved songs, and says so with a warning.

## Start

Download `nocturne.exe` from the Releases page and run it.

The first time, pick how to sign in (run `nocturne.exe login` to change it):

1. **A sign-in window.** Log in once in a separate Chrome, Brave or Edge window.
   Nothing to install.
2. **Your own browser.** Add the small extension, no password to type: open
   `brave://extensions` (or `chrome://`, `edge://`), turn on "Developer mode",
   "Load unpacked", and pick the folder nocturne shows.
3. **Firefox.** With your permission, nocturne reads Firefox's youtube.com cookies.

For the lowest memory use, run it in the classic console: `conhost.exe nocturne.exe`

## Keys

| Key | Action |
| --- | --- |
| Enter | open a list / play a song |
| Space | pause |
| n / p | next / previous |
| ← → | seek 5 seconds |
| + - | volume |
| f | search |
| / | filter the current list |
| [ ] | previous / next library section |
| r | radio from the current song |
| z / t | shuffle / repeat |
| l | like the current song |
| d | save the current list for offline listening |
| u | refresh from YouTube |
| v | visualizer |
| K (Shift+k) | change the background shortcuts |
| q | quit |

## In the background

These work while you are in another window: your media keys, plus Ctrl+Alt with
Space (play/pause), Left/Right (previous/next) and Up/Down (volume). Press `K`
in nocturne to change them.

## Privacy

nocturne talks to YouTube and nothing else. Whichever way you sign in, it takes
only youtube.com cookies, and they stay on your PC. The session is stored
unencrypted in `%APPDATA%\nocturne`: do not share that folder. Saved songs are in
`%LOCALAPPDATA%\nocturne\cache`. `nocturne.exe logout` forgets the session.

## Disclaimer

Unofficial: not affiliated with or endorsed by YouTube or Google. It relies on
undocumented YouTube interfaces that can change or stop working at any time, and
using it may be against YouTube's terms. Use it at your own risk.

## Build

    cargo build --release
