use std::{
    collections::HashSet,
    ffi::OsString,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::model::{Session, Status};

const PROGRAM: &str = "claude";
const STDERR_CAP: usize = 64 * 1024;
const LINE_CAP: usize = 1024 * 1024;
const TOOL_SUMMARY_CAP: usize = 80;
const STOP_WAIT: Duration = Duration::from_millis(400);

/// Runs one local `claude -p` process per turn and streams events into sessions.
pub struct Claude {
    program: PathBuf,
    slots: Vec<Slot>,
}

struct Slot {
    session_id: Option<String>,
    job: Option<Job>,
}

struct Job {
    child: Child,
    rx: Receiver<Msg>,
    threads: Vec<JoinHandle<()>>,
    turn: Turn,
    cancelled: bool,
    stopped: bool,
    stdout_done: bool,
    stderr_done: bool,
    stderr: String,
    exit: Option<ExitStatus>,
}

#[derive(Default)]
struct Turn {
    reply_open: bool,
    streamed: String,
    seen_tools: HashSet<String>,
    seen_denials: HashSet<String>,
    saw_text: bool,
    saw_result: bool,
    saw_error: bool,
    bad_json: bool,
    tool_run: Option<ToolRun>,
}

struct ToolRun {
    name: String,
    count: usize,
    lines: Vec<String>,
}

enum Msg {
    Line(String),
    Stderr(String),
    StdoutDone,
    StderrDone,
}

impl Default for Claude {
    fn default() -> Self {
        Self::new()
    }
}

impl Claude {
    pub fn new() -> Self {
        Self {
            program: PathBuf::from(PROGRAM),
            slots: Vec::new(),
        }
    }

    #[cfg(test)]
    fn with_program(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            slots: Vec::new(),
        }
    }

    pub fn send(&mut self, index: usize, cwd: &Path, session: &mut Session) -> io::Result<()> {
        self.ensure(index);
        self.drain_slot(index, session);
        if self.slots[index].job.is_some() {
            return Err(io::Error::other("session is busy"));
        }
        if session.draft.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "draft is empty",
            ));
        }

        let prompt = session.draft.clone();
        let resume = self.slots[index].session_id.clone();
        let mut child = spawn_claude(&self.program, cwd, resume.as_deref())?;
        let stdin = match child.stdin.take() {
            Some(stdin) => stdin,
            None => {
                stop_child(&mut child);
                return Err(io::Error::other("claude stdin missing"));
            }
        };
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                stop_child(&mut child);
                return Err(io::Error::other("claude stdout missing"));
            }
        };
        let stderr = match child.stderr.take() {
            Some(stderr) => stderr,
            None => {
                stop_child(&mut child);
                return Err(io::Error::other("claude stderr missing"));
            }
        };
        let (tx, rx) = mpsc::channel();
        let threads = vec![
            spawn_stdout(stdout, tx.clone()),
            spawn_stderr(stderr, tx),
            spawn_stdin(stdin, prompt.clone()),
        ];

        echo_user(session, &prompt);
        session.draft.clear();
        session.status = Status::Running;
        self.slots[index].job = Some(Job {
            child,
            rx,
            threads,
            turn: Turn::default(),
            cancelled: false,
            stopped: false,
            stdout_done: false,
            stderr_done: false,
            stderr: String::new(),
            exit: None,
        });
        Ok(())
    }

    pub fn poll(&mut self, sessions: &mut [Session]) {
        self.ensure(sessions.len().saturating_sub(1));
        if sessions.is_empty() {
            self.slots.clear();
            return;
        }
        self.ensure(sessions.len() - 1);
        if self.slots.len() > sessions.len() {
            self.slots.truncate(sessions.len());
        }
        for (index, session) in sessions.iter_mut().enumerate() {
            self.drain_slot(index, session);
        }
    }

    pub fn running(&self) -> bool {
        self.slots.iter().any(|slot| slot.job.is_some())
    }

    pub fn cancel(&mut self, index: usize, session: &mut Session) -> bool {
        self.ensure(index);
        self.drain_slot(index, session);
        let Some(job) = self.slots[index].job.as_mut() else {
            return false;
        };
        job.cancelled = true;
        self.finish_slot(index, session);
        true
    }

    pub fn session_id(&self, index: usize) -> Option<&str> {
        self.slots
            .get(index)
            .and_then(|slot| slot.session_id.as_deref())
    }

    pub fn resume(&mut self, index: usize, id: String) {
        self.ensure(index);
        if valid_session_id(&id) {
            self.slots[index].session_id = Some(id);
        }
    }

    fn ensure(&mut self, index: usize) {
        if self.slots.len() <= index {
            self.slots.resize_with(index + 1, || Slot {
                session_id: None,
                job: None,
            });
        }
    }

    fn drain_slot(&mut self, index: usize, session: &mut Session) {
        if index >= self.slots.len() {
            return;
        }
        loop {
            let msg = match self.slots[index].job.as_mut() {
                Some(job) => job.rx.try_recv(),
                None => return,
            };
            match msg {
                Ok(Msg::Line(line)) => self.apply_line(index, session, &line),
                Ok(Msg::Stderr(text)) => {
                    if let Some(job) = self.slots[index].job.as_mut() {
                        job.stderr = text;
                    }
                }
                Ok(Msg::StdoutDone) => {
                    if let Some(job) = self.slots[index].job.as_mut() {
                        job.stdout_done = true;
                    }
                }
                Ok(Msg::StderrDone) => {
                    if let Some(job) = self.slots[index].job.as_mut() {
                        job.stderr_done = true;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    if let Some(job) = self.slots[index].job.as_mut() {
                        job.stdout_done = true;
                        job.stderr_done = true;
                    }
                    break;
                }
            }
        }
        if let Some(job) = self.slots[index].job.as_mut()
            && job.exit.is_none()
        {
            match job.child.try_wait() {
                Ok(status) => job.exit = status,
                Err(_) => {
                    job.exit = Some(fail_status());
                }
            }
        }
        let finished = self.slots[index]
            .job
            .as_ref()
            .is_some_and(|job| job.exit.is_some() && job.stdout_done && job.stderr_done);
        if finished {
            self.finish_slot(index, session);
        }
    }

    fn apply_line(&mut self, index: usize, session: &mut Session, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let value: Value = match serde_json::from_str(line) {
            Ok(value) => value,
            Err(_) => {
                if let Some(job) = self.slots[index].job.as_mut()
                    && !job.turn.bad_json
                {
                    job.turn.bad_json = true;
                    push_note(
                        session,
                        &mut job.turn,
                        "Claude sent a line that was not JSON",
                    );
                    job.turn.reply_open = false;
                }
                return;
            }
        };
        if let Some(id) = value.get("session_id").and_then(Value::as_str)
            && valid_session_id(id)
        {
            self.slots[index].session_id = Some(id.to_owned());
        }
        let Some(job) = self.slots[index].job.as_mut() else {
            return;
        };
        apply_event(session, &mut job.turn, &value);
    }

    fn finish_slot(&mut self, index: usize, session: &mut Session) {
        let Some(mut job) = self.slots[index].job.take() else {
            return;
        };
        job.stop();
        if job.cancelled {
            push_note(session, &mut job.turn, "Cancelled");
        } else {
            if !job.turn.saw_result {
                if !job.stderr.trim().is_empty() {
                    push_error(
                        session,
                        &mut job.turn,
                        &clip_text(&sanitize(&job.stderr), 400),
                    );
                } else {
                    push_error(session, &mut job.turn, "Claude exited without a result");
                }
                job.turn.saw_error = true;
            }
            if let Some(status) = job.exit
                && !status.success()
                && !job.turn.saw_error
            {
                let code = status
                    .code()
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "signal".into());
                push_error(
                    session,
                    &mut job.turn,
                    &format!("Claude exited with status {code}"),
                );
            }
        }
        session.status = Status::Waiting;
    }
}

