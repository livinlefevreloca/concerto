mod app;
mod claude;
mod demo;
mod diff;
mod editor;
mod model;
mod theme;
mod ui;
mod workspace;

use std::{
    env,
    ffi::OsString,
    io::{self, IsTerminal, Write},
    time::{Duration, Instant},
};

use crossterm::event::{self, Event};
use ratatui::{DefaultTerminal, Frame};

use app::{Action, App};
use claude::Claude;
use workspace::{Repo, Slot};

const HELP: &str = "\
Concerto, a terminal manager for Claude Code sessions

Usage:
  cto [--demo]
  cto --live [--base <branch>]
  cto --live --resume <uuid> [--base <branch>]
  cto --help | --version

Default and --demo simulate sessions locally. No Claude connection is made.
Neovim edits temporary demo files. Diff, agent, and Neovim views are demo only.
All demo changes disappear on exit.

--live starts a real Claude session in a trusted git repository with commits.
Each session gets a private branch and a checkout under .worktrees/.
The worktree is created on the first send, not at launch or preview.
Your current branch is left unchanged. Nothing is merged automatically.
Worktrees are not deleted on exit. Quitting stops any active Claude turn.
Tools that need approval are denied. There is no permission prompt.

After a live session has a Claude ID, resume it from that worktree:
  cd .worktrees/concerto-<id>
  cto --live --resume <uuid>
Resume reuses the existing worktree and does not create a new branch.
On exit, Concerto prints each session ID, worktree path, and a quoted
resume command. Session titles stay in the TUI and are not printed.

s  Preview sessions    Enter  Switch    Esc  Cancel
a  Details             i      Compose   ?    Help
n  New live session    Ctrl-X Cancel turn    q  Quit
Demo only: d diff, e Neovim, a also lists agents and files

The default theme is dark Nocturne. CONCERTO_THEME=terminal uses
named terminal colors. NO_COLOR disables color.";

enum Launch {
    Demo,
    Live {
        base: Option<String>,
        resume: Option<String>,
    },
    Help,
    Version,
}

fn main() -> io::Result<()> {
    match parse_args(&env::args_os().skip(1).collect::<Vec<_>>())? {
        Launch::Demo => run_demo(),
        Launch::Live { base, resume } => run_live(base.as_deref(), resume.as_deref()),
        Launch::Help => writeln!(io::stdout(), "{HELP}"),
        Launch::Version => writeln!(io::stdout(), "cto {}", env!("CARGO_PKG_VERSION")),
    }
}

fn parse_args(args: &[OsString]) -> io::Result<Launch> {
    if args.is_empty() || args.len() == 1 && args[0] == "--demo" {
        return Ok(Launch::Demo);
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(Launch::Help);
    }
    if args.len() == 1 && (args[0] == "--version" || args[0] == "-V") {
        return Ok(Launch::Version);
    }

    let mut live = false;
    let mut demo = false;
    let mut base = None;
    let mut resume = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].to_str() {
            Some("--live") => live = true,
            Some("--demo") => demo = true,
            Some("--base") => {
                i += 1;
                let value = args.get(i).and_then(|arg| arg.to_str()).ok_or_else(usage)?;
                if value.is_empty() || value.starts_with('-') {
                    return Err(io::Error::other("Usage: --base needs a branch or commit"));
                }
                if base.replace(value.to_owned()).is_some() {
                    return Err(usage());
                }
            }
            Some("--resume") => {
                i += 1;
                let value = args.get(i).and_then(|arg| arg.to_str()).ok_or_else(usage)?;
                if !workspace::valid_session_id(value) {
                    return Err(io::Error::other(
                        "Usage: --resume needs a Claude session UUID",
                    ));
                }
                if resume.replace(value.to_owned()).is_some() {
                    return Err(usage());
                }
            }
            _ => return Err(usage()),
        }
        i += 1;
    }
    if demo || !live {
        return Err(usage());
    }
    Ok(Launch::Live { base, resume })
}

fn usage() -> io::Error {
    io::Error::other(
        "Usage: cto [--demo | --live [--base <branch>] [--resume <uuid>] | --help | --version]",
    )
}

fn run_demo() -> io::Result<()> {
    require_terminal()?;
    let root = tempfile::tempdir()?;
    let mut app = App::new(demo::sessions(root.path())?);
    // try_init installs a panic hook. Also restore on errors during partial setup.
    let mut playback = demo::Playback::new();
    let result = ratatui::try_init()
        .and_then(|mut terminal| run_loop(&mut terminal, &mut app, Driver::Demo(&mut playback)));
    result.and(ratatui::try_restore())
}

