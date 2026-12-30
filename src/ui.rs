//! Fixed-grid layout and drawing. No I/O.
use crate::model::{GridView, Modal, SLOT_KEYS, SLOTS, Status, TileView, WaitKind};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

const FOOTER: &str = "1-9 0 a b open · w next waiting · n new · r restart · x close · ? help · q quit";

const HELP: [(&str, &str); 11] = [
    ("1-9 0 a b", "open that session"),
    ("Ctrl+Q or F12", "return to the grid from a session"),
    ("w", "go to the next waiting session"),
    ("n", "new session"),
    ("r", "restart session"),
    ("x", "close session"),
    ("?", "this help"),
    ("Ctrl+L", "redraw the screen"),
    ("q", "quit"),
    ("y / n", "answer yes or no in a dialog"),
    ("Tab Enter Esc", "switch, start, cancel in new session"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridLayout {
    pub top: Rect,
    pub strip: Rect,
    pub footer: Rect,
    pub tiles: [Rect; SLOTS],
    pub cols: u16,
    pub rows: u16,
}

pub fn layout(area: Rect) -> GridLayout {
    let (cols, rows) = match area.width {
        120.. => (4, 3),
        84.. => (3, 4),
        _ => (2, 6),
    };
    let top = Rect { height: area.height.min(1), ..area };
    let strip = Rect { y: top.bottom(), height: area.height.saturating_sub(1).min(1), ..area };
    let footer_height = area.height.saturating_sub(2).min(1);
    let footer = Rect { y: area.bottom() - footer_height, height: footer_height, ..area };
    let grid = between(strip, footer);
    let tiles = std::array::from_fn(|slot| {
        let (x, width) = share(grid.width, cols, slot as u16 % cols);
        let (y, height) = share(grid.height, rows, slot as u16 / cols);
        Rect { x: grid.x + x, y: grid.y + y, width, height }
    });
    GridLayout { top, strip, footer, tiles, cols, rows }
}

/// Offset and size of part `i` of `total` cut into `n`; the first parts take the leftover cells.
fn share(total: u16, n: u16, i: u16) -> (u16, u16) {
    let (base, extra) = (total / n, total % n);
    (i * base + i.min(extra), base + u16::from(i < extra))
}

fn between(strip: Rect, footer: Rect) -> Rect {
    Rect { y: strip.bottom(), height: footer.y - strip.bottom(), ..strip }
}

/// Slot under a mouse position.
pub fn hit_test(area: Rect, x: u16, y: u16) -> Option<usize> {
    layout(area).tiles.iter().position(|r| r.contains(Position { x, y }))
}

pub fn draw(f: &mut Frame, v: &GridView) {
    let lay = layout(f.area());
    draw_top(f, lay.top, v);
    f.render_widget(strip_line(v, lay.strip.width as usize), lay.strip);
    for (slot, area) in lay.tiles.iter().enumerate() {
        let selected = slot == v.selected;
        match &v.tiles[slot] {
            Some(t) => draw_tile(f, *area, slot, t, selected, v.now_ms),
            None => draw_empty(f, *area, slot, selected),
        }
    }
    let footer = match &v.message {
        Some(m) => Span::styled(clean(m), bold(Color::LightCyan)),
        None => Span::styled(FOOTER, fg(Color::Gray)),
    };
    f.render_widget(fit_line(vec![footer], lay.footer.width as usize), lay.footer);
    if let Some(m) = &v.modal {
        draw_modal(f, between(lay.strip, lay.footer), m);
    }
}

// ---- text helpers ----

fn fg(c: Color) -> Style {
    Style::new().fg(c)
}

fn bold(c: Color) -> Style {
    fg(c).add_modifier(Modifier::BOLD)
}

fn dim() -> Style {
    fg(Color::DarkGray)
}

fn clean(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Byte length and width of each grapheme, split the same way ratatui splits it.
fn graphemes(s: &str) -> Vec<(usize, usize)> {
    Span::raw(s).styled_graphemes(Style::new()).map(|g| (g.symbol.len(), g.symbol.width())).collect()
}

fn width(s: &str) -> usize {
    graphemes(s).iter().map(|g| g.1).sum()
}

/// Byte length of the longest start of `s` at most `max` cells wide. `s` must be clean.
fn fit(s: &str, max: usize) -> usize {
    let (mut end, mut used) = (0, 0);
    for (len, w) in graphemes(s) {
        used += w;
        if used > max {
            break;
        }
        end += len;
    }
    end
}

/// `s` cut to leave room for a closing "…", which is always added.
fn ellipsize(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    format!("{}…", s[..fit(s, max - 1)].trim_end())
}

fn truncate(s: &str, max: usize) -> String {
    if width(s) <= max { s.to_string() } else { ellipsize(s, max) }
}

/// Keeps the end of `s`, for a text field with the cursor at the end.
fn tail(s: &str, max: usize) -> String {
    let total = width(s);
    if total <= max {
        return s.to_string();
    }
    if max == 0 {
        return String::new();
    }
    let (mut start, mut left) = (0, total);
    for (len, w) in graphemes(s) {
        if left < max {
            break;
        }
        start += len;
        left -= w;
    }
    format!("…{}", &s[start..])
}

fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| width(&s.content)).sum()
}

fn fit_line(spans: Vec<Span<'static>>, max: usize) -> Line<'static> {
    if spans_width(&spans) <= max {
        return Line::from(spans);
    }
    let mut left = max;
    let mut out = Vec::new();
    for s in spans {
        let w = width(&s.content);
        if w < left {
            left -= w;
            out.push(s);
        } else {
            out.push(Span::styled(ellipsize(&s.content, left), s.style));
            break;
        }
    }
    Line::from(out)
}

/// Word wrap into at most `max` lines; the last one ends in "…" if text was left out.
fn wrap(text: &str, cells: usize, max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if cells == 0 || max == 0 {
        return lines;
    }
    for paragraph in text.lines() {
        let words = clean(paragraph).split_whitespace().collect::<Vec<_>>().join(" ");
        let mut rest = words.as_str();
        loop {
            let end = fit(rest, cells);
            if end == rest.len() {
                lines.push(rest.to_string());
                break;
            }
            // A wide character in a one-cell column can never fit.
            if end == 0 {
                lines.push("…".to_string());
                break;
            }
            // Break a long word (a path) rather than leave most of the line empty.
            let cut = if rest[end..].starts_with(' ') {
                end
            } else {
                rest[..end].rfind(' ').filter(|i| *i > end / 2).unwrap_or(end)
            };
            lines.push(rest[..cut].trim_end().to_string());
            rest = rest[cut..].trim_start();
        }
    }
    if lines.len() > max {
        lines.truncate(max);
        lines[max - 1] = ellipsize(&lines[max - 1], cells);
    }
    lines
}

/// Time in state, or nothing when the start is unknown.
fn elapsed(since_ms: u64, now_ms: u64) -> String {
    if since_ms == 0 {
        return String::new();
    }
    match now_ms.saturating_sub(since_ms) / 1000 {
        s @ 0..60 => format!(" {s}s"),
        s @ 60..3600 => format!(" {}m", s / 60),
        s @ 3600..86400 => format!(" {}h", s / 3600),
        s => format!(" {}d", s / 86400),
    }
}

// ---- top and strip ----

fn draw_top(f: &mut Frame, area: Rect, v: &GridView) {
    let mut spans = vec![Span::styled("clgrid", bold(Color::Reset))];
    let kinds = [
        (Status::Waiting, "waiting", bold(Color::LightYellow)),
        (Status::Busy, "busy", fg(Color::Green)),
        (Status::Idle, "idle", fg(Color::Gray)),
        (Status::Starting, "starting", fg(Color::Gray)),
        (Status::Error, "error", bold(Color::LightRed)),
    ];
    for (status, name, style) in kinds {
        let n = v.tiles.iter().flatten().filter(|t| t.status == status).count();
        if n > 0 {
            let gap = if spans.len() == 1 { "  " } else { " · " };
            spans.push(Span::styled(gap, dim()));
            spans.push(Span::styled(format!("{n} {name}"), style));
        }
    }
    if spans.len() == 1 {
        spans.push(Span::styled("  no sessions", dim()));
    }
    let mut left = area;
    if let Some(mb) = v.total_ram_mb {
        let ram = format!("RAM {:.1} GB", mb as f64 / 1024.0);
        let w = ram.len() as u16;
        // Below this width the name matters more than the total.
        if area.width >= w + 8 {
            left.width -= w + 1;
            let right = Rect { x: area.right() - w, width: w, ..area };
            f.render_widget(Line::from(ram), right);
        }
    }
    f.render_widget(fit_line(spans, left.width as usize), left);
}

fn strip_line(v: &GridView, max: usize) -> Line<'static> {
    const HEAD: &str = "WAITING: ";
    let mut waiting: Vec<(usize, &TileView)> = v
        .tiles
        .iter()
        .enumerate()
        .filter_map(|(slot, t)| Some((slot, t.as_ref()?)))
        .filter(|(_, t)| t.status == Status::Waiting)
        .collect();
    if waiting.is_empty() {
        return fit_line(vec![Span::styled("no session is waiting", dim())], max);
    }
    waiting.sort_by_key(|(slot, t)| (t.maybe_answered, t.since_ms, *slot));

    let loud = Style::new().bg(Color::LightYellow).fg(Color::Black);
    let strong = loud.add_modifier(Modifier::BOLD);
    let faint = loud.fg(Color::DarkGray).add_modifier(Modifier::DIM);
    let items: Vec<(String, Style)> = waiting
        .iter()
        .map(|(slot, t)| {
            let profile = t.profile.strip_prefix("claude-").unwrap_or(&t.profile);
            // The "?" says "maybe answered" without relying on the dimming.
            let mark = if t.maybe_answered { "?" } else { "" };
            let text = clean(&format!("[{}] {profile}/{}{mark}", SLOT_KEYS[*slot], t.folder));
            (text, if t.maybe_answered { faint } else { strong })
        })
        .collect();

    let total = items.len();
    let more = |shown: usize| match total - shown {
        0 => String::new(),
        n => format!("  +{n}"),
    };
    let used = |shown: usize| {
        let names: usize = items[..shown].iter().map(|i| width(&i.0)).sum();
        HEAD.len() + names + 2 * (shown - 1) + more(shown).len()
    };
    let shown = (1..=total).rev().find(|n| used(*n) <= max).unwrap_or(0);

    let mut spans = vec![Span::styled(HEAD, strong)];
    if shown == 0 {
        let room = max.saturating_sub(HEAD.len() + more(1).len());
        // Less than this cannot show the slot key.
        if room >= 4 {
            spans.push(Span::styled(truncate(&items[0].0, room), items[0].1));
            spans.push(Span::styled(more(1), strong));
        } else {
            spans.push(Span::styled(format!("+{total}"), strong));
        }
    } else {
        for (i, (text, style)) in items.into_iter().take(shown).enumerate() {
            if i > 0 {
                spans.push(Span::styled("  ", loud));
            }
            spans.push(Span::styled(text, style));
        }
        spans.push(Span::styled(more(shown), strong));
    }
    fit_line(spans, max).style(loud)
}

// ---- tiles ----

fn draw_empty(f: &mut Frame, area: Rect, slot: usize, selected: bool) {
    let block = tile_block(area, format!("[{}]", SLOT_KEYS[slot]), dim(), selected);
    let inner = block.inner(area);
    f.render_widget(block, area);
    let hint = Span::styled("n: new session", dim());
    f.render_widget(fit_line(vec![hint], inner.width as usize), inner);
}

fn tile_block(area: Rect, title: String, border: Style, selected: bool) -> Block<'static> {
    let title = truncate(&title, area.width.saturating_sub(2) as usize);
    let style = if selected { border.add_modifier(Modifier::REVERSED | Modifier::BOLD) } else { border };
    Block::bordered().border_style(border).title(Line::from(Span::styled(title, style)))
}