impl Drop for Claude {
    fn drop(&mut self) {
        for slot in &mut self.slots {
            slot.job = None;
        }
    }
}

impl Job {
    fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        stop_child(&mut self.child);
        if self.exit.is_none() {
            self.exit = self.child.try_wait().ok().flatten().or(Some(fail_status()));
        }
        self.stdout_done = true;
        self.stderr_done = true;
        for handle in self.threads.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_claude(program: &Path, cwd: &Path, resume: Option<&str>) -> io::Result<Child> {
    let mut command = Command::new(program);
    command
        .current_dir(cwd)
        .args(claude_args(resume))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    command.spawn()
}

fn claude_args(resume: Option<&str>) -> Vec<OsString> {
    let mut args = vec![
        "-p".into(),
        "--verbose".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--include-partial-messages".into(),
        "--permission-mode".into(),
        "manual".into(),
        "--permission-prompts".into(),
        "none".into(),
        "--disallowedTools".into(),
        "Agent,Task".into(),
    ];
    if let Some(id) = resume {
        args.push("--resume".into());
        args.push(id.into());
    }
    args
}

fn spawn_stdin(mut stdin: impl Write + Send + 'static, prompt: String) -> JoinHandle<()> {
    thread::spawn(move || {
        let _ = stdin.write_all(prompt.as_bytes());
        if !prompt.ends_with('\n') {
            let _ = stdin.write_all(b"\n");
        }
    })
}

fn valid_session_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn spawn_stdout(stdout: impl Read + Send + 'static, tx: mpsc::Sender<Msg>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut buf = Vec::new();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(_) => {
                    if buf.len() > LINE_CAP {
                        let _ = tx.send(Msg::Line(String::new()));
                        continue;
                    }
                    let line = String::from_utf8_lossy(&buf)
                        .trim_end_matches(['\r', '\n'])
                        .to_owned();
                    if tx.send(Msg::Line(line)).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = tx.send(Msg::StdoutDone);
    })
}

fn spawn_stderr(mut stderr: impl Read + Send + 'static, tx: mpsc::Sender<Msg>) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match stderr.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = STDERR_CAP.saturating_sub(buf.len());
                    if room > 0 {
                        buf.extend_from_slice(&chunk[..n.min(room)]);
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&buf).into_owned();
        let _ = tx.send(Msg::Stderr(text));
        let _ = tx.send(Msg::StderrDone);
    })
}

fn apply_event(session: &mut Session, turn: &mut Turn, value: &Value) {
    match value.get("type").and_then(Value::as_str) {
        Some("system") => apply_system(session, turn, value),
        Some("stream_event") => apply_stream(session, turn, value),
        Some("assistant") => apply_assistant(session, turn, value),
        Some("user") => apply_user(session, turn, value),
        Some("result") => apply_result(session, turn, value),
        _ => {}
    }
}

