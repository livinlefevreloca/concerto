use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::Command,
};

use crate::model::{Session, Status, View};

const WORKTREES: &str = ".worktrees";
const PREFIX: &str = "concerto-";

#[derive(Clone, Debug)]
pub struct Repo {
    pub root: PathBuf,
    pub name: String,
    pub start: String,
}

#[derive(Clone, Debug, Default)]
pub struct Slot {
    pub worktree: Option<PathBuf>,
    pub branch: Option<String>,
    pub session_id: Option<String>,
    pub named: bool,
}

pub fn blank_session(project: &str, resume: Option<(&str, &Path)>) -> Session {
    let transcript = match resume {
        Some((id, path)) => vec![
            format!("Resumed Claude session {id}"),
            format!("Worktree {}", path.display()),
            "Press i to compose, Enter to send.".into(),
        ],
        None => vec![
            "Live session. Press i to compose, Enter to send.".into(),
            "The worktree is created on the first send.".into(),
        ],
    };
    Session {
        title: if resume.is_some() {
            "Resumed session".into()
        } else {
            "New session".into()
        },
        project: project.into(),
        status: Status::Waiting,
        transcript,
        agents: Vec::new(),
        files: Vec::new(),
        draft: String::new(),
        view: View::Chat,
        scroll: 0,
        selected: 0,
    }
}

pub fn open(cwd: &Path, base: Option<&str>) -> io::Result<Repo> {
    let root = main_root(cwd)?;
    let start = match base {
        Some(base) => resolve_commit(&root, base)?,
        None => resolve_commit(&root, "HEAD")?,
    };
    Ok(Repo {
        name: project_name(&root),
        root,
        start,
    })
}

pub fn prepare(repo: &Repo) -> io::Result<Slot> {
    ensure_worktrees_dir(&repo.root)?;
    for _ in 0..8 {
        let id = token()?;
        let branch = format!("concerto/{id}");
        let folder = format!("{PREFIX}{id}");
        let path = repo.root.join(WORKTREES).join(&folder);
        if path_exists(&path)? || branch_exists(&repo.root, &branch)? {
            continue;
        }
        git(
            &repo.root,
            &[
                OsStr::new("worktree"),
                OsStr::new("add"),
                OsStr::new("-b"),
                OsStr::new(&branch),
                path.as_os_str(),
                OsStr::new(&repo.start),
            ],
        )?;
        check_created_worktree(&repo.root, &path)?;
        return Ok(Slot {
            worktree: Some(path),
            branch: Some(branch),
            session_id: None,
            named: false,
        });
    }
    Err(io::Error::other(
        "Could not allocate a unique session branch and worktree",
    ))
}

pub fn resume(cwd: &Path, base: Option<&str>) -> io::Result<(Repo, Slot)> {
    let worktree = worktree_root(cwd)?;
    if !is_linked_worktree(&worktree)? {
        return Err(io::Error::other(
            "Resume from the session worktree (.worktrees/concerto-...), not the main checkout",
        ));
    }
    let repo = open(&worktree, base)?;
    let expected_parent = repo.root.join(WORKTREES);
    refuse_symlink(&expected_parent, "worktrees directory")?;
    let folder = worktree
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| io::Error::other("Session worktree name is not valid UTF-8"))?;
    if worktree.parent() != Some(expected_parent.as_path()) || !folder.starts_with(PREFIX) {
        return Err(io::Error::other(format!(
            "Resume from a Concerto worktree under {}",
            expected_parent.display()
        )));
    }
    refuse_symlink(&worktree, "session worktree")?;
    if !worktree.starts_with(&expected_parent) {
        return Err(io::Error::other(
            "Session worktree path is outside .worktrees",
        ));
    }
    let branch = current_branch(&worktree).ok();
    Ok((
        repo,
        Slot {
            worktree: Some(worktree),
            branch,
            session_id: None,
            named: false,
        },
    ))
}

