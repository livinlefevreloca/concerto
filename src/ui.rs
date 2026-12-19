use std::borrow::Cow;

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{
        Constraint::{Length, Min},
        Layout, Margin, Rect,
    },
    style::{Color, Style, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, Clear, Padding, Paragraph, Wrap},
};

use crate::{
    app::{App, Pane},
    diff,
    model::{Session, View},
    theme::{self, Palette},
};

mod chrome;

pub fn draw(frame: &mut Frame, app: &App) -> usize {
    let colors = theme::palette();
    let area = frame.area();
    frame
        .buffer_mut()
        .set_style(area, Style::new().fg(colors.text).bg(colors.bg));
    let (left, right) = app.panes(area.width);
    let [header, body, footer] = Layout::vertical([
        Length(u16::from(area.height >= 4)),
        Min(0),
        Length(u16::from(area.height >= 5)),
    ])
    .areas(area);
    chrome::draw_header(frame, header, app);
    let side = (area.width / 5).clamp(22, 32).min(area.width / 3);
    let [sessions, main, details] = Layout::horizontal([
        Length(if left { side } else { 0 }),
        Min(0),
        Length(if right { side } else { 0 }),
    ])
    .areas(body);
    if left {
        chrome::draw_sessions(frame, sessions, app);
    }
    if right {
        chrome::draw_details(frame, details, app);
    }
    let max = draw_main(frame, main, app, colors);
    chrome::draw_footer(frame, footer, app);
    if app.help {
        draw_help(frame, area, app.live, colors);
    }
    max
}

fn heading(title: &str, focused: bool, colors: Palette) -> Line<'_> {
    Line::from(title)
        .bold()
        .fg(if focused { colors.accent } else { colors.text })
        .bg(colors.bg)
}

fn inset_horizontal(area: Rect) -> Rect {
    area.inner(Margin::new(u16::from(area.width >= 5), 0))
}

fn draw_main(frame: &mut Frame, area: Rect, app: &App, colors: Palette) -> usize {
    let session = app.shown();
    let inset = inset_horizontal(area);
    let compose = session.view == View::Chat && (inset.height >= 3 || app.insert);
    let [title, body, prompt] = Layout::vertical([
        Length(u16::from(inset.height >= 4)),
        Min(0),
        Length(if compose {
            1 + u16::from(inset.height >= 8)
        } else {
            0
        }),
    ])
    .areas(inset);
    let (label, lines) = match session.view {
        View::Chat => ("Chat".to_owned(), &session.transcript),
        View::Agent(i) => {
            let agent = &session.agents[i];
            (format!("Agent  {}", agent.name), &agent.transcript)
        }
        View::Diff(i) => {
            let file = &session.files[i];
            let label = format!("Diff  {}", file.name);
            frame.render_widget(heading(&label, app.focus == Pane::Main, colors), title);
            let diff = diff::render(file);
            let max = diff.height().saturating_sub(body.height.into());
            let lines = diff.lines.into_iter().skip(session.scroll.min(max));
            for (row, mut line) in body.rows().zip(lines) {
                // Drop the number gutter before clipping the +/- marker on small screens.
                if row.width < 24 && line.spans.len() == 2 {
                    line.spans.remove(0);
                }
                frame.render_widget(line, row);
            }
            return max;
        }
    };
    frame.render_widget(heading(&label, app.focus == Pane::Main, colors), title);
    if compose {
        draw_prompt(frame, prompt, session, app.insert && !app.help, colors);
    }
    draw_transcript(frame, body, lines, session.scroll, colors)
}

fn draw_transcript(
    frame: &mut Frame,
    area: Rect,
    lines: &[String],
    scroll: usize,
    colors: Palette,
) -> usize {
    if area.width == 0 || area.height == 0 {
        return 0;
    }
    // Each You/Claude entry is one message, including embedded newlines. Blank demo
    // entries are spacers. Layout the full bubble first so a clipped scroll keeps
    // the same border columns.
    let mut blocks: Vec<Entry> = Vec::new();
    for entry in lines {
        let block = layout_entry(entry, area);
        if blocks
            .last()
            .is_some_and(|prev| speaker_meets_tool(prev, &block))
        {
            blocks.push(Entry::Spacer);
        }
        blocks.push(block);
    }
    let total = blocks.iter().map(Entry::height).sum::<usize>();
    let max = total.saturating_sub(area.height.into());
    let mut skip = max.saturating_sub(scroll);
    let mut y = area.top();
    for block in &blocks {
        if y >= area.bottom() {
            break;
        }
        let height = block.height();
        if skip >= height {
            skip -= height;
            continue;
        }
        let visible = (height - skip).min(usize::from(area.bottom() - y));
        paint_block(frame, area, y, skip, visible, block, colors);
        y += visible as u16;
        skip = 0;
    }
    max
}

#[derive(Clone, Copy)]
enum Speaker {
    You,
    Claude,
}

impl Speaker {
    fn name(self) -> &'static str {
        match self {
            Self::You => "You",
            Self::Claude => "Claude",
        }
    }

    fn color(self, colors: Palette) -> Color {
        match self {
            Self::You => colors.you,
            Self::Claude => colors.claude,
        }
    }
}

enum Entry<'a> {
    Spacer,
    Plain {
        text: Cow<'a, str>,
        height: usize,
    },
    Bubble(Bubble<'a>),
    Fallback {
        speaker: Speaker,
        body: Cow<'a, str>,
        height: usize,
    },
}

