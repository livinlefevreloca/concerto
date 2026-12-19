use crate::{
    model::{Session, View},
    workspace::{self, Slot},
};
use crossterm::event::{KeyCode, KeyCode::*, KeyEvent, KeyEventKind, KeyModifiers};
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pane {
    Sessions,
    Main,
    Details,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    None,
    Quit,
    Edit(usize),
    Send,
    Cancel,
}

pub struct App {
    pub sessions: Vec<Session>,
    pub active: usize,
    pub focus: Pane,
    pub preview: Option<usize>,
    pub left: bool,
    pub right: bool,
    pub insert: bool,
    pub help: bool,
    pub notice: String,
    pub tick: u64,
    pub live: bool,
    pub slots: Vec<Slot>,
    previous: Option<usize>,
    before_picker: Pane,
}

impl App {
    pub fn new(sessions: Vec<Session>) -> Self {
        assert!(!sessions.is_empty(), "expected at least one session");
        Self {
            sessions,
            active: 0,
            focus: Pane::Main,
            preview: None,
            left: true,
            right: true,
            insert: false,
            help: false,
            notice: String::new(),
            tick: 0,
            live: false,
            slots: Vec::new(),
            previous: None,
            before_picker: Pane::Main,
        }
    }

    pub fn live(session: Session, slot: Slot) -> Self {
        let mut app = Self::new(vec![session]);
        app.live = true;
        app.slots.push(slot);
        app
    }

    pub fn slot(&self) -> Option<&Slot> {
        self.slots.get(self.preview.unwrap_or(self.active))
    }

    pub fn add_live_session(&mut self) {
        let project = self.sessions[0].project.clone();
        self.sessions.push(workspace::blank_session(&project, None));
        self.slots.push(Slot::default());
        let index = self.sessions.len() - 1;
        self.switch(index);
        self.notice = format!(
            "Session {}. Worktree is created on the first send.",
            index + 1
        );
    }

    pub fn bind_worktree(&mut self, index: usize, slot: Slot) {
        if let Some(current) = self.slots.get_mut(index) {
            current.worktree = slot.worktree;
            current.branch = slot.branch;
        }
    }

    pub fn remember_session_id(&mut self, index: usize, id: &str) {
        if let Some(current) = self.slots.get_mut(index)
            && current.session_id.as_deref() != Some(id)
        {
            current.session_id = Some(id.to_owned());
        }
    }

    pub fn name_from_prompt(&mut self, index: usize, prompt: &str) {
        let Some(slot) = self.slots.get_mut(index) else {
            return;
        };
        if slot.named {
            return;
        }
        slot.named = true;
        if let Some(session) = self.sessions.get_mut(index) {
            session.title = workspace::short_title(prompt);
        }
    }

    pub fn worktree(&self, index: usize) -> Option<&PathBuf> {
        self.slots
            .get(index)
            .and_then(|slot| slot.worktree.as_ref())
    }

    pub fn shown(&self) -> &Session {
        &self.sessions[self.preview.unwrap_or(self.active)]
    }

    pub fn panes(&self, width: u16) -> (bool, bool) {
        let picker = self.focus == Pane::Sessions;
        let details = self.focus == Pane::Details;
        match width {
            120.. => (self.left || picker, self.right || details),
            80.. if self.focus == Pane::Main => (self.left, !self.left && self.right),
            _ => (picker, details),
        }
    }

    pub fn resize(&mut self, width: u16) {
        // Visibility follows focus at every width. Resizing must not change preferences.
        let (left, right) = self.panes(width);
        debug_assert!(self.focus != Pane::Sessions || left);
        debug_assert!(self.focus != Pane::Details || right);
    }

    fn focus(&mut self, pane: Pane) {
        if self.focus == pane {
            return;
        }
        if pane == Pane::Sessions {
            self.before_picker = self.focus;
            self.preview = Some(self.active);
        } else {
            self.preview = None;
        }
        self.focus = pane;
    }

    fn switch(&mut self, index: usize) {
        if index >= self.sessions.len() {
            return;
        }
        if index != self.active {
            self.previous = Some(self.active);
            self.active = index;
        }
        self.focus(Pane::Main);
    }

    fn open(&mut self, view: View) {
        self.focus(Pane::Main);
        let session = &mut self.sessions[self.active];
        if session.view != view {
            session.view = view;
            session.scroll = 0;
        }
        match view {
            View::Agent(i) => session.selected = i,
            View::Diff(i) => session.selected = session.agents.len() + i,
            View::Chat => {}
        }
    }