pub fn short_title(prompt: &str) -> String {
    let flat = prompt.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return "New session".into();
    }
    const MAX: usize = 24;
    if flat.chars().count() <= MAX {
        return flat;
    }
    let mut title: String = flat.chars().take(MAX - 3).collect();
    title.push_str("...");
    title
}

pub fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | ':' | '+'))
    {
        return value.to_owned();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn resume_command(path: &Path, id: &str) -> Option<String> {
    if !valid_session_id(id) {
        return None;
    }
    Some(format!(
        "cd {} && cto --live --resume {}",
        shell_quote(&path.to_string_lossy()),
        shell_quote(id)
    ))
}

pub fn abbreviate_id(id: &str) -> String {
    id.chars().take(8).collect()
}

pub fn slot_ref(slot: &Slot) -> String {
    if let Some(branch) = slot.branch.as_deref() {
        return branch
            .rsplit_once('/')
            .map(|(_, rest)| rest.to_owned())
            .unwrap_or_else(|| branch.to_owned());
    }
    slot.worktree
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| {
            let name = name.to_string_lossy();
            name.strip_prefix(PREFIX)
                .unwrap_or(name.as_ref())
                .to_owned()
        })
        .unwrap_or_else(|| "first send".into())
}

pub fn valid_session_id(id: &str) -> bool {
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

fn main_root(cwd: &Path) -> io::Result<PathBuf> {
    refuse_symlink(cwd, "working directory")?;
    let top = worktree_root(cwd)?;
    let common = git_path(
        &top,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let root = if common.file_name() == Some(OsStr::new(".git")) {
        common
            .parent()
            .ok_or_else(|| io::Error::other("Could not resolve the main git checkout"))?
            .to_path_buf()
    } else {
        return Err(io::Error::other(
            "cto --live needs a normal git checkout with a .git directory",
        ));
    };
    refuse_symlink(&root, "repository root")?;
    if !root.is_dir() {
        return Err(io::Error::other(format!(
            "Repository root is missing: {}",
            root.display()
        )));
    }
    // Confirm this is the main checkout, not another linked worktree path.
    let main_top = git_path(&root, &["rev-parse", "--show-toplevel"])?;
    if main_top != root {
        refuse_symlink(&main_top, "repository root")?;
    }
    let root = if main_top == root { root } else { main_top };
    refuse_symlink(&root, "repository root")?;
    if git_output(&root, &["rev-parse", "--verify", "HEAD"]).is_err() {
        return Err(io::Error::other(
            "cto --live requires a git repository with at least one commit",
        ));
    }
    Ok(root)
}

fn worktree_root(cwd: &Path) -> io::Result<PathBuf> {
    refuse_symlink(cwd, "working directory")?;
    match git_output(cwd, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(text) if text.trim() == "true" => {}
        Ok(_) => {
            return Err(io::Error::other(
                "cto --live requires a git working tree, not a bare repository",
            ));
        }
        Err(_) => {
            return Err(io::Error::other(
                "cto --live requires a git repository. Run it from a checkout with at least one commit",
            ));
        }
    }
    let top = git_path(cwd, &["rev-parse", "--show-toplevel"])?;
    refuse_symlink(&top, "repository root")?;
    Ok(top)
}

fn resolve_commit(root: &Path, spec: &str) -> io::Result<String> {
    if spec.is_empty() || spec.starts_with('-') || spec.contains('\0') {
        return Err(io::Error::other(format!("Invalid base revision: {spec}")));
    }
    let commit = format!("{spec}^{{commit}}");
    git_output(
        root,
        &["rev-parse", "--verify", "--end-of-options", &commit],
    )
    .map(|text| text.trim().to_owned())
    .map_err(|_| io::Error::other(format!("Base revision not found: {spec}")))
}

fn ensure_worktrees_dir(root: &Path) -> io::Result<PathBuf> {
    let dir = root.join(WORKTREES);
    if path_exists(&dir)? {
        refuse_symlink(&dir, "worktrees directory")?;
        if !dir.is_dir() {
            return Err(io::Error::other(format!(
                "{} exists and is not a directory",
                dir.display()
            )));
        }
    } else {
        fs::create_dir(&dir)?;
        refuse_symlink(&dir, "worktrees directory")?;
    }
    Ok(dir)
}

fn check_created_worktree(root: &Path, path: &Path) -> io::Result<()> {
    refuse_symlink(path, "session worktree")?;
    if !path.is_dir() {
        return Err(io::Error::other(format!(
            "Git did not create the session worktree at {}",
            path.display()
        )));
    }
    let expected = root.join(WORKTREES);
    if path.parent() != Some(expected.as_path()) || !path.starts_with(&expected) {
        return Err(io::Error::other("Session worktree path escaped .worktrees"));
    }
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(io::Error::other("Session worktree path is unsafe"));
    }
    Ok(())
}

fn branch_exists(root: &Path, branch: &str) -> io::Result<bool> {
    let refname = format!("refs/heads/{branch}");
    Ok(git_output(root, &["show-ref", "--verify", "--quiet", &refname]).is_ok())
}

fn current_branch(worktree: &Path) -> io::Result<String> {
    git_output(worktree, &["rev-parse", "--abbrev-ref", "HEAD"]).map(|text| text.trim().to_owned())
}

fn is_linked_worktree(top: &Path) -> io::Result<bool> {
    let git_path = top.join(".git");
    let meta = fs::symlink_metadata(&git_path)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::other(format!(
            "Refusing symlink git dir: {}",
            git_path.display()
        )));
    }
    Ok(meta.is_file())
}