fn apply_system(session: &mut Session, turn: &mut Turn, value: &Value) {
    match value.get("subtype").and_then(Value::as_str) {
        Some("permission_denied") => {
            let tool = first_str(value, &["tool_name", "tool", "name"]).unwrap_or("tool");
            show_denial(session, turn, tool);
        }
        Some("api_retry") => {
            let error = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("api error");
            let attempt = value.get("attempt").and_then(Value::as_u64).unwrap_or(0);
            let max = value
                .get("max_retries")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            push_note(
                session,
                turn,
                &format!("Retrying after {error} ({attempt}/{max})"),
            );
            turn.reply_open = false;
        }
        Some("api_error") => {
            let error = first_str(value, &["error", "message"]).unwrap_or("API error");
            push_error(session, turn, error);
            turn.saw_error = true;
            turn.reply_open = false;
        }
        _ => {}
    }
}

fn apply_stream(session: &mut Session, turn: &mut Turn, value: &Value) {
    if parent_tool(value) {
        return;
    }
    let Some(event) = value.get("event") else {
        return;
    };
    match event.get("type").and_then(Value::as_str) {
        Some("content_block_start") => {
            if let Some(block) = event.get("content_block")
                && block.get("type").and_then(Value::as_str) == Some("tool_use")
            {
                show_tool(session, turn, block);
            }
        }
        Some("content_block_delta") => {
            let Some(delta) = event.get("delta") else {
                return;
            };
            if delta.get("type").and_then(Value::as_str) == Some("text_delta")
                && let Some(text) = delta.get("text").and_then(Value::as_str)
            {
                append_claude(session, turn, text);
                turn.streamed.push_str(&sanitize(text));
                turn.saw_text = true;
            }
        }
        _ => {}
    }
}

fn apply_assistant(session: &mut Session, turn: &mut Turn, value: &Value) {
    if parent_tool(value) {
        return;
    }
    let Some(content) = value.pointer("/message/content") else {
        return;
    };
    if let Some(text) = content.as_str() {
        let full = sanitize(text);
        if !full.is_empty() {
            if turn.streamed.is_empty() {
                append_claude(session, turn, &full);
                turn.saw_text = true;
            } else if let Some(rest) = full.strip_prefix(&turn.streamed)
                && !rest.is_empty()
            {
                append_claude(session, turn, rest);
            }
            turn.streamed.clear();
            turn.reply_open = false;
        }
        return;
    }
    let blocks = content_blocks(content);
    let mut full = String::new();
    for block in &blocks {
        if block.get("type").and_then(Value::as_str) == Some("text")
            && let Some(text) = block.get("text").and_then(Value::as_str)
        {
            full.push_str(&sanitize(text));
        }
    }
    if !full.is_empty() {
        if turn.streamed.is_empty() {
            append_claude(session, turn, &full);
            turn.saw_text = true;
        } else if let Some(rest) = full.strip_prefix(&turn.streamed)
            && !rest.is_empty()
        {
            append_claude(session, turn, rest);
        }
        turn.streamed.clear();
        turn.reply_open = false;
    }
    for block in &blocks {
        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
            show_tool(session, turn, block);
        }
    }
}

fn apply_user(session: &mut Session, turn: &mut Turn, value: &Value) {
    if parent_tool(value) {
        return;
    }
    let Some(content) = value.pointer("/message/content") else {
        return;
    };
    for block in content_blocks(content) {
        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }
        let is_error = block.get("is_error").and_then(Value::as_bool) == Some(true);
        let text = tool_result_text(block.get("content"));
        if looks_denied(&text) {
            let tool = "tool";
            show_denial(session, turn, tool);
        } else if is_error && !text.is_empty() {
            push_note(
                session,
                turn,
                &clip_text(&sanitize(&text), TOOL_SUMMARY_CAP),
            );
            turn.reply_open = false;
        }
    }
}

fn apply_result(session: &mut Session, turn: &mut Turn, value: &Value) {
    turn.saw_result = true;
    if let Some(denials) = value.get("permission_denials").and_then(Value::as_array) {
        for denial in denials {
            let tool = first_str(denial, &["tool_name", "tool", "name"]).unwrap_or("tool");
            show_denial(session, turn, tool);
        }
    }
    let is_error = value.get("is_error").and_then(Value::as_bool) == Some(true)
        || value
            .get("subtype")
            .and_then(Value::as_str)
            .is_some_and(|subtype| subtype != "success" && subtype != "completion");
    if is_error {
        let message = result_error_text(value);
        if !message.is_empty() {
            push_error(session, turn, &message);
        } else {
            push_error(session, turn, "Claude returned an error");
        }
        turn.saw_error = true;
        turn.reply_open = false;
        return;
    }
    if let Some(text) = value.get("result").and_then(Value::as_str) {
        let clean = sanitize(text);
        if !clean.is_empty() && !turn.saw_text {
            append_claude(session, turn, &clean);
            turn.saw_text = true;
        }
    }
    turn.reply_open = false;
}

fn show_tool(session: &mut Session, turn: &mut Turn, block: &Value) {
    let id = block
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if !id.is_empty() && !turn.seen_tools.insert(id) {
        return;
    }
    let raw_name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
    let name = {
        let clean = sanitize(raw_name);
        if clean.is_empty() {
            "tool".to_owned()
        } else {
            clean
        }
    };
    let summary = tool_summary(raw_name, block.get("input"));
    record_tool(session, turn, &name, &summary);
    turn.reply_open = false;
    turn.streamed.clear();
}

