use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
};

use crate::{
    app::{App, Pane},
    model::{Session, Status, View},
    theme::{self, Palette},
};

const EQ_IDLE: [char; 6] = ['▂', '▄', '▆', '█', '▅', '▃'];
const EQ_WAVE: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

pub(super) fn draw_header(frame: &mut Frame, area: Rect, app: &App) {
    if area.is_empty() {
        return;
    }
    let p = theme::palette();
    fill(frame, area, p.bg);
    let session = app.shown();
    let running = any_running(app);
    let mut spans = vec![
        Span::styled(" ", Style::new().bg(p.bg)),
        Span::styled(
            equalizer(app.tick, running),
            Style::new()
                .fg(if running { p.running } else { p.muted })
                .bg(p.bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" ", Style::new().bg(p.bg)),
        Span::styled(
            "concerto",
            Style::new()
                .fg(p.accent)
                .bg(p.bg)
                .add_modifier(Modifier::BOLD),
        ),
    ];
    if area.width >= 22 {
        spans.push(Span::styled("  ", Style::new().bg(p.bg)));
        spans.push(mode_chip(app, p));
    }
    if area.width >= 36 {
        spans.push(Span::styled("  ", Style::new().bg(p.bg)));
        spans.push(position_chip(app, p));
    }
    if area.width >= 56 {
        spans.push(Span::styled("  ", Style::new().bg(p.bg)));
        spans.push(Span::styled(
            session.project.as_str(),
            Style::new()
                .fg(p.text)
                .bg(p.bg)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::styled(" / ", Style::new().fg(p.muted).bg(p.bg)));
        spans.push(Span::styled(
            session.title.as_str(),
            Style::new().fg(p.text).bg(p.bg),
        ));
    }
    let status = status_label(session.status, p);
    let status_w = if area.width >= 40 {
        status.width() as u16 + 1
    } else {
        0
    };
    let name_w = area.width.saturating_sub(status_w);
    frame.render_widget(
        Paragraph::new(Line::from(clip_spans(spans, name_w as usize)))
            .style(Style::new().bg(p.bg).fg(p.text)),
        Rect::new(area.x, area.y, name_w, 1),
    );
    if status_w > 0 {
        frame.render_widget(
            Paragraph::new(Line::from(status).right_aligned()).style(Style::new().bg(p.bg)),
            Rect::new(area.x + name_w, area.y, status_w, 1),
        );
    }
}

pub(super) fn draw_footer(frame: &mut Frame, area: Rect, app: &App) {
    if area.is_empty() {
        return;
    }
    let p = theme::palette();
    fill(frame, area, p.panel);
    let (mode, badge_bg) = mode_badge(app, p);
    let badge = format!(" {mode} ");
    let badge_w = (badge.len() as u16).min(area.width);
    frame.render_widget(
        Paragraph::new(badge).style(chip_style(badge_bg, p)),
        Rect::new(area.x, area.y, badge_w, 1),
    );
    if badge_w >= area.width {
        return;
    }
    let rest = Rect::new(area.x + badge_w, area.y, area.width - badge_w, 1);
    if !app.notice.is_empty() {
        let color = if app.notice.starts_with("ERROR") {
            p.error
        } else {
            p.waiting
        };
        let text = format!(" {}", app.notice);
        frame.render_widget(
            Paragraph::new(ellipsize(&text, rest.width as usize)).style(
                Style::new()
                    .fg(readable(color, p.panel, p))
                    .bg(p.panel)
                    .add_modifier(Modifier::BOLD),
            ),
            rest,
        );
        return;
    }
    let mut segs = footer_segments(app, p);
    let min_hints = 12.min(rest.width);
    while !segs.is_empty() && segs_width(&segs) + min_hints > rest.width {
        let drop = segs
            .iter()
            .enumerate()
            .min_by_key(|(_, seg)| seg.rank)
            .map(|(i, _)| i)
            .unwrap();
        segs.remove(drop);
    }
    let metrics_w = segs_width(&segs);
    let hints_w = rest.width.saturating_sub(metrics_w);
    if hints_w > 0 {
        frame.render_widget(
            Paragraph::new(hint_line(app, hints_w as usize, p)).style(Style::new().bg(p.panel)),
            Rect::new(rest.x, rest.y, hints_w, 1),
        );
    }
    let mut x = rest.x + hints_w;
    for seg in segs {
        let w = seg.text.chars().count() as u16;
        if w == 0 || x >= area.right() {
            break;
        }
        let w = w.min(area.right() - x);
        frame.render_widget(
            Paragraph::new(seg.text).style(chip_style(seg.fill, p)),
            Rect::new(x, area.y, w, 1),
        );
        x += w;
    }
}

pub(super) fn draw_sessions(frame: &mut Frame, area: Rect, app: &App) {
    if area.is_empty() {
        return;
    }
    let p = theme::palette();
    let inner = paint_panel(frame, area, true, p);
    if inner.is_empty() {
        return;
    }
    let focused = app.focus == Pane::Sessions;
    let shown = app.preview.unwrap_or(app.active);
    let compact = inner.height < 7;
    let text_w = inner.width.saturating_sub(2) as usize;
    let cards = app.sessions.len();
    let card_rows = if compact { 1 } else { 2 };
    let spaced =
        !compact && usize::from(inner.height) >= 1 + cards * card_rows + cards.saturating_sub(1);
    let mut rows = Vec::new();
    rows.push(Row::heading(
        format!("Sessions  {}", app.sessions.len()),
        focused,
    ));
    let mut selected = 0;
    for (i, session) in app.sessions.iter().enumerate() {
        if i > 0 && spaced {
            rows.push(Row::plain(Line::default()));
        }
        let previewed = i == shown;
        if previewed {
            selected = rows.len();
        }
        let committed = i == app.active;
        let label = if app.live {
            session.title.as_str()
        } else {
            session.project.as_str()
        };
        rows.push(Row::item(
            session_title(i, session.status, label, text_w, p),
            previewed,
            committed && !previewed,
        ));
        if !compact {
            rows.push(Row::item(
                session_subtitle(app, i, session, text_w, p),
                previewed,
                committed && !previewed,
            ));
        }
    }
    paint_rows(
        frame,
        inner,
        &rows,
        selected,
        focused,
        app.preview.is_some_and(|i| i != app.active),
        p,
    );
}

pub(super) fn draw_details(frame: &mut Frame, area: Rect, app: &App) {
    if area.is_empty() {
        return;
    }
    let p = theme::palette();
    let inner = paint_panel(frame, area, false, p);
    if inner.is_empty() {
        return;
    }
    let session = app.shown();
    let focused = app.focus == Pane::Details;
    let n = session.agents.len();
    let text_w = inner.width.saturating_sub(2) as usize;
    let mut rows = Vec::new();
    if app.live {
        rows.push(Row::heading("Session".into(), false));
        match app.slot() {
            Some(slot) => {
                let id = slot
                    .session_id
                    .as_deref()
                    .map(crate::workspace::abbreviate_id)
                    .unwrap_or_else(|| "pending".into());
                rows.push(Row::plain(meta_line("id", &id, text_w, p)));
                let label = if slot.branch.is_some() { "br" } else { "wt" };
                rows.push(Row::plain(meta_line(
                    label,
                    &crate::workspace::slot_ref(slot),
                    text_w,
                    p,
                )));
            }
            None => rows.push(Row::plain(Line::from(Span::styled(
                ellipsize("No live session metadata", text_w),
                Style::new().fg(p.muted),
            )))),
        }
        rows.push(Row::plain(Line::default()));
    }
    let live_rows = rows.len();
    rows.push(Row::heading(
        format!("Agents  {n}"),
        focused && session.selected < n,
    ));
    for (i, agent) in session.agents.iter().enumerate() {
        let selected = focused && session.selected == i;
        rows.push(Row::item(
            detail_line(selected, Some(agent.status), &agent.name, text_w, p),
            session.selected == i,
            false,
        ));
    }
    rows.push(Row::plain(Line::default()));
    rows.push(Row::heading(
        format!("Changes  {}", session.files.len()),
        focused && session.selected >= n,
    ));
    for (i, file) in session.files.iter().enumerate() {
        let selected = focused && session.selected == n + i;
        rows.push(Row::item(
            detail_line(selected, None, &file.name, text_w, p),
            session.selected == n + i,
            false,
        ));
    }
    let selected = live_rows + session.selected + if session.selected < n { 1 } else { 3 };
    paint_rows(frame, inner, &rows, selected, focused, false, p);
}

fn any_running(app: &App) -> bool {
    app.sessions.iter().any(|session| {
        session.status == Status::Running
            || session
                .agents
                .iter()
                .any(|agent| agent.status == Status::Running)
    })
}

fn equalizer(tick: u64, running: bool) -> String {
    if !running {
        return EQ_IDLE.iter().collect();
    }
    (0..6)
        .map(|i| {
            let phase = tick.wrapping_add((i as u64).wrapping_mul(2)) as usize;
            EQ_WAVE[phase % EQ_WAVE.len()]
        })
        .collect()
}

fn mode_chip(app: &App, p: Palette) -> Span<'static> {
    let (label, color) = if app.live {
        ("live", p.running)
    } else {
        ("demo", p.waiting)
    };
    let mut style = Style::new()
        .fg(readable(color, p.bg, p))
        .bg(p.bg)
        .add_modifier(Modifier::BOLD);
    if theme::inverse_mode_labels() {
        style = Style::new()
            .fg(p.text)
            .bg(p.bg)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED);
    }
    Span::styled(label, style)
}

