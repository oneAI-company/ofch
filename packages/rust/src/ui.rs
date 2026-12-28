//! Terminal UI, halftone matrix art, markdown & responsive table rendering,
//! arrow-key pickers, and raw-mode live slash-command prompt for OFCH CLI.

#[cfg(not(unix))]
use crossterm::event;
use crossterm::event::{
    DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers,
};
use crate::config::UndoPlan;
use crossterm::execute;
use crossterm::terminal::{self, disable_raw_mode, enable_raw_mode};
use std::io::{self, IsTerminal, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Theme {
    pub id: String,
    pub name: String,
    pub desc: String,
    pub accent: String,
    pub badge_bg: String,
    pub halftone: [(u8, u8, u8); 5],
    pub light_fg: String,
    pub dark_fg: String,
}

fn from_core_spec(spec: &ofch_core::themes::ThemeSpec) -> Theme {
    let (r, g, b) = ofch_core::themes::hex_to_rgb(&spec.tokens.accent_pine);
    let halftone = ofch_core::themes::build_halftone_ramp(&spec.tokens.accent_pine);
    let (br, bg, bb) = halftone[4];
    let (lr, lg, lb) = ofch_core::themes::mix_rgb((r, g, b), (255, 255, 255), 0.85);
    let (dr, dg, db) = ofch_core::themes::mix_rgb((r, g, b), (12, 16, 18), 0.55);
    let desc = if let Some(ref fname) = spec.source_file {
        if spec.description.is_empty() {
            format!("custom · themes/{fname}")
        } else {
            format!("{} · themes/{fname}", spec.description)
        }
    } else if spec.description.is_empty() {
        format!("{} palette", spec.mode)
    } else {
        spec.description.clone()
    };
    Theme {
        id: spec.id.clone(),
        name: spec.name.clone(),
        desc,
        accent: format!("38;2;{r};{g};{b}"),
        badge_bg: format!("48;2;{br};{bg};{bb}"),
        halftone,
        light_fg: format!("38;2;{lr};{lg};{lb}"),
        dark_fg: format!("38;2;{dr};{dg};{db}"),
    }
}

fn legacy_cli_themes() -> Vec<Theme> {
    vec![
        Theme {
            id: "ice".into(),
            name: "Ice".into(),
            desc: "Glacier cyan halftone (CLI classic)".into(),
            accent: "38;2;14;116;144".into(),
            badge_bg: "48;2;12;74;110".into(),
            halftone: [
                (224, 242, 254),
                (186, 230, 253),
                (125, 211, 252),
                (56, 189, 248),
                (3, 105, 161),
            ],
            light_fg: "38;2;240;249;255".into(),
            dark_fg: "38;2;12;74;110".into(),
        },
        Theme {
            id: "amber".into(),
            name: "Amber".into(),
            desc: "Warm terracotta halftone (CLI classic)".into(),
            accent: "38;2;180;83;9".into(),
            badge_bg: "48;2;124;45;18".into(),
            halftone: [
                (255, 237, 213),
                (254, 215, 170),
                (253, 186, 116),
                (251, 146, 60),
                (194, 65, 12),
            ],
            light_fg: "38;2;255;247;237".into(),
            dark_fg: "38;2;124;45;18".into(),
        },
        Theme {
            id: "wine".into(),
            name: "Wine".into(),
            desc: "Dark peony rose halftone (CLI classic)".into(),
            accent: "38;2;157;23;77".into(),
            badge_bg: "48;2;80;7;36".into(),
            halftone: [
                (252, 231, 243),
                (251, 207, 232),
                (249, 168, 212),
                (244, 114, 182),
                (157, 23, 77),
            ],
            light_fg: "38;2;253;242;248".into(),
            dark_fg: "38;2;131;24;67".into(),
        },
    ]
}

/// Load all themes: OFCH Signature + Famous & Curated + drop-in `~/.one-ai-company-ofch/themes/*.json` + legacy CLI themes.
pub fn all_themes() -> Vec<Theme> {
    let mut out: Vec<Theme> = ofch_core::themes::builtin_themes()
        .iter()
        .map(from_core_spec)
        .collect();

    // Load drop-in custom themes from ~/.one-ai-company-ofch/themes/*.json (and any inline settings.json custom_themes)
    let inline = std::fs::read_to_string(ofch_core::themes::shared_settings_path())
        .ok()
        .and_then(|r| serde_json::from_str::<serde_json::Value>(&r).ok())
        .and_then(|v| v.get("custom_themes").cloned());
    for spec in ofch_core::themes::load_merged_custom_themes(
        &ofch_core::themes::default_themes_dir(),
        inline.as_ref(),
    ) {
        out.push(from_core_spec(&spec));
    }

    out.extend(legacy_cli_themes());
    out
}

pub fn find_theme(query: &str) -> Theme {
    let q = query.trim();
    let themes = all_themes();
    // Legacy alias: "pine" maps cleanly to OFCH Dark ("dark")
    if q.eq_ignore_ascii_case("pine") {
        if let Some(t) = themes.iter().find(|t| t.id == "dark") {
            return t.clone();
        }
    }
    themes
        .iter()
        .find(|t| t.id.eq_ignore_ascii_case(q) || t.name.eq_ignore_ascii_case(q))
        .cloned()
        .unwrap_or_else(|| {
            themes
                .into_iter()
                .find(|t| t.id == "dark")
                .unwrap_or_else(|| from_core_spec(&ofch_core::themes::builtin_themes()[1]))
        })
}

pub fn has_theme(query: &str) -> bool {
    let q = query.trim();
    if q.eq_ignore_ascii_case("pine") {
        return true;
    }
    all_themes()
        .iter()
        .any(|t| t.id.eq_ignore_ascii_case(q) || t.name.eq_ignore_ascii_case(q))
}

pub fn stdout_color() -> bool {
    io::stdout().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
}

pub fn stderr_color() -> bool {
    io::stderr().is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").map(|t| t != "dumb").unwrap_or(true)
}

pub fn term_cols() -> usize {
    terminal::size().map(|(c, _)| c as usize).unwrap_or(96).max(40)
}

static RAW_MODE_DEPTH: AtomicUsize = AtomicUsize::new(0);
static BRACKETED_PASTE_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
fn sanitize_tty_fd(fd: libc::c_int, check_input_flags: bool) {
    unsafe {
        if libc::isatty(fd) != 1 {
            return;
        }
        // Never touch terminal settings from a background process group (avoids SIGTTOU).
        let fg = libc::tcgetpgrp(fd);
        if fg > 0 && fg != libc::getpgrp() {
            return;
        }
        let mut tio = std::mem::MaybeUninit::<libc::termios>::zeroed();
        if libc::tcgetattr(fd, tio.as_mut_ptr()) != 0 {
            return;
        }
        let mut tio = tio.assume_init();
        let orig_iflag = tio.c_iflag;
        let orig_oflag = tio.c_oflag;
        let orig_lflag = tio.c_lflag;

        let output_needed = libc::OPOST | libc::ONLCR;
        let output_broken = (tio.c_oflag & output_needed) != output_needed;
        tio.c_oflag |= output_needed;

        if check_input_flags {
            let input_needed = libc::ICANON | libc::ISIG;
            let raw_leftover = output_broken || (tio.c_lflag & input_needed) != input_needed;
            if raw_leftover {
                tio.c_lflag |= libc::ICANON | libc::ECHO | libc::ISIG;
                tio.c_iflag |= libc::ICRNL;
            }
        }

        if tio.c_iflag != orig_iflag || tio.c_oflag != orig_oflag || tio.c_lflag != orig_lflag {
            let _ = libc::tcsetattr(fd, libc::TCSANOW, &tio);
        }
    }
}

/// Ensure attached foreground TTYs have sane cooked-mode output (`OPOST | ONLCR`) and, when a
/// prior process left the terminal in raw/half-raw mode, restore core cooked input flags so users
/// never have to run `stty sane`. No-op while `ofch` itself holds raw mode.
pub fn sanitize_tty() {
    #[cfg(unix)]
    {
        if RAW_MODE_DEPTH.load(Ordering::SeqCst) > 0 {
            return;
        }
        if io::stdin().is_terminal() {
            sanitize_tty_fd(libc::STDIN_FILENO, true);
        }
        if io::stdout().is_terminal() {
            sanitize_tty_fd(libc::STDOUT_FILENO, false);
        }
        if io::stderr().is_terminal() {
            sanitize_tty_fd(libc::STDERR_FILENO, false);
        }
    }
}

/// Best-effort terminal cleanup for signal handlers, panic hooks, and `process::exit` paths.
pub fn restore_terminal_on_exit() {
    if BRACKETED_PASTE_ACTIVE.swap(false, Ordering::SeqCst) {
        let mut out = io::stdout();
        let _ = out.write_all(b"\x1b[?2004l");
        let _ = out.flush();
    }
    RAW_MODE_DEPTH.store(0, Ordering::SeqCst);
    let _ = disable_raw_mode();
    sanitize_tty();
}

struct RawModeGuard {
    bracketed_paste: bool,
}

impl RawModeGuard {
    fn enter(bracketed_paste: bool) -> io::Result<Self> {
        if RAW_MODE_DEPTH.load(Ordering::SeqCst) == 0 {
            // Heal any dirty `-opost`/raw TTY before crossterm snapshots its restore baseline.
            sanitize_tty();
            enable_raw_mode()?;
        }
        RAW_MODE_DEPTH.fetch_add(1, Ordering::SeqCst);
        if bracketed_paste {
            BRACKETED_PASTE_ACTIVE.store(true, Ordering::SeqCst);
            let _ = execute!(io::stdout(), EnableBracketedPaste);
        }
        Ok(Self { bracketed_paste })
    }
}

impl Drop for RawModeGuard {
    fn drop(&mut self) {
        if self.bracketed_paste && BRACKETED_PASTE_ACTIVE.swap(false, Ordering::SeqCst) {
            let _ = execute!(io::stdout(), DisableBracketedPaste);
        }
        let mut cur = RAW_MODE_DEPTH.load(Ordering::SeqCst);
        let prev = loop {
            let Some(next) = cur.checked_sub(1) else {
                break 0;
            };
            match RAW_MODE_DEPTH.compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(p) => break p,
                Err(actual) => cur = actual,
            }
        };
        if prev == 1 {
            let _ = disable_raw_mode();
        }
    }
}