    fn file(&self) -> Option<usize> {
        let s = self.shown();
        match (self.focus, s.view) {
            (Pane::Main, View::Diff(i)) => Some(i),
            _ => s.selected.checked_sub(s.agents.len()),
        }
        .filter(|&i| i < s.files.len())
    }

    fn navigate(&mut self, code: KeyCode) {
        let s = &mut self.sessions[self.active];
        if let Some(i) = self.preview {
            match code {
                Enter => self.switch(i),
                Esc => self.focus(self.before_picker),
                _ => self.preview = Some(selection(code, i, self.sessions.len())),
            }
        } else if self.focus == Pane::Details {
            let count = s.agents.len() + s.files.len();
            match code {
                Esc => self.focus(Pane::Main),
                Enter if s.selected < count => {
                    let view = match s.selected.checked_sub(s.agents.len()) {
                        Some(i) => View::Diff(i),
                        None => View::Agent(s.selected),
                    };
                    self.open(view);
                }
                _ => s.selected = selection(code, s.selected, count),
            }
        } else if code == Esc {
            self.open(View::Chat);
        } else {
            let from_top = matches!(s.view, View::Diff(_));
            let up = matches!(code, Char('k') | Up | Char('g'));
            // The main loop clamps usize::MAX to the last available row.
            s.scroll = match code {
                Char('g' | 'G') if up == from_top => 0,
                Char('g' | 'G') => usize::MAX,
                Char('j' | 'k') | Down | Up if up == from_top => s.scroll.saturating_sub(1),
                Char('j' | 'k') | Down | Up => s.scroll.saturating_add(1),
                _ => s.scroll,
            };
        }
    }

    pub fn key(&mut self, key: KeyEvent, width: u16) -> Action {
        if key.kind == KeyEventKind::Release {
            return Action::None;
        }
        self.notice.clear();
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            if key.code == Char('c') {
                return Action::Quit;
            }
            if key.code == Char('x')
                && self.live
                && !self.insert
                && !self.help
                && self.preview.is_none()
            {
                return Action::Cancel;
            }
            // Crossterm decodes the Unix Ctrl-] byte (0x1d) as Ctrl-5.
            if matches!(key.code, Char(']' | '5'))
                && !self.insert
                && !self.help
                && let Some(i) = self.previous
            {
                self.switch(i);
            }
            return Action::None;
        }
        if !(key.modifiers - KeyModifiers::SHIFT).is_empty() {
            return Action::None;
        }
        if !self.insert && key.code == Char('q') {
            return Action::Quit;
        }
        if self.help {
            if matches!(key.code, Esc | Char('?')) {
                self.help = false;
            }
            return Action::None;
        }
        if self.insert {
            let draft = &mut self.sessions[self.active].draft;
            match key.code {
                Esc => self.insert = false,
                Enter if !draft.trim().is_empty() => {
                    self.insert = false;
                    return Action::Send;
                }
                Backspace => {
                    draft.pop();
                }
                Char(c) if !c.is_control() => draft.push(c),
                _ => {}
            }
            return Action::None;
        }

        let (left, right) = self.panes(width);
        match key.code {
            Char('?') => self.help = true,
            Char(c @ '1'..='9') => self.switch(c as usize - '1' as usize),
            Char('s') => self.focus(Pane::Sessions),
            Char('a') => self.focus(Pane::Details),
            Tab => self.focus(match self.focus {
                Pane::Main if right => Pane::Details,
                Pane::Main | Pane::Details if left => Pane::Sessions,
                _ => Pane::Main,
            }),
            Char('[') => {
                self.left = !left;
                if self.focus == Pane::Sessions {
                    self.focus(self.before_picker);
                } else if self.left && !self.panes(width).0 {
                    self.focus(Pane::Sessions);
                }
            }
            Char(']') => {
                self.right = !right;
                if self.focus == Pane::Details {
                    self.focus(Pane::Main);
                } else if self.right && !self.panes(width).1 {
                    self.focus(Pane::Details);
                }
            }
            code if self.preview.is_some() => self.navigate(code),
            Char('n') if self.live => self.add_live_session(),
            Char('i') => {
                self.open(View::Chat);
                self.insert = true;
            }
            Char('d' | 'e') if self.live => {
                self.notice = "Diff and Neovim are demo only".into();
            }
            Char(c @ ('d' | 'e')) => match (c, self.file()) {
                ('e', Some(i)) => return Action::Edit(i),
                ('d', Some(i)) => self.open(View::Diff(i)),
                ('d', None) if self.focus == Pane::Main && !self.shown().files.is_empty() => {
                    self.open(View::Diff(0));
                }
                _ => self.notice = "Select a file first".into(),
            },
            code => self.navigate(code),
        }
        Action::None
    }
}