fn position_chip(app: &App, p: Palette) -> Span<'static> {
    match app.preview {
        Some(i) if i != app.active => Span::styled(
            format!("Preview {}", i + 1),
            Style::new()
                .fg(readable(p.waiting, p.bg, p))
                .bg(p.bg)
                .add_modifier(Modifier::BOLD),
        ),
        _ => Span::styled(
            format!("Active {}", app.active + 1),
            Style::new().fg(readable(p.muted, p.bg, p)).bg(p.bg),
        ),
    }
}

fn status_label(status: Status, p: Palette) -> Span<'static> {
    match status {
        Status::Running => Span::styled(
            "● Running ",
            Style::new().fg(readable(p.running, p.bg, p)).bg(p.bg),
        ),
        Status::Waiting => Span::styled(
            "◐ Waiting ",
            Style::new().fg(readable(p.waiting, p.bg, p)).bg(p.bg),
        ),
        Status::Done => Span::styled(
            "✓ Done ",
            Style::new().fg(readable(p.muted, p.bg, p)).bg(p.bg),
        ),
    }
}

fn mode_badge(app: &App, p: Palette) -> (&'static str, Color) {
    if app.help {
        ("HELP", p.claude)
    } else if app.insert {
        ("INSERT", p.you)
    } else if app.preview.is_some() {
        ("PREVIEW", p.waiting)
    } else {
        match app.shown().view {
            View::Agent(_) => ("AGENT", p.accent),
            View::Diff(_) => ("DIFF", p.accent),
            View::Chat => ("NORMAL", p.accent),
        }
    }
}

