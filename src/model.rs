use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Status {
    Running,
    Waiting,
    Done,
}

#[derive(Debug)]
pub struct Agent {
    pub name: String,
    pub status: Status,
    pub transcript: Vec<String>,
}

#[derive(Debug)]
pub struct Change {
    pub name: String,
    pub path: PathBuf,
    pub original: String,
    pub current: String,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum View {
    #[default]
    Chat,
    Agent(usize),
    Diff(usize),
}

#[derive(Debug)]
pub struct Session {
    pub title: String,
    pub project: String,
    pub status: Status,
    pub transcript: Vec<String>,
    pub agents: Vec<Agent>,
    pub files: Vec<Change>,
    pub draft: String,
    pub view: View,
    pub scroll: usize,
    pub selected: usize,
}
