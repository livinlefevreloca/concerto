use std::{fs, io, process::Command};

use crossterm::{
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};
use ratatui::DefaultTerminal;
use similar::{DiffTag, TextDiff};

use crate::model::Change;

fn nvim(change: &Change) -> Command {
    let diff = TextDiff::from_lines(&change.original, &change.current);
    let line = diff
        .ops()
        .iter()
        .find(|op| op.tag() != DiffTag::Equal)
        .map_or(1, |op| op.new_range().start + 1)
        .min(diff.new_slices().len().max(1));
    let mut command = Command::new("nvim");
    command.arg(format!("+{line}")).arg("--").arg(&change.path);
    command
}

pub fn edit(terminal: &mut DefaultTerminal, change: &mut Change) -> io::Result<()> {
    let mut command = nvim(change);
    terminal.show_cursor()?;
    let result = ratatui::try_restore().and_then(|()| {
        command
            .status()
            .map_err(|e| io::Error::new(e.kind(), format!("Could not run nvim: {e}")))
    });

    // Resume before propagating an editor error, without installing another panic hook.
    let raw = enable_raw_mode();
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    raw?;
    terminal.clear()?;

    let status = result?;
    change.current = fs::read_to_string(&change.path)
        .map_err(|e| io::Error::new(e.kind(), format!("Could not reload {}: {e}", change.name)))?;
    if !status.success() {
        return Err(io::Error::other(format!("nvim: {status}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_the_current_line_and_passes_the_path_as_one_argument() {
        let dir = tempfile::tempdir().unwrap();
        let mut change = Change {
            name: "demo".into(),
            path: dir.path().join("-example file.rs"),
            original: "a\nb\nc\n".into(),
            current: String::new(),
        };
        for (current, line) in [
            ("a\nnew\nb\nc\n", "+2"),
            ("a\nb\nnew\n", "+3"),
            ("a\nb\n", "+2"),
            ("a\nb\nc\n", "+1"),
            ("", "+1"),
        ] {
            change.current = current.into();
            let command = nvim(&change);
            assert_eq!(command.get_program(), "nvim");
            assert_eq!(
                command.get_args().collect::<Vec<_>>(),
                [line.as_ref(), "--".as_ref(), change.path.as_os_str()]
            );
        }
    }
}