fn record_tool(session: &mut Session, turn: &mut Turn, name: &str, summary: &str) {
    let same = turn.tool_run.as_ref().is_some_and(|run| run.name == name);
    if !same {
        turn.tool_run = Some(ToolRun {
            name: name.to_owned(),
            count: 0,
            lines: Vec::new(),
        });
    }
    let run = turn.tool_run.as_mut().expect("tool run");
    run.count += 1;
    if run.count < 5 {
        let line = note_line(summary);
        session.transcript.push(line.clone());
        run.lines.push(line);
        return;
    }
    if run.count == 5 && run.lines.len() == 4 && transcript_ends_with(session, &run.lines) {
        let keep = session.transcript.len() - 4;
        session.transcript.truncate(keep);
        let line = collapsed_tool_line(name, 5);
        session.transcript.push(line.clone());
        run.lines = vec![line];
        return;
    }
    if run.count > 5 {
        let prev = collapsed_tool_line(name, run.count - 1);
        if session.transcript.last() == Some(&prev) {
            let line = collapsed_tool_line(name, run.count);
            if let Some(last) = session.transcript.last_mut() {
                *last = line.clone();
            }
            run.lines = vec![line];
            return;
        }
    }
    let line = note_line(summary);
    session.transcript.push(line.clone());
    *run = ToolRun {
        name: name.to_owned(),
        count: 1,
        lines: vec![line],
    };
}

fn collapsed_tool_line(name: &str, count: usize) -> String {
    note_line(&format!("{name} {count}x"))
}

fn note_line(text: &str) -> String {
    format!("  ▸ {}", sanitize(text))
}

fn transcript_ends_with(session: &Session, lines: &[String]) -> bool {
    session.transcript.len() >= lines.len()
        && session.transcript[session.transcript.len() - lines.len()..] == *lines
}

fn show_denial(session: &mut Session, turn: &mut Turn, tool: &str) {
    let tool = sanitize(tool);
    if !turn.seen_denials.insert(tool.clone()) {
        return;
    }
    push_note(session, turn, &format!("Permission denied: {tool}"));
    turn.reply_open = false;
}

fn append_claude(session: &mut Session, turn: &mut Turn, text: &str) {
    let clean = sanitize(text);
    if clean.is_empty() {
        return;
    }
    turn.tool_run = None;
    if turn.reply_open
        && let Some(last) = session.transcript.last_mut()
        && last.starts_with("Claude  ")
    {
        last.push_str(&clean);
        return;
    }
    session.transcript.push(format!("Claude  {clean}"));
    turn.reply_open = true;
}

fn echo_user(session: &mut Session, prompt: &str) {
    session
        .transcript
        .push(format!("You  {}", sanitize(prompt)));
}

fn push_note(session: &mut Session, turn: &mut Turn, text: &str) {
    turn.tool_run = None;
    session.transcript.push(note_line(text));
}

fn push_error(session: &mut Session, turn: &mut Turn, text: &str) {
    turn.tool_run = None;
    session
        .transcript
        .push(format!("Claude  {}", sanitize(text)));
}

fn tool_summary(name: &str, input: Option<&Value>) -> String {
    let name = sanitize(name);
    let detail = input.and_then(|input| match name.as_str() {
        "Read" | "Edit" | "Write" | "NotebookEdit" => {
            first_str(input, &["file_path", "path", "notebook_path"])
        }
        "Bash" => first_str(input, &["command"]),
        "Glob" | "Grep" => first_str(input, &["pattern", "path"]),
        _ => first_str(input, &["file_path", "path", "pattern", "command", "query"]),
    });
    match detail {
        Some(detail) if !detail.is_empty() => {
            format!("{name} {}", clip_text(&sanitize(detail), TOOL_SUMMARY_CAP))
        }
        _ => name,
    }
}

fn tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn result_error_text(value: &Value) -> String {
    if let Some(text) = value.get("result").and_then(Value::as_str)
        && !text.is_empty()
    {
        return sanitize(text);
    }
    if let Some(text) = value.get("error").and_then(Value::as_str) {
        return sanitize(text);
    }
    if let Some(errors) = value.get("errors").and_then(Value::as_array) {
        let joined = errors
            .iter()
            .filter_map(Value::as_str)
            .map(sanitize)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        if !joined.is_empty() {
            return joined;
        }
    }
    String::new()
}

fn content_blocks(content: &Value) -> Vec<&Value> {
    match content {
        Value::Array(items) => items.iter().collect(),
        Value::String(_) => Vec::new(),
        other => vec![other],
    }
}

fn parent_tool(value: &Value) -> bool {
    match value.get("parent_tool_use_id") {
        Some(Value::String(id)) => !id.is_empty(),
        Some(Value::Null) | None => false,
        Some(_) => true,
    }
}

fn looks_denied(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("permission") && (lower.contains("denied") || lower.contains("not granted"))
}

fn first_str<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str))
}

fn clip_text(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let clipped: String = trimmed.chars().take(max.saturating_sub(1)).collect();
    format!("{clipped}…")
}

fn sanitize(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\n' || c == '\t' {
            out.push(if c == '\t' { ' ' } else { c });
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
    }
    out
}