fn footer_hints(app: &App) -> &'static str {
    match (app.focus, app.shown().view) {
        _ if app.help => "Esc close help",
        _ if app.insert => "Enter send  Esc keep draft",
        (Pane::Sessions, _) if app.live => {
            "j/k preview  Enter switch  Esc cancel  n new  1-9 switch  ? help  q quit"
        }
        (Pane::Sessions, _) => "j/k preview  Enter switch  Esc cancel  1-9 switch  ? help  q quit",
        (Pane::Details, _) if app.live => "j/k select  Esc back  ? help  q quit",
        (Pane::Details, _) if app.shown().selected < app.shown().agents.len() => {
            "j/k select  Enter open  Esc back  ? help  q quit"
        }
        (Pane::Details, _) => "j/k select  Enter open  Esc back  e nvim  ? help  q quit",
        (_, View::Agent(_)) => "Esc back  j/k scroll  a details  ? help  q quit",
        (_, View::Diff(_)) => "Esc back  j/k scroll  e nvim  a details  ? help  q quit",
        (_, View::Chat) if app.live => {
            "i compose  n new  Ctrl-X cancel  s sessions  a details  ? help  j/k scroll  q quit"
        }
        (_, View::Chat) => {
            "i compose  s sessions  a details  ? help  d diff  j/k scroll  [/] panes  q quit"
        }
    }
}