fn draw_tile(f: &mut Frame, area: Rect, slot: usize, t: &TileView, selected: bool, now: u64) {
    let time = elapsed(t.since_ms, now);
    let waiting = t.status == Status::Waiting && !t.maybe_answered;
    let (border, status) = match t.status {
        Status::Waiting if t.maybe_answered => {
            (fg(Color::Yellow), vec![Span::styled(format!("ANSWERED?{time}"), fg(Color::Yellow))])
        }
        Status::Waiting => {
            let kind = match t.wait {
                Some(WaitKind::Permission) => "PERMISSION",
                Some(WaitKind::Question) => "QUESTION",
                Some(WaitKind::Skill) => "SKILL",
                Some(WaitKind::Elicitation | WaitKind::Input) | None => "INPUT",
            };
            let style = bold(Color::LightYellow);
            (style, vec![Span::styled(format!("WAIT: {kind}{time}"), style)])
        }
        Status::Busy => {
            (fg(Color::Reset), vec![Span::styled("● ", fg(Color::Green)), Span::raw(format!("BUSY{time}"))])
        }
        Status::Idle => (dim(), vec![Span::styled(format!("IDLE{time}"), dim())]),
        Status::Starting => (dim(), vec![Span::styled(format!("STARTING{time}"), dim())]),
        Status::Error => (fg(Color::Red), vec![Span::styled("ERROR", bold(Color::LightRed))]),
    };

    let title = clean(&format!("[{}] {} · {}", SLOT_KEYS[slot], t.profile, t.folder));
    let mut block = tile_block(area, title, border, selected);
    if waiting {
        block = block.border_type(BorderType::Thick);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let (cells, rows) = (inner.width as usize, inner.height as usize);
    let snippet = wrap(&t.snippet, cells, 2.min(rows.saturating_sub(1)));
    let snippet_style = match t.status {
        Status::Idle | Status::Starting => dim(),
        _ => Style::new(),
    };
    let badges = badges(t);
    let mut first = status;
    let own_row = rows > 1 + snippet.len();
    // With no row left for badges, put them after the status if they fit there.
    if !own_row && !badges.is_empty() {
        let used = spans_width(&first) + spans_width(&badges);
        if used < cells {
            first.push(Span::raw(" ".repeat(cells - used)));
            first.extend(badges.iter().cloned());
        }
    }
    let mut lines = vec![fit_line(first, cells)];
    lines.extend(snippet.into_iter().map(|s| Line::styled(s, snippet_style)));
    if own_row {
        lines.push(fit_line(badges, cells));
    }
    f.render_widget(Paragraph::new(lines), inner);
}

fn badges(t: &TileView) -> Vec<Span<'static>> {
    let mut parts = Vec::new();
    if let Some(mb) = t.ram_mb {
        parts.push(Span::styled(format!("{mb} MB"), fg(Color::Gray)));
    }
    if t.ram_warn {
        parts.push(Span::styled("⚠", bold(Color::LightRed)));
    }
    if t.reload {
        parts.push(Span::styled("↻ reload", fg(Color::Cyan)));
    }
    let mut out = Vec::new();
    for p in parts {
        if !out.is_empty() {
            out.push(Span::raw(" "));
        }
        out.push(p);
    }
    out
}