fn project_name(root: &Path) -> String {
    root.file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("repo")
        .to_owned()
}

fn token() -> io::Result<String> {
    let mut bytes = [0u8; 6];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn refuse_symlink(path: &Path, label: &str) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::other(format!(
            "Refusing symlink {label}: {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn path_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn git_path(dir: &Path, args: &[&str]) -> io::Result<PathBuf> {
    let text = git_output(dir, args)?;
    let path = PathBuf::from(text.trim());
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("git returned an empty path"));
    }
    Ok(path)
}

fn git_output(dir: &Path, args: &[&str]) -> io::Result<String> {
    let output = git(dir, &args.iter().map(OsStr::new).collect::<Vec<_>>())?;
    String::from_utf8(output).map_err(|_| io::Error::other("git returned non-UTF-8 output"))
}

fn git(dir: &Path, args: &[&OsStr]) -> io::Result<Vec<u8>> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE");
    let output = command
        .output()
        .map_err(|error| io::Error::new(error.kind(), format!("Could not run git: {error}")))?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        Err(io::Error::other(if detail.is_empty() {
            format!("git {} failed", join_args(args))
        } else {
            detail.to_owned()
        }))
    }
}

fn join_args(args: &[&OsStr]) -> String {
    args.iter()
        .map(|arg| arg.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn git_ok(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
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

    fn head_branch(dir: &Path) -> String {
        git_output(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap()
    }

    fn rev(dir: &Path, spec: &str) -> String {
        git_output(dir, &["rev-parse", spec])
            .unwrap()
            .trim()
            .to_owned()
    }

    #[test]
    fn live_open_rejects_non_repo_and_empty_repo_without_creating_worktrees() {
        let empty = tempfile::tempdir().unwrap();
        let error = open(empty.path(), None).unwrap_err();
        assert!(error.to_string().contains("git repository"));
        assert!(!empty.path().join(WORKTREES).exists());

        let bare = tempfile::tempdir().unwrap();
        git_ok(bare.path(), &["init", "-b", "master"]);
        let error = open(bare.path(), None).unwrap_err();
        assert!(error.to_string().contains("commit"));
        assert!(!bare.path().join(WORKTREES).exists());
    }

    #[test]
    fn opening_a_repo_does_not_create_a_worktree() {
        let repo = init_repo();
        let opened = open(repo.path(), None).unwrap();
        assert_eq!(
            opened.root.canonicalize().unwrap(),
            repo.path().canonicalize().unwrap()
        );
        assert_eq!(opened.start, rev(repo.path(), "HEAD"));
        assert!(!repo.path().join(WORKTREES).exists());
        assert_eq!(head_branch(repo.path()).trim(), "master");
    }

    #[test]
    fn prepare_creates_a_private_branch_and_worktree_without_switching_head() {
        let repo_dir = init_repo();
        let repo = open(repo_dir.path(), None).unwrap();
        let slot = prepare(&repo).unwrap();
        let path = slot.worktree.as_ref().unwrap();
        let branch = slot.branch.as_ref().unwrap();
        assert!(
            path.canonicalize()
                .unwrap()
                .starts_with(repo_dir.path().join(WORKTREES).canonicalize().unwrap())
        );
        assert!(
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(PREFIX)
        );
        assert!(path.join("README").is_file());
        assert_eq!(rev(path, "HEAD"), repo.start);
        assert_eq!(head_branch(repo_dir.path()).trim(), "master");
        assert_eq!(rev(repo_dir.path(), "HEAD"), repo.start);
        assert_eq!(head_branch(path).trim(), branch);
        let second = prepare(&repo).unwrap();
        assert_ne!(second.worktree, slot.worktree);
        assert_ne!(second.branch, slot.branch);
    }

    #[test]
    fn prepare_honors_an_explicit_base_commit() {
        let repo_dir = init_repo();
        git_ok(repo_dir.path(), &["checkout", "-b", "topic"]);
        fs::write(repo_dir.path().join("README"), "topic\n").unwrap();
        git_ok(repo_dir.path(), &["add", "README"]);
        git_ok(
            repo_dir.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-m",
                "topic",
            ],
        );
        git_ok(repo_dir.path(), &["checkout", "master"]);
        let topic = rev(repo_dir.path(), "topic");
        let repo = open(repo_dir.path(), Some("topic")).unwrap();
        assert_eq!(repo.start, topic);
        let slot = prepare(&repo).unwrap();
        assert_eq!(rev(slot.worktree.as_ref().unwrap(), "HEAD"), topic);
        assert_eq!(head_branch(repo_dir.path()).trim(), "master");
    }

    #[test]
    fn missing_base_is_rejected_without_creating_worktrees() {
        let repo_dir = init_repo();
        let error = open(repo_dir.path(), Some("no-such-branch")).unwrap_err();
        assert!(error.to_string().contains("not found"));
        assert!(!repo_dir.path().join(WORKTREES).exists());
        let error = open(repo_dir.path(), Some("-evil")).unwrap_err();
        assert!(error.to_string().contains("Invalid base"));
    }

    #[test]
    fn symlink_roots_and_worktree_dirs_are_refused() {
        let repo_dir = init_repo();
        let link_parent = tempfile::tempdir().unwrap();
        let link = link_parent.path().join("repo-link");
        symlink(repo_dir.path(), &link).unwrap();
        let error = open(&link, None).unwrap_err();
        assert!(error.to_string().contains("symlink"));
        assert!(!repo_dir.path().join(WORKTREES).exists());

        let repo = open(repo_dir.path(), None).unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), repo_dir.path().join(WORKTREES)).unwrap();
        let error = prepare(&repo).unwrap_err();
        assert!(error.to_string().contains("symlink"));
        assert!(elsewhere.path().read_dir().unwrap().next().is_none());
    }

    #[test]
    fn existing_worktree_path_is_not_overwritten() {
        let repo_dir = init_repo();
        let repo = open(repo_dir.path(), None).unwrap();
        fs::create_dir(repo_dir.path().join(WORKTREES)).unwrap();
        let occupied = repo_dir.path().join(WORKTREES).join("concerto-occupied");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("keep"), "safe\n").unwrap();
        let slot = prepare(&repo).unwrap();
        assert_ne!(
            slot.worktree.as_ref().unwrap().file_name().unwrap(),
            "concerto-occupied"
        );
        assert_eq!(fs::read_to_string(occupied.join("keep")).unwrap(), "safe\n");
    }

    #[test]
    fn resume_reuses_the_existing_worktree_and_rejects_the_main_checkout() {
        let repo_dir = init_repo();
        let repo = open(repo_dir.path(), None).unwrap();
        let slot = prepare(&repo).unwrap();
        let path = slot.worktree.clone().unwrap();
        let error = resume(repo_dir.path(), None).unwrap_err();
        assert!(error.to_string().contains("session worktree"));

        let (resumed_repo, resumed) = resume(&path, None).unwrap();
        assert_eq!(resumed.worktree.as_ref().unwrap(), &path);
        assert_eq!(
            resumed_repo.root.canonicalize().unwrap(),
            repo.root.canonicalize().unwrap()
        );
        assert_eq!(head_branch(repo_dir.path()).trim(), "master");
        let nested = path.join("src");
        fs::create_dir(&nested).unwrap();
        let (_, from_subdir) = resume(&nested, None).unwrap();
        assert_eq!(
            from_subdir.worktree.unwrap().canonicalize().unwrap(),
            path.canonicalize().unwrap()
        );
    }

    #[test]
    fn session_ids_must_be_uuids() {
        assert!(valid_session_id("123e4567-e89b-12d3-a456-426614174000"));
        assert!(!valid_session_id("not-a-uuid"));
        assert!(!valid_session_id("123e4567e89b12d3a456426614174000"));
    }

    #[test]
    fn short_title_is_unicode_safe_and_collapses_whitespace() {
        assert_eq!(short_title("  Bound   retries\nnow  "), "Bound retries now");
        assert_eq!(
            short_title("猫の行列を止めて再試行を制限する"),
            "猫の行列を止めて再試行を制限する"
        );
        let long = "測".repeat(30);
        let title = short_title(&long);
        assert_eq!(title.chars().count(), 24);
        assert!(title.ends_with("..."));
        assert!(title.chars().take(21).all(|c| c == '測'));
        assert_eq!(short_title("   "), "New session");
    }

    #[test]
    fn resume_command_quotes_spaces_and_quotes() {
        let id = "123e4567-e89b-12d3-a456-426614174000";
        let command = resume_command(Path::new("/tmp/my repo/.worktrees/concerto-ab"), id).unwrap();
        assert_eq!(
            command,
            "cd '/tmp/my repo/.worktrees/concerto-ab' && cto --live --resume 123e4567-e89b-12d3-a456-426614174000"
        );
        let quoted = resume_command(Path::new("/tmp/o'reilly/.worktrees/concerto-ab"), id).unwrap();
        assert!(quoted.contains("'/tmp/o'\\''reilly/.worktrees/concerto-ab'"));
        assert!(resume_command(Path::new("/tmp/repo"), "not-a-uuid; rm -rf /").is_none());
        assert_eq!(abbreviate_id(id), "123e4567");
        assert_eq!(
            slot_ref(&Slot {
                worktree: Some("/tmp/repo/.worktrees/concerto-abc123def456".into()),
                branch: Some("concerto/abc123def456".into()),
                session_id: None,
                named: false,
            }),
            "abc123def456"
        );
    }

    #[test]
    fn subdirectory_launch_still_uses_the_main_root() {
        let repo_dir = init_repo();
        let nested = repo_dir.path().join("src");
        fs::create_dir(&nested).unwrap();
        let repo = open(&nested, None).unwrap();
        assert_eq!(
            repo.root.canonicalize().unwrap(),
            repo_dir.path().canonicalize().unwrap()
        );
        assert!(!repo_dir.path().join(WORKTREES).exists());
    }
}
