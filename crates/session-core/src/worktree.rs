//! Which projects are linked Git worktrees of another repository, so the UI
//! can show them under it. Display only: ids, deletion, statistics and search
//! keep treating every project on its own.
//!
//! A worktree's `.git` is a file naming its administrative directory
//! (`<repository>/.git/worktrees/<id>`), whose `commondir` leads back to the
//! repository. Only those files are read; `git` itself is never run.
//!
//! Once a worktree's directory is gone nothing on disk tells where it came
//! from, so recognized worktrees are remembered in `<app dir>/worktrees.json`.

use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::models::project::ProjectEntry;
use crate::parser::path_encoder::encode_project_path;
use crate::persistence::{read_json, StateLock};

/// How long a project list waits for the directories. Slower ones (network
/// drives) finish in the background and count from the next listing on.
const PROBE_WAIT: Duration = Duration::from_millis(if cfg!(test) { 10_000 } else { 600 });
const PROBE_THREADS: usize = 8;
/// How long an answer is reused, and how long when it was slow to get.
const FRESH_FOR: Duration = Duration::from_secs(60);
const SLOW_FRESH_FOR: Duration = Duration::from_secs(15 * 60);
const SLOW_PROBE: Duration = Duration::from_millis(250);
const LOCK_WAIT: Duration = Duration::from_millis(500);
/// Far beyond any pointer file or repository config.
const MAX_FILE_BYTES: u64 = 256 * 1024;

/// Fill in `worktree_of` / `worktree_name`. `refresh` ignores cached answers.
pub(crate) fn annotate(projects: &mut [ProjectEntry], refresh: bool) {
    static REGISTRY: OnceLock<Arc<Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(|| Arc::new(Registry::new(crate::app_dir::get_app_dir())))
        .annotate(projects, refresh);
}

// ── Reading a directory ──

/// What the nearest `.git` at or above a directory says.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Found {
    Worktree { main: String, name: String },
    /// An ordinary repository or a submodule.
    Repository { root: String },
    Nothing,
    /// Could not be determined (no permission, unreachable, foreign path).
    Unknown,
}

#[derive(Clone, Debug)]
struct Observation {
    found: Found,
    /// The directory itself does not exist; `found` is about its parents.
    missing: bool,
    /// The directory with symbolic links resolved.
    real: Option<String>,
}

fn observe(dir: &Path) -> Observation {
    let dir = PathBuf::from(display(dir));
    let missing = match fs::metadata(&dir) {
        Ok(metadata) => !metadata.is_dir(),
        Err(error) if error.kind() == ErrorKind::NotFound => true,
        Err(_) => {
            return Observation {
                found: Found::Unknown,
                missing: false,
                real: None,
            }
        }
    };
    Observation {
        found: nearest_repository(&dir),
        missing,
        real: fs::canonicalize(&dir).ok().map(|path| display(&path)),
    }
}