pub fn style(code: &str, text: &str, enabled: bool) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

pub fn bold(t: &str, c: bool) -> String { style("1", t, c) }
pub fn dim(t: &str, c: bool) -> String { style("2", t, c) }
pub fn italic(t: &str, c: bool) -> String { style("3", t, c) }
pub fn underline(t: &str, c: bool) -> String { style("4", t, c) }
pub fn green(t: &str, c: bool) -> String { style("32", t, c) }
pub fn amber(t: &str, c: bool) -> String { style("33", t, c) }
pub fn red(t: &str, c: bool) -> String { style("31", t, c) }
pub fn cyan(t: &str, c: bool) -> String { style("36", t, c) }
pub fn accent(t: &str, theme: &Theme, c: bool) -> String { style(&theme.accent, t, c) }

pub fn badge1(theme: &Theme, c: bool) -> String {
    if c {
        format!("\x1b[{}m\x1b[97m\x1b[1m 1 \x1b[0m", theme.badge_bg)
    } else {
        "[1]".to_string()
    }
}

pub fn hyperlink(url: &str, label: &str, theme: &Theme, c: bool) -> String {
    if !c {
        return label.to_string();
    }
    format!("\x1b]8;;{url}\x07{}\x1b]8;;\x07", underline(&accent(label, theme, true), true))
}

const HALFTONE_ONE: [&str; 6] = [
    "00135620",
    "02589840",
    "01369830",
    "00049820",
    "00039820",
    "01479962",
];

pub fn halftone_cell(level: usize, digit: usize, theme: &Theme, enabled: bool) -> String {
    if level == 0 {
        return "   ".to_string();
    }
    if !enabled {
        return if level >= 5 { format!(" {digit} ") } else { " · ".to_string() };
    }
    let bucket = ((level + 1) / 2).clamp(1, 5);
    let (r, g, b) = theme.halftone[bucket - 1];
    let fg = if bucket >= 4 { &theme.light_fg } else { &theme.dark_fg };
    format!("\x1b[48;2;{r};{g};{b}m\x1b[{fg}m {digit} \x1b[0m")
}

pub fn render_halftone_emblem(seed: usize, theme: &Theme, enabled: bool) -> Vec<String> {
    HALFTONE_ONE
        .iter()
        .enumerate()
        .map(|(r, row)| {
            row.bytes()
                .enumerate()
                .map(|(c, b)| {
                    let lvl = (b - b'0') as usize;
                    if lvl == 0 {
                        "   ".to_string()
                    } else {
                        let digit = (lvl + r * 3 + c * 7 + seed) % 10;
                        halftone_cell(lvl, digit, theme, enabled)
                    }
                })
                .collect::<String>()
        })
        .collect()
}

