<div align="center">

# ☾ nocturne

### YouTube Music in your terminal, in a single 5 MB file

**Window up in 0.3 s · new song in about half a second · about 10 MB of RAM while playing**

[**Download for Windows**](https://github.com/Symlink420/nocturne/releases/latest/download/nocturne.exe)

![nocturne playing a song, with the library, the track list and the visualizer](docs/screenshot.png)

</div>

## The numbers

Measured on a desktop PC from 2017 (Intel i7-7700K), in the classic Windows console.

| | |
| --- | --- |
| Download | **5 MB**, one `.exe`, nothing to install |
| Start to library on screen | **0.3 s** |
| New song to first sound | **0.26 to 0.53 s** (3 songs) |
| Already played song to first sound | **0.013 s**, no network needed |
| Memory while playing | **8 to 13 MB** (about 2 MB before the first song) |
| CPU while playing | **0.2 %** |
| Extra processes | **none**: no browser engine, Python, Node, yt-dlp or ffmpeg |
| Data for a new song | about **1 MB per minute**, then saved on your PC |

The console window itself added under 2 MB in the same test. Your numbers will
vary with your PC, connection and song length. The live CPU, memory and network
figures are always on the top line, so you can check them yourself.

## What you get

- **Good sound:** the Opus stream YouTube's own web player normally uses (about
  130 to 160 kbps), decoded by the official Opus library. If your sound output
  is not at 48 kHz, it is converted with a high-quality filter. YouTube Premium's
  256 kbps streams are not available to nocturne.
- **Your music:** playlists, liked songs, home page sections and search.
- **Suggestions** that follow what you listen to, and a radio from any song.
- **Offline:** songs you played are kept. Save a whole list with `d`.
- **Background shortcuts:** media keys, or `Ctrl+Alt` + `Space` / arrows, from
  inside a game or any other window. Press `K` to choose your own.
- **Recently played** and **most played**, kept on your PC.
- A visualizer, if you want one (`v`).

## Start

1. [Download `nocturne.exe`](https://github.com/Symlink420/nocturne/releases/latest/download/nocturne.exe)
   and run it. The file is not code signed, so Windows may warn you the first
   time: **More info**, then **Run anyway**.
2. Pick how to sign in (run `nocturne.exe login` to change it later):

   - **A sign-in window.** Log in once in a separate Chrome, Brave or Edge
     window. Nothing to install.
   - **Your own browser.** Add the small extension, no password to type: open
     `brave://extensions` (or `chrome://`, `edge://`), turn on "Developer mode",
     "Load unpacked", and pick the folder nocturne shows.
   - **Firefox.** With your permission, nocturne reads Firefox's youtube.com
     cookies.

For the lowest memory use, run it in the classic console:
`conhost.exe nocturne.exe`

## Keys

| Key | Action |
| --- | --- |
| `Enter` | open a list / play a song |
| `Space` | pause |
| `n` / `p` | next / previous |
| `←` `→` | seek 5 seconds |
| `+` `-` | volume |
| `f` | search |
| `/` | filter the current list, and play only the matches |
| `Esc` | back |
| `[` `]` | previous / next library section |
| `r` | radio: similar songs play next |
| `z` / `t` | shuffle / repeat |
| `l` | like the current song |
| `d` | save the current list for offline listening |
| `u` | refresh from YouTube |
| `v` | visualizer |
| `K` | change the background shortcuts |
| `g` | sign in again |
| `?` | all keys |
| `q` | quit |

## Privacy

nocturne talks to YouTube and nothing else. Whichever way you sign in, it takes
only youtube.com cookies, and they stay on your PC. The session is stored
unencrypted in `%APPDATA%\nocturne`: do not share that folder. Saved songs are in
`%LOCALAPPDATA%\nocturne\cache`. `nocturne.exe logout` forgets the session.

## Build

Needs Rust, the Visual Studio C++ build tools and CMake (for the Opus decoder).

    cargo build --release

Third party license: [THIRD-PARTY.md](THIRD-PARTY.md).

## Disclaimer

Unofficial: not affiliated with or endorsed by YouTube or Google. It relies on
undocumented YouTube interfaces that can change or stop working at any time, and
using it may be against YouTube's terms. Use it at your own risk.