// ---- modals ----

/// Clears and frames a centred box over `grid`. Returns the text area.
fn open_modal(f: &mut Frame, grid: Rect, title: &str, text: (usize, usize)) -> Rect {
    let width = (text.0 + 4).min(grid.width as usize) as u16;
    let height = (text.1 + 2).min(grid.height as usize) as u16;
    let area = Rect { x: grid.x + (grid.width - width) / 2, y: grid.y + (grid.height - height) / 2, width, height };
    f.render_widget(Clear, area);
    // A wide character cut in half by the left edge would hide the border beside it.
    if area.x > 0 {
        for y in area.top()..area.bottom() {
            if let Some(cell) = f.buffer_mut().cell_mut((area.x - 1, y))
                && cell.symbol().width() > 1
            {
                cell.set_symbol(" ");
            }
        }
    }
    let title = truncate(&format!(" {} ", clean(title)), width.saturating_sub(2) as usize);
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .border_style(fg(Color::Cyan))
        .title(Line::from(Span::styled(title, bold(Color::Cyan))));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let pad = inner.width.min(1);
    Rect { x: inner.x + pad, width: inner.width.saturating_sub(2), ..inner }
}

fn draw_modal(f: &mut Frame, grid: Rect, modal: &Modal) {
    // Text cells available inside the border and padding.
    let cells = (grid.width as usize).saturating_sub(4).min(64);
    let rows = (grid.height as usize).saturating_sub(2);
    let (title, lines) = match modal {
        Modal::Confirm { title, body } => (title.as_str(), confirm_lines(body, cells, rows)),
        Modal::Spawn { .. } => ("New session", spawn_lines(modal, cells, rows)),
        Modal::Help => ("Help", help_lines(cells)),
    };
    let widest = match modal {
        Modal::Spawn { .. } => cells,
        _ => lines.iter().map(|l| spans_width(&l.spans)).max().unwrap_or(0),
    };
    let text_width = widest.max(width(title)).min(cells);
    let inner = open_modal(f, grid, title, (text_width, lines.len()));
    f.render_widget(Paragraph::new(lines), inner);
}