fn selection(code: KeyCode, i: usize, len: usize) -> usize {
    match code {
        Char('j') | Down => (i + 1).min(len.saturating_sub(1)),
        Char('k') | Up => i.saturating_sub(1),
        _ => i,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let root = tempfile::tempdir().unwrap();
        App::new(crate::demo::sessions(root.path()).unwrap())
    }

    fn press(app: &mut App, code: KeyCode) -> Action {
        app.key(code.into(), 140)
    }

    #[test]
    fn cancel_restores_focus_and_never_edits_either_session() {
        let mut app = app();
        app.sessions[0].draft = "unfinished".into();
        app.sessions[0].view = View::Agent(0);
        app.sessions[0].scroll = 7;
        app.sessions[1].view = View::Diff(0);
        app.sessions[1].scroll = 2;
        for code in [Char('a'), Char('s'), Down, Char('i'), Char('e')] {
            assert_eq!(press(&mut app, code), Action::None);
        }
        assert_eq!(app.active, 0);
        assert_eq!(app.preview, Some(1));
        assert_eq!(app.shown().view, View::Diff(0));
        assert_eq!(app.shown().scroll, 2);
        assert!(!app.insert);
        press(&mut app, Esc);
        assert_eq!(app.focus, Pane::Details);
        assert_eq!(app.preview, None);
        assert_eq!(app.shown().draft, "unfinished");
        assert_eq!(app.shown().view, View::Agent(0));
        assert_eq!(app.shown().scroll, 7);
    }

    #[test]
    fn only_committed_switches_update_previous() {
        let mut app = app();
        for code in [Char('s'), Char('j'), Char('j'), Enter] {
            press(&mut app, code);
        }
        assert_eq!(app.active, 2);
        assert_eq!(app.focus, Pane::Main);
        assert_eq!(app.preview, None);
        press(&mut app, Char('2'));
        press(&mut app, Char('9'));
        assert_eq!(app.active, 1);
        app.key(KeyEvent::new(Char('5'), KeyModifiers::CONTROL), 140);
        assert_eq!(app.active, 2);
        app.key(KeyEvent::new(Char(']'), KeyModifiers::CONTROL), 140);
        assert_eq!(app.active, 1);
    }

    #[test]
    fn draft_treats_shortcuts_as_text_and_survives_escape() {
        let mut app = app();
        press(&mut app, Char('i'));
        for c in "q[]?s2é".chars() {
            assert_eq!(press(&mut app, Char(c)), Action::None);
        }
        press(&mut app, Backspace);
        press(&mut app, Esc);
        assert!(!app.insert);
        assert_eq!(app.shown().draft, "q[]?s2");
        press(&mut app, Char('i'));
        assert_eq!(
            app.key(KeyEvent::new(Char('c'), KeyModifiers::CONTROL), 140),
            Action::Quit
        );
        assert_eq!(press(&mut app, Enter), Action::Send);
        assert_eq!(app.shown().draft, "q[]?s2");
    }

    #[test]
    fn details_index_files_after_agents_and_scroll_from_the_correct_edge() {
        let mut app = app();
        press(&mut app, Char('k'));
        assert_eq!(app.shown().scroll, 1);
        press(&mut app, Char('a'));
        press(&mut app, Enter);
        assert_eq!(app.shown().view, View::Agent(0));
        press(&mut app, Up);
        assert_eq!(app.shown().scroll, 1);
        press(&mut app, Char('G'));
        assert_eq!(app.shown().scroll, 0);
        press(&mut app, Char('a'));
        for _ in 0..app.shown().agents.len() {
            press(&mut app, Char('j'));
        }
        assert_eq!(press(&mut app, Char('e')), Action::Edit(0));
        press(&mut app, Enter);
        assert_eq!(app.shown().view, View::Diff(0));
        press(&mut app, Down);
        assert_eq!(app.shown().scroll, 1);
        press(&mut app, Char('g'));
        assert_eq!(app.shown().scroll, 0);
        press(&mut app, Esc);
        assert_eq!(app.shown().view, View::Chat);
    }

    #[test]
    fn details_file_shortcuts_only_target_the_highlighted_file() {
        let mut app = app();
        press(&mut app, Char('d'));
        assert_eq!(app.shown().view, View::Diff(0));
        press(&mut app, Char('a'));
        press(&mut app, Up);
        assert_eq!(press(&mut app, Char('e')), Action::None);
        press(&mut app, Char('d'));
        assert_eq!(app.focus, Pane::Details);
        assert!(app.shown().selected < app.shown().agents.len());
        press(&mut app, Down);
        press(&mut app, Down);
        assert_eq!(press(&mut app, Char('e')), Action::Edit(1));
        press(&mut app, Char('d'));
        assert_eq!(app.shown().view, View::Diff(1));
    }

    #[test]
    fn narrow_panes_follow_focus_without_overwriting_preferences() {
        let mut app = app();
        assert_eq!(app.panes(120), (true, true));
        assert_eq!(app.panes(80), (true, false));
        assert_eq!(app.panes(60), (false, false));
        press(&mut app, Char(']'));
        press(&mut app, Tab);
        assert_eq!(app.focus, Pane::Sessions);
        app.resize(60);
        assert_eq!(app.panes(60), (true, false));
        app.key(Char('a').into(), 60);
        assert_eq!(app.panes(60), (false, true));
        app.key(Esc.into(), 60);
        app.resize(140);
        assert_eq!(app.panes(140), (true, false));
    }

    fn live_app() -> App {
        App::live(workspace::blank_session("repo", None), Slot::default())
    }

    #[test]
    fn live_n_appends_sessions_and_keeps_indexes_stable() {
        let mut app = live_app();
        assert_eq!(press(&mut app, Char('n')), Action::None);
        assert_eq!(app.sessions.len(), 2);
        assert_eq!(app.slots.len(), 2);
        assert_eq!(app.active, 1);
        press(&mut app, Char('1'));
        assert_eq!(app.active, 0);
        press(&mut app, Char('n'));
        assert_eq!(app.sessions.len(), 3);
        assert_eq!(app.active, 2);
        assert_eq!(app.sessions[0].title, "New session");
        assert_eq!(app.sessions[1].title, "New session");
        app.name_from_prompt(0, "Bound retries on the worker");
        app.name_from_prompt(1, "猫の行列を止めて再試行を制限する");
        app.name_from_prompt(0, "later prompt must not rename");
        assert_eq!(app.sessions[0].title, "Bound retries on the ...");
        assert_eq!(app.sessions[1].title, "猫の行列を止めて再試行を制限する");
    }

    #[test]
    fn live_diff_and_edit_shortcuts_are_inert() {
        let mut app = live_app();
        assert_eq!(press(&mut app, Char('d')), Action::None);
        assert_eq!(app.notice, "Diff and Neovim are demo only");
        assert_eq!(press(&mut app, Char('e')), Action::None);
        assert_eq!(app.shown().view, View::Chat);
        press(&mut app, Char('a'));
        assert_eq!(app.focus, Pane::Details);
    }

    #[test]
    fn session_id_is_stored_only_when_it_changes() {
        let mut app = live_app();
        app.remember_session_id(0, "123e4567-e89b-12d3-a456-426614174000");
        let first = app.slots[0].session_id.as_ref().unwrap().as_ptr();
        app.remember_session_id(0, "123e4567-e89b-12d3-a456-426614174000");
        assert_eq!(app.slots[0].session_id.as_ref().unwrap().as_ptr(), first);
    }

    #[test]
    fn live_shortcuts_do_not_fire_during_insert_or_preview() {
        let mut app = live_app();
        press(&mut app, Char('n'));
        press(&mut app, Char('i'));
        assert_eq!(press(&mut app, Char('n')), Action::None);
        assert_eq!(app.sessions.len(), 2);
        assert_eq!(app.shown().draft, "n");
        assert_eq!(
            app.key(KeyEvent::new(Char('x'), KeyModifiers::CONTROL), 140),
            Action::None
        );
        press(&mut app, Esc);
        press(&mut app, Char('s'));
        press(&mut app, Char('k'));
        assert_eq!(app.preview, Some(0));
        assert_eq!(press(&mut app, Char('n')), Action::None);
        assert_eq!(app.sessions.len(), 2);
        assert_eq!(
            app.key(KeyEvent::new(Char('x'), KeyModifiers::CONTROL), 140),
            Action::None
        );
        press(&mut app, Esc);
        assert_eq!(
            app.key(KeyEvent::new(Char('x'), KeyModifiers::CONTROL), 140),
            Action::Cancel
        );
    }

    #[test]
    fn demo_ignores_live_session_shortcuts() {
        let mut app = app();
        let count = app.sessions.len();
        press(&mut app, Char('n'));
        assert_eq!(app.sessions.len(), count);
        assert_eq!(
            app.key(KeyEvent::new(Char('x'), KeyModifiers::CONTROL), 140),
            Action::None
        );
    }
}