fn hint_line(app: &App, width: usize, p: Palette) -> Line<'static> {
    let mut line = Line::from(Span::styled(" ", Style::new().bg(p.panel)));
    for hint in footer_hints(app).split("  ") {
        let extra = hint.len() + 2;
        if line.width() + extra > width {
            break;
        }
        let (key, label) = hint.split_once(' ').unwrap_or((hint, ""));
        line.push_span(Span::styled(
            key.to_owned(),
            Style::new()
                .fg(readable(p.accent, p.panel, p))
                .bg(p.panel)
                .add_modifier(Modifier::BOLD),
        ));
        line.push_span(Span::styled(
            format!(" {label}  "),
            Style::new().fg(readable(p.muted, p.panel, p)).bg(p.panel),
        ));
    }
    line
}

struct Segment {
    text: String,
    fill: Color,
    rank: u8,
}

fn footer_segments(app: &App, p: Palette) -> Vec<Segment> {
    let session = app.shown();
    let running = app
        .sessions
        .iter()
        .filter(|s| s.status == Status::Running)
        .count();
    let mut segs = Vec::new();
    if app.live
        && let Some(slot) = app.slot()
    {
        let branch = slot
            .branch
            .clone()
            .unwrap_or_else(|| crate::workspace::slot_ref(slot));
        if !branch.is_empty() {
            segs.push(Segment {
                text: format!(" {branch} "),
                fill: p.you,
                rank: 3,
            });
        }
    }
    if running > 0 {
        segs.push(Segment {
            text: format!(" {} ", count_label(running, "running", "running")),
            fill: p.running,
            rank: 4,
        });
    } else {
        segs.push(Segment {
            text: format!(
                " {} ",
                count_label(app.sessions.len(), "session", "sessions")
            ),
            fill: p.selected,
            rank: 4,
        });
    }
    segs.push(Segment {
        text: format!(" {} ", count_label(session.agents.len(), "agent", "agents")),
        fill: p.claude,
        rank: 2,
    });
    segs.push(Segment {
        text: format!(" {} ", count_label(session.files.len(), "file", "files")),
        fill: p.waiting,
        rank: 1,
    });
    segs
}