fn run_live(base: Option<&str>, resume_id: Option<&str>) -> io::Result<()> {
    let cwd = env::current_dir()?;
    let (repo, session, slot) = if let Some(id) = resume_id {
        let (repo, mut slot) = workspace::resume(&cwd, base)?;
        slot.session_id = Some(id.to_owned());
        let path = slot.worktree.clone().expect("resume binds a worktree");
        let session = workspace::blank_session(&repo.name, Some((id, &path)));
        (repo, session, slot)
    } else {
        let repo = workspace::open(&cwd, base)?;
        let session = workspace::blank_session(&repo.name, None);
        (repo, session, Slot::default())
    };
    require_terminal()?;
    let mut app = App::live(session, slot);
    if let Some(id) = resume_id {
        app.remember_session_id(0, id);
    }
    let mut claude = Claude::new();
    if let Some(id) = resume_id {
        claude.resume(0, id.to_owned());
    }
    let result = ratatui::try_init().and_then(|mut terminal| {
        run_loop(
            &mut terminal,
            &mut app,
            Driver::Live {
                claude: &mut claude,
                repo: &repo,
            },
        )
    });
    let restore = ratatui::try_restore();
    write!(io::stdout(), "{}", live_summary(&app, &claude))?;
    result.and(restore)
}

fn require_terminal() -> io::Result<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err(io::Error::other("cto requires an interactive terminal"));
    }
    Ok(())
}

fn draw(frame: &mut Frame, app: &mut App) {
    let max = ui::draw(frame, app);
    if app.preview.is_none() {
        let scroll = &mut app.sessions[app.active].scroll;
        *scroll = (*scroll).min(max);
    }
}

enum Driver<'a> {
    Demo(&'a mut demo::Playback),
    Live {
        claude: &'a mut Claude,
        repo: &'a Repo,
    },
}

fn run_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    mut driver: Driver<'_>,
) -> io::Result<()> {
    let start = Instant::now();
    loop {
        let elapsed = start.elapsed();
        app.tick = (elapsed.as_millis() / 100) as u64;
        let busy = match &mut driver {
            Driver::Demo(playback) => {
                playback.advance(&mut app.sessions, elapsed);
                playback.running()
            }
            Driver::Live { claude, .. } => {
                if claude.running() {
                    claude.poll(&mut app.sessions);
                }
                remember_session_ids(app, claude);
                claude.running()
            }
        };
        let width = terminal.draw(|frame| draw(frame, app))?.area.width;

        // Once background work has finished, block until the next input.
        if busy && !event::poll(Duration::from_millis(100))? {
            continue;
        }
        match event::read()? {
            Event::Resize(width, _) => app.resize(width),
            Event::Key(key) => match app.key(key, width) {
                Action::None => {}
                Action::Quit => return Ok(()),
                Action::Send => match &mut driver {
                    Driver::Demo(playback) => playback.send(app, start.elapsed()),
                    Driver::Live { claude, repo } => send_live(app, claude, repo),
                },
                Action::Cancel => {
                    if let Driver::Live { claude, .. } = &mut driver {
                        let index = app.active;
                        if !claude.cancel(index, &mut app.sessions[index]) {
                            app.notice = "No active turn".into();
                        }
                    }
                }
                Action::Edit(i) => edit_file(terminal, app, i)?,
            },
            _ => {}
        }
    }
}

fn send_live(app: &mut App, claude: &mut Claude, repo: &Repo) {
    let index = app.active;
    if app.worktree(index).is_none() {
        match workspace::prepare(repo) {
            Ok(slot) => app.bind_worktree(index, slot),
            Err(error) => {
                app.notice = format!("ERROR: {error}");
                app.sessions[index]
                    .transcript
                    .push(format!("ERROR  {error}"));
                return;
            }
        }
    }
    let cwd = app
        .worktree(index)
        .cloned()
        .expect("worktree exists after prepare");
    let prompt = app.sessions[index].draft.clone();
    match claude.send(index, &cwd, &mut app.sessions[index]) {
        Ok(()) => app.name_from_prompt(index, &prompt),
        Err(error) => app.notice = format!("ERROR: {error}"),
    }
    if let Some(id) = claude.session_id(index) {
        app.remember_session_id(index, id);
    }
}

fn remember_session_ids(app: &mut App, claude: &Claude) {
    for index in 0..app.sessions.len() {
        if let Some(id) = claude.session_id(index) {
            app.remember_session_id(index, id);
        }
    }
}

fn edit_file(terminal: &mut DefaultTerminal, app: &mut App, i: usize) -> io::Result<()> {
    let file = &mut app.sessions[app.active].files[i];
    app.notice = match editor::edit(terminal, file) {
        Ok(()) => "Demo edit · temporary file".into(),
        Err(error) if !crossterm::terminal::is_raw_mode_enabled()? => {
            return Err(error);
        }
        Err(error) => format!("ERROR: {error}"),
    };
    Ok(())
}