fn stop_child(child: &mut Child) {
    if child.try_wait().ok().flatten().is_some() {
        let _ = child.wait();
        return;
    }
    signal_group(child, Signal::Int);
    if wait_for(child, STOP_WAIT) {
        return;
    }
    signal_group(child, Signal::Term);
    if wait_for(child, Duration::from_millis(200)) {
        return;
    }
    signal_group(child, Signal::Kill);
    let _ = child.kill();
    let _ = child.wait();
}

fn wait_for(child: &mut Child, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) if start.elapsed() < timeout => thread::sleep(Duration::from_millis(20)),
            _ => return false,
        }
    }
}

#[derive(Clone, Copy)]
enum Signal {
    Int,
    Term,
    Kill,
}

fn signal_group(child: &Child, signal: Signal) {
    #[cfg(unix)]
    {
        let pid = child.id() as i32;
        let sig = match signal {
            Signal::Int => 2,
            Signal::Term => 15,
            Signal::Kill => 9,
        };
        unsafe {
            killpg(pid, sig);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (child, signal);
        let _ = child.kill();
    }
}

#[cfg(unix)]
unsafe extern "C" {
    fn killpg(pgrp: i32, sig: i32) -> i32;
}

fn fail_status() -> ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        ExitStatus::from_raw(1 << 8)
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::ExitStatusExt;
        ExitStatus::from_raw(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::View;
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

    fn session(draft: &str) -> Session {
        Session {
            title: "t".into(),
            project: "p".into(),
            status: Status::Waiting,
            transcript: Vec::new(),
            agents: Vec::new(),
            files: Vec::new(),
            draft: draft.into(),
            view: View::Chat,
            scroll: 0,
            selected: 0,
        }
    }

    fn wait_until(
        claude: &mut Claude,
        sessions: &mut [Session],
        mut done: impl FnMut(&Claude, &[Session]) -> bool,
    ) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            claude.poll(sessions);
            if done(claude, sessions) {
                return;
            }
            thread::sleep(Duration::from_millis(15));
        }
        panic!(
            "timed out; running={} status={:?} transcript={:?}",
            claude.running(),
            sessions.first().map(|s| s.status),
            sessions.first().map(|s| &s.transcript)
        );
    }

    fn write_fake(dir: &Path) -> PathBuf {
        let path = dir.join("fake-claude");
        fs::write(&path, FAKE_CLAUDE).unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&path, perms).unwrap();
        path
    }

    const FAKE_CLAUDE: &str = r#"#!/usr/bin/env python3
import json, os, sys, time

if os.path.exists("noreply"):
    time.sleep(30)
    sys.exit(0)

prompt = sys.stdin.read()
log = {"argv": sys.argv[1:], "cwd": os.getcwd(), "prompt": prompt}
with open("fake-log.json", "w", encoding="utf-8") as fh:
    json.dump(log, fh)

resume = None
if "--resume" in sys.argv:
    resume = sys.argv[sys.argv.index("--resume") + 1]
sid = resume or "11111111-1111-4111-8111-111111111111"

