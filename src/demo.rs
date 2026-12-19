use std::{fs, io, mem, path::Path, time::Duration};

use crate::{
    app::App,
    model::{Agent, Change, Session, Status, Status::*, View},
};

fn lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn agent(name: &str, status: Status, transcript: &str) -> Agent {
    Agent {
        name: name.into(),
        status,
        transcript: lines(transcript),
    }
}

fn change(root: &Path, name: &str, original: &str, current: &str) -> io::Result<Change> {
    let path = root.join(name);
    fs::write(&path, current)?;
    Ok(Change {
        name: name.into(),
        path,
        original: original.into(),
        current: current.into(),
    })
}

pub fn sessions(root: &Path) -> io::Result<Vec<Session>> {
    Ok(vec![
        Session {
            project: "relay".into(),
            title: "Bound retries".into(),
            status: Running,
            transcript: lines(
                "You  Why does the queue fill up when the delivery API slows down?

Claude  I traced a single job through the worker log.
  ▸ 09:42:01.000  POST /deliveries  503
  ▸ 09:42:01.100  POST /deliveries  503
  ▸ 09:42:01.200  POST /deliveries  503

Claude  Each job can make ten attempts in under a second. When several workers hit the same outage they keep the API busy with retries.

You  Stop the worker from hammering a slow endpoint. Keep the first retry fast.

Claude  The worker waits 100 ms after every failure. I'll keep that first delay, then double it up to 5 seconds.
  ▸ Read worker.rs and retry.rs
  ▸ Backoff is updating the delay calculation
  ▸ Test runner is checking the cap and large attempt counts

Claude  The retry budget stays at ten attempts. Only the spacing changes.
  ▸ Edited retry.rs
  ▸ Edited retry_test.rs
  ▸ Running the worker tests",
            ),
            agents: vec![
                agent("Backoff", Running, "The worker counts attempts from zero.
I capped the exponent before shifting to avoid overflow.
Checking the sequence against the retry budget."),
                agent("Test runner", Running, "The old implementation returns 100 ms for attempt 1.
Added cases for the second delay, the cap and u32::MAX.
Running retry_test.rs."),
            ],
            files: vec![
                change(root, "retry.rs",
                    "pub fn delay_ms(_attempt: u32) -> u64 {\n    100\n}\n",
                    "const MAX_DELAY_MS: u64 = 5_000;

pub fn delay_ms(attempt: u32) -> u64 {
    let delay = 100_u64 << attempt.min(6);
    delay.min(MAX_DELAY_MS)
}
")?,
                change(root, "retry_test.rs",
                    "#[test]\nfn delays() {\n    assert_eq!(delay_ms(0), 100);\n}\n",
                    "#[test]
fn delays() {
    assert_eq!(delay_ms(0), 100);
    assert_eq!(delay_ms(1), 200);
    assert_eq!(delay_ms(6), 5_000);
    assert_eq!(delay_ms(u32::MAX), 5_000);
}
")?,
            ],
            draft: String::new(),
            view: View::Chat,
            scroll: 0,
            selected: 0,
        },
        Session {
            project: "atlas".into(),
            title: "Empty search".into(),
            status: Running,
            transcript: lines(
                "You  The search page looks broken when there are no matches. Can we tell people what to try?

Claude  I'll add a hint below the result count. It should only appear after the search finishes.
  ▸ Read results.ts and results.css
  ▸ Copy proposed a shorter message
  ▸ Edited results.ts and results.css

Claude  I'm checking that the hint disappears on the next search and doesn't flash during loading.",
            ),
            agents: vec![
                agent("Copy", Done, "The heading already says 'No results'.\nUse the hint to suggest a shorter query or fewer filters."),
                agent("UI checks", Running, "Loaded the page with zero results.\nChecking the transition from empty to loading to populated."),
            ],
            files: vec![
                change(root, "results.ts",
                    "export function hint(count: number) {\n  return count ? '' : 'No results';\n}\n",
                    "export function hint(count: number, loading: boolean) {
  if (loading || count > 0) return '';
  return 'Try fewer keywords or clear a filter.';
}
")?,
                change(root, "results.css",
                    ".hint {\n  color: #aaa;\n}\n",
                    ".hint {\n  color: #525252;\n  max-width: 36ch;\n}\n")?,
            ],
            draft: String::new(),
            view: View::Chat,
            scroll: 0,
            selected: 0,
        },
        Session {
            project: "ledger".into(),
            title: "Daily totals".into(),
            status: Done,
            transcript: lines(
                "You  Why does the daily export show totals that are higher than the dashboard?

Claude  The export includes canceled orders. The dashboard counts paid orders only.
  ▸ Compared daily.sql with the dashboard query
  ▸ Filtered the export to paid orders
  ▸ Replayed a day with two paid orders and one cancellation

Claude  Both reports now show $42.00 for that day. The canceled $8.00 order no longer contributes to the total.",
            ),
            agents: vec![
                agent("Reconcile", Done, "Dashboard: $42.00\nExport before fix: $50.00\nExport after fix: $42.00\nThe $8.00 difference matches the canceled order."),
            ],
            files: vec![
                change(root, "daily.sql",
                    "SELECT day, SUM(amount) AS total\nFROM orders\nGROUP BY day;\n",
                    "SELECT day, SUM(amount) AS total\nFROM orders\nWHERE status = 'paid'\nGROUP BY day;\n")?,
            ],
            draft: String::new(),
            view: View::Chat,
            scroll: 0,
            selected: 0,
        },
    ])
}

enum Update {
    Agent(usize, &'static str),
    Reply(&'static str),
}

pub struct Playback {
    // Elapsed time, session index, and the next transcript entry.
    events: Vec<(Duration, usize, Update)>,
}

impl Playback {
    pub fn new() -> Self {
        use Update::{Agent, Reply};
        let sec = Duration::from_secs;
        Self {
            events: vec![
                (
                    sec(2),
                    0,
                    Agent(0, "The seventh retry hits the 5 second cap."),
                ),
                (
                    sec(4),
                    1,
                    Agent(1, "No hint while loading or with results."),
                ),
                (
                    sec(6),
                    1,
                    Reply("Should I add a button to clear all filters?"),
                ),
                (sec(8), 0, Agent(1, "All four delay checks passed.")),
                (
                    sec(11),
                    0,
                    Reply("Should I add jitter to stagger retries across workers?"),
                ),
            ],
        }
    }

    pub fn running(&self) -> bool {
        !self.events.is_empty()
    }

    pub fn send(&mut self, app: &mut App, elapsed: Duration) {
        let session = &mut app.sessions[app.active];
        let draft = mem::take(&mut session.draft);
        session.transcript.push(format!("You  {draft}"));
        session.status = Running;
        self.events.push((
            elapsed + Duration::from_secs(1),
            app.active,
            Update::Reply(
                "[simulated] Message received locally. No model is connected in this demo.",
            ),
        ));
        self.events.sort_by_key(|event| event.0);
    }

    pub fn advance(&mut self, sessions: &mut [Session], elapsed: Duration) {
        let ready = self.events.partition_point(|event| event.0 <= elapsed);
        for (_, index, event) in self.events.drain(..ready) {
            let session = &mut sessions[index];
            let line = match event {
                Update::Agent(i, report) => {
                    let agent = &mut session.agents[i];
                    agent.status = Done;
                    agent.transcript.push(report.into());
                    format!("  ▸ {}: {report}", agent.name)
                }
                Update::Reply(text) => format!("Claude  {text}"),
            };
            session.transcript.push(line);
        }
        for (index, session) in sessions.iter_mut().enumerate() {
            if session.status == Running && !self.events.iter().any(|event| event.1 == index) {
                session.status = Waiting;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Action, Pane};
    use crossterm::event::KeyCode::{Char, Down, Enter};

    #[test]
    fn each_file_is_a_temporary_copy_of_the_edited_version() {
        let root = tempfile::tempdir().unwrap();
        let sessions = sessions(root.path()).unwrap();
        for file in sessions.iter().flat_map(|s| &s.files) {
            assert!(file.path.starts_with(root.path()));
            assert_ne!(file.original, file.current);
            assert_eq!(fs::read_to_string(&file.path).unwrap(), file.current);
        }
        root.close().unwrap();
        assert!(!sessions[0].files[0].path.exists());
    }

    #[test]
    fn playback_progresses_during_preview_then_stops() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::new(sessions(root.path()).unwrap());
        let mut playback = Playback::new();
        app.sessions[0].draft = "not sent".into();
        app.sessions[1].scroll = 3;
        app.key(Char('s').into(), 130);
        app.key(Down.into(), 130);
        playback.advance(&mut app.sessions, Duration::from_secs(6));
        assert_eq!(app.focus, Pane::Sessions);
        assert_eq!(app.active, 0);
        assert_eq!(app.preview, Some(1));
        assert_eq!(app.shown().scroll, 3);
        assert_eq!(app.shown().status, Waiting);
        assert_eq!(app.sessions[0].agents[0].status, Done);
        assert_eq!(app.sessions[0].status, Running);
        assert_eq!(app.sessions[0].draft, "not sent");
        playback.advance(&mut app.sessions, Duration::from_secs(12));
        assert!(!playback.running());
        let count = app.sessions[0].transcript.len();
        playback.advance(&mut app.sessions, Duration::from_secs(120));
        assert_eq!(app.sessions[0].transcript.len(), count);
    }

    #[test]
    fn reply_follows_the_sender_after_switching_sessions() {
        let root = tempfile::tempdir().unwrap();
        let mut app = App::new(sessions(root.path()).unwrap());
        let mut playback = Playback::new();
        for c in "3ihi".chars() {
            app.key(Char(c).into(), 130);
        }
        assert_eq!(app.key(Enter.into(), 130), Action::Send);
        playback.send(&mut app, Duration::ZERO);
        assert!(app.shown().draft.is_empty());
        assert_eq!(app.shown().status, Running);
        assert_eq!(app.shown().transcript.last().unwrap(), "You  hi");
        app.key(Char('1').into(), 130);
        let count = app.shown().transcript.len();
        playback.advance(&mut app.sessions, Duration::from_secs(1));
        assert_eq!(app.active, 0);
        assert_eq!(app.shown().transcript.len(), count);
        assert_eq!(app.sessions[2].status, Waiting);
        assert!(
            app.sessions[2]
                .transcript
                .last()
                .unwrap()
                .contains("[simulated]")
        );
    }
}