fn count_label(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

fn segs_width(segs: &[Segment]) -> u16 {
    segs.iter().map(|s| s.text.chars().count() as u16).sum()
}

fn chip_style(fill: Color, p: Palette) -> Style {
    if theme::inverse_mode_labels() {
        Style::new()
            .fg(p.text)
            .bg(p.panel)
            .add_modifier(Modifier::BOLD | Modifier::REVERSED)
    } else {
        Style::new()
            .fg(on_fill(fill, p))
            .bg(fill)
            .add_modifier(Modifier::BOLD)
    }
}

fn on_fill(fill: Color, p: Palette) -> Color {
    if fill == p.selected || fill == p.panel || fill == p.bg || fill == p.rule || fill == p.muted {
        readable(p.text, fill, p)
    } else {
        readable(p.bg, fill, p)
    }
}

fn readable(fg: Color, bg: Color, p: Palette) -> Color {
    if fg == bg { p.text } else { fg }
}

fn paint_panel(frame: &mut Frame, area: Rect, rule_right: bool, p: Palette) -> Rect {
    fill(frame, area, p.panel);
    if area.width < 2 {
        return area;
    }
    let rule_x = if rule_right {
        area.x + area.width - 1
    } else {
        area.x
    };
    for y in area.y..area.y + area.height {
        frame
            .buffer_mut()
            .set_string(rule_x, y, "│", Style::new().fg(p.rule).bg(p.panel));
    }
    if rule_right {
        Rect::new(area.x, area.y, area.width - 1, area.height)
    } else {
        Rect::new(area.x + 1, area.y, area.width - 1, area.height)
    }
}

fn paint_rows(
    frame: &mut Frame,
    area: Rect,
    rows: &[Row],
    selected: usize,
    focused: bool,
    previewing: bool,
    p: Palette,
) {
    let height = usize::from(area.height);
    if height == 0 || rows.is_empty() {
        return;
    }
    let start = selected
        .saturating_sub(height / 2)
        .min(rows.len().saturating_sub(height));
    for (offset, row) in rows.iter().skip(start).take(height).enumerate() {
        let y = area.y + offset as u16;
        let bg = row_bg(row, p);
        let stripe = row_stripe(row, focused, previewing, p);
        fill(frame, Rect::new(area.x, y, area.width, 1), bg);
        if area.width > 0 {
            frame.buffer_mut().set_string(
                area.x,
                y,
                stripe.0,
                Style::new().fg(readable(stripe.1, bg, p)).bg(bg),
            );
        }
        if area.width > 2 {
            let line = row.line.clone().style(Style::new().bg(bg).fg(p.text));
            frame.render_widget(
                Paragraph::new(line),
                Rect::new(area.x + 1, y, area.width - 2, 1),
            );
        }
    }
}

fn row_bg(row: &Row, p: Palette) -> Color {
    if row.shown { p.selected } else { p.panel }
}

fn row_stripe(row: &Row, focused: bool, previewing: bool, p: Palette) -> (&'static str, Color) {
    if row.shown {
        let color = if previewing {
            p.waiting
        } else if focused {
            p.accent
        } else {
            p.muted
        };
        ("▌", color)
    } else if row.committed {
        ("▎", p.accent)
    } else {
        (" ", p.panel)
    }
}

fn session_title(
    index: usize,
    status: Status,
    label: &str,
    width: usize,
    p: Palette,
) -> Line<'static> {
    let prefix = format!("{:>2} ", index + 1);
    let mut spans = vec![
        Span::styled(prefix.clone(), Style::new().fg(p.muted)),
        status_icon(status, p),
        Span::raw(" "),
    ];
    let used = prefix.len() + 2;
    if width > used {
        spans.push(Span::styled(
            ellipsize(label, width - used),
            Style::new().fg(p.text).add_modifier(Modifier::BOLD),
        ));
    }
    Line::from(spans)
}

fn session_subtitle(
    app: &App,
    index: usize,
    session: &Session,
    width: usize,
    p: Palette,
) -> Line<'static> {
    let text = if app.live {
        let ident = app
            .slots
            .get(index)
            .map(crate::workspace::slot_ref)
            .unwrap_or_else(|| session.project.clone());
        format!("{}  {}", session.project, ident)
    } else {
        session.title.clone()
    };
    let pad = 5.min(width);
    Line::from(vec![
        Span::raw(" ".repeat(pad)),
        Span::styled(
            ellipsize(&text, width.saturating_sub(pad)),
            Style::new().fg(p.muted),
        ),
    ])
}

fn detail_line(
    selected: bool,
    status: Option<Status>,
    name: &str,
    width: usize,
    p: Palette,
) -> Line<'static> {
    let mut spans = vec![if selected {
        Span::styled("› ", Style::new().fg(p.accent).add_modifier(Modifier::BOLD))
    } else {
        Span::raw("  ")
    }];
    let mut used = 2;
    if let Some(status) = status {
        spans.push(status_icon(status, p));
        spans.push(Span::raw(" "));
        used += 2;
    }
    spans.push(Span::styled(
        ellipsize(name, width.saturating_sub(used)),
        Style::new().fg(if selected { p.accent } else { p.text }),
    ));
    Line::from(spans)
}

fn meta_line(label: &str, value: &str, width: usize, p: Palette) -> Line<'static> {
    let prefix = format!("{label} ");
    Line::from(vec![
        Span::styled(prefix.clone(), Style::new().fg(p.muted)),
        Span::styled(
            ellipsize(value, width.saturating_sub(prefix.len())),
            Style::new().fg(p.text),
        ),
    ])
}

fn status_icon(status: Status, p: Palette) -> Span<'static> {
    match status {
        Status::Running => Span::styled("●", Style::new().fg(p.running)),
        Status::Waiting => Span::styled("◐", Style::new().fg(p.waiting)),
        Status::Done => Span::styled("✓", Style::new().fg(p.muted)),
    }
}