fn confirm_lines(body: &str, cells: usize, rows: usize) -> Vec<Line<'static>> {
    let body = wrap(body, cells, rows.saturating_sub(1));
    let blank = body.len() + 2 <= rows;
    let mut lines: Vec<Line> = body.into_iter().map(Line::from).collect();
    if blank {
        lines.push(Line::default());
    }
    lines.push(hint("y yes · n no", cells));
    lines
}

fn hint(text: &'static str, cells: usize) -> Line<'static> {
    fit_line(vec![Span::styled(text, bold(Color::Cyan))], cells)
}

fn help_lines(cells: usize) -> Vec<Line<'static>> {
    HELP.iter()
        .map(|(key, what)| {
            let key = Span::styled(format!("{key:<15}"), bold(Color::Cyan));
            fit_line(vec![key, Span::raw(*what)], cells)
        })
        .collect()
}

fn spawn_lines(modal: &Modal, cells: usize, rows: usize) -> Vec<Line<'static>> {
    let Modal::Spawn { profiles, selected, folder, editing_folder, error } = modal else {
        return Vec::new();
    };
    let red = bold(Color::LightRed);
    let error: Vec<Line> =
        error.iter().flat_map(|e| wrap(&format!("Error: {e}"), cells, 2)).map(|l| Line::styled(l, red)).collect();

    // The folder and the key hints always show; the list gives way first.
    let fixed = 2 + error.len();
    let roomy = rows >= fixed + profiles.len() + 3;
    let room = rows.saturating_sub(fixed + if roomy { 3 } else { 0 });
    let selected = (*selected).min(profiles.len().saturating_sub(1));
    let first = (selected + 1).saturating_sub(room);

    let label = |on: bool| if on { bold(Color::Cyan) } else { Style::new() };
    let mut lines = Vec::new();
    if roomy {
        lines.push(Line::styled("Profile", label(!editing_folder)));
    }
    for (i, p) in profiles.iter().enumerate().skip(first).take(room) {
        let (mark, style) = match (i == selected, editing_folder) {
            (true, false) => ("▶ ", Style::new().add_modifier(Modifier::REVERSED)),
            (true, true) => ("▶ ", Style::new().add_modifier(Modifier::BOLD)),
            _ => ("  ", Style::new()),
        };
        lines.push(fit_line(vec![Span::styled(format!("{mark}{}", clean(p)), style)], cells));
    }
    if roomy {
        lines.push(Line::default());
    }
    const FIELD: &str = "Folder: ";
    let field = tail(&clean(folder), cells.saturating_sub(FIELD.len() + 1));
    let mut spans = vec![Span::styled(FIELD, label(*editing_folder)), Span::raw(field)];
    if *editing_folder {
        spans.push(Span::raw("█"));
    }
    lines.push(fit_line(spans, cells));
    lines.extend(error);
    if roomy {
        lines.push(Line::default());
    }
    lines.push(hint("Tab switch · Enter start · Esc cancel", cells));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    const SIZES: [(u16, u16); 4] = [(120, 36), (160, 45), (100, 40), (80, 30)];
    const NOW: u64 = 1_000_000_000;

    fn tile(slot: usize, status: Status) -> TileView {
        TileView {
            slot,
            profile: "claude-work".into(),
            folder: "api".into(),
            status,
            wait: None,
            snippet: "cargo test --workspace".into(),
            since_ms: NOW - 14_000,
            ram_mb: Some(612),
            ram_warn: false,
            reload: false,
            maybe_answered: false,
        }
    }

    fn wait(slot: usize, kind: WaitKind, minutes: u64) -> TileView {
        TileView { wait: Some(kind), since_ms: NOW - minutes * 60_000, ..tile(slot, Status::Waiting) }
    }

    fn view(tiles: Vec<TileView>) -> GridView {
        let mut v = GridView { now_ms: NOW, total_ram_mb: Some(7578), ..Default::default() };
        for t in tiles {
            let slot = t.slot;
            v.tiles[slot] = Some(t);
        }
        v
    }

    /// Twelve full tiles and the status text each must show.
    fn full() -> (GridView, [&'static str; SLOTS]) {
        let mut tiles = vec![
            tile(0, Status::Busy),
            wait(1, WaitKind::Permission, 2),
            tile(2, Status::Idle),
            wait(3, WaitKind::Question, 5),
            tile(4, Status::Error),
            wait(5, WaitKind::Skill, 1),
            wait(6, WaitKind::Input, 180),
            tile(7, Status::Starting),
            wait(8, WaitKind::Elicitation, 3),
            wait(9, WaitKind::Permission, 9),
            tile(10, Status::Busy),
            tile(11, Status::Idle),
        ];
        tiles[2].since_ms = NOW - 3_600_000;
        tiles[9].maybe_answered = true;
        tiles[1].snippet = "Bash: git push origin feature/a-long-branch-name && gh pr create --fill --draft".into();
        tiles[1].ram_warn = true;
        tiles[1].reload = true;
        tiles[6].profile = "claude-personal".into();
        tiles[6].folder = "web".into();
        tiles[8].snippet = "日本語の長い説明文がここに入りますので折り返しと省略を確認します🚀🚀🚀".repeat(3);
        let labels = [
            "BUSY 14s",
            "WAIT: PERMISSION 2m",
            "IDLE 1h",
            "WAIT: QUESTION 5m",
            "ERROR",
            "WAIT: SKILL 1m",
            "WAIT: INPUT 3h",
            "STARTING 14s",
            "WAIT: INPUT 3m",
            "ANSWERED? 9m",
            "BUSY 14s",
            "IDLE 14s",
        ];
        (view(tiles), labels)
    }

    fn render(v: &GridView, w: u16, h: u16) -> Buffer {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, v)).unwrap();
        t.backend().buffer().clone()
    }

    /// Text of part of the screen, without the blank cell behind each wide character.
    fn text(b: &Buffer, r: Rect) -> String {
        let mut out = String::new();
        for y in r.top()..r.bottom() {
            let mut x = r.left();
            while x < r.right() {
                let s = b[(x, y)].symbol();
                out.push_str(s);
                x += (s.width() as u16).max(1);
            }
            out.push('\n');
        }
        out
    }

    fn squash(s: &str) -> String {
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn all(b: &Buffer) -> String {
        text(b, b.area)
    }

    fn assert_frame(b: &Buffer, r: Rect) {
        if r.width < 2 || r.height < 2 {
            return;
        }
        let (right, bottom) = (r.right() - 1, r.bottom() - 1);
        for (x, y, ok) in [(r.x, r.y, "┌┏╔"), (right, r.y, "┐┓╗"), (r.x, bottom, "└┗╚"), (right, bottom, "┘┛╝")]
        {
            assert!(ok.contains(b[(x, y)].symbol()), "corner {x},{y} of {r:?}");
        }
        for y in r.y + 1..bottom {
            for x in [r.x, right] {
                assert!("│┃║".contains(b[(x, y)].symbol()), "side {x},{y} of {r:?}");
            }
            // A wide character here would be drawn over the border.
            assert!(b[(right - 1, y)].symbol().width() < 2, "wide at {y} of {r:?}");
        }
        for x in r.x + 1..right {
            assert!("─━═".contains(b[(x, bottom)].symbol()), "bottom {x} of {r:?}");
        }
    }

    fn modals() -> Vec<Option<Modal>> {
        let spawn = |editing_folder, error: Option<&str>| Modal::Spawn {
            profiles: vec!["claude-work".into(), "claude-personal".into(), "日本語".into()],
            selected: 1,
            folder: r"C:\code\日本語\a-rather-long-folder-name\that\goes\on\and\on\until\api".into(),
            editing_folder,
            error: error.map(Into::into),
        };
        vec![
            None,
            Some(Modal::Help),
            Some(Modal::Confirm {
                title: "Close session?".into(),
                body: "claude-work · api is still busy.\n\n日本語の説明 and more words. ".repeat(4),
            }),
            Some(spawn(true, Some("that folder does not exist"))),
            Some(spawn(false, None)),
        ]
    }

    #[test]
    fn layout_is_exact_at_every_size() {
        for origin in [(0, 0), (3, 5)] {
            for w in 0..=250 {
                for h in 0..=80 {
                    let area = Rect::new(origin.0, origin.1, w, h);
                    let l = layout(area);
                    let want = if w >= 120 {
                        (4, 3)
                    } else if w >= 84 {
                        (3, 4)
                    } else {
                        (2, 6)
                    };
                    assert_eq!((l.cols, l.rows), want);
                    let mut parts = vec![l.top, l.strip, l.footer];
                    parts.extend(l.tiles);
                    let mut cells = 0;
                    for (i, a) in parts.iter().enumerate() {
                        cells += a.area();
                        assert!(a.x >= area.x && a.right() <= area.right(), "{area:?} {a:?}");
                        assert!(a.y >= area.y && a.bottom() <= area.bottom(), "{area:?} {a:?}");
                        for b in &parts[i + 1..] {
                            assert!(!a.intersects(*b) || a.is_empty() || b.is_empty());
                        }
                    }
                    // In bounds, no overlap and the full cell count: the area is covered exactly.
                    assert_eq!(cells, area.area(), "{area:?}");
                    let sizes = |f: fn(&Rect) -> u16| {
                        let v: Vec<u16> = l.tiles.iter().map(f).collect();
                        v.iter().max().unwrap() - v.iter().min().unwrap()
                    };
                    assert!(sizes(|r| r.width) <= 1 && sizes(|r| r.height) <= 1);
                }
            }
        }
    }

    #[test]
    fn slots_run_left_to_right_then_down() {
        for (w, h) in SIZES {
            let l = layout(Rect::new(0, 0, w, h));
            for i in 1..SLOTS {
                let (a, b) = (l.tiles[i - 1], l.tiles[i]);
                if i % l.cols as usize == 0 {
                    assert_eq!((b.x, b.y), (0, a.bottom()));
                } else {
                    assert_eq!((b.x, b.y), (a.right(), a.y));
                }
            }
        }
    }

    #[test]
    fn hit_test_matches_layout() {
        for (w, h) in SIZES.into_iter().chain([(0, 0), (1, 1), (7, 9), (84, 24)]) {
            let area = Rect::new(0, 0, w, h);
            let l = layout(area);
            for y in 0..h + 2 {
                for x in 0..w + 2 {
                    let want = (0..SLOTS).find(|i| {
                        let r = l.tiles[*i];
                        x >= r.x && x < r.right() && y >= r.y && y < r.bottom()
                    });
                    assert_eq!(hit_test(area, x, y), want);
                }
            }
        }
    }

    #[test]
    fn twelve_tiles_fit_and_show_key_and_status() {
        let (v, labels) = full();
        for (w, h) in SIZES {
            let b = render(&v, w, h);
            for (i, r) in layout(b.area).tiles.iter().enumerate() {
                assert_frame(&b, *r);
                let t = text(&b, *r);
                assert!(t.contains(&format!("[{}] claude-", SLOT_KEYS[i])), "{w}x{h}\n{t}");
                assert!(t.contains(labels[i]), "{w}x{h}\n{t}");
                let snippet = match i {
                    1 => "Bash: git push",
                    8 => "日本語",
                    _ => "cargo test",
                };
                assert!(t.contains(snippet), "{w}x{h}\n{t}");
            }
            let t = text(&b, layout(b.area).tiles[1]);
            assert!(t.contains("612 MB ⚠ ↻ reload"), "{w}x{h}\n{t}");
            assert!(all(&b).contains(FOOTER), "{w}x{h}");
        }
    }

    #[test]
    fn print_120x36() {
        let (v, _) = full();
        println!("{}", all(&render(&v, 120, 36)));
    }

    #[test]
    fn no_panic_and_frames_hold_at_any_size() {
        let (mut v, _) = full();
        for t in v.tiles.iter_mut().flatten() {
            t.folder = "日本語プロジェクト".into();
            t.snippet = "日本語の長い説明 with words 🚀 and ".repeat(9);
        }
        v.tiles[7] = None;
        let widths: Vec<u16> = (0..=14).chain([21, 40, 57, 83, 84, 101, 119, 120, 163, 250]).collect();
        let heights: Vec<u16> = (0..=12).chain([15, 20, 24, 30, 37, 80]).collect();
        for modal in modals() {
            v.modal = modal;
            for &w in &widths {
                for &h in &heights {
                    let b = render(&v, w, h);
                    if v.modal.is_none() {
                        layout(b.area).tiles.iter().for_each(|r| assert_frame(&b, *r));
                    } else if let Some(r) = modal_area(&b) {
                        assert_frame(&b, r);
                        // The cell before the border must not hold a wide character.
                        for y in r.top()..r.bottom() {
                            assert!(r.x == 0 || b[(r.x - 1, y)].symbol().width() < 2);
                        }
                    }
                }
            }
        }
    }

    /// The double-lined box, which only modals use.
    fn modal_area(b: &Buffer) -> Option<Rect> {
        let find = |c: &str| {
            let i = b.content.iter().position(|cell| cell.symbol() == c)?;
            Some(b.pos_of(i))
        };
        let (a, z) = (find("╔")?, find("╝")?);
        Some(Rect::new(a.0, a.1, z.0 - a.0 + 1, z.1 - a.1 + 1))
    }

    #[test]
    fn strip_orders_oldest_first_and_answered_last() {
        let (v, _) = full();
        let b = render(&v, 160, 45);
        let line = text(&b, layout(b.area).strip);
        assert_eq!(
            line.trim_end(),
            "WAITING: [7] personal/web  [4] work/api  [9] work/api  [2] work/api  [6] work/api  [0] work/api?"
        );
        let y = layout(b.area).strip.y;
        let x = line.find("[0]").unwrap() as u16;
        assert!(b[(x, y)].modifier.contains(Modifier::DIM));
        assert!(!b[(9, y)].modifier.contains(Modifier::DIM));
        assert_eq!(b[(159, y)].bg, Color::LightYellow);
    }

    #[test]
    fn strip_truncates_with_a_count() {
        let (v, _) = full();
        let at = |max: usize| {
            let l = strip_line(&v, max);
            let s: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
            assert!(width(&s) <= max, "{max}: {s}");
            s
        };
        assert_eq!(at(60), "WAITING: [7] personal/web  [4] work/api  [9] work/api  +3");
        assert_eq!(at(24), "WAITING: [7] person…  +5");
        assert_eq!(at(12), "WAITING: +6");
        (0..=130).for_each(|w| {
            at(w);
        });
    }

    #[test]
    fn strip_is_quiet_when_nothing_waits() {
        let b = render(&view(vec![tile(0, Status::Busy)]), 120, 36);
        assert!(all(&b).contains("no session is waiting"));
        assert_eq!(b[(0, 1)].bg, Color::Reset);
    }

    #[test]
    fn top_shows_counts_and_ram() {
        let (v, _) = full();
        let b = render(&v, 120, 36);
        let line = text(&b, layout(b.area).top);
        assert!(line.starts_with("clgrid  6 waiting · 2 busy · 2 idle · 1 starting · 1 error"));
        assert!(line.trim_end_matches('\n').ends_with("RAM 7.4 GB"));
    }

    #[test]
    fn styles_tell_states_apart() {
        let (mut v, _) = full();
        v.selected = 1;
        let b = render(&v, 120, 36);
        let t = layout(b.area).tiles;
        let corner = |i: usize| &b[(t[i].x, t[i].y)];
        assert_eq!((corner(1).symbol(), corner(1).fg), ("┏", Color::LightYellow));
        assert_eq!((corner(9).symbol(), corner(9).fg), ("┌", Color::Yellow));
        assert_eq!(corner(4).fg, Color::Red);
        assert_eq!(corner(2).fg, Color::DarkGray);
        let dot = &b[(t[0].x + 1, t[0].y + 1)];
        assert_eq!((dot.symbol(), dot.fg), ("●", Color::Green));
        assert!(b[(t[1].x + 1, t[1].y + 1)].modifier.contains(Modifier::BOLD));
        let title = |i: usize| &b[(t[i].x + 1, t[i].y)];
        assert!(title(1).modifier.contains(Modifier::REVERSED));
        assert_eq!(title(1).fg, Color::LightYellow);
        assert!(!title(0).modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn empty_slot_and_message() {
        let mut v = view(vec![]);
        v.message = Some("session 3 closed".into());
        let b = render(&v, 80, 30);
        for (i, r) in layout(b.area).tiles.iter().enumerate() {
            let t = text(&b, *r);
            assert!(t.contains(&format!("[{}]", SLOT_KEYS[i])) && t.contains("n: new session"));
        }
        let footer = text(&b, layout(b.area).footer);
        assert_eq!(footer.trim_end(), "session 3 closed");
    }

    #[test]
    fn modals_show_their_content() {
        let (mut v, _) = full();
        for (w, h) in SIZES {
            let mut show = |m: &Option<Modal>| {
                v.modal = m.clone();
                let b = render(&v, w, h);
                squash(&text(&b, modal_area(&b).unwrap()))
            };
            let m = modals();
            let help = show(&m[1]);
            for (key, what) in HELP {
                assert!(help.contains(&squash(key)) && help.contains(what), "{help}");
            }
            let confirm = show(&m[2]);
            assert!(confirm.contains("Close session?") && confirm.contains("y yes · n no"));
            let spawn = show(&m[3]);
            for part in [
                "▶ claude-personal",
                "claude-work",
                r"\until\api█",
                "Error: that folder does not exist",
                "Tab switch · Enter start · Esc cancel",
            ] {
                assert!(spawn.contains(part), "{part}: {spawn}");
            }
            assert!(!show(&m[4]).contains('█'));
        }
    }

    #[test]
    fn short_spawn_keeps_selection_folder_and_hint() {
        let modal = Modal::Spawn {
            profiles: (0..9).map(|i| format!("claude-p{i}")).collect(),
            selected: 7,
            folder: "api".into(),
            editing_folder: true,
            error: None,
        };
        let lines = spawn_lines(&modal, 40, 5);
        let s: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        assert_eq!(s.len(), 5);
        assert_eq!(s[2], "▶ claude-p7");
        assert_eq!(s[3], "Folder: api█");
        assert!(s[4].starts_with("Tab switch"));
    }

    #[test]
    fn text_helpers() {
        assert_eq!(truncate("日本語", 6), "日本語");
        assert_eq!(truncate("日本語", 5), "日本…");
        assert_eq!(truncate("日本語", 4), "日…");
        assert_eq!(truncate("abc", 0), "");
        assert_eq!(tail("abcdef", 4), "…def");
        assert_eq!(tail("日本語", 4), "…語");
        assert_eq!(wrap("one two three four", 9, 2), ["one two", "three…"]);
        assert_eq!(wrap("日本語", 1, 2), ["…"]);
        assert_eq!(wrap("a\n\nb", 5, 9), ["a", "", "b"]);
        assert_eq!(wrap("cd C:/very/long/path", 10, 2), ["cd C:/very", "/long/path"]);
        assert_eq!(elapsed(0, NOW), "");
        assert_eq!(elapsed(NOW + 5, NOW), " 0s");
        assert_eq!(elapsed(NOW - 2 * 86_400_000, NOW), " 2d");
    }
}