fn live_summary(app: &App, claude: &Claude) -> String {
    let mut out = String::from("Concerto live sessions\n");
    for index in 0..app.sessions.len() {
        out.push_str(&format!("Session {}\n", index + 1));
        let id = claude.session_id(index).or_else(|| {
            app.slots
                .get(index)
                .and_then(|slot| slot.session_id.as_deref())
        });
        match id {
            Some(id) => out.push_str(&format!("  id        {id}\n")),
            None => out.push_str("  id        none yet\n"),
        }
        match app.worktree(index) {
            Some(path) => {
                out.push_str(&format!("  worktree  {}\n", path.display()));
                if let Some(command) = id.and_then(|id| workspace::resume_command(path, id)) {
                    out.push_str(&format!("  resume    {command}\n"));
                }
            }
            None => out.push_str("  worktree  not created\n"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};
    use std::{fs, path::Path, process::Command};

    #[test]
    fn a_short_preview_cannot_reset_either_sessions_scroll() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::new(demo::sessions(root.path()).unwrap());
        let mut terminal = Terminal::new(TestBackend::new(130, 24)).unwrap();
        app.sessions[0].scroll = 42;
        app.sessions[1].scroll = 13;
        app.sessions[1].transcript.clear();
        app.focus = app::Pane::Sessions;
        app.preview = Some(1);
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert_eq!(app.sessions[0].scroll, 42);
        assert_eq!(app.sessions[1].scroll, 13);
        app.key(event::KeyCode::Enter.into(), 130);
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert_eq!(app.sessions[0].scroll, 42);
        assert_eq!(app.sessions[1].scroll, 0);
    }

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_keeps_demo_default_and_accepts_live_flags() {
        assert!(matches!(parse_args(&args(&[])).unwrap(), Launch::Demo));
        assert!(matches!(
            parse_args(&args(&["--demo"])).unwrap(),
            Launch::Demo
        ));
        match parse_args(&args(&["--live", "--base", "master"])).unwrap() {
            Launch::Live { base, resume } => {
                assert_eq!(base.as_deref(), Some("master"));
                assert_eq!(resume, None);
            }
            _ => panic!("expected live"),
        }
        match parse_args(&args(&[
            "--live",
            "--resume",
            "123e4567-e89b-12d3-a456-426614174000",
        ]))
        .unwrap()
        {
            Launch::Live { resume, .. } => {
                assert_eq!(
                    resume.as_deref(),
                    Some("123e4567-e89b-12d3-a456-426614174000")
                );
            }
            _ => panic!("expected live"),
        }
        assert!(parse_args(&args(&["--resume", "123e4567-e89b-12d3-a456-426614174000"])).is_err());
        assert!(parse_args(&args(&["--live", "--resume", "nope"])).is_err());
        assert!(parse_args(&args(&["--demo", "--live"])).is_err());
    }

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git_ok(dir.path(), &["init", "-b", "master"]);
        fs::write(dir.path().join("README"), "hello\n").unwrap();
        git_ok(dir.path(), &["add", "README"]);
        git_ok(
            dir.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "init",
            ],
        );
        dir
    }

    #[test]
    fn live_launch_does_not_create_a_worktree_before_send() {
        let repo = init_repo();
        let opened = workspace::open(repo.path(), None).unwrap();
        let app = App::live(
            workspace::blank_session(&opened.name, None),
            Slot::default(),
        );
        assert!(app.live);
        assert_eq!(app.sessions.len(), 1);
        assert!(
            app.sessions[0]
                .transcript
                .iter()
                .all(|line| !line.contains("simulated"))
        );
        assert!(app.worktree(0).is_none());
        assert!(!repo.path().join(".worktrees").exists());
        let slot = workspace::prepare(&opened).unwrap();
        assert!(
            slot.worktree
                .unwrap()
                .starts_with(opened.root.join(".worktrees"))
        );
    }

    #[test]
    fn help_covers_live_limits_and_demo_only_views() {
        for text in [
            "trusted git repository",
            "Quitting stops any active Claude turn",
            "Tools that need approval are denied",
            "Nothing is merged automatically",
            "Diff, agent, and Neovim views are demo only",
            "quoted",
            "CONCERTO_THEME=terminal",
            "NO_COLOR",
        ] {
            assert!(HELP.contains(text), "missing {text}");
        }
    }

    #[test]
    fn quit_summary_quotes_resume_and_omits_prompt_titles() {
        let mut app = App::live(
            workspace::blank_session("repo", None),
            Slot {
                worktree: Some("/tmp/my repo/.worktrees/concerto-ab".into()),
                branch: Some("concerto/ab".into()),
                session_id: Some("123e4567-e89b-12d3-a456-426614174000".into()),
                named: true,
            },
        );
        app.sessions[0].title = "secret prompt text".into();
        let summary = live_summary(&app, &Claude::new());
        assert!(!summary.contains("secret prompt text"));
        assert!(summary.contains("123e4567-e89b-12d3-a456-426614174000"));
        assert!(summary.contains(
            "cd '/tmp/my repo/.worktrees/concerto-ab' && cto --live --resume 123e4567-e89b-12d3-a456-426614174000"
        ));
        app.slots[0].session_id = Some("abc; rm -rf /".into());
        let unsafe_summary = live_summary(&app, &Claude::new());
        assert!(!unsafe_summary.contains("cd "));
        assert!(!unsafe_summary.contains("--resume"));
    }
}