def emit(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

text = prompt.strip()
if text == "silent":
    sys.exit(0)
if text == "badid":
    emit({"type": "system", "subtype": "init", "session_id": "sess-fake-1; rm -rf /", "cwd": os.getcwd()})
    emit({"type": "result", "subtype": "success", "session_id": "not-a-uuid", "is_error": False, "result": "Hello"})
    sys.exit(0)

emit({"type": "system", "subtype": "init", "session_id": sid, "cwd": os.getcwd(), "permissionMode": "manual"})

if text == "hang":
    time.sleep(30)
    sys.exit(0)
if text == "fail":
    sys.stderr.write("auth exploded\n")
    sys.stderr.flush()
    sys.exit(2)
if text == "deny":
    emit({"type": "system", "subtype": "permission_denied", "session_id": sid, "tool_name": "Bash"})
    emit({"type": "assistant", "session_id": sid, "message": {"content": [{"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "git fetch"}}]}})
    emit({"type": "result", "subtype": "success", "session_id": sid, "is_error": False, "result": "Could not fetch.", "permission_denials": [{"tool_name": "Bash"}]})
    sys.exit(0)
if text == "ansi":
    emit({"type": "stream_event", "session_id": sid, "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Hi \u001b[31mred\u001b[0m"}}})
    emit({"type": "assistant", "session_id": sid, "message": {"content": [{"type": "text", "text": "Hi \u001b[31mred\u001b[0m"}]}})
    emit({"type": "result", "subtype": "success", "session_id": sid, "is_error": False, "result": "Hi red"})
    sys.exit(0)
if text == "tool":
    emit({"type": "assistant", "session_id": sid, "message": {"content": [{"type": "tool_use", "id": "toolu_1", "name": "Read", "input": {"file_path": "src/main.rs"}}]}})
    emit({"type": "user", "session_id": sid, "message": {"content": [{"type": "tool_result", "tool_use_id": "toolu_1", "content": "fn main() {}"}]}})
    emit({"type": "stream_event", "session_id": sid, "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Looked at "}}})
    emit({"type": "stream_event", "session_id": sid, "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "main."}}})
    emit({"type": "assistant", "session_id": sid, "message": {"content": [{"type": "text", "text": "Looked at main."}]}})
    emit({"type": "result", "subtype": "success", "session_id": sid, "is_error": False, "result": "Looked at main."})
    sys.exit(0)

# default streaming reply, including a duplicate final assistant/result
emit({"type": "stream_event", "session_id": sid, "parent_tool_use_id": None, "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Hel"}}})
time.sleep(0.05)
emit({"type": "stream_event", "session_id": sid, "event": {"type": "content_block_delta", "delta": {"type": "text_delta", "text": "lo"}}})
emit({"type": "assistant", "session_id": sid, "message": {"role": "assistant", "content": [{"type": "text", "text": "Hello"}]}})
emit({"type": "result", "subtype": "success", "session_id": sid, "is_error": False, "result": "Hello"})
"#;

    #[test]
    fn sanitize_strips_controls_and_keeps_text() {
        assert_eq!(sanitize("a\u{1b}[31mb\u{1b}[0mc\rd"), "abcd");
        assert_eq!(sanitize("keep\nlines"), "keep\nlines");
    }

    #[test]
    fn command_uses_required_flags_and_resume() {
        let args: Vec<String> = claude_args(Some("abc"))
            .into_iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        for flag in [
            "-p",
            "--verbose",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--permission-mode",
            "manual",
            "--permission-prompts",
            "none",
            "--disallowedTools",
            "Agent,Task",
            "--resume",
            "abc",
        ] {
            assert!(
                args.iter().any(|arg| arg == flag),
                "missing {flag} in {args:?}"
            );
        }
        assert!(!args.iter().any(|arg| arg.contains("dangerously")));
        assert!(!args.iter().any(|arg| arg == "--allowedTools"));
    }

    #[test]
    fn parser_avoids_duplicate_streamed_text() {
        let mut session = session("");
        let mut turn = Turn::default();
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"lo"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"text","text":"Hello"}]}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,"result":"Hello"}),
        );
        assert_eq!(session.transcript, vec!["Claude  Hello"]);
    }

    #[test]
    fn streaming_keeps_newlines_inside_one_message() {
        let mut session = session("");
        let mut turn = Turn::default();
        echo_user(
            &mut session,
            "first line\n\nYou  not a header\n  indented  ",
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"lo\n"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"\nClaude  still body\n"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"  done  "}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"text","text":"Hello\n\nClaude  still body\n  done  "}]}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,"result":"Hello\n\nClaude  still body\n  done  "}),
        );
        assert_eq!(
            session.transcript,
            vec![
                "You  first line\n\nYou  not a header\n  indented  ",
                "Claude  Hello\n\nClaude  still body\n  done  ",
            ]
        );
    }

    #[test]
    fn duplicate_final_does_not_repeat_multiline_reply() {
        let mut session = session("");
        let mut turn = Turn::default();
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello\n"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"world"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"text","text":"Hello\nworld"}]}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,"result":"Hello\nworld"}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"text","text":"Next reply"}]}}),
        );
        assert_eq!(
            session.transcript,
            vec!["Claude  Hello\nworld", "Claude  Next reply"]
        );
    }

    #[test]
    fn tool_events_start_a_fresh_claude_entry() {
        let mut session = session("");
        let mut turn = Turn::default();
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Before\nline"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"src/main.rs"}}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"fn main() {}"}]}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"After\n"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"tool"}}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"text","text":"After\ntool"}]}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"result","subtype":"success","is_error":false,"result":"After\ntool"}),
        );
        assert_eq!(
            session.transcript,
            vec![
                "Claude  Before\nline",
                "  ▸ Read src/main.rs",
                "Claude  After\ntool",
            ]
        );
    }

    fn apply_read(session: &mut Session, turn: &mut Turn, id: &str, path: &str) {
        apply_event(
            session,
            turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":id,"name":"Read","input":{"file_path":path}}]}}),
        );
    }

    #[test]
    fn repeated_reads_collapse_from_the_fifth_call() {
        let mut session = session("");
        let mut turn = Turn::default();
        for i in 1..=4 {
            apply_read(
                &mut session,
                &mut turn,
                &format!("r{i}"),
                &format!("f{i}.rs"),
            );
        }
        assert_eq!(
            session.transcript,
            vec![
                "  ▸ Read f1.rs",
                "  ▸ Read f2.rs",
                "  ▸ Read f3.rs",
                "  ▸ Read f4.rs",
            ]
        );
        apply_read(&mut session, &mut turn, "r5", "f5.rs");
        assert_eq!(session.transcript, vec!["  ▸ Read 5x"]);
        apply_read(&mut session, &mut turn, "r6", "f6.rs");
        apply_read(&mut session, &mut turn, "r7", "f7.rs");
        assert_eq!(session.transcript, vec!["  ▸ Read 7x"]);
        for i in 8..=12 {
            apply_read(
                &mut session,
                &mut turn,
                &format!("r{i}"),
                &format!("f{i}.rs"),
            );
        }
        assert_eq!(session.transcript, vec!["  ▸ Read 12x"]);
    }

    #[test]
    fn duplicate_tool_ids_do_not_advance_a_collapsed_run() {
        let mut session = session("");
        let mut turn = Turn::default();
        for i in 1..=4 {
            apply_event(
                &mut session,
                &mut turn,
                &serde_json::json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","id":format!("toolu_{i}"),"name":"Read","input":{"file_path":format!("a{i}.rs")}}}}),
            );
            apply_read(
                &mut session,
                &mut turn,
                &format!("toolu_{i}"),
                &format!("a{i}.rs"),
            );
        }
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","id":"toolu_5","name":"Read","input":{"file_path":"a5.rs"}}}}),
        );
        apply_read(&mut session, &mut turn, "toolu_5", "a5.rs");
        apply_read(&mut session, &mut turn, "toolu_5", "a5.rs");
        assert_eq!(session.transcript, vec!["  ▸ Read 5x"]);
    }

    #[test]
    fn notes_messages_and_other_tools_break_a_read_run() {
        let mut session = session("");
        let mut turn = Turn::default();
        for i in 1..=4 {
            apply_read(
                &mut session,
                &mut turn,
                &format!("a{i}"),
                &format!("a{i}.rs"),
            );
        }
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"system","subtype":"permission_denied","tool_name":"Read"}),
        );
        for i in 5..=8 {
            apply_read(
                &mut session,
                &mut turn,
                &format!("b{i}"),
                &format!("b{i}.rs"),
            );
        }
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"b8","is_error":true,"content":"missing"}]}}),
        );
        apply_read(&mut session, &mut turn, "c1", "c1.rs");
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"text","text":"Next"}]}}),
        );
        apply_event(
            &mut session,
            &mut turn,
            &serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"g1","name":"Grep","input":{"pattern":"fn"}}]}}),
        );
        for i in 1..=5 {
            apply_read(
                &mut session,
                &mut turn,
                &format!("d{i}"),
                &format!("d{i}.rs"),
            );
        }
        assert_eq!(
            session.transcript,
            vec![
                "  ▸ Read a1.rs",
                "  ▸ Read a2.rs",
                "  ▸ Read a3.rs",
                "  ▸ Read a4.rs",
                "  ▸ Permission denied: Read",
                "  ▸ Read b5.rs",
                "  ▸ Read b6.rs",
                "  ▸ Read b7.rs",
                "  ▸ Read b8.rs",
                "  ▸ missing",
                "  ▸ Read c1.rs",
                "Claude  Next",
                "  ▸ Grep fn",
                "  ▸ Read 5x",
            ]
        );

        let mut next = Turn::default();
        for i in 1..=5 {
            apply_read(
                &mut session,
                &mut next,
                &format!("e{i}"),
                &format!("e{i}.rs"),
            );
        }
        assert_eq!(
            session.transcript.last().map(String::as_str),
            Some("  ▸ Read 5x")
        );
        assert_eq!(
            session
                .transcript
                .iter()
                .filter(|line| line.as_str() == "  ▸ Read 5x")
                .count(),
            2
        );
    }

    #[test]
    fn send_rejects_empty_and_busy_without_clearing_draft() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        let mut claude = Claude::with_program(&fake);
        let mut empty = session("   ");
        assert!(claude.send(0, dir.path(), &mut empty).is_err());
        assert_eq!(empty.draft, "   ");

        let mut live = session("hang");
        claude.send(0, dir.path(), &mut live).unwrap();
        assert!(live.draft.is_empty());
        assert_eq!(live.status, Status::Running);
        live.draft = "later".into();
        let err = claude.send(0, dir.path(), &mut live).unwrap_err();
        assert!(err.to_string().contains("busy"));
        assert_eq!(live.draft, "later");
        assert!(claude.cancel(0, &mut live));
        assert_eq!(live.status, Status::Waiting);
        assert!(!claude.running());
    }

    #[test]
    fn fake_cli_streams_resumes_and_records_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        let mut claude = Claude::with_program(&fake);
        let mut sessions = vec![session("hello")];
        claude.send(0, dir.path(), &mut sessions[0]).unwrap();
        assert_eq!(sessions[0].transcript[0], "You  hello");
        wait_until(&mut claude, &mut sessions, |claude, sessions| {
            !claude.running() && sessions[0].status == Status::Waiting
        });
        assert_eq!(
            sessions[0]
                .transcript
                .iter()
                .filter(|line| line.contains("Hello"))
                .count(),
            1
        );
        assert_eq!(
            claude.session_id(0),
            Some("11111111-1111-4111-8111-111111111111")
        );
        let log: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("fake-log.json")).unwrap())
                .unwrap();
        let logged = PathBuf::from(log["cwd"].as_str().unwrap());
        assert_eq!(
            logged.canonicalize().unwrap(),
            dir.path().canonicalize().unwrap()
        );
        assert!(log["prompt"].as_str().unwrap().contains("hello"));
        let argv = log["argv"].as_array().unwrap();
        assert!(argv.iter().any(|arg| arg == "--permission-mode"));
        assert!(argv.iter().any(|arg| arg == "none"));
        assert!(!argv.iter().any(|arg| arg == "--resume"));

        sessions[0].draft = "again".into();
        claude.send(0, dir.path(), &mut sessions[0]).unwrap();
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        let log: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("fake-log.json")).unwrap())
                .unwrap();
        let argv = log["argv"].as_array().unwrap();
        let resume_at = argv.iter().position(|arg| arg == "--resume").unwrap();
        assert_eq!(argv[resume_at + 1], "11111111-1111-4111-8111-111111111111");
    }

    #[test]
    fn fake_cli_tool_denial_error_and_ansi() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        let mut claude = Claude::with_program(&fake);

        let mut tool = session("tool");
        claude.send(0, dir.path(), &mut tool).unwrap();
        let mut sessions = vec![tool];
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line.contains("Read src/main.rs"))
        );
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line == "Claude  Looked at main.")
        );

        let mut deny = session("deny");
        claude.send(0, dir.path(), &mut deny).unwrap();
        sessions[0] = deny;
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line.contains("Permission denied: Bash"))
        );

        let mut fail = session("fail");
        claude.send(0, dir.path(), &mut fail).unwrap();
        sessions[0] = fail;
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line.contains("auth exploded") || line.contains("status 2"))
        );

        let mut ansi = session("ansi");
        claude.send(0, dir.path(), &mut ansi).unwrap();
        sessions[0] = ansi;
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line == "Claude  Hi red")
        );
        assert!(
            !sessions[0]
                .transcript
                .iter()
                .any(|line| line.contains('\u{1b}'))
        );
    }

    #[test]
    fn concurrent_sessions_and_cancel() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let fake = write_fake(a.path());
        fs::copy(&fake, b.path().join("fake-claude")).unwrap();
        let mut claude = Claude::with_program(&fake);
        let mut sessions = vec![session("hang"), session("hello")];
        claude.send(0, a.path(), &mut sessions[0]).unwrap();
        claude.send(1, b.path(), &mut sessions[1]).unwrap();
        assert!(claude.running());
        wait_until(&mut claude, &mut sessions, |_, sessions| {
            sessions[1].status == Status::Waiting
        });
        assert_eq!(sessions[0].status, Status::Running);
        assert!(claude.running());
        assert!(claude.cancel(0, &mut sessions[0]));
        claude.poll(&mut sessions);
        assert_eq!(sessions[0].status, Status::Waiting);
        assert!(!claude.running());
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line.contains("Cancelled"))
        );
    }

    #[test]
    fn resume_sets_id_before_first_send() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        let mut claude = Claude::with_program(&fake);
        claude.resume(0, "saved-id".into());
        assert_eq!(claude.session_id(0), None);
        claude.resume(0, "22222222-2222-4222-8222-222222222222".into());
        assert_eq!(
            claude.session_id(0),
            Some("22222222-2222-4222-8222-222222222222")
        );
        let mut sessions = vec![session("hello")];
        claude.send(0, dir.path(), &mut sessions[0]).unwrap();
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        let log: Value =
            serde_json::from_str(&fs::read_to_string(dir.path().join("fake-log.json")).unwrap())
                .unwrap();
        let argv = log["argv"].as_array().unwrap();
        let resume_at = argv.iter().position(|arg| arg == "--resume").unwrap();
        assert_eq!(argv[resume_at + 1], "22222222-2222-4222-8222-222222222222");
    }

    #[test]
    fn rejects_non_uuid_session_ids_from_the_stream() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        let mut claude = Claude::with_program(&fake);
        let mut sessions = vec![session("badid")];
        claude.send(0, dir.path(), &mut sessions[0]).unwrap();
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        assert_eq!(claude.session_id(0), None);
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line == "Claude  Hello")
        );
    }

    #[test]
    fn silent_success_exit_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        let mut claude = Claude::with_program(&fake);
        let mut sessions = vec![session("silent")];
        claude.send(0, dir.path(), &mut sessions[0]).unwrap();
        wait_until(&mut claude, &mut sessions, |claude, _| !claude.running());
        assert_eq!(sessions[0].status, Status::Waiting);
        assert!(
            sessions[0]
                .transcript
                .iter()
                .any(|line| line.contains("without a result"))
        );
    }

    #[test]
    fn send_and_cancel_when_child_does_not_read_stdin() {
        let dir = tempfile::tempdir().unwrap();
        let fake = write_fake(dir.path());
        fs::write(dir.path().join("noreply"), "").unwrap();
        let mut claude = Claude::with_program(&fake);
        let mut live = session(&"x".repeat(200_000));
        let start = Instant::now();
        claude.send(0, dir.path(), &mut live).unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "send blocked on stdin for {:?}",
            start.elapsed()
        );
        assert!(live.draft.is_empty());
        assert_eq!(live.status, Status::Running);
        let start = Instant::now();
        assert!(claude.cancel(0, &mut live));
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "cancel blocked for {:?}",
            start.elapsed()
        );
        assert_eq!(live.status, Status::Waiting);
        assert!(!claude.running());
    }

    #[test]
    fn drop_kills_running_child() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("pid");
        let hang = dir.path().join("hang-claude");
        fs::write(
            &hang,
            format!(
                "#!/usr/bin/env python3\nimport os, time\nopen({:?}, 'w').write(str(os.getpid()))\ntime.sleep(30)\n",
                pid_path.to_string_lossy()
            ),
        )
        .unwrap();
        let mut perms = fs::metadata(&hang).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&hang, perms).unwrap();

        let mut claude = Claude::with_program(&hang);
        let mut live = session("hang");
        claude.send(0, dir.path(), &mut live).unwrap();
        let start = Instant::now();
        while !pid_path.exists() && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(10));
        }
        let pid: i32 = fs::read_to_string(&pid_path).unwrap().parse().unwrap();
        drop(claude);
        let start = Instant::now();
        loop {
            let alive = unsafe { kill(pid, 0) == 0 };
            if !alive {
                break;
            }
            if start.elapsed() > Duration::from_secs(2) {
                panic!("child {pid} still alive after drop");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
}
