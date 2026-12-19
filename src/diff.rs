use ratatui::{
    style::Style,
    text::{Line, Span, Text},
};
use similar::{ChangeTag, TextDiff};

use crate::{model::Change, theme::palette};

pub fn render(change: &Change) -> Text<'static> {
    let colors = palette();
    if change.original == change.current {
        return Text::from(Span::styled(
            "No changes",
            Style::new().fg(colors.muted).bg(colors.bg),
        ));
    }
    let diff = TextDiff::from_lines(&change.original, &change.current);
    let count = diff.old_slices().len().max(diff.new_slices().len());
    let width = count.to_string().len();
    let number = |index: Option<usize>| index.map(|i| (i + 1).to_string()).unwrap_or_default();
    let mut text = Text::default();
    for hunk in diff.unified_diff().iter_hunks() {
        text.push_line(Line::from(Span::styled(
            hunk.header().to_string(),
            Style::new().fg(colors.accent).bg(colors.bg),
        )));
        for row in hunk.iter_changes() {
            let old = number(row.old_index());
            let new = number(row.new_index());
            let gutter = Span::styled(
                format!("{old:>width$} {new:>width$} "),
                Style::new().fg(colors.muted).bg(colors.bg),
            );
            let code = row
                .value()
                .trim_end_matches(['\r', '\n'])
                .replace('\t', "    ");
            let (body, fg) = match row.tag() {
                ChangeTag::Insert => (format!("+ {code}"), colors.running),
                ChangeTag::Delete => (format!("- {code}"), colors.error),
                ChangeTag::Equal => (format!("  {code}"), colors.text),
            };
            text.push_line(Line::from(vec![
                gutter,
                Span::styled(body, Style::new().fg(fg).bg(colors.bg)),
            ]));
            if row.missing_newline() {
                text.push_line(Line::from(Span::styled(
                    "\\ No newline at end of file",
                    Style::new().fg(colors.muted).bg(colors.bg),
                )));
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(old: &str, new: &str) -> Text<'static> {
        render(&Change {
            name: "example".into(),
            path: Default::default(),
            original: old.into(),
            current: new.into(),
        })
    }

    #[test]
    fn replacement_keeps_both_line_numbers_and_marks_the_missing_newline() {
        let colors = palette();
        let text = diff("a\nb\n", "a\nc");
        assert_eq!(text.lines[0].to_string(), "@@ -1,2 +1,2 @@");
        assert_eq!(text.lines[1].to_string(), "1 1   a");
        assert_eq!(text.lines[2].to_string(), "2   - b");
        assert_eq!(text.lines[3].to_string(), "  2 + c");
        assert_eq!(text.lines[0].spans[0].style.fg, Some(colors.accent));
        assert_eq!(text.lines[1].spans[0].style.fg, Some(colors.muted));
        assert_eq!(text.lines[2].spans[1].style.fg, Some(colors.error));
        assert_eq!(text.lines[3].spans[1].style.fg, Some(colors.running));
        assert_eq!(text.lines[1].spans[1].style.fg, Some(colors.text));
        assert!(text.lines[4].to_string().contains("No newline"));
        assert_eq!(text.lines[4].spans[0].style.fg, Some(colors.muted));
    }

    #[test]
    fn separates_distant_hunks_and_skips_unchanged_files() {
        let middle = "context\n".repeat(12);
        let text = diff(&middle, &format!("start\n{middle}end\n"));
        assert_eq!(text.height(), 10);
        assert_eq!(diff(&middle, &middle).to_string(), "No changes");
        assert_eq!(
            diff(&middle, &middle).lines[0].spans[0].style.fg,
            Some(palette().muted)
        );
    }
}
