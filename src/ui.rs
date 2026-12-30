//! Drawing.
use crate::{
    app::{songs, App, Input, Pane, Repeat},
    hotkeys, library,
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, List, ListItem, Padding, Paragraph},
    Frame,
};

const BG: Color = Color::Rgb(14, 12, 24);
const TEXT: Color = Color::Rgb(226, 222, 245);
const DIM: Color = Color::Rgb(122, 114, 156);
const FAINT: Color = Color::Rgb(58, 52, 86);
const PINK: Color = Color::Rgb(255, 121, 198);
const SELECT: Color = Color::Rgb(46, 36, 78);

/// Violet → pink → peach.
fn glow(t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let stops = [(139.0, 108.0, 255.0), (255.0, 121.0, 198.0), (255.0, 190.0, 140.0)];
    let (a, b, k) = if t < 0.5 { (stops[0], stops[1], t * 2.0) } else { (stops[1], stops[2], t * 2.0 - 1.0) };
    let mix = |x: f32, y: f32| (x + (y - x) * k) as u8;
    Color::Rgb(mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

fn gradient(text: &str) -> Vec<Span<'static>> {
    let n = text.chars().count().max(2) - 1;
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            Span::styled(c.to_string(), Style::new().fg(glow(i as f32 / n as f32)).add_modifier(Modifier::BOLD))
        })
        .collect()
}

fn clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Cut or pad to exactly `width` terminal columns (handles wide characters).
fn fit(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    let full = Span::raw(s).width() <= width;
    let room = if full { width } else { width.saturating_sub(1) };
    for c in s.chars() {
        let w = Span::raw(c.to_string()).width();
        if used + w > room {
            break;
        }
        out.push(c);
        used += w;
    }
    if !full && width > 0 {
        out.push('…');
        used += 1;
    }
    out.extend(std::iter::repeat(' ').take(width.saturating_sub(used)));
    out
}

fn panel(title: Vec<Span<'static>>, focused: bool) -> Block<'static> {
    let mut spans = vec![Span::raw(" ")];
    spans.extend(title);
    spans.push(Span::raw(" "));
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if focused { glow(0.15) } else { FAINT }))
        .title(Line::from(spans))
        .padding(Padding::horizontal(1))
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(BG).fg(TEXT)), area);
    let player_height = if area.height >= 22 && app.visualizer { 11 } else { 6 };
    let warning_height = u16::from(app.offline || app.expired);
    let [header, warning, body, now, hints] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(warning_height),
        Constraint::Min(3),
        Constraint::Length(player_height),
        Constraint::Length(1),
    ])
    .areas(area);
    let side = (area.width / 4).clamp(18, 36);
    let [left, right] = Layout::horizontal([Constraint::Length(side), Constraint::Min(10)]).areas(body);

    draw_header(f, app, header);
    if app.offline {
        let text = " !  OFFLINE: no internet. Only songs saved on this PC will play.";
        let style = Style::new().bg(Color::Rgb(255, 190, 90)).fg(BG).add_modifier(Modifier::BOLD);
        f.render_widget(Paragraph::new(text).style(style), warning);
    }
    if app.expired && !app.offline {
        let text = " !  SIGNED OUT: your YouTube session expired. Press g to sign in again.";
        let style = Style::new().bg(PINK).fg(BG).add_modifier(Modifier::BOLD);
        f.render_widget(Paragraph::new(text).style(style), warning);
    }
    draw_library(f, app, left);
    draw_tracks(f, app, right);
    draw_player(f, app, now);
    let hint = " Enter play  Space pause  n next  p back  f search  Esc back  r similar songs  ? all keys  q quit";
    f.render_widget(Paragraph::new(hint).style(Style::new().fg(DIM)), hints);
    if app.help {
        draw_help(f, area);
    }
    if app.ask_login {
        draw_sign_in(f, area);
    }
    if let Some((row, waiting)) = app.editor {
        draw_shortcuts(f, app, area, row, waiting);
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let mut left = vec![Span::raw(" ")];
    left.extend(gradient("☾ nocturne"));
    let right = match app.input {
        Input::Search => Line::from(vec![
            Span::styled("search YouTube Music › ", Style::new().fg(PINK)),
            Span::raw(format!("{}▏ ", app.text)),
        ]),
        Input::Filter => Line::from(vec![
            Span::styled("filter › ", Style::new().fg(PINK)),
            Span::raw(format!("{}▏ ", app.filter)),
        ]),
        Input::None => {
            const SPIN: [char; 8] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧'];
            let spin = if app.loading {
                format!("{} ", SPIN[(app.status_at.elapsed().as_millis() / 120) as usize % 8])
            } else {
                String::new()
            };
            let fresh = app.loading || app.status_at.elapsed().as_secs() < 8;
            let status = if fresh { app.status.as_str() } else { "" };
            Line::styled(format!("{spin}{status} "), Style::new().fg(DIM))
        }
    };
    // Live usage next to the name, when there is room for it.
    if area.width >= 80 {
        left.push(Span::styled(format!("   {}", app.stats.line()), Style::new().fg(DIM)));
    }
    let used = (Line::from(left.clone()).width() as u16 + 1).min(area.width);
    let [name, message] = Layout::horizontal([Constraint::Length(used), Constraint::Min(0)]).areas(area);
    f.render_widget(Paragraph::new(Line::from(left)), name);
    f.render_widget(Paragraph::new(right.right_aligned()), message);
}