fn nearest_repository(dir: &Path) -> Found {
    for root in dir.ancestors() {
        let git = root.join(".git");
        match fs::metadata(&git) {
            // Git skips a `.git` directory that is not a repository.
            Ok(metadata) if metadata.is_dir() => {
                if !is_absent(&git.join("HEAD")) {
                    return Found::Repository {
                        root: display(&resolve(root)),
                    };
                }
            }
            Ok(_) => {
                if let Some(found) = follow_git_file(root, &git) {
                    return found;
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return Found::Unknown,
        }
    }
    Found::Nothing
}

/// `None` when the file is not a Git pointer at all.
fn follow_git_file(root: &Path, git_file: &Path) -> Option<Found> {
    let Ok(text) = read_text(git_file) else {
        return Some(Found::Unknown);
    };
    let pointer = text.strip_prefix("gitdir:")?.trim();
    let Some(git_dir) = pointer_target(root, pointer).map(|path| resolve(&path)) else {
        return Some(Found::Unknown);
    };
    let common_dir = match read_text(&git_dir.join("commondir")) {
        Ok(text) => pointer_target(&git_dir, text.trim()).map(|path| resolve(&path)),
        // Submodules and `--separate-git-dir` use a `.git` file as well, but
        // have a complete repository behind it.
        Err(error) if error.kind() == ErrorKind::NotFound && git_dir.is_dir() => {
            return Some(Found::Repository {
                root: display(&resolve(root)),
            });
        }
        Err(_) => common_dir_from_layout(&git_dir),
    };
    let Some(common_dir) = common_dir else {
        return Some(Found::Unknown);
    };
    let name = root
        .file_name()
        .or_else(|| git_dir.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    Some(Found::Worktree {
        main: display(&main_directory(&common_dir)),
        name,
    })
}

/// The repository of `<common dir>/worktrees/<id>` when that directory cannot
/// be read (repository moved, deleted or not mounted).
fn common_dir_from_layout(git_dir: &Path) -> Option<PathBuf> {
    let worktrees = git_dir.parent()?;
    let common_dir = worktrees.parent()?;
    // `.git/modules/worktrees/<name>` is a submodule kept in `worktrees/`.
    let is_worktree = worktrees.file_name()? == "worktrees" && common_dir.file_name()? != "modules";
    is_worktree.then(|| common_dir.to_path_buf())
}

/// The directory a repository is known by: its main working tree, or the
/// repository itself when it is bare.
fn main_directory(common_dir: &Path) -> PathBuf {
    // A submodule's repository names its working tree in the config.
    let configured = read_text(&common_dir.join("config"))
        .ok()
        .and_then(|config| core_worktree(&config))
        .and_then(|path| pointer_target(common_dir, &path));
    if let Some(path) = configured {
        return resolve(&path);
    }
    let Some(parent) = common_dir.parent() else {
        return common_dir.to_path_buf();
    };
    if common_dir.file_name().is_some_and(|name| name == ".git") {
        return parent.to_path_buf();
    }
    // A bare repository in a subfolder (`project/.bare`) with a `.git` file
    // next to it is known by the folder around both.
    let pointed_at = read_text(&parent.join(".git"))
        .ok()
        .and_then(|text| pointer_target(parent, text.strip_prefix("gitdir:")?.trim()))
        .map(|path| resolve(&path));
    if pointed_at.is_some_and(|path| path_key(&display(&path)) == path_key(&display(common_dir))) {
        return parent.to_path_buf();
    }
    common_dir.to_path_buf()
}

fn core_worktree(config: &str) -> Option<String> {
    let mut in_core = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            in_core = line.eq_ignore_ascii_case("[core]");
        } else if in_core {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("worktree") {
                    return Some(value.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    None
}

/// A path written by Git, relative to `base` unless absolute. `None` when it
/// belongs to another system (`/mnt/c/…` on Windows, `C:/…` under WSL).
fn pointer_target(base: &Path, raw: &str) -> Option<PathBuf> {
    let raw = if cfg!(windows) { tidy_windows(raw) } else { raw.to_string() };
    let path = Path::new(&raw);
    if raw.is_empty() {
        return None;
    }
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    let foreign = raw.starts_with(['/', '\\']) || raw.as_bytes().get(1) == Some(&b':');
    (!foreign).then(|| base.join(path))
}

/// Symbolic links resolved when the path exists, `.` and `..` removed in any
/// case. Never carries a `\\?\` prefix.
fn resolve(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return PathBuf::from(display(&real));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn read_text(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn is_absent(path: &Path) -> bool {
    matches!(fs::metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

// ── Paths as text ──

fn display(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(windows) {
        tidy_windows(&text)
    } else {
        text.into_owned()
    }
}

/// Backslashes only, without the `\\?\` prefix.
fn tidy_windows(text: &str) -> String {
    let text = text.replace('/', "\\");
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{share}");
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => text,
    }
}

/// Equal for two spellings of the same path.
fn path_key(path: &str) -> String {
    if cfg!(windows) {
        tidy_windows(path).trim_end_matches('\\').to_lowercase()
    } else {
        path.trim_end_matches('/').to_string()
    }
}

// ── Claude Code's own layout ──

const CLAUDE_WORKTREES: &str = "/.claude/worktrees/";
const CLAUDE_WORKTREES_ENCODED: &str = "--claude-worktrees-";

/// Claude Code creates worktrees in `<repository>/.claude/worktrees/<name>`,
/// which identifies them even after they were deleted.
fn claude_layout(project: &ProjectEntry) -> Option<(String, String)> {
    let path = &project.display_path;
    let slashes = path.replace('\\', "/");
    let (main, name) = match slashes.find(CLAUDE_WORKTREES) {
        // Same byte positions: only ASCII separators were replaced.
        Some(at) => {
            let last = slashes.rfind(CLAUDE_WORKTREES)? + CLAUDE_WORKTREES.len();
            (path[..at].to_string(), slashes[last..].split('/').next()?.to_string())
        }
        // For a deleted directory only Claude's encoded name may be left, of
        // which the part that still exists has been decoded.
        None if project.source == "claude" => {
            let id = &project.id;
            let repository = &id[..id.find(CLAUDE_WORKTREES_ENCODED)?];
            let last = id.rfind(CLAUDE_WORKTREES_ENCODED)? + CLAUDE_WORKTREES_ENCODED.len();
            let main = Path::new(path)
                .ancestors()
                .skip(1)
                .map(|ancestor| ancestor.to_string_lossy().into_owned())
                .find(|ancestor| encode_project_path(ancestor) == repository)?;
            (main, id[last..].to_string())
        }
        None => return None,
    };
    // `~/.claude/worktrees` is not about a repository in the home directory.
    let is_home = dirs::home_dir().is_some_and(|home| path_key(&display(&home)) == path_key(&main));
    (!main.is_empty() && !name.is_empty() && !is_home).then_some((main, name))
}

// ── Cache and memory ──

/// A recognized worktree. `path` is the project's directory, which may be
/// inside the worktree.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Link {
    path: String,
    main: String,
    name: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoreFile {
    version: u32,
    #[serde(default)]
    links: Vec<Link>,
}

struct Cached {
    observation: Observation,
    /// What the project list said; a different answer is checked right away.
    listed_exists: bool,
    valid_until: Instant,
}

struct Job {
    key: String,
    path: String,
    listed_exists: bool,
}

/// All maps are keyed by [`path_key`].
#[derive(Default)]
struct State {
    loaded: bool,
    links: HashMap<String, Link>,
    /// Not yet written; `None` forgets a link.
    changes: HashMap<String, Option<Link>>,
    probes: HashMap<String, Cached>,
    running: HashSet<String>,
}

struct Registry {
    app_dir: Option<PathBuf>,
    state: Mutex<State>,
}

impl Registry {
    fn new(app_dir: Option<PathBuf>) -> Self {
        Self {
            app_dir,
            state: Mutex::new(State::default()),
        }
    }

    fn store_path(&self) -> Option<PathBuf> {
        self.app_dir.as_ref().map(|dir| dir.join("worktrees.json"))
    }

    fn annotate(self: &Arc<Self>, projects: &mut [ProjectEntry], refresh: bool) {
        let jobs = self.due(projects, refresh);
        self.probe_all(jobs);

        let mut state = self.state.lock();
        let listed = listed_directories(&state, projects);
        for project in projects.iter_mut() {
            let own = path_key(&project.display_path);
            let membership = state
                .membership(project)
                .map(|(main, name)| {
                    // Spelled like the listed project when there is one.
                    let main = listed.get(&path_key(&main)).cloned().unwrap_or(main);
                    (main, name)
                })
                .filter(|(main, _)| path_key(main) != own);
            (project.worktree_of, project.worktree_name) = membership.unzip();
        }
        self.save(&mut state);
    }

    /// Directories without a current answer; marks them as being read.
    fn due(&self, projects: &[ProjectEntry], refresh: bool) -> Vec<Job> {
        let mut state = self.state.lock();
        if !state.loaded {
            state.loaded = true;
            if let Some(path) = self.store_path() {
                // An unreadable file only costs the memory of deleted ones.
                state.links = by_key(read_json::<StoreFile>(&path).unwrap_or_default().links);
            }
        }
        let now = Instant::now();
        let mut jobs = Vec::new();
        for project in projects {
            if project.is_virtual || !Path::new(&project.display_path).is_absolute() {
                continue;
            }
            let key = path_key(&project.display_path);
            let current = !refresh
                && state.probes.get(&key).is_some_and(|cached| {
                    cached.valid_until > now && cached.listed_exists == project.path_exists
                });
            if !current && state.running.insert(key.clone()) {
                jobs.push(Job {
                    key,
                    path: project.display_path.clone(),
                    listed_exists: project.path_exists,
                });
            }
        }
        jobs
    }

    fn probe_all(self: &Arc<Self>, jobs: Vec<Job>) {
        if jobs.is_empty() {
            return;
        }
        // Nothing is ever sent: receiving ends when every thread has let go
        // of its sender, or at the time limit.
        let (working, finished) = mpsc::channel::<()>();
        let threads = jobs.len().min(PROBE_THREADS);
        let queue = Arc::new(Mutex::new(jobs));
        for _ in 0..threads {
            let registry = Arc::clone(self);
            let queue = Arc::clone(&queue);
            let working = working.clone();
            let _ = thread::Builder::new()
                .name("worktree-probe".to_string())
                .spawn(move || {
                    while let Some(job) = next_job(&queue) {
                        let started = Instant::now();
                        let observation = observe(Path::new(&job.path));
                        let took = started.elapsed();
                        registry.state.lock().record(job, observation, took);
                    }
                    drop(working);
                });
        }
        drop(working);
        let _ = finished.recv_timeout(PROBE_WAIT);
    }

    /// Merge the changes into the file, which the desktop app and the web
    /// server share. Without the lock they stay pending until next time.
    fn save(&self, state: &mut State) {
        if state.changes.is_empty() {
            return;
        }
        let (Some(dir), Some(path)) = (self.app_dir.as_ref(), self.store_path()) else {
            state.changes.clear();
            return;
        };
        let Ok(lock) = StateLock::acquire_at(&dir.join("state-write-lock.sqlite"), LOCK_WAIT) else {
            return;
        };
        let changes = std::mem::take(&mut state.changes);
        // A file that does not parse is left alone.
        let Ok(stored) = read_json::<StoreFile>(&path) else {
            return;
        };
        let mut links = by_key(stored.links);
        for (key, change) in changes {
            match change {
                Some(link) => links.insert(key, link),
                None => links.remove(&key),
            };
        }
        let mut sorted: Vec<Link> = links.values().cloned().collect();
        sorted.sort_by(|a, b| a.path.cmp(&b.path));
        if let Err(error) = lock.write_json(&path, &StoreFile { version: 1, links: sorted }) {
            eprintln!("Failed to remember worktrees: {error}");
        }
        state.links = links;
    }
}

fn next_job(queue: &Mutex<Vec<Job>>) -> Option<Job> {
    queue.lock().pop()
}

fn by_key(links: Vec<Link>) -> HashMap<String, Link> {
    links.into_iter().map(|link| (path_key(&link.path), link)).collect()
}

/// Every listed directory by its spelling and by its real path. Git records
/// real paths, while a session may have been started through a link.
fn listed_directories(state: &State, projects: &[ProjectEntry]) -> HashMap<String, String> {
    let mut listed = HashMap::new();
    for project in projects.iter().filter(|project| !project.is_virtual) {
        let key = path_key(&project.display_path);
        if let Some(real) = state.probes.get(&key).and_then(|cached| cached.observation.real.as_ref()) {
            listed
                .entry(path_key(real))
                .or_insert_with(|| project.display_path.clone());
        }
        listed.insert(key, project.display_path.clone());
    }
    listed
}

impl State {
    fn record(&mut self, job: Job, observation: Observation, took: Duration) {
        self.running.remove(&job.key);
        if !observation.missing {
            match &observation.found {
                Found::Worktree { main, name } => {
                    let link = Link {
                        path: job.path.clone(),
                        main: main.clone(),
                        name: name.clone(),
                    };
                    if self.links.get(&job.key) != Some(&link) {
                        self.changes.insert(job.key.clone(), Some(link.clone()));
                        self.links.insert(job.key.clone(), link);
                    }
                }
                Found::Repository { root } => {
                    // What is left of a removed worktree inside its repository
                    // still belongs there; any other repository replaces it.
                    let root = path_key(root);
                    let is_root = observation.real.as_deref().map(path_key).as_ref() == Some(&root);
                    let replaced = self
                        .links
                        .get(&job.key)
                        .is_some_and(|link| is_root || path_key(&link.main) != root);
                    if replaced {
                        self.links.remove(&job.key);
                        self.changes.insert(job.key.clone(), None);
                    }
                }
                Found::Nothing | Found::Unknown => {}
            }
        }
        let fresh_for = if took > SLOW_PROBE { SLOW_FRESH_FOR } else { FRESH_FOR };
        self.probes.insert(
            job.key,
            Cached {
                observation,
                listed_exists: job.listed_exists,
                valid_until: Instant::now() + fresh_for,
            },
        );
    }

    /// (main repository, worktree name) of a project.
    fn membership(&self, project: &ProjectEntry) -> Option<(String, String)> {
        if project.is_virtual {
            return None;
        }
        let observation = self
            .probes
            .get(&path_key(&project.display_path))
            .map(|cached| &cached.observation);
        let known = || self.saved(project).or_else(|| claude_layout(project));
        let (main, name) = match observation {
            Some(Observation { found: Found::Worktree { main, name }, missing: false, .. }) => {
                (main.clone(), name.clone())
            }
            Some(Observation { found: Found::Repository { root }, missing: false, .. }) => {
                known().filter(|(main, _)| path_key(main) == path_key(root))?
            }
            // A deleted directory inside a worktree that still exists.
            Some(Observation { found: Found::Worktree { main, name }, .. }) => {
                self.saved(project).unwrap_or_else(|| {
                    let name = claude_layout(project).map_or_else(|| name.clone(), |(_, name)| name);
                    (main.clone(), name)
                })
            }
            _ => known()?,
        };
        // Only the layout can name another worktree as the repository.
        let main = self
            .links
            .get(&path_key(&main))
            .map_or(main, |link| link.main.clone());
        Some((main, name))
    }

    fn saved(&self, project: &ProjectEntry) -> Option<(String, String)> {
        let by_path = self.links.get(&path_key(&project.display_path));
        // Without its directory a Claude project's path is decoded from the
        // id and may be spelled differently than before.
        let link = by_path.or_else(|| {
            if project.source != "claude" || project.path_exists {
                return None;
            }
            self.links
                .values()
                .find(|link| encode_project_path(&link.path).eq_ignore_ascii_case(&project.id))
        })?;
        Some((link.main.clone(), link.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("asv-worktree-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            // Without links (macOS) and short names (Windows), like Git's paths.
            Self(resolve(&path))
        }
        fn dir(&self, name: &str) -> PathBuf {
            let path = self.join(name);
            fs::create_dir_all(&path).unwrap();
            path
        }
        fn join(&self, name: &str) -> PathBuf {
            name.split('/').fold(self.0.clone(), |path, part| path.join(part))
        }
        fn write(&self, name: &str, text: &str) {
            let path = self.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        fn repository(&self, name: &str) -> PathBuf {
            self.write(&format!("{name}/.git/HEAD"), "ref: refs/heads/main\n");
            self.join(name)
        }
        /// Like `git worktree add <path>` in a repository whose Git directory
        /// is `common`.
        fn worktree(&self, common: &str, path: &str) -> PathBuf {
            let id = path.rsplit('/').next().unwrap();
            let admin = format!("{common}/worktrees/{id}");
            self.write(&format!("{admin}/HEAD"), "ref: refs/heads/topic\n");
            self.write(&format!("{admin}/commondir"), "../..\n");
            let target = self.join(&admin).to_string_lossy().replace('\\', "/");
            self.write(&format!("{path}/.git"), &format!("gitdir: {target}\n"));
            self.join(path)
        }
        fn registry(&self) -> Arc<Registry> {
            Arc::new(Registry::new(Some(self.dir("app"))))
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn worktree_of(main: &Path, name: &str) -> Found {
        Found::Worktree {
            main: display(main),
            name: name.to_string(),
        }
    }

    fn project(source: &str, id: &str, path: &Path) -> ProjectEntry {
        ProjectEntry {
            source: source.to_string(),
            id: id.to_string(),
            display_path: path.to_string_lossy().into_owned(),
            short_name: String::new(),
            session_count: 1,
            last_modified: None,
            model_provider: None,
            alias: None,
            path_exists: path.exists(),
            is_virtual: false,
            worktree_of: None,
            worktree_name: None,
        }
    }

    /// (repository, name) after listing just this directory.
    fn listed(registry: &Arc<Registry>, path: &Path) -> Option<(String, String)> {
        let mut projects = [project("codex", &path.to_string_lossy(), path)];
        registry.annotate(&mut projects, true);
        let [project] = projects;
        project.worktree_of.zip(project.worktree_name)
    }

    #[test]
    fn follows_absolute_and_relative_pointers() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let linked = dir.worktree("repo/.git", "trees/topic");
        assert_eq!(observe(&linked).found, worktree_of(&main, "topic"));
        assert_eq!(observe(&main).found, Found::Repository { root: display(&main) });

        // `worktree.useRelativePaths`
        dir.write("trees/topic/.git", "gitdir: ../../repo/.git/worktrees/topic\r\n");
        assert_eq!(observe(&linked).found, worktree_of(&main, "topic"));

        // A session started below the worktree's root.
        let nested = dir.dir("trees/topic/packages/web");
        assert_eq!(observe(&nested).found, worktree_of(&main, "topic"));
    }

    #[test]
    fn submodules_and_separate_git_directories_are_repositories() {
        let dir = TestDir::new();
        dir.repository("repo");
        dir.write("repo/.git/modules/lib/HEAD", "ref: refs/heads/main\n");
        dir.write("repo/.git/modules/lib/config", "[core]\n\tbare = false\n\tworktree = ../../../lib\n");
        dir.write("repo/lib/.git", "gitdir: ../.git/modules/lib\n");
        let submodule = dir.join("repo/lib");
        assert_eq!(observe(&submodule).found, Found::Repository { root: display(&submodule) });

        // A submodule can have worktrees of its own.
        let linked = dir.worktree("repo/.git/modules/lib", "trees/lib-fix");
        assert_eq!(observe(&linked).found, worktree_of(&submodule, "lib-fix"));

        dir.write("storage/app.git/HEAD", "ref: refs/heads/main\n");
        dir.write("app/.git", "gitdir: ../storage/app.git\n");
        let separate = dir.join("app");
        assert_eq!(observe(&separate).found, Found::Repository { root: display(&separate) });
    }

    #[test]
    fn bare_repositories_group_their_worktrees() {
        let dir = TestDir::new();
        dir.write("hub.git/HEAD", "ref: refs/heads/main\n");
        dir.write("hub.git/config", "[core]\n\tbare = true\n");
        let linked = dir.worktree("hub.git", "trees/a");
        assert_eq!(observe(&linked).found, worktree_of(&dir.join("hub.git"), "a"));

        // project/.bare with project/.git pointing at it
        dir.write("project/.bare/HEAD", "ref: refs/heads/main\n");
        dir.write("project/.git", "gitdir: ./.bare\n");
        let linked = dir.worktree("project/.bare", "project/main");
        assert_eq!(observe(&linked).found, worktree_of(&dir.join("project"), "main"));
    }

    #[test]
    fn unusable_git_entries_decide_nothing() {
        let dir = TestDir::new();
        dir.dir("empty/.git");
        dir.write("text/.git", "not a pointer");
        // The test directory itself is not inside a repository either.
        let outside = observe(&dir.0).found;
        assert_eq!(observe(&dir.join("empty")).found, outside);
        assert_eq!(observe(&dir.join("text")).found, outside);
        assert!(observe(&dir.join("absent")).missing);

        // The repository is gone, but its location is still in the pointer.
        let main = dir.repository("repo");
        let linked = dir.worktree("repo/.git", "trees/topic");
        fs::remove_dir_all(&main).unwrap();
        assert_eq!(observe(&linked).found, worktree_of(&main, "topic"));

        dir.write("sub/.git", "gitdir: ../gone/.git/modules/worktrees/sub\n");
        assert_eq!(observe(&dir.join("sub")).found, Found::Unknown);
    }

    #[test]
    fn pointers_of_another_system_are_not_joined() {
        let base = Path::new(if cfg!(windows) { r"C:\work" } else { "/work" });
        assert_eq!(pointer_target(base, "../repo"), Some(base.join("../repo")));
        assert_eq!(pointer_target(base, ""), None);
        let foreign = if cfg!(windows) { "/mnt/c/repo/.git" } else { "C:/repo/.git" };
        assert_eq!(pointer_target(base, foreign), None);
    }

    #[test]
    fn windows_spellings_are_unified() {
        assert_eq!(tidy_windows(r"\\?\E:\repo"), r"E:\repo");
        assert_eq!(tidy_windows("E:/repo/.git"), r"E:\repo\.git");
        assert_eq!(tidy_windows(r"\\?\UNC\server\share\repo"), r"\\server\share\repo");
        assert_eq!(tidy_windows("//server/share"), r"\\server\share");
        if cfg!(windows) {
            assert_eq!(path_key(r"\\?\E:\Repo\"), path_key("e:/repo"));
        }
    }

    #[test]
    fn remembers_deleted_worktrees_and_notices_a_new_repository() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let linked = dir.worktree("repo/.git", "trees/topic");
        let expected = Some((display(&main), "topic".to_string()));
        assert_eq!(listed(&dir.registry(), &linked), expected);

        fs::remove_dir_all(&linked).unwrap();
        // A new registry only knows what was written to the file.
        assert_eq!(listed(&dir.registry(), &linked), expected);

        // The path was reused for a repository of its own.
        dir.repository("trees/topic");
        assert_eq!(listed(&dir.registry(), &linked), None);
        fs::remove_dir_all(&linked).unwrap();
        assert_eq!(listed(&dir.registry(), &linked), None, "the old link is forgotten");

        // … and then for a worktree of another repository.
        let other = dir.repository("other");
        dir.worktree("other/.git", "trees/topic");
        assert_eq!(listed(&dir.registry(), &linked), Some((display(&other), "topic".to_string())));
    }

    #[test]
    fn an_unreadable_store_is_not_overwritten() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let linked = dir.worktree("repo/.git", "topic");
        dir.write("app/worktrees.json", "{broken");
        assert_eq!(listed(&dir.registry(), &linked), Some((display(&main), "topic".to_string())));
        assert_eq!(fs::read_to_string(dir.join("app/worktrees.json")).unwrap(), "{broken");
    }

    #[test]
    fn answers_are_reused_until_the_listing_differs() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let linked = dir.worktree("repo/.git", "topic");
        let registry = dir.registry();
        let mut projects = [project("codex", "x", &linked)];
        registry.annotate(&mut projects, false);
        assert_eq!(projects[0].worktree_of, Some(display(&main)));
        assert!(registry.due(&projects, false).is_empty());
        projects[0].path_exists = false;
        assert_eq!(registry.due(&projects, false).len(), 1);
        assert!(registry.due(&projects, false).is_empty(), "already being read");
    }

    #[test]
    fn claude_worktrees_are_recognized_without_their_directory() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let registry = dir.registry();
        let deleted = dir.join("repo/.claude/worktrees/bold-fox");
        let expected = Some((display(&main), "bold-fox".to_string()));
        assert_eq!(listed(&registry, &deleted), expected);
        assert_eq!(listed(&registry, &deleted.join("web")), expected);
        // Left-over files in the repository keep it there.
        fs::create_dir_all(&deleted).unwrap();
        assert_eq!(listed(&registry, &deleted), expected);

        // Only Claude's encoded name is left and part of it could be decoded.
        let id = encode_project_path(&dir.join("repo/.claude/worktrees/calm-owl").to_string_lossy());
        let mut projects = [project("claude", &id, &main.join("-claude-worktrees-calm-owl"))];
        registry.annotate(&mut projects, false);
        assert_eq!(projects[0].worktree_of, Some(display(&main)));
        assert_eq!(projects[0].worktree_name.as_deref(), Some("calm-owl"));
    }

    #[test]
    fn a_deleted_claude_project_is_found_by_its_id() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let linked = dir.worktree("repo/.git", "repo_topic");
        let registry = dir.registry();
        assert!(listed(&registry, &linked).is_some());
        fs::remove_dir_all(&linked).unwrap();
        // `_` cannot be recovered from the encoded name.
        let id = encode_project_path(&linked.to_string_lossy());
        let mut projects = [project("claude", &id, &dir.join("repo-topic"))];
        registry.annotate(&mut projects, false);
        assert_eq!(projects[0].worktree_of, Some(display(&main)));
        assert_eq!(projects[0].worktree_name.as_deref(), Some("repo_topic"));
    }

    #[test]
    fn virtual_projects_and_main_repositories_stay_on_their_own() {
        let dir = TestDir::new();
        let main = dir.repository("repo");
        let mut bucket = project("codex", "<codex-direct>/2026-01-01", Path::new("Direct"));
        bucket.is_virtual = true;
        let mut projects = [bucket, project("codex", "x", &main)];
        dir.registry().annotate(&mut projects, false);
        assert!(projects.iter().all(|project| project.worktree_of.is_none()));
    }

    #[cfg(unix)]
    #[test]
    fn the_repository_is_named_like_the_listed_project() {
        let dir = TestDir::new();
        dir.repository("real/repo");
        let linked = dir.worktree("real/repo/.git", "real/topic");
        std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).unwrap();
        let through_link = dir.join("alias/repo");
        let mut projects = [project("codex", "a", &through_link), project("codex", "b", &linked)];
        dir.registry().annotate(&mut projects, false);
        assert_eq!(projects[0].worktree_of, None);
        assert_eq!(projects[1].worktree_of, Some(display(&through_link)));
    }
}