/// Strip CSI color codes and OSC 8 hyperlinks to measure visible display width.
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            if bytes[i + 1] == b'[' {
                i += 2;
                while i < bytes.len() && !(bytes[i] >= b'@' && bytes[i] <= b'~') {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                continue;
            } else if bytes[i + 1] == b']' {
                i += 2;
                while i < bytes.len() && bytes[i] != 0x07 {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn visible_len(s: &str) -> usize {
    strip_ansi(s).chars().count()
}

pub fn truncate_visible(s: &str, max_cols: usize, reset_ansi: bool) -> String {
    if visible_len(s) <= max_cols {
        return s.to_string();
    }
    let mut out = String::new();
    let mut vis = 0usize;
    let bytes = s.as_bytes();
    let mut i = 0;
    let limit = max_cols.saturating_sub(1);
    while i < bytes.len() && vis < limit {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            if bytes[i + 1] == b'[' {
                let start = i;
                i += 2;
                while i < bytes.len() && !(bytes[i] >= b'@' && bytes[i] <= b'~') {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                out.push_str(&s[start..i]);
                continue;
            } else if bytes[i + 1] == b']' {
                let start = i;
                i += 2;
                while i < bytes.len() && bytes[i] != 0x07 {
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
                out.push_str(&s[start..i]);
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        vis += 1;
        i += ch.len_utf8();
    }
    out.push('…');
    if reset_ansi {
        out.push_str("\x1b[0m");
    }
    out
}

pub fn draw_box(lines: &[String], c: bool) -> String {
    let max_cols = term_cols().saturating_sub(6).max(48);
    let clipped: Vec<String> = lines.iter().map(|l| truncate_visible(l, max_cols, c)).collect();
    let width = clipped
        .iter()
        .map(|l| visible_len(l))
        .max()
        .unwrap_or(46)
        .clamp(46, max_cols);
    let top = dim(&format!("╭{}╮", "─".repeat(width + 2)), c);
    let bot = dim(&format!("╰{}╯", "─".repeat(width + 2)), c);
    let mut out = Vec::with_capacity(clipped.len() + 2);
    out.push(top);
    for l in clipped {
        let pad = width.saturating_sub(visible_len(&l));
        out.push(format!("{} {}{} {}", dim("│", c), l, " ".repeat(pad), dim("│", c)));
    }
    out.push(bot);
    out.join("\n")
}

/// Shimmering numbered-halftone spinner running cleanly on a background thread.
pub struct Spinner {
    stop_flag: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    silent: bool,
    tty: bool,
}

impl Spinner {
    pub fn start(text: String, theme: &Theme, silent: bool) -> Self {
        let tty = !silent && stderr_color();
        let stop_flag = Arc::new(AtomicBool::new(false));
        if !tty {
            return Self { stop_flag, handle: None, silent, tty: false };
        }
        let flag = Arc::clone(&stop_flag);
        let msg = Arc::new(Mutex::new(text));
        let theme_owned = theme.clone();
        let handle = thread::spawn(move || {
            let started = Instant::now();
            let mut tick = 0usize;
            while !flag.load(Ordering::Relaxed) {
                let secs = started.elapsed().as_secs();
                let suffix = if secs >= 2 { dim(&format!(" ({secs}s)"), true) } else { String::new() };
                let mut bar = String::new();
                for i in 0..6 {
                    let wave = ((tick as f64 - i as f64) * 0.65).sin();
                    let lvl = ((wave + 1.0) * 4.2 + 1.0).round().clamp(1.0, 9.0) as usize;
                    let digit = (lvl + tick + i * 3) % 10;
                    bar.push_str(&halftone_cell(lvl, digit, &theme_owned, true));
                }
                tick = tick.wrapping_add(1);
                let cur = msg.lock().map(|g| g.clone()).unwrap_or_default();
                let mut err = io::stderr();
                let _ = write!(err, "\r\x1b[2K{bar} {cur}{suffix}");
                let _ = err.flush();
                for _ in 0..11 {
                    if flag.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        });
        Self { stop_flag, handle: Some(handle), silent, tty }
    }

    pub fn stop(mut self, final_line: Option<&str>) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        if self.tty {
            let mut err = io::stderr();
            let _ = write!(err, "\r\x1b[2K");
            if let Some(line) = final_line {
                let _ = writeln!(err, "{line}");
            }
            let _ = err.flush();
        } else if !self.silent {
            if let Some(line) = final_line {
                eprintln!("{line}");
            }
        }
    }
}

/// ANSI-aware word wrap used inside bordered table cells.
pub fn wrap_ansi_line(s: &str, max_width: usize) -> Vec<String> {
    let max_w = max_width.max(4);
    let mut lines = Vec::new();
    let mut cur = String::new();
    let mut cur_len = 0usize;
    for word in s.split_whitespace() {
        let wlen = visible_len(word);
        if cur_len > 0 && cur_len + 1 + wlen > max_w {
            lines.push(cur);
            cur = word.to_string();
            cur_len = wlen;
        } else {
            if cur_len > 0 {
                cur.push(' ');
                cur_len += 1;
            }
            cur.push_str(word);
            cur_len += wlen;
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn style_code_and_links(text: &str, is_bold: bool, theme: &Theme) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('`') {
        out.push_str(&style_plain_links_and_italics(&rest[..start], is_bold, theme));
        let after = &rest[start + 1..];
        if let Some(end) = after.find('`') {
            let code = &after[..end];
            if is_bold {
                out.push_str(&bold(&accent(code, theme, true), true));
            } else {
                out.push_str(&accent(code, theme, true));
            }
            rest = &after[end + 1..];
        } else {
            out.push('`');
            rest = after;
        }
    }
    out.push_str(&style_plain_links_and_italics(rest, is_bold, theme));
    out
}

fn style_plain_links_and_italics(text: &str, is_bold: bool, theme: &Theme) -> String {
    // Handle [label](https://...) links and *italic*
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            // Try markdown link
            let slice: String = chars[i..].iter().collect();
            if let Some(close_b) = slice.find("](") {
                let after = &slice[close_b + 2..];
                if let Some(close_p) = after.find(')') {
                    let url = &after[..close_p];
                    if url.starts_with("http://") || url.starts_with("https://") {
                        let lbl = &slice[1..close_b];
                        out.push_str(&hyperlink(url, lbl, theme, true));
                        // `i` counts chars while these offsets are bytes
                        i += slice[..close_b + 2 + close_p + 1].chars().count();
                        continue;
                    }
                }
            }
        }
        if chars[i] == '*' && (i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(') {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&ch| ch == '*') {
                let end = i + 1 + rel_end;
                if end > i + 1 {
                    let inner: String = chars[i + 1..end].iter().collect();
                    let styled = italic(&inner, true);
                    out.push_str(&if is_bold { bold(&styled, true) } else { styled });
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = chars[i];
        if is_bold {
            let mut tmp = [0u8; 4];
            out.push_str(&bold(ch.encode_utf8(&mut tmp), true));
        } else {
            out.push(ch);
        }
        i += 1;
    }
    out
}

fn style_inline(line: &str, theme: &Theme) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find("**") {
        out.push_str(&style_code_and_links(&rest[..start], false, theme));
        let after = &rest[start + 2..];
        if let Some(end) = after.find("**") {
            if end > 0 {
                out.push_str(&style_code_and_links(&after[..end], true, theme));
                rest = &after[end + 2..];
                continue;
            }
        }
        out.push_str("**");
        rest = after;
    }
    out.push_str(&style_code_and_links(rest, false, theme));
    out
}

fn render_markdown_table(raw_rows: &[&str], theme: &Theme, table_width: usize) -> Vec<String> {
    let split_row = |line: &str| -> Vec<String> {
        let t = line.trim();
        let t = t.strip_prefix('|').unwrap_or(t);
        let t = t.strip_suffix('|').unwrap_or(t);
        t.split('|').map(|c| c.trim().to_string()).collect()
    };
    let is_sep = |cells: &[String]| -> bool {
        !cells.is_empty()
            && cells.iter().all(|c| {
                let s = c.trim_matches(':');
                s.len() >= 2 && s.bytes().all(|b| b == b'-')
            })
    };

    let parsed: Vec<Vec<String>> = raw_rows.iter().map(|r| split_row(r)).collect();
    let (headers, data_rows): (Vec<String>, Vec<Vec<String>>) =
        if parsed.len() >= 2 && is_sep(&parsed[1]) {
            (
                parsed[0].clone(),
                parsed[2..].iter().filter(|r| !is_sep(r)).cloned().collect(),
            )
        } else {
            (Vec::new(), parsed)
        };

    let col_count = headers
        .len()
        .max(data_rows.iter().map(|r| r.len()).max().unwrap_or(0));
    if col_count == 0 {
        return Vec::new();
    }

    let norm = |row: &[String]| -> Vec<String> {
        (0..col_count)
            .map(|i| style_inline(row.get(i).map(|s| s.as_str()).unwrap_or(""), theme))
            .collect()
    };
    let styled_headers = if headers.is_empty() { Vec::new() } else { norm(&headers) };
    let styled_rows: Vec<Vec<String>> = data_rows.iter().map(|r| norm(r)).collect();

    let border_overhead = col_count * 3 + 1;
    let inner_budget = table_width.saturating_sub(border_overhead);

    if inner_budget < col_count * 8 {
        let mut out = Vec::new();
        for r in &styled_rows {
            let title = strip_ansi(r.first().map(|s| s.as_str()).unwrap_or(""));
            let b = r.get(1).map(|s| format!("  {} {}", dim("·", true), dim(&strip_ansi(s), true))).unwrap_or_default();
            out.push(format!("{} {}{}", accent("▪", theme, true), bold(&accent(&title, theme, true), true), b));
            for c in 2..col_count {
                if strip_ansi(&r[c]).trim().is_empty() {
                    continue;
                }
                let lbl = headers.get(c).map(|h| format!("{} ", dim(&format!("{h}:"), true))).unwrap_or_default();
                out.push(format!("  {lbl}{}", r[c]));
            }
            out.push(String::new());
        }
        if out.last().map(|s| s.is_empty()).unwrap_or(false) {
            out.pop();
        }
        return out;
    }

    let natural: Vec<usize> = (0..col_count)
        .map(|c| {
            let h = styled_headers.get(c).map(|s| visible_len(s)).unwrap_or(0);
            let m = styled_rows.iter().map(|r| visible_len(&r[c])).max().unwrap_or(0);
            h.max(m).max(1)
        })
        .collect();
    let sum_nat: usize = natural.iter().sum();

    let widths: Vec<usize> = if sum_nat <= inner_budget {
        natural.clone()
    } else {
        let fixed_limit = (inner_budget / (col_count + 1)).max(10);
        let mut w = natural.clone();
        let mut flex = Vec::new();
        let mut used = 0usize;
        for c in 0..col_count {
            if natural[c] <= fixed_limit {
                used += natural[c];
            } else {
                flex.push(c);
            }
        }
        let remaining = inner_budget.saturating_sub(used).max(flex.len() * 8);
        let flex_sum: usize = flex.iter().map(|&c| natural[c]).sum::<usize>().max(1);
        let mut assigned = 0usize;
        for (k, &c) in flex.iter().enumerate() {
            if k + 1 == flex.len() {
                w[c] = remaining.saturating_sub(assigned).max(8);
            } else {
                let share = ((remaining * natural[c]) / flex_sum).max(8);
                w[c] = share;
                assigned += share;
            }
        }
        w
    };

    let pad_cell = |text: &str, w: usize| -> String {
        let v = visible_len(text);
        if v > w {
            truncate_visible(text, w, true)
        } else {
            format!("{text}{}", " ".repeat(w - v))
        }
    };
    let border = |l: &str, m: &str, r: &str| -> String {
        let segs: Vec<String> = widths.iter().map(|&w| "─".repeat(w + 2)).collect();
        dim(&format!("{l}{}{r}", segs.join(m)), true)
    };
    let render_row = |cells: &[String], is_hdr: bool| -> Vec<String> {
        let wrapped: Vec<Vec<String>> = cells
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                let s = if is_hdr { bold(&accent(&strip_ansi(cell), theme, true), true) } else { cell.clone() };
                wrap_ansi_line(&s, widths[i])
            })
            .collect();
        let h = wrapped.iter().map(|c| c.len()).max().unwrap_or(1);
        let mut rows = Vec::with_capacity(h);
        for ln in 0..h {
            let parts: Vec<String> = wrapped
                .iter()
                .enumerate()
                .map(|(i, col)| pad_cell(col.get(ln).map(|s| s.as_str()).unwrap_or(""), widths[i]))
                .collect();
            rows.push(format!("{} {} {}", dim("│", true), parts.join(&format!(" {} ", dim("│", true))), dim("│", true)));
        }
        rows
    };

    let mut out = vec![border("┌", "┬", "┐")];
    if !styled_headers.is_empty() {
        out.extend(render_row(&styled_headers, true));
        out.push(border("├", "┼", "┤"));
    }
    let multi = sum_nat > inner_budget;
    for (idx, r) in styled_rows.iter().enumerate() {
        out.extend(render_row(r, false));
        if multi && idx + 1 < styled_rows.len() {
            out.push(border("├", "┼", "┤"));
        }
    }
    out.push(border("└", "┴", "┘"));
    out
}

/// Render terminal markdown: native resize-reflowable prose/bullets + full-width bordered tables.
pub fn render_markdown(md: &str, theme: &Theme, enabled: bool) -> String {
    let trimmed = md.trim();
    if trimmed.is_empty() || !enabled {
        return trimmed.to_string();
    }
    let max_width = term_cols().saturating_sub(2).clamp(56, 100);
    let lines: Vec<&str> = trimmed.lines().collect();
    let mut out = Vec::new();
    let mut in_code = false;
    let mut i = 0;

    while i < lines.len() {
        let raw = lines[i];
        let t = raw.trim();
        if t.starts_with("```") {
            let lang = t.trim_start_matches('`').trim();
            if !in_code {
                in_code = true;
                let hdr = if lang.is_empty() {
                    "  ┌────────────────────────".to_string()
                } else {
                    format!("  ┌─ {lang} ────────────────────")
                };
                out.push(dim(&hdr, true));
            } else {
                in_code = false;
                out.push(dim("  └────────────────────────", true));
            }
            i += 1;
            continue;
        }
        if in_code {
            out.push(format!("{}{raw}", dim("  │ ", true)));
            i += 1;
            continue;
        }
        if t.starts_with('|') && t.ends_with('|') {
            let start = i;
            while i + 1 < lines.len() {
                let nt = lines[i + 1].trim();
                if nt.starts_with('|') && nt.ends_with('|') {
                    i += 1;
                } else {
                    break;
                }
            }
            if i > start {
                out.extend(render_markdown_table(&lines[start..=i], theme, max_width));
                i += 1;
                continue;
            }
        }
        if t.is_empty() {
            out.push(String::new());
            i += 1;
            continue;
        }
        if t.len() >= 3 && (t.bytes().all(|b| b == b'-') || t.bytes().all(|b| b == b'*') || t.bytes().all(|b| b == b'_')) {
            out.push(dim(&"─".repeat(max_width.min(60)), true));
            i += 1;
            continue;
        }
        // Headings #..######
        let hashes = t.bytes().take_while(|&b| b == b'#').count();
        if (1..=6).contains(&hashes) && t.as_bytes().get(hashes) == Some(&b' ') {
            let rest = &t[hashes + 1..];
            if hashes <= 2 {
                out.push(bold(&accent(rest, theme, true), true));
            } else {
                out.push(bold(&style_inline(rest, theme), true));
            }
            i += 1;
            continue;
        }
        // Bullets
        let indent_len = raw.len() - raw.trim_start().len();
        let indent = &raw[..indent_len];
        let trimmed_start = &raw[indent_len..];
        if let Some(rest) = trimmed_start.strip_prefix("- ").or_else(|| trimmed_start.strip_prefix("* ")) {
            out.push(format!("{indent}{} {}", accent("•", theme, true), style_inline(rest, theme)));
            i += 1;
            continue;
        }
        // Numbered list
        let digits = trimmed_start.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0 && trimmed_start[digits..].starts_with(". ") {
            let num = &trimmed_start[..digits + 1];
            let rest = &trimmed_start[digits + 2..];
            out.push(format!("{indent}{} {}", accent(num, theme, true), style_inline(rest, theme)));
            i += 1;
            continue;
        }
        // Blockquote
        if let Some(rest) = trimmed_start.strip_prefix("> ").or_else(|| trimmed_start.strip_prefix('>')) {
            out.push(format!("{}{}", dim("  │ ", true), dim(&style_inline(rest, theme), true)));
            i += 1;
            continue;
        }
        out.push(style_inline(raw, theme));
        i += 1;
    }
    out.join("\n")
}

pub struct MenuItem {
    pub value: String,
    pub label: String,
    pub meta: String,
}

#[cfg(unix)]
fn unix_input_buf() -> &'static Mutex<Vec<u8>> {
    static BUF: std::sync::OnceLock<Mutex<Vec<u8>>> = std::sync::OnceLock::new();
    BUF.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg(unix)]
fn key_ev(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new(code, modifiers))
}

#[cfg(unix)]
#[derive(Debug, PartialEq)]
enum ParseStep {
    Event(Event),
    Skip,
    NeedMore,
    BareEsc,
}

#[cfg(unix)]
fn parse_unix_event(buf: &mut Vec<u8>, allow_bare_esc: bool) -> ParseStep {
    if buf.is_empty() {
        return ParseStep::NeedMore;
    }
    let b0 = buf[0];
    if b0 == 0x1b {
        if buf.len() == 1 {
            if allow_bare_esc {
                buf.remove(0);
                return ParseStep::Event(key_ev(KeyCode::Esc, KeyModifiers::NONE));
            }
            return ParseStep::BareEsc;
        }
        if buf[1] == b'[' {
            // Bracketed paste: ESC [ 200 ~ ... ESC [ 201 ~
            const PASTE_START: &[u8] = b"\x1b[200~";
            const PASTE_END: &[u8] = b"\x1b[201~";
            if buf.starts_with(PASTE_START) {
                if let Some(rel_end) = buf[PASTE_START.len()..]
                    .windows(PASTE_END.len())
                    .position(|w| w == PASTE_END)
                {
                    let end_idx = PASTE_START.len() + rel_end;
                    let pasted = String::from_utf8_lossy(&buf[PASTE_START.len()..end_idx]).into_owned();
                    buf.drain(..end_idx + PASTE_END.len());
                    return ParseStep::Event(Event::Paste(pasted));
                }
                return ParseStep::NeedMore;
            }
            if PASTE_START.starts_with(buf) {
                return ParseStep::NeedMore;
            }
            // Standard CSI sequence: ESC [ <params 0x20..=0x3f>* <final 0x40..=0x7e>
            if let Some(fin_rel) = buf[2..].iter().position(|&b| (0x40..=0x7e).contains(&b)) {
                let fin_idx = 2 + fin_rel;
                let seq: Vec<u8> = buf.drain(..=fin_idx).collect();
                let body = &seq[2..];
                let ev = match body {
                    b"A" => Some(key_ev(KeyCode::Up, KeyModifiers::NONE)),
                    b"B" => Some(key_ev(KeyCode::Down, KeyModifiers::NONE)),
                    b"C" => Some(key_ev(KeyCode::Right, KeyModifiers::NONE)),
                    b"D" => Some(key_ev(KeyCode::Left, KeyModifiers::NONE)),
                    b"H" | b"1~" | b"7~" => Some(key_ev(KeyCode::Home, KeyModifiers::NONE)),
                    b"F" | b"4~" | b"8~" => Some(key_ev(KeyCode::End, KeyModifiers::NONE)),
                    b"3~" => Some(key_ev(KeyCode::Delete, KeyModifiers::NONE)),
                    _ => None,
                };
                return match ev {
                    Some(e) => ParseStep::Event(e),
                    None => ParseStep::Skip,
                };
            }
            if buf.len() > 32 {
                buf.drain(..2);
                return ParseStep::Skip;
            }
            return ParseStep::NeedMore;
        }
        if buf[1] == b'O' {
            if buf.len() < 3 {
                return ParseStep::NeedMore;
            }
            let code = buf[2];
            buf.drain(..3);
            let ev = match code {
                b'A' => Some(key_ev(KeyCode::Up, KeyModifiers::NONE)),
                b'B' => Some(key_ev(KeyCode::Down, KeyModifiers::NONE)),
                b'C' => Some(key_ev(KeyCode::Right, KeyModifiers::NONE)),
                b'D' => Some(key_ev(KeyCode::Left, KeyModifiers::NONE)),
                b'H' => Some(key_ev(KeyCode::Home, KeyModifiers::NONE)),
                b'F' => Some(key_ev(KeyCode::End, KeyModifiers::NONE)),
                _ => None,
            };
            return match ev {
                Some(e) => ParseStep::Event(e),
                None => ParseStep::Skip,
            };
        }
        // Unknown Alt/ESC pair: emit Esc if bare allowed, or skip ESC + next byte
        buf.remove(0);
        return ParseStep::Event(key_ev(KeyCode::Esc, KeyModifiers::NONE));
    }

    match b0 {
        b'\r' | b'\n' => {
            buf.remove(0);
            ParseStep::Event(key_ev(KeyCode::Enter, KeyModifiers::NONE))
        }
        b'\t' => {
            buf.remove(0);
            ParseStep::Event(key_ev(KeyCode::Tab, KeyModifiers::NONE))
        }
        0x7f | 0x08 => {
            buf.remove(0);
            ParseStep::Event(key_ev(KeyCode::Backspace, KeyModifiers::NONE))
        }
        0x01..=0x1a => {
            buf.remove(0);
            let ch = (b0 - 1 + b'a') as char;
            ParseStep::Event(key_ev(KeyCode::Char(ch), KeyModifiers::CONTROL))
        }
        0x20..=0x7e => {
            buf.remove(0);
            ParseStep::Event(key_ev(KeyCode::Char(b0 as char), KeyModifiers::NONE))
        }
        0x80..=0xff => {
            let need = if b0 & 0xe0 == 0xc0 {
                2
            } else if b0 & 0xf0 == 0xe0 {
                3
            } else if b0 & 0xf8 == 0xf0 {
                4
            } else {
                buf.remove(0);
                return ParseStep::Skip;
            };
            if buf.len() < need {
                return ParseStep::NeedMore;
            }
            let bytes: Vec<u8> = buf.drain(..need).collect();
            match std::str::from_utf8(&bytes).ok().and_then(|s| s.chars().next()) {
                Some(ch) => ParseStep::Event(key_ev(KeyCode::Char(ch), KeyModifiers::NONE)),
                None => ParseStep::Skip,
            }
        }
        _ => {
            buf.remove(0);
            ParseStep::Skip
        }
    }
}

#[cfg(unix)]
enum UnixRead {
    Bytes,
    Timeout,
    Eof,
}

#[cfg(unix)]
fn poll_and_read_stdin(timeout_ms: i32) -> UnixRead {
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        return if err.kind() == io::ErrorKind::Interrupted {
            UnixRead::Timeout
        } else {
            UnixRead::Eof
        };
    }
    if rc == 0 {
        return UnixRead::Timeout;
    }
    if pfd.revents & (libc::POLLERR | libc::POLLNVAL) != 0 {
        return UnixRead::Eof;
    }
    if pfd.revents & (libc::POLLIN | libc::POLLHUP) != 0 {
        let mut tmp = [0u8; 1024];
        let n = unsafe { libc::read(libc::STDIN_FILENO, tmp.as_mut_ptr() as *mut libc::c_void, tmp.len()) };
        if n > 0 {
            if let Ok(mut g) = unix_input_buf().lock() {
                g.extend_from_slice(&tmp[..n as usize]);
            }
            return UnixRead::Bytes;
        }
        if n == 0 {
            return UnixRead::Eof;
        }
        let err = io::Error::last_os_error();
        if matches!(err.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) {
            return if pfd.revents & libc::POLLHUP != 0 {
                UnixRead::Eof
            } else {
                UnixRead::Timeout
            };
        }
        return UnixRead::Eof;
    }
    UnixRead::Timeout
}

#[cfg(unix)]
fn drain_pending_stdin() -> bool {
    if let Ok(mut g) = unix_input_buf().lock() {
        g.clear();
    }
    loop {
        match poll_and_read_stdin(0) {
            UnixRead::Bytes => {
                if let Ok(mut g) = unix_input_buf().lock() {
                    g.clear();
                }
            }
            UnixRead::Timeout => return true,
            UnixRead::Eof => return false,
        }
    }
}

/// Reads the next terminal event while guarding against PTY hangup / stdin EOF busy-loops.
///
/// On Unix, bypasses `crossterm 0.28`'s `mio` event source (which spins at 100% CPU when
/// `read()` returns `Ok(0)` or `EIO` after a PTY master closes without SIGHUP) by polling
/// and reading `STDIN_FILENO` directly.
fn read_terminal_event(timeout: Option<Duration>) -> io::Result<Option<Event>> {
    #[cfg(unix)]
    {
        let deadline = timeout.map(|d| Instant::now() + d);
        let initial_size = terminal::size().ok();

        loop {
            let step = {
                let mut g = unix_input_buf().lock().unwrap();
                parse_unix_event(&mut g, false)
            };
            match step {
                ParseStep::Event(ev) => return Ok(Some(ev)),
                ParseStep::Skip => continue,
                ParseStep::BareEsc => {
                    match poll_and_read_stdin(25) {
                        UnixRead::Bytes => continue,
                        UnixRead::Eof => {
                            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stdin closed"));
                        }
                        UnixRead::Timeout => {
                            let mut g = unix_input_buf().lock().unwrap();
                            if let ParseStep::Event(ev) = parse_unix_event(&mut g, true) {
                                return Ok(Some(ev));
                            }
                            continue;
                        }
                    }
                }
                ParseStep::NeedMore => {
                    let wait_ms = match deadline {
                        Some(dl) => {
                            let now = Instant::now();
                            if now >= dl {
                                return Ok(None);
                            }
                            (dl - now).min(Duration::from_millis(100)).as_millis().clamp(1, 100) as i32
                        }
                        None => 100,
                    };
                    match poll_and_read_stdin(wait_ms) {
                        UnixRead::Bytes => continue,
                        UnixRead::Eof => {
                            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "stdin closed"));
                        }
                        UnixRead::Timeout => {
                            if let (Some(prev), Ok(cur)) = (initial_size, terminal::size()) {
                                if cur != prev {
                                    return Ok(Some(Event::Resize(cur.0, cur.1)));
                                }
                            }
                            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                                return Ok(None);
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    {
        match timeout {
            Some(d) => {
                if event::poll(d)? {
                    event::read().map(Some)
                } else {
                    Ok(None)
                }
            }
            None => event::read().map(Some),
        }
    }
}

/// Interactive arrow-key menu (↑/↓, Enter, Esc, 1-9).
pub fn select_menu(title: &str, items: &[MenuItem], current: Option<&str>, theme: &Theme) -> Option<String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() || items.is_empty() {
        return None;
    }
    let c = stdout_color();
    let mut idx = current
        .and_then(|cur| items.iter().position(|it| it.value == cur))
        .unwrap_or(0);
    let mut rendered = 0usize;

    let render = |idx: usize, rendered: &mut usize| {
        let cols = term_cols().max(20);
        let mut out = io::stdout();
        if *rendered > 0 {
            let _ = write!(out, "\r\x1b[{}A\x1b[0J", *rendered);
        }
        let mut lines = Vec::with_capacity(items.len() + 1);
        lines.push(truncate_visible(
            &format!("  {} {}", bold(title, c), dim("(↑/↓ to move · Enter to select · Esc to cancel)", c)),
            cols.saturating_sub(1),
            c,
        ));
        for (i, it) in items.iter().enumerate() {
            let active = i == idx;
            let is_cur = current.map(|cur| cur == it.value).unwrap_or(false);
            let ptr = if active { accent("❯", theme, c) } else { " ".to_string() };
            let num = dim(&format!("{}.", i + 1), c);
            let main = if active { bold(&accent(&it.label, theme, c), c) } else { it.label.clone() };
            let meta = if it.meta.is_empty() { String::new() } else { format!("  {}", dim(&it.meta, c)) };
            let tag = if is_cur { format!(" {}", accent("●", theme, c)) } else { String::new() };
            lines.push(truncate_visible(&format!("  {ptr} {num} {main}{meta}{tag}"), cols.saturating_sub(1), c));
        }
        *rendered = lines.len();
        let _ = write!(out, "\r{}\r\n", lines.join("\r\n"));
        let _ = out.flush();
    };

    let Ok(raw_guard) = RawModeGuard::enter(false) else {
        return None;
    };
    render(idx, &mut rendered);

    let result = loop {
        match read_terminal_event(None) {
            Ok(Some(Event::Resize(_, _))) => {
                render(idx, &mut rendered);
            }
            Ok(Some(Event::Key(KeyEvent { code, modifiers, kind: KeyEventKind::Press, .. }))) => match code {
                KeyCode::Up | KeyCode::Char('p') if code == KeyCode::Up || modifiers.contains(KeyModifiers::CONTROL) => {
                    idx = (idx + items.len() - 1) % items.len();
                    render(idx, &mut rendered);
                }
                KeyCode::Down | KeyCode::Char('n') if code == KeyCode::Down || modifiers.contains(KeyModifiers::CONTROL) => {
                    idx = (idx + 1) % items.len();
                    render(idx, &mut rendered);
                }
                KeyCode::Enter => break Some(items[idx].value.clone()),
                KeyCode::Esc => break None,
                KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => break None,
                KeyCode::Char(ch) if ch.is_ascii_digit() && ch != '0' => {
                    let pick = (ch as usize) - ('1' as usize);
                    if pick < items.len() {
                        break Some(items[pick].value.clone());
                    }
                }
                _ => {}
            },
            Ok(None) | Err(_) => break None,
            _ => {}
        }
    };

    drop(raw_guard);
    if rendered > 0 {
        let mut out = io::stdout();
        let _ = write!(out, "\r\x1b[{}A\x1b[0J", rendered);
        let _ = out.flush();
    }
    result
}

pub fn read_line_masked(label: &str, secret: bool, default_val: &str) -> Option<String> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return None;
    }
    let Ok(raw_guard) = RawModeGuard::enter(false) else {
        return None;
    };
    let mut buf = default_val.to_string();
    let render = |b: &str| {
        let shown = if secret { "•".repeat(b.chars().count().min(32)) } else { b.to_string() };
        let mut out = io::stdout();
        let _ = write!(out, "\r\x1b[2K  {label}{shown}");
        let _ = out.flush();
    };
    render(&buf);
    let result = loop {
        match read_terminal_event(None) {
            Ok(Some(Event::Key(KeyEvent { code, modifiers, kind: KeyEventKind::Press, .. }))) => match code {
                KeyCode::Esc => break None,
                KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => break None,
                KeyCode::Enter => break Some(buf.trim().to_string()),
                KeyCode::Backspace => {
                    buf.pop();
                    render(&buf);
                }
                KeyCode::Char(ch) if !modifiers.contains(KeyModifiers::CONTROL) => {
                    buf.push(ch);
                    render(&buf);
                }
                _ => {}
            },
            Ok(None) | Err(_) => break None,
            _ => {}
        }
    };
    drop(raw_guard);
    println!();
    result
}

pub struct Suggestion {
    pub label: String,
    pub desc: String,
    pub insert: String,
    pub submit_on_enter: bool,
}

/// Raw-mode interactive prompt with live inline `/` dropdown, exact multiline
/// wrap redraw geometry, history navigation, and status footer.
pub fn read_interactive_prompt<F>(
    get_suggestions: F,
    history: &[String],
    status_line: &str,
    theme: &Theme,
) -> Option<String>
where
    F: Fn(&str) -> Vec<Suggestion>,
{
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return None;
    }
    let c = stdout_color();
    // Without bracketed paste every line break in pasted text counts as Enter and starts its own agent run
    let Ok(raw_guard) = RawModeGuard::enter(true) else {
        return None;
    };

    let mut chars: Vec<char> = Vec::new();
    let mut cursor = 0usize;
    let mut sel_idx = 0usize;
    let mut menu_dismissed = false;
    let mut hist_idx = history.len();
    let mut draft_before_hist = String::new();
    let mut prev_cursor_row = 0usize;

    let render = |chars: &[char],
                  cursor: usize,
                  sel_idx: &mut usize,
                  menu_dismissed: bool,
                  prev_cursor_row: &mut usize| {
        let cols = term_cols().max(20);
        let buf: String = chars.iter().collect();
        let suggs = if menu_dismissed { Vec::new() } else { get_suggestions(&buf) };
        if !suggs.is_empty() && *sel_idx >= suggs.len() {
            *sel_idx = suggs.len() - 1;
        }

        let mut out = io::stdout();
        if *prev_cursor_row > 0 {
            let _ = write!(out, "\x1b[{}A", *prev_cursor_row);
        }
        let shown: String = chars.iter().map(|&ch| prompt_glyph(ch)).collect();
        let _ = write!(out, "\r\x1b[0J{} {shown}", accent("›", theme, c));

        let total_chars = 2 + chars.len();
        let end_row = if total_chars > 0 { (total_chars - 1) / cols } else { 0 };
        let cursor_pos = 2 + cursor;
        let cursor_row = cursor_pos / cols;
        let cursor_col = cursor_pos % cols;

        let mut below: Vec<String> = Vec::new();
        if !suggs.is_empty() {
            const MAX_VISIBLE: usize = 7;
            let start = if *sel_idx >= MAX_VISIBLE { *sel_idx + 1 - MAX_VISIBLE } else { 0 };
            let end = (start + MAX_VISIBLE).min(suggs.len());
            for (offset, it) in suggs[start..end].iter().enumerate() {
                let i = start + offset;
                let active = i == *sel_idx;
                let ptr = if active { accent("❯", theme, c) } else { " ".to_string() };
                let padded = format!("{:<22}", it.label);
                let lbl = if active { bold(&accent(&padded, theme, c), c) } else { padded };
                let d = if it.desc.is_empty() { String::new() } else { dim(&it.desc, c) };
                below.push(truncate_visible(&format!("  {ptr} {lbl} {d}"), cols.saturating_sub(1), c));
            }
            if suggs.len() > MAX_VISIBLE {
                below.push(truncate_visible(
                    &dim(
                        &format!(
                            "    {}/{} · ↑/↓ browse · Tab insert · Enter run",
                            *sel_idx + 1,
                            suggs.len()
                        ),
                        c,
                    ),
                    cols.saturating_sub(1),
                    c,
                ));
            }
        } else if !status_line.is_empty() {
            below.push(truncate_visible(status_line, cols.saturating_sub(1), c));
        }

        if !below.is_empty() {
            let _ = write!(out, "\r\n{}", below.join("\r\n"));
            let cur_row_after = end_row + below.len();
            let up = cur_row_after.saturating_sub(cursor_row);
            if up > 0 {
                let _ = write!(out, "\x1b[{up}A");
            }
        } else {
            let up = end_row.saturating_sub(cursor_row);
            if up > 0 {
                let _ = write!(out, "\x1b[{up}A");
            }
        }
        let _ = write!(out, "\r");
        if cursor_col > 0 {
            let _ = write!(out, "\x1b[{cursor_col}C");
        }
        let _ = out.flush();
        *prev_cursor_row = cursor_row;
    };

    render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);

    let result = loop {
        match read_terminal_event(None) {
            Ok(Some(Event::Paste(text))) => {
                let pasted: Vec<char> = normalize_paste(&text).chars().collect();
                let end = cursor + pasted.len();
                chars.splice(cursor..cursor, pasted);
                cursor = end;
                sel_idx = 0;
                menu_dismissed = false;
                render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
            }
            Ok(Some(Event::Resize(_, _))) => {
                render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
            }
            Ok(Some(Event::Key(KeyEvent { code, modifiers, kind: KeyEventKind::Press, .. }))) => {
                let buf: String = chars.iter().collect();
                let suggs = if menu_dismissed { Vec::new() } else { get_suggestions(&buf) };

                match code {
                    KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
                        if !chars.is_empty() {
                            chars.clear();
                            cursor = 0;
                            sel_idx = 0;
                            menu_dismissed = false;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        } else {
                            break None;
                        }
                    }
                    KeyCode::Char('d') if modifiers.contains(KeyModifiers::CONTROL) && chars.is_empty() => {
                        break None;
                    }
                    KeyCode::Esc => {
                        if !suggs.is_empty() {
                            menu_dismissed = true;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Tab => {
                        if !suggs.is_empty() {
                            let picked = &suggs[sel_idx.min(suggs.len() - 1)];
                            chars = picked.insert.chars().collect();
                            cursor = chars.len();
                            sel_idx = 0;
                            menu_dismissed = false;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Up => {
                        if !suggs.is_empty() {
                            sel_idx = (sel_idx + suggs.len() - 1) % suggs.len();
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        } else if !history.is_empty() && hist_idx > 0 {
                            if hist_idx == history.len() {
                                draft_before_hist = buf;
                            }
                            hist_idx -= 1;
                            chars = history[hist_idx].chars().collect();
                            cursor = chars.len();
                            menu_dismissed = true;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Down => {
                        if !suggs.is_empty() {
                            sel_idx = (sel_idx + 1) % suggs.len();
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        } else if hist_idx < history.len() {
                            hist_idx += 1;
                            let next = if hist_idx == history.len() { &draft_before_hist } else { &history[hist_idx] };
                            chars = next.chars().collect();
                            cursor = chars.len();
                            menu_dismissed = true;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Enter => {
                        if !suggs.is_empty() {
                            let picked = &suggs[sel_idx.min(suggs.len() - 1)];
                            if picked.submit_on_enter || buf.trim() != picked.insert.trim() {
                                break Some(picked.insert.trim().to_string());
                            }
                        }
                        break Some(buf);
                    }
                    KeyCode::Left => {
                        if cursor > 0 {
                            cursor -= 1;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Right => {
                        if cursor < chars.len() {
                            cursor += 1;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Home | KeyCode::Char('a')
                        if code == KeyCode::Home || modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        cursor = 0;
                        render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                    }
                    KeyCode::End | KeyCode::Char('e')
                        if code == KeyCode::End || modifiers.contains(KeyModifiers::CONTROL) =>
                    {
                        cursor = chars.len();
                        render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                    }
                    KeyCode::Char('u') if modifiers.contains(KeyModifiers::CONTROL) => {
                        chars.drain(0..cursor);
                        cursor = 0;
                        sel_idx = 0;
                        menu_dismissed = false;
                        render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                    }
                    KeyCode::Backspace => {
                        if cursor > 0 {
                            cursor -= 1;
                            chars.remove(cursor);
                            sel_idx = 0;
                            menu_dismissed = false;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Delete => {
                        if cursor < chars.len() {
                            chars.remove(cursor);
                            sel_idx = 0;
                            menu_dismissed = false;
                            render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                        }
                    }
                    KeyCode::Char(ch) if !modifiers.contains(KeyModifiers::CONTROL) => {
                        chars.insert(cursor, ch);
                        cursor += 1;
                        sel_idx = 0;
                        menu_dismissed = false;
                        render(&chars, cursor, &mut sel_idx, menu_dismissed, &mut prev_cursor_row);
                    }
                    _ => {}
                }
            }
            Ok(None) | Err(_) => break None,
            _ => {}
        }
    };

    drop(raw_guard);
    let mut out = io::stdout();
    if prev_cursor_row > 0 {
        let _ = write!(out, "\x1b[{prev_cursor_row}A");
    }
    let _ = write!(out, "\r\x1b[0J");
    if let Some(ref val) = result {
        let _ = writeln!(out, "{} {val}", accent("›", theme, c));
    }
    let _ = out.flush();
    result
}

/// Interactive HTTP 429 countdown: waits `secs` seconds, or retries immediately on Enter, or cancels on Esc/Ctrl+C.
pub fn wait_rate_limit_countdown(secs: u64, theme: &Theme, cancel: &AtomicBool) -> bool {
    let ec = stderr_color();
    let wait = secs.clamp(1, 300);
    if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
        eprintln!("  {} Rate limited (HTTP 429) — retrying in {wait}s…", amber("!", ec));
    }
    let deadline = Instant::now() + Duration::from_secs(wait);
    let raw_guard = if io::stdin().is_terminal() && io::stderr().is_terminal() {
        RawModeGuard::enter(false).ok()
    } else {
        None
    };
    let Some(raw_guard) = raw_guard else {
        while Instant::now() < deadline && !cancel.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
        }
        return !cancel.load(Ordering::Relaxed);
    };
    let mut should_retry = true;
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            should_retry = false;
            break;
        }
        let rem = (deadline - now).as_secs() + 1;
        let mut err = io::stderr();
        let _ = write!(
            err,
            "\r\x1b[2K  {} Rate limited (HTTP 429) — retrying in {}s {}",
            amber("!", ec),
            bold(&rem.to_string(), ec),
            dim("(Enter: retry now · Esc: cancel)", ec)
        );
        let _ = err.flush();
        match read_terminal_event(Some(Duration::from_millis(200))) {
            Ok(Some(Event::Key(KeyEvent { code, modifiers, kind: KeyEventKind::Press, .. }))) => match code {
                KeyCode::Enter => { should_retry = true; break; }
                KeyCode::Esc => { should_retry = false; break; }
                KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => { should_retry = false; break; }
                _ => {}
            },
            Err(_) => {
                should_retry = false;
                break;
            }
            _ => {}
        }
    }
    drop(raw_guard);
    let mut err = io::stderr();
    let _ = write!(err, "\r\x1b[2K");
    if should_retry {
        let _ = writeln!(err, "  {} Retrying request…", accent("↻", theme, ec));
    } else {
        let _ = writeln!(err, "  {} Cancelled retry.", red("✗", ec));
    }
    let _ = err.flush();
    should_retry
}

pub enum ConfirmChoice {
    Run,
    Skip,
    ApproveAll,
}

fn normalize_paste(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n").trim_end_matches('\n').to_string()
}

/// One-column stand-in for characters that would move the cursor while editing the prompt.
fn prompt_glyph(ch: char) -> char {
    match ch {
        '\n' => '↵',
        c if c.is_control() => ' ',
        c => c,
    }
}

/// Make invisible characters visible, so a command cannot hide or rewrite part of itself on screen.
fn visible_text(s: &str) -> String {
    s.chars()
        .map(|ch| match ch {
            '\n' | '\t' => ch.to_string(),
            c if c.is_control()
                || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}') =>
            {
                c.escape_unicode().to_string()
            }
            c => c.to_string(),
        })
        .collect()
}

/// Confirmation prompt (`--confirm` / `/confirm`). Shows the whole command: anything left out
/// would be approved without being seen.
pub fn confirm_bash_command(summary: &str, command: &str, theme: &Theme, cancel: &AtomicBool) -> ConfirmChoice {
    let title = if summary.is_empty() { "Approve command?" } else { summary };
    confirm(title, "$", command, "approve rest of session", theme, cancel)
}

/// Asks before an MCP tool changes something. Shows everything that would be sent.
pub fn confirm_mcp_change(server: &str, tool: &str, args: &serde_json::Value, theme: &Theme, cancel: &AtomicBool) -> ConfirmChoice {
    let title = format!("{tool} can change something in {server}. Run it?");
    let text = serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
    confirm(&title, " ", &text, &format!("always allow {} in this session", visible_text(tool)), theme, cancel)
}

/// Ctrl+C also sets `cancel`, which stops the whole turn.
fn confirm(title: &str, mark: &str, text: &str, always: &str, theme: &Theme, cancel: &AtomicBool) -> ConfirmChoice {
    let ec = stderr_color();
    if !io::stdin().is_terminal() {
        return ConfirmChoice::Skip;
    }
    eprintln!("  {} {}", amber("?", ec), bold(&visible_text(title), ec));
    for (i, line) in visible_text(text).lines().enumerate() {
        eprintln!("    {} {line}", dim(if i == 0 { mark } else { " " }, ec));
    }
    eprint!("  {} [{}] run · [{}] skip · [{}] {always}: ", accent("›", theme, ec), bold("y", ec), bold("n", ec), bold("a", ec));
    read_choice(cancel)
}

/// Shows what going back does to the files, and asks for it.
pub fn confirm_undo(label: &str, plan: &UndoPlan, theme: &Theme) -> bool {
    const MAX_SHOWN: usize = 40;
    let ec = stderr_color();
    eprintln!("  {} {}", amber("?", ec), bold(&format!("Going back to before \"{}\" changes these files:", visible_text(label)), ec));
    let restore = plan.restore();
    let files = restore.iter().map(|f| ("restore", *f)).chain(plan.delete.iter().map(|f| ("delete ", f)));
    for (what, file) in files.take(MAX_SHOWN) {
        eprintln!("    {} {}", dim(what, ec), visible_text(file));
    }
    let more = (restore.len() + plan.delete.len()).saturating_sub(MAX_SHOWN);
    if more > 0 {
        eprintln!("    … and {more} more");
    }
    print_kept_files(plan);
    eprint!("  {} [{}] go back · [{}] cancel: ", accent("›", theme, ec), bold("y", ec), bold("n", ec));
    matches!(read_choice(&AtomicBool::new(false)), ConfirmChoice::Run)
}

/// Says which files `/undo` leaves as they are.
pub fn print_kept_files(plan: &UndoPlan) {
    if !plan.keep.is_empty() {
        let names: Vec<String> = plan.keep.iter().take(5).map(|f| visible_text(f)).collect();
        let more = if plan.keep.len() > 5 { format!(" and {} more", plan.keep.len() - 5) } else { String::new() };
        eprintln!("  Left alone, because they changed while no command was running: {}{more}", names.join(", "));
    }
    if plan.incomplete {
        eprintln!("  There are too many untracked files to record. New ones that the agent created stay.");
    }
}

/// Reads the answer to a question. Everything but a clear yes means no.
fn read_choice(cancel: &AtomicBool) -> ConfirmChoice {
    let _ = io::stderr().flush();
    let Ok(raw_guard) = RawModeGuard::enter(false) else {
        return ConfirmChoice::Skip;
    };
    // Keys typed before the question appeared are not an answer to it
    let eof_during_drain = {
        #[cfg(unix)]
        {
            !drain_pending_stdin()
        }
        #[cfg(not(unix))]
        {
            let mut eof = false;
            loop {
                match event::poll(Duration::ZERO) {
                    Ok(true) => {
                        if event::read().is_err() {
                            eof = true;
                            break;
                        }
                    }
                    Ok(false) => break,
                    Err(_) => {
                        eof = true;
                        break;
                    }
                }
            }
            eof
        }
    };
    let choice = if eof_during_drain {
        ConfirmChoice::Skip
    } else {
        loop {
            let ev = match read_terminal_event(None) {
                Ok(Some(ev)) => ev,
                Ok(None) | Err(_) => break ConfirmChoice::Skip,
            };
            if let Event::Key(KeyEvent { code, modifiers, kind: KeyEventKind::Press, .. }) = ev {
                match code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => break ConfirmChoice::Run,
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => break ConfirmChoice::Skip,
                    KeyCode::Char('a') | KeyCode::Char('A') => break ConfirmChoice::ApproveAll,
                    KeyCode::Char('c') if modifiers.contains(KeyModifiers::CONTROL) => {
                        cancel.store(true, Ordering::Relaxed);
                        break ConfirmChoice::Skip;
                    }
                    _ => {}
                }
            }
        }
    };
    drop(raw_guard);
    let _ = writeln!(io::stderr());
    choice
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_links_with_accents_keep_the_text_after_them() {
        let t = find_theme("pine");
        let out = strip_ansi(&style_inline("Siehe [Übergrößen für Räume](https://example.com/ä) jetzt gleich", &t));
        assert_eq!(out, "Siehe Übergrößen für Räume jetzt gleich");
    }

    #[test]
    fn test_confirm_text_shows_hidden_characters() {
        assert_eq!(visible_text("ls\r\u{1b}[2Krm -rf x"), "ls\\u{d}\\u{1b}[2Krm -rf x");
        assert_eq!(visible_text("a\u{202e}b\n\tc ä"), "a\\u{202e}b\n\tc ä");
    }

    #[test]
    fn test_paste_keeps_lines_and_one_column_per_char() {
        let p = normalize_paste("one\r\ntwo\rthree\n");
        assert_eq!(p, "one\ntwo\nthree");
        assert_eq!(p.chars().map(prompt_glyph).collect::<String>(), "one↵two↵three");
    }

    #[cfg(unix)]
    #[test]
    fn unix_event_parser_handles_keys_arrows_utf8_and_bracketed_paste() {
        let mut buf = b"\x1b[A\x1b[B\x03\xc3\xa4\x1b[200~hello\nworld\x1b[201~\r".to_vec();
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::Event(key_ev(KeyCode::Up, KeyModifiers::NONE)));
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::Event(key_ev(KeyCode::Down, KeyModifiers::NONE)));
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::Event(key_ev(KeyCode::Char('c'), KeyModifiers::CONTROL)));
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::Event(key_ev(KeyCode::Char('ä'), KeyModifiers::NONE)));
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::Event(Event::Paste("hello\nworld".into())));
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::Event(key_ev(KeyCode::Enter, KeyModifiers::NONE)));
        assert_eq!(parse_unix_event(&mut buf, false), ParseStep::NeedMore);

        let mut esc = b"\x1b".to_vec();
        assert_eq!(parse_unix_event(&mut esc, false), ParseStep::BareEsc);
        assert_eq!(parse_unix_event(&mut esc, true), ParseStep::Event(key_ev(KeyCode::Esc, KeyModifiers::NONE)));
    }
}