impl Entry<'_> {
    fn height(&self) -> usize {
        match self {
            Self::Spacer => 1,
            Self::Plain { height, .. } | Self::Fallback { height, .. } => *height,
            Self::Bubble(bubble) => 2 + bubble.rows,
        }
    }
}

struct Bubble<'a> {
    speaker: Speaker,
    x: u16,
    width: u16,
    inner: u16,
    titled: bool,
    rows: usize,
    body: Cow<'a, str>,
}

fn speaker_meets_tool(prev: &Entry, next: &Entry) -> bool {
    (is_speaker_message(prev) && is_tool_line(next))
        || (is_tool_line(prev) && is_speaker_message(next))
}

fn is_speaker_message(entry: &Entry) -> bool {
    matches!(entry, Entry::Bubble(_) | Entry::Fallback { .. })
}

fn is_tool_line(entry: &Entry) -> bool {
    match entry {
        Entry::Plain { text, .. } => text.starts_with("  ▸ "),
        _ => false,
    }
}

fn layout_entry<'a>(entry: &'a str, area: Rect) -> Entry<'a> {
    if entry.is_empty() {
        return Entry::Spacer;
    }
    if let Some(body) = entry.strip_prefix("You  ") {
        return layout_message(Speaker::You, body, area);
    }
    if let Some(body) = entry.strip_prefix("Claude  ") {
        return layout_message(Speaker::Claude, body, area);
    }
    let text = expand_tabs(entry);
    Entry::Plain {
        height: Paragraph::new(text.as_ref())
            .wrap(Wrap { trim: false })
            .line_count(area.width)
            .max(1),
        text,
    }
}

fn layout_message<'a>(speaker: Speaker, body: &'a str, area: Rect) -> Entry<'a> {
    let body = expand_tabs(body);
    let track = inset_horizontal(area);
    let available = track.width;
    let widest = widest_symbol(&body);
    if available < 5 || usize::from(available.saturating_sub(4)) < widest.max(1) {
        let height = body_paragraph(&body).line_count(area.width.max(1)).max(1);
        return Entry::Fallback {
            speaker,
            body,
            height,
        };
    }
    let width = bubble_outer_width(&body, available);
    let titled = width >= title_width(speaker);
    let inner = width.saturating_sub(4).max(1);
    let rows = body_paragraph(&body).line_count(inner).max(1);
    let x = match speaker {
        Speaker::You => track.width.saturating_sub(width),
        Speaker::Claude => 0,
    };
    Entry::Bubble(Bubble {
        speaker,
        x,
        width,
        inner,
        titled,
        rows,
        body,
    })
}

fn bubble_outer_width(body: &str, available: u16) -> u16 {
    let content = body
        .split('\n')
        .map(|line| Line::from(line).width())
        .max()
        .unwrap_or(0);
    let natural = content.saturating_add(4);
    if natural.saturating_mul(100) >= usize::from(available).saturating_mul(85) {
        return available;
    }
    let wanted = natural.max(28);
    u16::try_from(wanted.min(usize::from(available))).unwrap_or(available)
}

fn title_width(speaker: Speaker) -> u16 {
    // ╭─ Name ─╮
    6 + speaker.name().len() as u16
}

fn paint_block(
    frame: &mut Frame,
    area: Rect,
    y: u16,
    skip: usize,
    visible: usize,
    block: &Entry,
    colors: Palette,
) {
    match block {
        Entry::Spacer => {}
        Entry::Plain { text, .. } => {
            let paragraph = plain_paragraph(text, colors);
            let row = Rect::new(area.x, y, area.width, visible as u16);
            let offset = skip.min(usize::from(u16::MAX)) as u16;
            frame.render_widget(paragraph.scroll((offset, 0)), row);
        }
        Entry::Bubble(bubble) => paint_bubble(
            frame,
            inset_horizontal(area),
            y,
            skip,
            visible,
            bubble,
            colors,
        ),
        Entry::Fallback { speaker, body, .. } => {
            let mut paragraph = body_paragraph(body)
                .style(Style::new().fg(speaker.color(colors)).bg(colors.bg))
                .wrap(Wrap { trim: false });
            if matches!(speaker, Speaker::You) {
                paragraph = paragraph.right_aligned();
            }
            let row = Rect::new(area.x, y, area.width, visible as u16);
            let offset = skip.min(usize::from(u16::MAX)) as u16;
            frame.render_widget(paragraph.scroll((offset, 0)), row);
        }
    }
}

fn paint_bubble(
    frame: &mut Frame,
    area: Rect,
    y: u16,
    skip: usize,
    visible: usize,
    bubble: &Bubble,
    colors: Palette,
) {
    let x = area.x.saturating_add(bubble.x);
    let border = Style::new().fg(bubble.speaker.color(colors)).bg(colors.bg);
    let last = bubble.rows + 1;
    {
        let buf = frame.buffer_mut();
        for row in 0..visible {
            let index = skip + row;
            let yy = y + row as u16;
            if yy >= area.bottom() || bubble.width == 0 {
                break;
            }
            if index == 0 {
                paint_top(buf, x, yy, bubble, border);
            } else if index == last {
                paint_rule(buf, x, yy, bubble.width, "╰", "╯", border);
            } else {
                paint_sides(buf, x, yy, bubble.width, border, colors);
            }
        }
    }
    let body_start = skip.max(1);
    let body_end = (skip + visible).min(1 + bubble.rows);
    if body_start >= body_end || bubble.inner == 0 {
        return;
    }
    let row = Rect::new(
        x.saturating_add(2),
        y + (body_start - skip) as u16,
        bubble.inner,
        (body_end - body_start) as u16,
    );
    let offset = (body_start - 1).min(usize::from(u16::MAX)) as u16;
    frame.render_widget(
        body_paragraph(&bubble.body)
            .style(Style::new().fg(colors.text).bg(colors.bg))
            .scroll((offset, 0)),
        row,
    );
}