fn fill(frame: &mut Frame, area: Rect, bg: Color) {
    if !area.is_empty() {
        frame.render_widget(Block::new().style(Style::new().bg(bg)), area);
    }
}

fn clip_spans<'a>(spans: Vec<Span<'a>>, width: usize) -> Vec<Span<'a>> {
    let mut out = Vec::new();
    let mut used = 0;
    for span in spans {
        let w = span.width();
        if used + w <= width {
            used += w;
            out.push(span);
            continue;
        }
        let remain = width.saturating_sub(used);
        if remain > 0 {
            out.push(Span::styled(
                ellipsize(span.content.as_ref(), remain),
                span.style,
            ));
        }
        break;
    }
    out
}

fn ellipsize(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if display_width(text) <= width {
        return text.to_owned();
    }
    if width == 1 {
        return "…".into();
    }
    let mut out = clip_str(text, width - 1);
    out.push('…');
    out
}

fn clip_str(text: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = Span::raw(c.to_string()).width();
        if used + w > width {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

fn display_width(text: &str) -> usize {
    Span::raw(text).width()
}

#[derive(Clone)]
struct Row {
    line: Line<'static>,
    shown: bool,
    committed: bool,
}

impl Row {
    fn heading(title: String, focused: bool) -> Self {
        let p = theme::palette();
        let color = if focused { p.accent } else { p.muted };
        Self {
            line: Line::from(Span::styled(
                title,
                Style::new()
                    .fg(readable(color, p.panel, p))
                    .add_modifier(Modifier::BOLD),
            )),
            shown: false,
            committed: false,
        }
    }

    fn item(line: Line<'static>, shown: bool, committed: bool) -> Self {
        Self {
            line,
            shown,
            committed,
        }
    }

    fn plain(line: Line<'static>) -> Self {
        Self {
            line,
            shown: false,
            committed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};

    fn demo_app() -> App {
        let root = tempfile::tempdir().unwrap();
        App::new(crate::demo::sessions(root.path()).unwrap())
    }

    fn idle(app: &mut App) {
        for session in &mut app.sessions {
            session.status = Status::Done;
            for agent in &mut session.agents {
                agent.status = Status::Done;
            }
        }
    }

    fn render_header(app: &App, width: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|frame| draw_header(frame, frame.area(), app))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn render_footer(app: &App, width: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).unwrap();
        terminal
            .draw(|frame| draw_footer(frame, frame.area(), app))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn render_sessions(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw_sessions(frame, frame.area(), app))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn render_details(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| draw_details(frame, frame.area(), app))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn text(buffer: &Buffer) -> String {
        buffer.content.iter().map(|cell| cell.symbol()).collect()
    }

    fn row_text(buffer: &Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    fn eq_glyphs(buffer: &Buffer) -> String {
        (1..7).map(|x| buffer[(x, 0)].symbol()).collect()
    }

    #[test]
    fn equalizer_animates_only_while_any_session_runs() {
        let mut app = demo_app();
        app.tick = 0;
        let a = eq_glyphs(&render_header(&app, 80));
        app.tick = 3;
        let b = eq_glyphs(&render_header(&app, 80));
        assert_ne!(a, b, "running sessions should move the equalizer");
        idle(&mut app);
        app.tick = 0;
        let idle_a = eq_glyphs(&render_header(&app, 80));
        app.tick = 9;
        let idle_b = eq_glyphs(&render_header(&app, 80));
        assert_eq!(idle_a, "▂▄▆█▅▃");
        assert_eq!(idle_a, idle_b);
        app.sessions[2].status = Status::Running;
        app.tick = 0;
        let bg_a = eq_glyphs(&render_header(&app, 80));
        app.tick = 2;
        let bg_b = eq_glyphs(&render_header(&app, 80));
        assert_ne!(bg_a, bg_b, "a background run should still animate");
    }

    #[test]
    fn header_keeps_mode_preview_and_names() {
        let mut app = demo_app();
        let demo = text(&render_header(&app, 90));
        assert!(demo.contains("concerto"));
        assert!(demo.contains("demo"));
        assert!(demo.contains("Active 1"));
        assert!(demo.contains("relay"));
        app.focus = Pane::Sessions;
        app.preview = Some(1);
        let preview = text(&render_header(&app, 90));
        assert!(preview.contains("Preview 2"));
        assert!(preview.contains("atlas"));
        let live = App::live(
            crate::workspace::blank_session("repo", None),
            crate::workspace::Slot {
                worktree: Some("/tmp/repo/.worktrees/concerto-abc123def456".into()),
                branch: Some("concerto/abc123def456".into()),
                session_id: Some("123e4567-e89b-12d3-a456-426614174000".into()),
                named: true,
            },
        );
        let live_header = text(&render_header(&live, 90));
        assert!(live_header.contains("live"));
        assert!(!live_header.contains("demo"));
    }

    #[test]
    fn sidebars_fill_panel_and_selected_rows() {
        let p = theme::palette();
        let mut app = demo_app();
        app.focus = Pane::Sessions;
        app.preview = Some(0);
        let sessions = render_sessions(&app, 28, 16);
        assert_eq!(sessions[(1, 0)].bg, p.panel);
        let selected_y = (0..sessions.area.height)
            .find(|&y| row_text(&sessions, y).contains("relay"))
            .expect("relay row");
        assert_eq!(sessions[(2, selected_y)].bg, p.selected);
        assert_eq!(sessions[(2, selected_y + 1)].bg, p.selected);
        assert_eq!(sessions[(0, selected_y)].symbol(), "▌");
        let subtitle = row_text(&sessions, selected_y + 1);
        assert!(subtitle.contains("Bound retries"), "{subtitle}");
        assert!(
            !subtitle.contains("relay"),
            "demo subtitle repeated the project: {subtitle}"
        );
        let title_at = (0..sessions.area.width)
            .find(|&x| sessions[(x, selected_y)].symbol() == "r")
            .unwrap();
        let sub_at = (0..sessions.area.width)
            .find(|&x| sessions[(x, selected_y + 1)].symbol() == "B")
            .unwrap();
        assert_eq!(title_at, sub_at, "subtitle should align with the title");
        assert_eq!(sessions[(0, selected_y)].fg, p.accent);
        app.focus = Pane::Sessions;
        app.preview = Some(1);
        let preview = render_sessions(&app, 28, 16);
        let preview_y = (0..preview.area.height)
            .find(|&y| row_text(&preview, y).contains("atlas"))
            .expect("atlas row");
        assert_eq!(preview[(0, preview_y)].fg, p.waiting);
        let active_y = (0..preview.area.height)
            .find(|&y| row_text(&preview, y).contains("relay"))
            .expect("relay row");
        assert_eq!(preview[(0, active_y)].symbol(), "▎");
        assert_eq!(preview[(0, active_y)].fg, p.accent);
        app.focus = Pane::Details;
        app.preview = None;
        app.sessions[0].selected = app.sessions[0].agents.len();
        app.sessions[0].files[0].name = "example.rs".into();
        let details = render_details(&app, 28, 16);
        assert_eq!(details[(2, 1)].bg, p.panel);
        let screen = text(&details);
        assert!(screen.contains("› example.rs"), "{screen}");
        assert!(screen.contains("Agents"));
        assert!(screen.contains("Changes"));
    }

    #[test]
    fn footer_modes_hints_and_narrow_priority() {
        let p = theme::palette();
        let mut app = demo_app();
        let normal = render_footer(&app, 120);
        let normal_text = text(&normal);
        assert!(normal_text.contains("NORMAL"));
        assert!(normal_text.contains("d diff"));
        assert!(normal_text.contains("2 running"), "{normal_text}");
        assert!(normal_text.contains("2 agents"), "{normal_text}");
        assert!(normal_text.contains("2 files"), "{normal_text}");
        assert!(!normal_text.contains("/3"), "{normal_text}");
        if theme::inverse_mode_labels() {
            assert!(
                normal[(1, 0)]
                    .modifier
                    .contains(ratatui::style::Modifier::REVERSED)
            );
        } else {
            assert_eq!(normal[(1, 0)].bg, p.accent);
            assert_ne!(normal[(1, 0)].fg, normal[(1, 0)].bg);
            let run_x = (0..normal.area.width)
                .find(|&x| {
                    (x..normal.area.width)
                        .map(|i| normal[(i, 0)].symbol())
                        .collect::<String>()
                        .starts_with("2 running")
                })
                .expect("running segment");
            assert_eq!(normal[(run_x, 0)].bg, p.running);
            assert_ne!(normal[(run_x, 0)].fg, normal[(run_x, 0)].bg);
        }
        app.insert = true;
        assert!(text(&render_footer(&app, 80)).contains("INSERT"));
        app.insert = false;
        app.help = true;
        assert!(text(&render_footer(&app, 80)).contains("HELP"));
        app.help = false;
        app.preview = Some(1);
        app.focus = Pane::Sessions;
        assert!(text(&render_footer(&app, 80)).contains("PREVIEW"));
        let live = App::live(
            crate::workspace::blank_session("repo", None),
            crate::workspace::Slot {
                worktree: Some("/tmp/repo/.worktrees/concerto-abc123def456".into()),
                branch: Some("concerto/abc123def456".into()),
                session_id: Some("123e4567-e89b-12d3-a456-426614174000".into()),
                named: true,
            },
        );
        let live_bar = text(&render_footer(&live, 120));
        assert!(live_bar.contains("n new"), "{live_bar}");
        assert!(live_bar.contains("concerto/abc123def456"), "{live_bar}");
        assert!(live_bar.contains("1 session"), "{live_bar}");
        assert!(!live_bar.contains("0/1"), "{live_bar}");
        let narrow = text(&render_footer(&live, 28));
        assert!(narrow.contains("NORMAL"), "{narrow}");
        assert!(narrow.contains("i compose") || narrow.contains("n new") || narrow.contains("i "));
        assert!(!narrow.contains("concerto/abc123def456"), "{narrow}");
        app.notice = "ERROR: boom".into();
        app.preview = None;
        app.focus = Pane::Main;
        let err = render_footer(&app, 60);
        assert!(text(&err).contains("ERROR: boom"));
        let err_x = (0..err.area.width)
            .find(|&x| err[(x, 0)].symbol() == "E")
            .unwrap();
        assert_eq!(err[(err_x, 0)].fg, readable(p.error, p.panel, p));
        idle(&mut app);
        app.notice.clear();
        app.preview = None;
        app.focus = Pane::Main;
        let idle_bar = text(&render_footer(&app, 120));
        assert!(idle_bar.contains("3 sessions"), "{idle_bar}");
    }

    #[test]
    fn compact_sessions_drop_subtitles_and_still_scroll() {
        let mut app = demo_app();
        app.focus = Pane::Sessions;
        app.preview = Some(2);
        let tall = render_sessions(&app, 26, 16);
        let tall_text = text(&tall);
        assert!(tall_text.contains("Daily totals") || tall_text.contains("ledger"));
        let rows: Vec<_> = (0..tall.area.height).map(|y| row_text(&tall, y)).collect();
        let atlas = rows.iter().position(|r| r.contains("atlas")).unwrap();
        let ledger = rows.iter().position(|r| r.contains("ledger")).unwrap();
        assert!(
            ledger > atlas + 2,
            "expected a spacer between session cards: {rows:?}"
        );
        let compact = render_sessions(&app, 26, 5);
        let compact_text = text(&compact);
        assert!(compact_text.contains("ledger"), "{compact_text}");
        assert!(
            !compact_text.contains("Daily totals"),
            "compact list should hide subtitles: {compact_text}"
        );
        let clipped = render_sessions(&app, 16, 12);
        let clipped_text = text(&clipped);
        assert!(clipped_text.contains('…'), "{clipped_text}");
        let rule_x = clipped.area.width - 1;
        for y in 0..clipped.area.height {
            assert_eq!(clipped[(rule_x, y)].symbol(), "│");
            assert_eq!(clipped[(rule_x - 1, y)].symbol(), " ");
        }
        for size in [(1, 1), (8, 3), (12, 4)] {
            render_sessions(&app, size.0, size.1);
            render_details(&app, size.0, size.1);
            render_header(&app, size.0);
            render_footer(&app, size.0);
        }
    }
}