fn draw_library(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.pane == Pane::Library;
    let block = panel(gradient("Library"), focused);
    let inner = block.inner(area);
    app.areas.library = inner;
    let width = inner.width.saturating_sub(2) as usize;
    let items: Vec<ListItem> = app
        .sidebar
        .iter()
        .map(|p| {
            if library::is_title(p) {
                return ListItem::new(Line::styled(
                    p.name.to_uppercase(),
                    Style::new().fg(glow(0.15)).add_modifier(Modifier::BOLD),
                ));
            }
            let (icon, color) = match p.id.as_str() {
                "VLLM" => ("♥ ", PINK),
                library::RECENT => ("◷ ", DIM),
                library::MOST => ("★ ", DIM),
                library::OFFLINE => ("↓ ", DIM),
                id if id.starts_with(library::RADIO) => ("∞ ", PINK),
                id if id.starts_with(library::SONGS) => ("♫ ", DIM),
                _ => ("♪ ", DIM),
            };
            ListItem::new(Line::from(vec![
                Span::styled(icon, Style::new().fg(color)),
                Span::raw(fit(&p.name, width.saturating_sub(2))),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().bg(SELECT).add_modifier(Modifier::BOLD))
        .highlight_symbol("▌ ");
    f.render_stateful_widget(list, area, &mut app.library_state);
}

fn draw_tracks(f: &mut Frame, app: &mut App, area: Rect) {
    let focused = app.pane == Pane::Tracks;
    let visible = app.visible();
    let count = format!("  {}", songs(visible.len()));
    let mut title = gradient(&app.title);
    title.push(Span::styled(count, Style::new().fg(DIM)));
    let block = panel(title, focused);
    let inner = block.inner(area);
    app.areas.tracks = inner;

    if app.tracks.is_empty() {
        let text = if app.loading { "Loading…" } else { "Pick a playlist and press Enter, or press f to search." };
        f.render_widget(Paragraph::new(text).style(Style::new().fg(DIM)).block(block).centered(), area);
        return;
    }

    if visible.is_empty() {
        let text = "Nothing matches. Press / to type again, or Esc to show everything.";
        f.render_widget(Paragraph::new(text).style(Style::new().fg(DIM)).block(block).centered(), area);
        return;
    }

    let width = inner.width.saturating_sub(2) as usize;
    let rest = width.saturating_sub(3 + 8);
    let title_w = rest * 62 / 100;
    let artist_w = rest.saturating_sub(title_w);
    let playing = app.playing().map(|t| t.id.clone());
    let rows = inner.height as usize;
    let sel = app.track_state.selected().unwrap_or(0).min(visible.len().saturating_sub(1));
    let top = app
        .track_state
        .offset()
        .min(sel)
        .max((sel + 1).saturating_sub(rows))
        .min(visible.len().saturating_sub(rows));
    *app.track_state.offset_mut() = top;
    let items: Vec<ListItem> = visible
        .iter()
        .skip(top)
        .take(rows)
        .map(|&i| {
            let t = &app.tracks[i];
            let now = playing.as_deref() == Some(t.id.as_str());
            // Bright note: saved on this PC.
            let (mark, color) = if now {
                ("▶  ", PINK)
            } else if app.saved.contains(&t.id) {
                ("♫  ", glow(0.15))
            } else {
                ("♫  ", FAINT)
            };
            let time = if t.secs > 0 { clock(t.secs as f64) } else { String::new() };
            ListItem::new(Line::from(vec![
                Span::styled(mark, Style::new().fg(color)),
                Span::styled(fit(&t.title, title_w.saturating_sub(1)) + " ", Style::new().fg(if now {
                    PINK
                } else if app.offline && !app.saved.contains(&t.id) {
                    FAINT
                } else {
                    TEXT
                })),
                Span::styled(fit(&t.artist, artist_w.saturating_sub(1)) + " ", Style::new().fg(DIM)),
                Span::styled(format!("{time:>8}"), Style::new().fg(DIM)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::new().bg(SELECT).add_modifier(Modifier::BOLD))
        .highlight_symbol("▌ ");
    let mut view = ratatui::widgets::ListState::default()
        .with_selected(app.track_state.selected().map(|_| sel - top));
    f.render_stateful_widget(list, area, &mut view);
}

fn draw_player(f: &mut Frame, app: &mut App, area: Rect) {
    let block = panel(gradient("Now playing"), false);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let [spectrum, name, bar] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(3), Constraint::Length(1)]).areas(inner);

    draw_spectrum(f, app, spectrum);

    let Some(track) = app.playing().cloned() else {
        app.areas.progress = Rect::default();
        f.render_widget(Paragraph::new("Silence, for now.").style(Style::new().fg(DIM)).centered(), name);
        return;
    };
    let (pos, paused, loading, volume) = app
        .player
        .as_ref()
        .map_or((0.0, false, false, 0), |p| (p.position(), p.paused, p.loading(), p.volume()));
    let state = if loading { "… " } else if paused { "⏸ " } else { "▶ " };
    let mut first = vec![Span::styled(state, Style::new().fg(PINK))];
    first.extend(gradient(&track.title));
    let repeat = match app.repeat {
        Repeat::Off => "",
        Repeat::All => "  repeat all",
        Repeat::One => "  repeat one",
    };
    let shuffle = if app.shuffle { "  shuffle" } else { "" };
    let second = format!(
        "{}   {}/{}{shuffle}{repeat}   vol {volume}%",
        track.artist,
        app.at + 1,
        app.queue.len()
    );
    f.render_widget(
        Paragraph::new(vec![
            Line::from(first),
            Line::styled(second, Style::new().fg(DIM)),
            Line::styled(
                app.up_next().map_or(String::new(), |t| format!("next: {} · {}", t.title, t.artist)),
                Style::new().fg(FAINT),
            ),
        ])
        .centered(),
        name,
    );

    let length = track.secs as f64;
    let (start, end) = (clock(pos), clock(length));
    let line_w = (bar.width as usize).saturating_sub(start.len() + end.len() + 2);
    let ratio = if length > 0.0 { (pos / length).clamp(0.0, 1.0) } else { 0.0 };
    let head = ((line_w.saturating_sub(1)) as f64 * ratio) as usize;
    let mut spans = vec![Span::styled(format!("{start} "), Style::new().fg(DIM))];
    for i in 0..line_w {
        let (c, color) = if i < head {
            ("━", glow(i as f32 / line_w as f32))
        } else if i == head {
            ("●", TEXT)
        } else {
            ("─", FAINT)
        };
        spans.push(Span::styled(c, Style::new().fg(color)));
    }
    spans.push(Span::styled(format!(" {end}"), Style::new().fg(DIM)));
    app.areas.progress = Rect { x: bar.x + start.len() as u16 + 1, width: line_w as u16, ..bar };
    f.render_widget(Paragraph::new(Line::from(spans)), bar);
}

fn draw_spectrum(f: &mut Frame, app: &App, area: Rect) {
    const BLOCKS: [&str; 9] = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
    if area.height == 0 {
        return;
    }
    let buf = f.buffer_mut();
    let count = app.bars.len();
    for x in 0..area.width {
        // Two columns per bar, one column of air.
        let i = x as usize / 3;
        if i >= count || x % 3 == 2 {
            continue;
        }
        let level = (app.bars[i] * area.height as f32 * 8.0) as usize;
        for row in 0..area.height {
            let fill = level.saturating_sub(row as usize * 8).min(8);
            let fill = if row == 0 { fill.max(1) } else { fill };
            let y = area.y + area.height - 1 - row;
            buf[(area.x + x, y)]
                .set_symbol(BLOCKS[fill])
                .set_fg(glow(i as f32 / count as f32));
        }
    }
}

fn draw_shortcuts(f: &mut Frame, app: &App, area: Rect, selected: usize, waiting: bool) {
    let width = 62.min(area.width);
    let height = (hotkeys::ACTIONS.len() as u16 + 6).min(area.height);
    let popup = Rect { x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height };
    let mut lines: Vec<Line> = hotkeys::ACTIONS
        .iter()
        .enumerate()
        .map(|(i, action)| {
            let shortcut = match app.bindings.0[i].as_str() {
                _ if waiting && i == selected => "press the keys…",
                "" => "none",
                text => text,
            };
            let note = if app.taken.contains(&i) { "  (used elsewhere)" } else { "" };
            let style = if i == selected { Style::new().bg(SELECT).fg(TEXT) } else { Style::new().fg(TEXT) };
            Line::styled(format!(" {:<15}{shortcut}{note}", action.2), style)
        })
        .collect();
    lines.push(Line::raw(""));
    let hint = if waiting { " Ctrl or Alt + a key, or an F key. Esc cancels." } else { " Enter change   Del remove   r defaults   Esc close" };
    lines.push(Line::styled(hint, Style::new().fg(DIM)));
    lines.push(Line::styled(" Media keys (play, next, previous) always work.", Style::new().fg(DIM)));
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(lines).style(Style::new().bg(BG).fg(TEXT)).block(panel(gradient("Background shortcuts"), true)),
        popup,
    );
}

fn draw_sign_in(f: &mut Frame, area: Rect) {
    let width = 64.min(area.width);
    let height = 9.min(area.height);
    let popup = Rect { x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height };
    let text = if crate::auth::method() == crate::auth::Method::Extension {
        " Open the browser that has the nocturne extension:\n it reconnects by itself within a few minutes.\n\n Enter   sign in another way now\n Esc     later (press g any time)"
    } else {
        " YouTube no longer accepts your saved sign-in.\n\n\n Enter   sign in again now\n Esc     later (press g any time)"
    };
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(text).style(Style::new().bg(BG).fg(TEXT)).block(panel(gradient("Session expired"), true)),
        popup,
    );
}

fn draw_help(f: &mut Frame, area: Rect) {
    let keys = [
        ("Tab / Esc", "switch panel / back to library"),
        ("↑ ↓  j k", "move (PgUp PgDn Home End)"),
        ("Enter", "open playlist / play song"),
        ("Space", "pause"),
        ("n  p", "next / previous (also Ctrl+→ ←)"),
        ("← →", "seek 5 seconds"),
        ("+ -", "volume"),
        ("f", "search YouTube Music"),
        ("/", "filter the current list"),
        ("v", "visualizer on / off"),
        ("K", "background shortcuts (Ctrl+Alt+…)"),
        ("z", "shuffle"),
        ("t", "repeat: off → all → one"),
        ("r", "radio: similar songs play next"),
        ("l", "like the current song"),
        ("d", "save list offline (played songs too)"),
        ("u", "update lists from YouTube"),
        ("g", "sign in (again)"),
        ("[  ]", "previous / next library section"),
        ("q", "quit"),
    ];
    let width = 52.min(area.width);
    let height = (keys.len() as u16 + 2).min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let lines: Vec<Line> = keys
        .iter()
        .map(|(k, what)| {
            Line::from(vec![
                Span::styled(format!("{k:<12}"), Style::new().fg(PINK)),
                Span::raw(*what),
            ])
        })
        .collect();
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(lines)
            .style(Style::new().bg(BG).fg(TEXT))
            .block(panel(gradient("Keys  (any key closes)"), true)),
        popup,
    );
}

/// Turn recent samples into smoothed, log-spaced frequency bars (0..1).
pub fn update_bars(bars: &mut Vec<f32>, samples: &[f32], rate: u32, count: usize) {
    const N: usize = crate::player::SPECTRUM_SIZE;
    bars.resize(count, 0.0);
    let mut re = [0.0f32; N];
    let mut im = [0.0f32; N];
    if samples.len() == N {
        for i in 0..N {
            let window = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos();
            re[i] = samples[i] * window;
        }
        fft(&mut re, &mut im);
    }
    let (low, high) = (50.0f32, 14_000.0f32);
    let bin = |hz: f32| ((hz * N as f32 / rate as f32) as usize).clamp(1, N / 2 - 1);
    for (i, bar) in bars.iter_mut().enumerate() {
        let a = bin(low * (high / low).powf(i as f32 / count as f32));
        let b = bin(low * (high / low).powf((i + 1) as f32 / count as f32)).max(a + 1);
        let peak = (a..b).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt()).fold(0.0, f32::max);
        // Higher frequencies are naturally quieter, so tilt them up.
        let db = 20.0 * (peak / (N as f32 / 4.0) + 1e-9).log10() + 18.0 * i as f32 / count as f32;
        let target = ((db + 55.0) / 50.0).clamp(0.0, 1.0);
        *bar = if target > *bar { *bar * 0.35 + target * 0.65 } else { (*bar - 0.06).max(target) };
    }
}

fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = -std::f32::consts::TAU / len as f32;
        let (ws, wc) = angle.sin_cos();
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                (cr, ci) = (cr * wc - ci * ws, cr * ws + ci * wc);
            }
        }
        len <<= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{Playlist, Track};
    use ratatui::{backend::TestBackend, Terminal};

    fn sample() -> App {
        let mut app = App::new(None);
        app.playlists = ["Liked Music", "Night drive", "Été indien"]
            .iter()
            .enumerate()
            .map(|(i, n)| Playlist {
                id: if i == 0 { "VLLM".into() } else { format!("VL{i}") },
                name: n.to_string(),
            })
            .collect();
        app.rebuild();
        app.title = "Liked Music".into();
        app.tracks = ["Midnight City", "夜に駆ける — a very very long title that has to be cut somewhere", "Nightcall"]
            .iter()
            .enumerate()
            .map(|(i, t)| Track { id: i.to_string(), title: t.to_string(), artist: "Artist".into(), secs: 244 })
            .collect();
        app.track_state.select(Some(0));
        app.queue = app.tracks.clone();
        app.order = vec![0, 1, 2];
        app.bars = (0..36).map(|i| (i as f32 * 0.4).sin().abs()).collect();
        app
    }

    #[test]
    fn renders_at_several_sizes() {
        for (w, h) in [(110, 30), (80, 20), (30, 8), (5, 3)] {
            let mut app = sample();
            app.help = w == 30;
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &mut app)).unwrap();
            if w == 110 {
                let buf = terminal.backend().buffer();
                for y in 0..h {
                    let row: String = (0..w).map(|x| buf[(x, y)].symbol()).collect();
                    println!("{row}");
                }
            }
        }
    }

    #[test]
    fn a_tone_lights_one_bar() {
        let samples: Vec<f32> = (0..2048)
            .map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / 48000.0).sin() * 0.5)
            .collect();
        let mut bars = Vec::new();
        update_bars(&mut bars, &samples, 48000, 20);
        let loudest = (0..20).max_by(|a, b| bars[*a].total_cmp(&bars[*b])).unwrap();
        assert!((9..=12).contains(&loudest), "{loudest}");
    }
}