fn paint_top(buf: &mut Buffer, x: u16, y: u16, bubble: &Bubble, border: Style) {
    paint_rule(buf, x, y, bubble.width, "╭", "╮", border);
    if !bubble.titled || bubble.width < title_width(bubble.speaker) {
        return;
    }
    let name = bubble.speaker.name();
    buf.set_string(x.saturating_add(1), y, "─ ", border);
    buf.set_string(x.saturating_add(3), y, name, border.bold());
    buf.set_string(x.saturating_add(3 + name.len() as u16), y, " ", border);
}

fn paint_rule(buf: &mut Buffer, x: u16, y: u16, width: u16, left: &str, right: &str, style: Style) {
    if width == 0 {
        return;
    }
    buf.set_string(x, y, left, style);
    if width == 1 {
        return;
    }
    for col in 1..width - 1 {
        buf.set_string(x.saturating_add(col), y, "─", style);
    }
    buf.set_string(x.saturating_add(width - 1), y, right, style);
}

fn paint_sides(buf: &mut Buffer, x: u16, y: u16, width: u16, border: Style, colors: Palette) {
    if width == 0 {
        return;
    }
    buf.set_string(x, y, "│", border);
    if width == 1 {
        return;
    }
    buf.set_string(x.saturating_add(width - 1), y, "│", border);
    if width < 5 {
        return;
    }
    let fill = Style::new().fg(colors.text).bg(colors.bg);
    buf.set_string(x.saturating_add(1), y, " ", fill);
    buf.set_string(x.saturating_add(width - 2), y, " ", fill);
}

fn plain_paragraph(text: &str, colors: Palette) -> Paragraph<'_> {
    Paragraph::new(plain_text(text, colors))
        .style(Style::new().fg(colors.text).bg(colors.bg))
        .wrap(Wrap { trim: false })
}

fn plain_text(text: &str, colors: Palette) -> Text<'_> {
    if let Some(body) = text.strip_prefix("  ▸ ") {
        let mut parts = body.split('\n');
        let first = parts.next().unwrap_or("");
        let mut lines = vec![Line::from(vec![
            Span::styled("  ▸ ", Style::new().fg(colors.running).bg(colors.bg)),
            Span::styled(first, Style::new().fg(colors.text).bg(colors.bg)),
        ])];
        for part in parts {
            lines.push(Line::from(Span::styled(
                part,
                Style::new().fg(colors.text).bg(colors.bg),
            )));
        }
        Text::from(lines)
    } else {
        Text::from(text)
    }
}

fn body_paragraph(body: &str) -> Paragraph<'_> {
    Paragraph::new(body).wrap(Wrap { trim: false })
}

fn expand_tabs(text: &str) -> Cow<'_, str> {
    if text.contains('\t') {
        Cow::Owned(text.replace('\t', "    "))
    } else {
        Cow::Borrowed(text)
    }
}

fn widest_symbol(text: &str) -> usize {
    text.chars()
        .map(|c| {
            let mut buf = [0; 4];
            Span::raw(&*c.encode_utf8(&mut buf)).width()
        })
        .max()
        .unwrap_or(0)
}

fn draw_prompt(
    frame: &mut Frame,
    mut area: Rect,
    session: &Session,
    insert: bool,
    colors: Palette,
) {
    if area.height > 1 {
        let rule = Block::new()
            .borders(ratatui::widgets::Borders::TOP)
            .border_style(Style::new().fg(colors.rule).bg(colors.bg));
        frame.render_widget(&rule, area);
        area = rule.inner(area);
    }
    if area.is_empty() {
        return;
    }
    let [prefix, mut field] = Layout::horizontal([Length(2), Min(0)]).areas(area);
    frame.render_widget(
        Span::styled("› ", Style::new().fg(colors.accent).bg(colors.bg).bold()),
        prefix,
    );
    if session.draft.is_empty() && !insert {
        frame.render_widget(
            Span::styled(
                "i  Message Claude",
                Style::new().fg(colors.muted).bg(colors.bg),
            ),
            field,
        );
        return;
    }
    let mut draft = Line::from(Span::styled(
        session.draft.as_str(),
        Style::new().fg(colors.text).bg(colors.bg),
    ));
    if insert {
        field.width = field.width.saturating_sub(1);
        let x = field.x + draft.width().min(field.width as usize) as u16;
        frame.set_cursor_position((x.min(area.right() - 1), area.y));
    }
    if draft.width() > field.width as usize {
        draft = draft.right_aligned();
    }
    frame.render_widget(draft, field);
}

fn draw_help(frame: &mut Frame, area: Rect, live: bool, colors: Palette) {
    let mut keys = vec![
        ("? / Esc", "Close help"),
        ("s", "Preview sessions"),
        (
            "a",
            if live {
                "Session details"
            } else {
                "Agents and changes"
            },
        ),
        ("[ / ]", "Toggle left / right pane"),
        ("Tab", "Cycle panes"),
        ("j/k or ↓/↑", "Move or scroll"),
        ("g / G", "Top / bottom"),
        ("1-9", "Switch session"),
        ("Ctrl-]", "Previous session"),
        ("Enter", "Open, switch or send"),
        ("Esc", "Back or cancel preview"),
        ("i", "Compose, Esc keeps draft"),
    ];
    if live {
        keys.insert(1, ("n", "New live session"));
        keys.insert(2, ("Ctrl-X", "Cancel active turn"));
    } else {
        keys.push(("d", "View file diff"));
        keys.push(("e", "Open file in nvim"));
    }
    keys.push(("q", "Quit"));
    let popup = area.inner(Margin::new(
        area.width.saturating_sub(44) / 2,
        area.height.saturating_sub(keys.len() as u16 + 2) / 2,
    ));
    let block = Block::bordered()
        .title(Span::styled(
            " Shortcuts ",
            Style::new().fg(colors.accent).bg(colors.panel).bold(),
        ))
        .border_style(Style::new().fg(colors.rule).bg(colors.panel))
        .style(Style::new().fg(colors.text).bg(colors.panel))
        .padding(Padding::horizontal(1));
    let lines: Vec<_> = keys
        .iter()
        .map(|(key, action)| {
            Line::from(vec![
                Span::styled(
                    format!("{key:<13}"),
                    Style::new().fg(colors.accent).bg(colors.panel),
                ),
                Span::styled(*action, Style::new().fg(colors.text).bg(colors.panel)),
            ])
        })
        .collect();
    frame.render_widget(Clear, popup);
    frame
        .buffer_mut()
        .set_style(popup, Style::new().fg(colors.text).bg(colors.panel));
    frame.render_widget(Paragraph::new(lines).block(block), popup);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Modifier};

    fn app() -> App {
        let root = tempfile::tempdir().unwrap();
        App::new(crate::demo::sessions(root.path()).unwrap())
    }

    fn render(app: &App, width: u16, height: u16) -> (String, usize) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut max = 0;
        terminal.draw(|frame| max = draw(frame, app)).unwrap();
        let screen = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        (screen, max)
    }

    fn render_buffer(app: &App, width: u16, height: u16) -> Buffer {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, app);
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn row_text(buffer: &Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    fn find_row(buffer: &Buffer, needle: &str) -> u16 {
        (0..buffer.area.height)
            .find(|&y| row_text(buffer, y).contains(needle))
            .unwrap_or_else(|| panic!("missing {needle}"))
    }

    fn find_cell(buffer: &Buffer, y: u16, symbol: &str) -> u16 {
        (0..buffer.area.width)
            .find(|&x| buffer[(x, y)].symbol() == symbol)
            .unwrap_or_else(|| panic!("missing {symbol} on row {y}"))
    }

    fn bubble_body(buffer: &Buffer, y: u16) -> String {
        let left = find_cell(buffer, y, "│");
        let right = (0..buffer.area.width)
            .rev()
            .find(|&x| buffer[(x, y)].symbol() == "│")
            .expect("right border");
        assert!(right > left + 2, "bubble body too narrow on row {y}");
        (left + 2..right - 1)
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    fn has_symbol(buffer: &Buffer, symbol: &str) -> bool {
        buffer.content.iter().any(|cell| cell.symbol() == symbol)
    }

    fn row_blank(buffer: &Buffer, y: u16) -> bool {
        let row = row_text(buffer, y);
        !row.contains('╭')
            && !row.contains('│')
            && !row.contains('╰')
            && !row.contains('▸')
            && !row.chars().any(char::is_alphanumeric)
    }

    fn chat_app(transcript: Vec<String>) -> App {
        let mut app = app();
        app.left = false;
        app.right = false;
        app.sessions[0].transcript = transcript;
        app
    }

    fn chat_pane(app: &App, term_width: u16) -> (u16, u16) {
        let (left, right) = app.panes(term_width);
        let side = (term_width / 5).clamp(22, 32).min(term_width / 3);
        let x = if left { side } else { 0 };
        let width = term_width
            .saturating_sub(if left { side } else { 0 })
            .saturating_sub(if right { side } else { 0 });
        let gutter = if width >= 5 { 2 } else { 0 };
        (x + gutter, width.saturating_sub(2 * gutter))
    }

    fn want_bubble_width(available: u16, body: &str) -> u16 {
        let widest = body
            .split('\n')
            .map(|line| Line::from(line).width())
            .max()
            .unwrap_or(0);
        let content = u16::try_from(widest.saturating_add(4)).unwrap_or(u16::MAX);
        available.min(content.max(28))
    }

    fn bubble_box(buffer: &Buffer, top: u16) -> (u16, u16) {
        let left = find_cell(buffer, top, "╭");
        let right = (left..buffer.area.width)
            .find(|&x| buffer[(x, top)].symbol() == "╮")
            .expect("right corner");
        (left, right - left + 1)
    }

    fn assert_bubble(
        buffer: &Buffer,
        top: u16,
        pane_x: u16,
        available: u16,
        body: &str,
        right_align: bool,
    ) {
        let (x, width) = bubble_box(buffer, top);
        let want = want_bubble_width(available, body);
        assert_eq!(width, want, "bubble width for {body:?}");
        if right_align {
            assert_eq!(x + width, pane_x + available, "You should sit on the right");
        } else {
            assert_eq!(x, pane_x, "Claude should sit on the left");
        }
        assert!(
            x >= pane_x && x + width <= pane_x + available,
            "bubble crossed the chat pane"
        );
        for gap in 1..=2 {
            if x >= gap {
                assert_eq!(buffer[(x - gap, top)].symbol(), " ", "left of bubble");
            }
            let right = x + width + gap - 1;
            if right < buffer.area.width {
                assert_eq!(buffer[(right, top)].symbol(), " ", "right of bubble");
            }
        }
    }

    #[test]
    fn preview_replaces_the_center_and_both_detail_lists() {
        let mut app = app();
        app.sessions[0].transcript = vec!["old chat".into()];
        app.sessions[1].transcript = vec!["Claude  new chat".into()];
        app.sessions[1].agents[0].name = "reviewer".into();
        app.sessions[1].files[0].name = "example.rs".into();
        app.focus = Pane::Sessions;
        app.preview = Some(1);
        let (screen, _) = render(&app, 130, 24);
        for text in ["Preview 2", "new chat", "reviewer", "example.rs"] {
            assert!(screen.contains(text), "missing {text}");
        }
        assert!(!screen.contains("old chat"));
        app.focus = Pane::Details;
        app.active = 1;
        app.preview = None;
        app.sessions[1].selected = app.sessions[1].agents.len();
        assert!(render(&app, 130, 24).0.contains("› example.rs"));
    }

    #[test]
    fn chat_and_agent_follow_wrapped_rows_from_the_bottom() {
        let mut app = app();
        let lines = vec!["FIRST".into(), "word ".repeat(50), "LAST".into()];
        app.sessions[0].transcript = lines.clone();
        app.sessions[0].agents[0].transcript = lines;
        for view in [View::Chat, View::Agent(0)] {
            app.sessions[0].view = view;
            app.sessions[0].scroll = 0;
            let (bottom, max) = render(&app, 24, 10);
            assert!(max > 3 && bottom.contains("LAST") && !bottom.contains("FIRST"));
            app.sessions[0].scroll = usize::MAX;
            let (top, _) = render(&app, 24, 10);
            assert!(top.contains("FIRST") && !top.contains("LAST"));
        }
    }

    #[test]
    fn diff_scrolls_from_the_top_without_wrapping() {
        let mut app = app();
        app.sessions[0].view = View::Diff(0);
        let file = &mut app.sessions[0].files[0];
        file.original.clear();
        let long = format!("{}\n", "a very long line ".repeat(5));
        file.current = format!("first\n{}last\n", long.repeat(20));
        let (top, max) = render(&app, 30, 10);
        assert!(top.contains("first") && !top.contains("last"));
        assert!(render(&app, 10, 10).0.contains("+ first"));
        assert_eq!(max, render(&app, 110, 10).1);
        app.sessions[0].scroll = usize::MAX;
        assert!(render(&app, 30, 10).0.contains("last"));
    }

    #[test]
    fn live_mode_shows_session_identity_and_hides_demo_label() {
        let mut app = App::live(
            crate::workspace::blank_session("repo", None),
            crate::workspace::Slot {
                worktree: Some("/tmp/repo/.worktrees/concerto-abc123def456".into()),
                branch: Some("concerto/abc123def456".into()),
                session_id: Some("123e4567-e89b-12d3-a456-426614174000".into()),
                named: true,
            },
        );
        app.sessions[0].title = "Bound retries".into();
        app.sessions[0].transcript = vec!["Claude  live reply".into()];
        let (screen, _) = render(&app, 130, 24);
        for text in [
            "live",
            "live reply",
            "Bound retries",
            "123e4567",
            "abc123def456",
            "n new",
        ] {
            assert!(screen.contains(text), "missing {text}");
        }
        assert!(!screen.contains("demo"));
        assert!(!screen.contains("d diff"));
        app.help = true;
        let (help, _) = render(&app, 130, 28);
        assert!(help.contains("New live session"));
        assert!(help.contains("Cancel active turn"));
        assert!(help.contains("Session details"));
        assert!(!help.contains("View file diff"));
        assert!(!help.contains("Open file in nvim"));
        app.help = false;
        app.focus = Pane::Details;
        app.right = true;
        let (narrow, _) = render(&app, 60, 20);
        assert!(
            narrow.contains("123e4567"),
            "abbreviated id missing on narrow pane"
        );
        assert!(
            narrow.contains("abc123def456"),
            "branch suffix missing on narrow pane"
        );
    }

    #[test]
    fn prompt_keeps_a_wide_cursor_and_long_draft_inside_the_field() {
        let mut app = app();
        app.insert = true;
        app.sessions[0].draft = "猫".into();
        let mut terminal = Terminal::new(TestBackend::new(24, 10)).unwrap();
        terminal
            .draw(|frame| {
                draw(frame, &app);
            })
            .unwrap();
        terminal.backend_mut().assert_cursor_position((5, 8));
        app.sessions[0].draft = format!("{}tail", "x".repeat(60));
        assert!(render(&app, 24, 10).0.contains("tail"));
        for focus in [Pane::Sessions, Pane::Main, Pane::Details] {
            app.focus = focus;
            for help in [false, true] {
                app.help = help;
                render(&app, 1, 1);
                render(&app, 11, 3);
            }
        }
    }

    #[test]
    fn bubbles_use_speaker_colors_and_sides() {
        let colors = theme::palette();
        let app = chat_app(vec![
            "You  ship it".into(),
            String::new(),
            "Claude  on it".into(),
            "  ▸ Read retry.rs".into(),
        ]);
        let buffer = render_buffer(&app, 60, 16);
        let you_top = find_row(&buffer, "╭─ You");
        let claude_top = find_row(&buffer, "╭─ Claude");
        let you_row = row_text(&buffer, you_top);
        let claude_row = row_text(&buffer, claude_top);
        assert!(you_row.trim_end().ends_with('╮'), "{you_row}");
        assert!(claude_row.starts_with("  ╭─ Claude"), "{claude_row}");
        let you_x = find_cell(&buffer, you_top, "Y");
        let claude_x = find_cell(&buffer, claude_top, "C");
        assert!(you_x > claude_x, "You should sit on the right");
        let you_name = &buffer[(you_x, you_top)];
        let claude_name = &buffer[(claude_x, claude_top)];
        assert_eq!(you_name.fg, colors.you);
        assert_eq!(claude_name.fg, colors.claude);
        assert_eq!(you_name.bg, colors.bg);
        assert_eq!(claude_name.bg, colors.bg);
        assert!(you_name.modifier.contains(Modifier::BOLD));
        assert!(claude_name.modifier.contains(Modifier::BOLD));
        let you_corner = find_cell(&buffer, you_top, "╭");
        assert_eq!(buffer[(you_corner, you_top)].fg, colors.you);
        let claude_corner = find_cell(&buffer, claude_top, "╭");
        assert_eq!(buffer[(claude_corner, claude_top)].fg, colors.claude);

        let body_y = you_top + 1;
        let body_x = find_cell(&buffer, body_y, "s");
        assert_eq!(buffer[(body_x, body_y)].symbol(), "s");
        assert_eq!(buffer[(body_x, body_y)].fg, colors.text);
        assert_eq!(buffer[(body_x, body_y)].bg, colors.bg);
        assert!(!buffer[(body_x, body_y)].modifier.contains(Modifier::DIM));
        assert_eq!(buffer[(you_corner, body_y)].symbol(), "│");
        assert_eq!(buffer[(you_corner, body_y)].fg, colors.you);
        assert!(row_text(&buffer, body_y).contains(" ship it "));

        let tool_y = find_row(&buffer, "Read retry.rs");
        let tool_row = row_text(&buffer, tool_y);
        assert!(!tool_row.contains('╭') && !tool_row.contains('│'));
        let tool_x = find_cell(&buffer, tool_y, "▸");
        assert_eq!(buffer[(tool_x, tool_y)].fg, colors.running);
        let tool_text_x = find_cell(&buffer, tool_y, "R");
        assert_eq!(buffer[(tool_text_x, tool_y)].fg, colors.text);
        assert!(
            !buffer[(tool_text_x, tool_y)]
                .modifier
                .contains(Modifier::DIM)
        );
    }

    #[test]
    fn bubbles_keep_a_minimum_width_and_fill_the_pane() {
        let cats = "猫".repeat(16);
        let wide = "abcdefghijklmnopqrstuvwxyz0123456789";
        let wrapped = "wrapword ".repeat(24);

        let short = chat_app(vec!["You  hi".into(), "Claude  ok".into()]);
        assert!(render(&short, 8, 10).0.contains("ok"));
        for term_width in [80, 20] {
            let buffer = render_buffer(&short, term_width, 16);
            let (pane_x, available) = chat_pane(&short, term_width);
            assert_eq!(available, term_width - 4);
            assert_bubble(
                &buffer,
                find_row(&buffer, "╭─ You"),
                pane_x,
                available,
                "hi",
                true,
            );
            assert_bubble(
                &buffer,
                find_row(&buffer, "╭─ Claude"),
                pane_x,
                available,
                "ok",
                false,
            );
        }

        let medium = chat_app(vec![
            format!("Claude  {cats}"),
            format!("You  short\n{wide}"),
        ]);
        let buffer = render_buffer(&medium, 80, 16);
        let (pane_x, available) = chat_pane(&medium, 80);
        assert_bubble(
            &buffer,
            find_row(&buffer, "╭─ Claude"),
            pane_x,
            available,
            &cats,
            false,
        );
        assert_bubble(
            &buffer,
            find_row(&buffer, "╭─ You"),
            pane_x,
            available,
            &format!("short\n{wide}"),
            true,
        );

        let long = chat_app(vec![format!("Claude  {wrapped}")]);
        for term_width in [80, 48, 72] {
            let buffer = render_buffer(&long, term_width, 16);
            let (pane_x, available) = chat_pane(&long, term_width);
            assert_eq!(available, term_width - 4);
            assert_bubble(
                &buffer,
                find_row(&buffer, "╭─ Claude"),
                pane_x,
                available,
                &wrapped,
                false,
            );
        }

        let mut sided = chat_app(vec!["You  hi".into(), format!("Claude  {wrapped}")]);
        sided.left = true;
        sided.right = true;
        let buffer = render_buffer(&sided, 130, 20);
        let (pane_x, available) = chat_pane(&sided, 130);
        assert!(pane_x > 0 && available < 130);
        assert_bubble(
            &buffer,
            find_row(&buffer, "╭─ You"),
            pane_x,
            available,
            "hi",
            true,
        );
        assert_bubble(
            &buffer,
            find_row(&buffer, "╭─ Claude"),
            pane_x,
            available,
            &wrapped,
            false,
        );
        for y in 0..buffer.area.height {
            for x in (0..pane_x).chain(pane_x + available..130) {
                assert_ne!(buffer[(x, y)].symbol(), "╭");
                assert_ne!(buffer[(x, y)].symbol(), "╮");
            }
        }
    }

    #[test]
    fn near_full_bubbles_snap_to_the_track() {
        let mut sided = chat_app(Vec::new());
        sided.left = true;
        sided.right = true;
        let (track_x, track) = chat_pane(&sided, 220);
        let long = "n".repeat(usize::from(track - 13));
        sided.sessions[0].transcript = vec![
            "You  ship it".into(),
            "Claude  on it".into(),
            format!("Claude  {long}\nRetries keep the worker busy until the outage clears."),
            format!("You  {long}"),
            format!("Claude  {}", "m".repeat(40)),
        ];
        let buffer = render_buffer(&sided, 220, 28);

        let short_you = bubble_box(&buffer, find_row(&buffer, "╭─ You"));
        let short_claude = bubble_box(&buffer, find_row(&buffer, "╭─ Claude"));
        assert!(short_you.1 < track, "short You filled the track");
        assert!(short_claude.1 < track, "short Claude filled the track");
        assert_eq!(short_you.0 + short_you.1, track_x + track);
        assert_eq!(short_claude.0, track_x);

        let claude_long = find_row(&buffer, &long);
        let claude_box = bubble_box(&buffer, claude_long - 1);
        assert_eq!(claude_box, (track_x, track), "near-full Claude should snap");
        assert_eq!(buffer[(track_x - 1, claude_long - 1)].symbol(), " ");
        assert_eq!(buffer[(track_x - 2, claude_long - 1)].symbol(), " ");
        assert_eq!(buffer[(track_x + track, claude_long - 1)].symbol(), " ");
        assert_eq!(buffer[(track_x + track + 1, claude_long - 1)].symbol(), " ");

        let you_long_top = claude_long + 3;
        let you_box = bubble_box(&buffer, you_long_top);
        assert_eq!(you_box, (track_x, track), "near-full You should snap");

        let mid_top = find_row(&buffer, &"m".repeat(40)) - 1;
        let mid = bubble_box(&buffer, mid_top);
        assert_eq!(mid.0, track_x);
        assert!(
            mid.1 > short_claude.1 && mid.1 < track,
            "mid Claude width {}",
            mid.1
        );

        let narrow = chat_app(vec!["Claude  ok".into()]);
        let narrow_buf = render_buffer(&narrow, 36, 16);
        let (narrow_x, narrow_track) = chat_pane(&narrow, 36);
        let narrow_box = bubble_box(&narrow_buf, find_row(&narrow_buf, "╭─ Claude"));
        assert_eq!(narrow_track, 32);
        assert_eq!(
            narrow_box,
            (narrow_x, 28),
            "short reply should keep the minimum"
        );
    }

    #[test]
    fn bubbles_and_tools_keep_one_blank_row_between_them() {
        let app = chat_app(vec![
            "You  ship it".into(),
            "  ▸ Bash ls".into(),
            "  ▸ Read 30x".into(),
            "Claude  on it".into(),
        ]);
        let buffer = render_buffer(&app, 60, 20);
        let you_top = find_row(&buffer, "╭─ You");
        assert!(row_blank(&buffer, you_top + 3), "missing gap after You");
        assert_eq!(find_row(&buffer, "Bash ls"), you_top + 4);
        assert_eq!(find_row(&buffer, "Read 30x"), you_top + 5);
        assert!(row_blank(&buffer, you_top + 6), "missing gap before Claude");
        assert_eq!(find_row(&buffer, "╭─ Claude"), you_top + 7);
        assert!(!row_blank(&buffer, you_top + 5), "gap between tools");

        let padded = chat_app(vec![
            "You  ship it".into(),
            String::new(),
            "  ▸ Bash ls".into(),
            String::new(),
            "Claude  on it".into(),
        ]);
        let padded_buf = render_buffer(&padded, 60, 20);
        let padded_you = find_row(&padded_buf, "╭─ You");
        assert!(row_blank(&padded_buf, padded_you + 3));
        assert_eq!(find_row(&padded_buf, "Bash ls"), padded_you + 4);
        assert!(row_blank(&padded_buf, padded_you + 5));
        assert_eq!(find_row(&padded_buf, "╭─ Claude"), padded_you + 6);
        assert!(
            !row_blank(&padded_buf, padded_you + 4) && !row_blank(&padded_buf, padded_you + 6),
            "existing blank doubled"
        );

        let mut scrolled = chat_app(vec![
            "You  ship it".into(),
            "  ▸ Bash ls".into(),
            "  ▸ Read 30x".into(),
            "Claude  on it".into(),
        ]);
        let (bottom, max) = render(&scrolled, 60, 10);
        assert!(max > 0 && bottom.contains("on it") && !bottom.contains("ship it"));
        scrolled.sessions[0].scroll = usize::MAX;
        let (top, _) = render(&scrolled, 60, 10);
        assert!(top.contains("ship it") && !top.contains("on it"));
        let top_buf = render_buffer(&scrolled, 60, 10);
        let top_you = find_row(&top_buf, "╭─ You");
        assert!(row_blank(&top_buf, top_you + 3));
        assert_eq!(find_row(&top_buf, "Bash ls"), top_you + 4);
    }

    #[test]
    fn embedded_newlines_stay_inside_one_bubble() {
        let app = chat_app(vec![
            "You  first line\n\nYou  not a header\n  indented  ".into(),
            "Claude  Hello\n\nClaude  still body".into(),
        ]);
        let buffer = render_buffer(&app, 70, 20);
        let screen: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert_eq!(screen.matches("╭─ You").count(), 1);
        assert_eq!(screen.matches("╭─ Claude").count(), 1);
        assert!(screen.contains("not a header"));
        assert!(screen.contains("still body"));

        let first = find_row(&buffer, "first line");
        let you_blank = row_text(&buffer, first + 1);
        assert!(you_blank.contains('│'), "{you_blank}");
        assert!(
            !you_blank.chars().any(char::is_alphanumeric),
            "blank row lost: {you_blank}"
        );
        assert_eq!(find_row(&buffer, "not a header"), first + 2);

        let indented = bubble_body(&buffer, find_row(&buffer, "indented"));
        assert!(
            indented.starts_with("  indented  "),
            "indentation or trailing spaces lost: {indented:?}"
        );

        let hello = find_row(&buffer, "Hello");
        let claude_blank = row_text(&buffer, hello + 1);
        assert!(claude_blank.contains('│'), "{claude_blank}");
        assert!(
            !claude_blank.chars().any(char::is_alphanumeric),
            "blank row lost: {claude_blank}"
        );
        assert_eq!(find_row(&buffer, "still body"), hello + 2);
    }

    #[test]
    fn scrolling_a_clipped_bubble_keeps_border_columns() {
        let body = (1..=14)
            .map(|n| format!("row{n:02}"))
            .collect::<Vec<_>>()
            .join("\n");
        let mut app = chat_app(vec![format!("Claude  {body}")]);
        app.sessions[0].scroll = 0;
        let bottom = render_buffer(&app, 40, 12);
        let bottom_rows: Vec<_> = (0..12).map(|y| row_text(&bottom, y)).collect();
        assert!(bottom_rows.iter().any(|row| row.contains("row14")));
        assert!(bottom_rows.iter().any(|row| row.contains('╰')));
        assert!(!bottom_rows.iter().any(|row| row.contains("╭─ Claude")));
        let border_y = (0..12)
            .find(|&y| row_text(&bottom, y).contains('│'))
            .expect("side border");
        let border_x = find_cell(&bottom, border_y, "│");

        app.sessions[0].scroll = usize::MAX;
        let top = render_buffer(&app, 40, 12);
        let top_rows: Vec<_> = (0..12).map(|y| row_text(&top, y)).collect();
        assert!(top_rows.iter().any(|row| row.contains("╭─ Claude")));
        assert!(top_rows.iter().any(|row| row.contains("row01")));
        assert!(!top_rows.iter().any(|row| row.contains('╰')));
        let top_border_y = (0..12)
            .find(|&y| row_text(&top, y).contains('│'))
            .expect("clipped side border");
        let top_border = find_cell(&top, top_border_y, "│");
        assert_eq!(border_x, top_border);
        assert_eq!(top[(border_x, top_border_y)].symbol(), "│");
        assert_eq!(top[(border_x, top_border_y)].fg, theme::palette().claude);
    }

    #[test]
    fn narrow_and_preview_keep_messages_readable() {
        let mut app = chat_app(vec![
            "You  猫と長いメッセージ".into(),
            "Claude  wrapped reply that should stay visible".into(),
        ]);
        for (width, height) in [(1, 1), (4, 4), (8, 6), (12, 8), (18, 10)] {
            render(&app, width, height);
        }
        app.sessions[0].scroll = usize::MAX;
        let top = render_buffer(&app, 18, 12);
        assert!(
            has_symbol(&top, "猫"),
            "wide character missing at top of 18-col chat"
        );
        assert!(
            has_symbol(&top, "ジ"),
            "wrapped wide-character tail missing at top of 18-col chat"
        );

        app.left = true;
        app.sessions[1].transcript = vec!["Claude  preview bubble".into()];
        app.focus = Pane::Sessions;
        app.preview = Some(1);
        let preview = render(&app, 130, 24).0;
        assert!(preview.contains("Preview 2"));
        assert!(preview.contains("preview bubble"));
        assert!(preview.contains("╭─ Claude"));
        assert!(!preview.contains("猫"));
    }

    #[test]
    fn palette_paints_background_headings_prompt_and_help() {
        let colors = theme::palette();
        let mut app = app();
        app.left = false;
        app.right = false;
        let buffer = render_buffer(&app, 80, 20);
        assert_eq!(buffer[(40, 10)].bg, colors.bg);
        assert_eq!(buffer[(40, 10)].fg, colors.text);

        let chat_y = find_row(&buffer, "Chat");
        let chat_x = find_cell(&buffer, chat_y, "C");
        assert_eq!(buffer[(chat_x, chat_y)].fg, colors.accent);
        assert!(buffer[(chat_x, chat_y)].modifier.contains(Modifier::BOLD));

        let prompt_y = find_row(&buffer, "Message Claude");
        let prompt_x = find_cell(&buffer, prompt_y, "›");
        assert_eq!(buffer[(prompt_x, prompt_y)].fg, colors.accent);
        let placeholder_x = find_cell(&buffer, prompt_y, "M");
        assert_eq!(buffer[(placeholder_x, prompt_y)].fg, colors.muted);

        app.help = true;
        let help = render_buffer(&app, 80, 24);
        let help_y = find_row(&help, "Shortcuts");
        let help_x = find_cell(&help, help_y, "S");
        assert_eq!(help[(help_x, help_y)].bg, colors.panel);
        let key_y = find_row(&help, "Close help");
        let key_x = find_cell(&help, key_y, "?");
        assert_eq!(help[(key_x, key_y)].fg, colors.accent);
        assert_eq!(help[(key_x, key_y)].bg, colors.panel);
    }
}
