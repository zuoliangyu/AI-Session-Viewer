//! Discovery and management of agent skills (`<skill>/SKILL.md` directories).
//!
//! Every source keeps its own skills directory (the layout cc-switch uses):
//!   - Claude Code — `~/.claude/skills`, plus plugin skills under
//!     `~/.claude/plugins/{marketplaces,cache}/**` and project skills under
//!     `<project>/.claude/skills`
//!   - Codex — `$CODEX_HOME/skills` (`~/.codex/skills`)
//!   - Gemini CLI — `~/.gemini/skills`
//!   - Antigravity — `~/.gemini/config/skills`
//!   - Grok — `$GROK_HOME/skills` (`~/.grok/skills`)
//!   - Oh My Pi — `<agent dir>/skills` (`~/.omp/agent/skills`)
//!
//! `~/.agents/skills` is the shared store that tools such as cc-switch
//! distribute to every CLI; it is listed for each source but read-only here.
//!
//! Each `SKILL.md` carries a YAML frontmatter block delimited by `---` lines;
//! we extract `name` and `description` from it (ignoring all other keys).

use noyalib::compat::serde_yaml as yaml;
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::models::skill::{ImportResult, SkillEntry, SkillsResult};
use crate::parser::path_encoder::get_claude_home;
use crate::provider::{codex, gemini, grok, omp};

/// The source whose skills can be synchronised between machines.
const SYNC_SOURCE: &str = "claude";

/// A source's own skills directory.
pub fn skills_root(source: &str) -> Result<PathBuf, String> {
    let root = match source {
        "claude" => get_claude_home().map(|home| home.join("skills")),
        "codex" => codex::get_codex_home().map(|home| home.join("skills")),
        "gemini" => gemini::gemini_home().map(|home| home.join("skills")),
        "antigravity" => gemini::gemini_home().map(|home| home.join("config").join("skills")),
        "grok" => grok::get_sessions_dir().and_then(|sessions| Some(sessions.parent()?.join("skills"))),
        "omp" => omp::get_agent_dir().map(|agent| agent.join("skills")),
        other => return Err(format!("Unknown source: {other}")),
    };
    root.ok_or_else(|| format!("无法定位 {source} 的 skills 目录"))
}

/// `~/.agents/skills`, the store shared between CLIs.
fn shared_skills_root() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".agents").join("skills"))
}

/// Only the two frontmatter fields we care about. serde ignores every other
/// key (including nested blocks like `metadata:` and hyphenated ones like
/// `allowed-tools:`), so this stays robust against arbitrary skill metadata.
#[derive(serde::Deserialize, Default)]
struct Frontmatter {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// How deep to recurse when hunting for `SKILL.md` under the plugins tree.
/// Marketplace layouts nest a few levels (`<marketplace>/skills/<skill>/`),
/// cache snapshots add a version segment — 6 is comfortably beyond both.
const PLUGIN_WALK_MAX_DEPTH: usize = 6;

/// Extract the raw YAML between the leading `---` and the next `---` line.
/// Returns None when the file doesn't start with a frontmatter block.
fn extract_frontmatter(content: &str) -> Option<String> {
    let mut lines = content.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut yaml = String::new();
    for line in lines {
        if line.trim() == "---" {
            return Some(yaml);
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    None
}

/// Read a single skill directory into a [`SkillEntry`]. Returns None when the
/// directory has no readable `SKILL.md`.
fn read_skill(dir: &Path, scope: &str) -> Option<SkillEntry> {
    let skill_md = dir.join("SKILL.md");
    let raw = fs::read_to_string(&skill_md).ok()?;
    let content = raw.strip_prefix('\u{feff}').unwrap_or(&raw);

    let fm = extract_frontmatter(content)
        .and_then(|frontmatter| yaml::from_str::<Frontmatter>(&frontmatter).ok())
        .unwrap_or_default();

    let slug = dir.file_name()?.to_string_lossy().to_string();
    let name = fm
        .name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| slug.clone());
    let description = fm.description.unwrap_or_default().trim().to_string();
    let is_symlink = fs::symlink_metadata(dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    Some(SkillEntry {
        name,
        description,
        path: skill_md.to_string_lossy().to_string(),
        scope: scope.to_string(),
        source_label: None,
        slug,
        is_symlink,
    })
}

/// Scan a "skills root" — a directory whose immediate children are skill dirs.
/// `is_dir()` follows symlinks, so symlinked skills (e.g. global `lark-*`) are
/// picked up the same as real directories.
fn scan_skills_root(root: &Path, scope: &str) -> Vec<SkillEntry> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(root) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(skill) = read_skill(&path, scope) {
                out.push(skill);
            }
        }
    }
    out
}

/// First path component under `base_root` — used as the marketplace label.
fn marketplace_label(base_root: &Path, skill_dir: &Path) -> Option<String> {
    skill_dir
        .strip_prefix(base_root)
        .ok()
        .and_then(|rel| rel.components().next())
        .and_then(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
}

/// Recursively walk `dir` looking for skill directories (those containing a
/// `SKILL.md`). Dedups by lowercased skill name via `seen_names` so the same
/// skill present in both the marketplace clone and its cache snapshot is only
/// listed once.
fn walk_for_plugin_skills(
    base_root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<SkillEntry>,
    seen_names: &mut HashSet<String>,
) {
    if depth > PLUGIN_WALK_MAX_DEPTH {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("SKILL.md").is_file() {
            // This is a skill dir; don't recurse further into it.
            if let Some(mut skill) = read_skill(&path, "plugin") {
                if seen_names.insert(skill.name.to_lowercase()) {
                    skill.source_label = marketplace_label(base_root, &path);
                    out.push(skill);
                }
            }
            continue;
        }
        walk_for_plugin_skills(base_root, &path, depth + 1, out, seen_names);
    }
}

/// Scan plugin / marketplace skills under `~/.claude/plugins/`.
fn scan_plugin_skills() -> Vec<SkillEntry> {
    let Some(home) = get_claude_home() else {
        return Vec::new();
    };
    let plugins = home.join("plugins");
    let mut out = Vec::new();
    let mut seen_names = HashSet::new();
    // marketplaces first so its label wins over the cache snapshot on dedup.
    for sub in ["marketplaces", "cache"] {
        let root = plugins.join(sub);
        if root.is_dir() {
            walk_for_plugin_skills(&root, &root, 0, &mut out, &mut seen_names);
        }
    }
    out
}

fn sort_by_name(skills: &mut [SkillEntry]) {
    skills.sort_by_key(|s| s.name.to_lowercase());
}

/// Scan a source's skills. `project_path` is the real filesystem path of the
/// project whose `<path>/.claude/skills/` should also be scanned (Claude only);
/// pass None to skip project skills.
pub fn scan_skills(source: &str, project_path: Option<String>) -> Result<SkillsResult, String> {
    let root = skills_root(source)?;
    let mut result = SkillsResult {
        global: scan_skills_root(&root, "global"),
        global_root: Some(root.to_string_lossy().into_owned()),
        ..SkillsResult::default()
    };

    if let Some(shared) = shared_skills_root() {
        result.shared = scan_skills_root(&shared, "shared");
        result.shared_root = Some(shared.to_string_lossy().into_owned());
    }

    if source == "claude" {
        result.plugin = scan_plugin_skills();
        if let Some(pp) = project_path {
            let trimmed = pp.trim();
            if !trimmed.is_empty() {
                let root = known_project(trimmed)?.join(".claude").join("skills");
                result.project = scan_skills_root(&root, "project");
                result.project_path = Some(trimmed.to_string());
            }
        }
    }

    sort_by_name(&mut result.global);
    sort_by_name(&mut result.shared);
    sort_by_name(&mut result.plugin);
    sort_by_name(&mut result.project);

    Ok(result)
}

fn path_has_no_parent_traversal(p: &Path) -> bool {
    !p.components().any(|c| matches!(c, Component::ParentDir))
}

/// Under `~/.claude/` (global + plugins), any source's skills directory, or
/// the shared store.
fn is_under_skill_roots(p: &Path) -> bool {
    get_claude_home()
        .into_iter()
        .chain(crate::sources::Source::ALL.iter().filter_map(|source| skills_root(source.as_str()).ok()))
        .chain(shared_skills_root())
        .any(|root| p.starts_with(root))
}

/// The project path of `<project>/.claude/skills/<skill>/SKILL.md`.
fn project_of_skill_file(p: &Path) -> Option<&Path> {
    let skills = p.parent()?.parent()?;
    let claude = skills.parent()?;
    (skills.file_name()? == "skills" && claude.file_name()? == ".claude")
        .then(|| claude.parent())
        .flatten()
}

fn find_project<'a>(
    mut known: impl Iterator<Item = &'a str>,
    requested: &Path,
) -> Option<PathBuf> {
    known
        .find(|path| !path.is_empty() && Path::new(path) == requested)
        .map(PathBuf::from)
}

/// A client-supplied project path must be one of the Claude projects this app
/// lists, so a request cannot reach into arbitrary directories.
fn known_project(requested: &str) -> Result<PathBuf, String> {
    let projects = crate::provider::claude::get_projects()?;
    find_project(
        projects.iter().map(|project| project.display_path.as_str()),
        Path::new(requested),
    )
    .ok_or_else(|| "项目路径不在已知的 Claude 项目中".to_string())
}

/// Read the full text of a `SKILL.md` for the detail view.
///
/// The path is supplied by the client, so we validate it before reading:
///   - no `..` traversal components
///   - the file name must be `SKILL.md`
///   - it must live under `~/.claude/`, a source's skills directory or the
///     shared store, **or** in the `.claude/skills` of a known project
///
/// We deliberately validate the *requested* path rather than its canonical form
/// so symlinked skills (whose targets live elsewhere, e.g. `~/.agents/skills/`)
/// still resolve. `..` is rejected, so this can't be used to escape the
/// allowed roots.
pub fn read_skill_content(path: &str) -> Result<String, String> {
    let requested = PathBuf::from(path);

    if !path_has_no_parent_traversal(&requested) {
        return Err("Invalid skill path".to_string());
    }
    if requested.file_name().and_then(|n| n.to_str()) != Some("SKILL.md") {
        return Err("Not a SKILL.md file".to_string());
    }
    let allowed = is_under_skill_roots(&requested)
        || project_of_skill_file(&requested)
            .and_then(Path::to_str)
            .is_some_and(|project| known_project(project).is_ok());
    if !allowed {
        return Err("Skill file is outside allowed directories".to_string());
    }
    if !requested.is_file() {
        return Err(format!("Skill file not found: {}", path));
    }

    fs::read_to_string(&requested).map_err(|e| format!("Failed to read skill file: {}", e))
}

// ---------------------------------------------------------------------------
// Delete / import (a source's global scope, or Claude's project scope —
// plugin skills belong to the plugin system and the shared store to the tool
// that distributes it, so neither is touched here).
// ---------------------------------------------------------------------------

/// Resolve the skills root directory for a writable scope.
fn skills_root_for_scope(source: &str, scope: &str, project_path: Option<&str>) -> Result<PathBuf, String> {
    match scope {
        "global" => skills_root(source),
        "project" if source == "claude" => {
            let pp = project_path
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "项目作用域需要项目路径".to_string())?;
            Ok(known_project(pp)?.join(".claude").join("skills"))
        }
        other => Err(format!("不支持的作用域: {}", other)),
    }
}

/// A safe skill slug is a single non-empty path component (no separators / `..`).
fn slug_is_safe(slug: &str) -> bool {
    let mut comps = Path::new(slug).components();
    matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none()
}

fn append_skill_files(
    zip: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>,
    root: &Path,
    dir: &Path,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("读取 skill 目录失败: {}", e))?;
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    for entry in entries.flatten() {
        let path = entry.path();
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("读取 skill 文件信息失败: {}", e))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            append_skill_files(zip, root, &path)?;
            continue;
        }
        if !meta.is_file() {
            continue;
        }

        let name = path
            .strip_prefix(root)
            .map_err(|e| format!("生成 skill 相对路径失败: {}", e))?
            .to_string_lossy()
            .replace('\\', "/");
        zip.start_file(name, options)
            .map_err(|e| format!("创建 skill 压缩包失败: {}", e))?;
        let mut file = fs::File::open(&path).map_err(|e| format!("读取 skill 文件失败: {}", e))?;
        std::io::copy(&mut file, &mut *zip).map_err(|e| format!("写入 skill 压缩包失败: {}", e))?;
    }
    Ok(())
}

fn archive_skill_dir(target: &Path) -> Result<Vec<u8>, String> {
    if !target.is_dir() || !target.join("SKILL.md").is_file() {
        return Err("skill 目录无效或缺少 SKILL.md".to_string());
    }
    let root = fs::canonicalize(target).map_err(|e| format!("无法解析 skill 目录: {}", e))?;
    let cursor = std::io::Cursor::new(Vec::new());
    let mut zip = zip::ZipWriter::new(cursor);
    append_skill_files(&mut zip, &root, &root)?;
    zip.finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|e| format!("完成 skill 压缩包失败: {}", e))
}

/// Limits for skill archives, which may come from anywhere: a few kilobytes of
/// zip can expand to fill the disk.
const MAX_ARCHIVE_ENTRIES: usize = 5_000;
const MAX_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Open an archive after checking its entry count and declared total size.
fn open_archive(archive: &[u8]) -> Result<zip::ZipArchive<std::io::Cursor<&[u8]>>, String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(archive))
        .map_err(|e| format!("无法打开压缩包: {}", e))?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!("压缩包条目过多（上限 {} 个）", MAX_ARCHIVE_ENTRIES));
    }
    let mut total = 0u64;
    for index in 0..zip.len() {
        let file = zip
            .by_index(index)
            .map_err(|e| format!("读取压缩包出错: {}", e))?;
        total = total.saturating_add(file.size());
    }
    if total > MAX_ARCHIVE_BYTES {
        return Err(too_large());
    }
    Ok(zip)
}

fn too_large() -> String {
    format!("压缩包解压后过大（上限 {} MB）", MAX_ARCHIVE_BYTES / 1024 / 1024)
}

/// Read one entry, counting the bytes actually produced against `remaining`
/// (the size declared in the archive may be a lie).
fn read_entry(entry: &mut impl Read, remaining: &mut u64) -> Result<Vec<u8>, String> {
    let limit = *remaining;
    let mut bytes = Vec::new();
    let read = entry
        .by_ref()
        .take(limit.saturating_add(1))
        .read_to_end(&mut bytes);
    let length = bytes.len() as u64;
    *remaining = limit.saturating_sub(length);
    read.map_err(|e| format!("读取失败: {}", e))?;
    if length > limit {
        return Err(too_large());
    }
    Ok(bytes)
}

fn archive_file_map(archive: &[u8]) -> Result<std::collections::BTreeMap<String, Vec<u8>>, String> {
    let mut zip = open_archive(archive)?;
    let mut remaining = MAX_ARCHIVE_BYTES;
    let mut files = std::collections::BTreeMap::new();
    for index in 0..zip.len() {
        let mut file = zip
            .by_index(index)
            .map_err(|e| format!("读取 skill 校验文件失败: {}", e))?;
        if file.is_dir() {
            continue;
        }
        let Some(path) = file.enclosed_name() else {
            return Err("skill 压缩包包含非法路径".to_string());
        };
        let name = path.to_string_lossy().replace('\\', "/");
        let bytes = read_entry(&mut file, &mut remaining)?;
        if files.insert(name.clone(), bytes).is_some() {
            return Err(format!("skill 压缩包包含重复文件: {}", name));
        }
    }
    Ok(files)
}

/// Export one writable skill as a root-level ZIP archive. A top-level
/// symlink is materialized, while nested symlinks are skipped.
pub fn export_skill_to_bytes(
    scope: &str,
    project_path: Option<&str>,
    slug: &str,
) -> Result<Vec<u8>, String> {
    if !slug_is_safe(slug) {
        return Err(format!("非法的 skill 名称: {}", slug));
    }
    archive_skill_dir(&skills_root_for_scope(SYNC_SOURCE, scope, project_path)?.join(slug))
}

fn persist_skill_backup(slug: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = crate::app_dir::get_app_dir()
        .ok_or_else(|| "无法定位应用配置目录".to_string())?
        .join("skill-backups")
        .join(stamp.to_string());
    fs::create_dir_all(&dir).map_err(|e| format!("创建 skill 备份目录失败: {}", e))?;
    let path = dir.join(format!("{}.zip", slug));
    fs::write(&path, bytes).map_err(|e| format!("写入 skill 备份失败: {}", e))?;
    Ok(path)
}

/// Apply a single global skill received from another node. Existing content
/// is archived first; a failed import leaves the existing skill in place.
pub fn apply_synced_global_skill(
    archive: &[u8],
    slug: &str,
    overwrite: bool,
) -> Result<ImportResult, String> {
    if !slug_is_safe(slug) {
        return Err(format!("非法的 skill 名称: {}", slug));
    }
    let files = archive_file_map(archive)?;
    if !files.contains_key("SKILL.md")
        || files
            .keys()
            .any(|path| path != "SKILL.md" && path.ends_with("/SKILL.md"))
    {
        return Err("同步包必须只包含一个根级 SKILL.md".to_string());
    }
    let root = skills_root_for_scope(SYNC_SOURCE, "global", None)?;
    let target = root.join(slug);
    if fs::symlink_metadata(&target).is_ok() {
        if !overwrite {
            return Err(format!("目标已存在: {}", slug));
        }
        persist_skill_backup(slug, &archive_skill_dir(&target)?)?;
    }

    let result = import_into(&root, archive, overwrite, Some(&format!("{}.zip", slug)))?;
    if result.errors.is_empty() && result.imported.iter().any(|item| item == slug) {
        Ok(result)
    } else if result.errors.is_empty() {
        Err("同步 skill 失败: 同步结果未包含目标 Skill".to_string())
    } else {
        Err(format!("同步 skill 失败: {}", result.errors.join("; ")))
    }
}

/// Remove a symlink (the link itself, never its target).
fn remove_symlink(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        // On Windows a *directory* symlink must be removed with remove_dir.
        let is_dir = fs::metadata(path).map(|m| m.is_dir()).unwrap_or(false);
        let res = if is_dir {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        };
        res.map_err(|e| format!("移除符号链接失败: {}", e))
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path).map_err(|e| format!("移除符号链接失败: {}", e))
    }
}

/// Remove a skill directory entry, treating symlinks as links (not following).
fn remove_skill_entry(target: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(target).map_err(|e| format!("无法访问目标: {}", e))?;
    if meta.file_type().is_symlink() {
        remove_symlink(target)
    } else if meta.is_dir() {
        fs::remove_dir_all(target).map_err(|e| format!("删除 skill 失败: {}", e))
    } else {
        fs::remove_file(target).map_err(|e| format!("删除 skill 失败: {}", e))
    }
}

/// Permanently delete a skill by slug from a source's global scope (or
/// Claude's project scope). Symlinked skills have only their link removed
/// (the target is preserved).
pub fn delete_skill(source: &str, scope: &str, project_path: Option<&str>, slug: &str) -> Result<(), String> {
    if !slug_is_safe(slug) {
        return Err(format!("非法的 skill 名称: {}", slug));
    }
    let root = skills_root_for_scope(source, scope, project_path)?;
    let target = root.join(slug);
    if fs::symlink_metadata(&target).is_err() {
        return Err(format!("skill 不存在: {}", slug));
    }
    remove_skill_entry(&target)
}

/// Sanitize a name into a single safe directory slug.
fn sanitize_slug(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == ':' || c == '\0' {
                '-'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    if cleaned.is_empty() {
        "imported-skill".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Import one or more skills from a zip archive into the given scope.
///
/// A "skill" is any directory in the archive containing a `SKILL.md` (a
/// top-level `SKILL.md` makes the whole archive one skill, named after
/// `archive_name`). Each entry is assigned to the deepest matching skill so
/// nested layouts extract correctly. `enclosed_name()` guards against zip-slip.
///
/// Every skill is extracted completely into a temporary directory before it
/// replaces an existing version, so a failure keeps the old one. `imported`
/// lists only skills that are in place; the others are in `errors`.
pub fn import_skills_from_bytes(
    archive: &[u8],
    source: &str,
    scope: &str,
    project_path: Option<&str>,
    overwrite: bool,
    archive_name: Option<&str>,
) -> Result<ImportResult, String> {
    let root = skills_root_for_scope(source, scope, project_path)?;
    import_into(&root, archive, overwrite, archive_name)
}

/// Removes its directory on drop.
struct TemporaryDir(PathBuf);

impl TemporaryDir {
    /// A new hidden directory in `root`, so moving out of it is a rename.
    fn create(root: &Path, label: &str) -> Result<Self, String> {
        let path = root.join(format!(".asv-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).map_err(|e| format!("创建临时目录失败: {}", e))?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct ImportCandidate {
    /// Directory of the skill in the archive; "" for the archive root.
    prefix: String,
    slug: String,
    /// Where it is extracted; `None` when it is not being imported.
    staged: Option<PathBuf>,
    error: Option<String>,
}

fn import_into(
    root: &Path,
    archive: &[u8],
    overwrite: bool,
    archive_name: Option<&str>,
) -> Result<ImportResult, String> {
    let mut zip = open_archive(archive)?;

    // 1. Discover skill prefixes (parent dirs of each SKILL.md; "" = archive root).
    let mut prefixes: Vec<String> = Vec::new();
    for i in 0..zip.len() {
        let file = zip
            .by_index(i)
            .map_err(|e| format!("读取压缩包出错: {}", e))?;
        let path = file
            .enclosed_name()
            .ok_or_else(|| "压缩包包含非法路径，未导入".to_string())?;
        if !file.is_dir() && path.file_name().and_then(|n| n.to_str()) == Some("SKILL.md") {
            let prefix = path
                .parent()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            if !prefixes.contains(&prefix) {
                prefixes.push(prefix);
            }
        }
    }
    if prefixes.is_empty() {
        return Err("压缩包中未找到 SKILL.md".to_string());
    }

    let archive_stem = archive_name
        .and_then(|n| Path::new(n).file_stem().and_then(|s| s.to_str()))
        .map(sanitize_slug)
        .unwrap_or_else(|| "imported-skill".to_string());

    fs::create_dir_all(root).map_err(|e| format!("无法创建 skills 目录: {}", e))?;
    let staging = TemporaryDir::create(root, "import")?;
    let mut result = ImportResult::default();

    // 2. Resolve names and conflicts. Longest prefix first, so the deepest
    // skill wins when files are assigned.
    prefixes.sort_by_key(|prefix| std::cmp::Reverse(prefix.len()));
    let mut taken: HashSet<String> = HashSet::new();
    let mut candidates: Vec<ImportCandidate> = Vec::new();
    for (index, prefix) in prefixes.into_iter().enumerate() {
        let slug = if prefix.is_empty() {
            archive_stem.clone()
        } else {
            sanitize_slug(prefix.rsplit('/').next().unwrap_or(&prefix))
        };
        let staged = if !taken.insert(slug.to_lowercase()) {
            result
                .errors
                .push(format!("{}: 压缩包中有多个同名 skill，未导入 {}", slug, prefix));
            None
        } else if !overwrite && fs::symlink_metadata(root.join(&slug)).is_ok() {
            result.skipped.push(slug.clone());
            None
        } else {
            Some(staging.0.join(index.to_string()))
        };
        candidates.push(ImportCandidate {
            prefix,
            slug,
            staged,
            error: None,
        });
    }

    // 3. Extract into the temporary directory. A skill with any failed file is
    // dropped as a whole.
    let mut remaining = MAX_ARCHIVE_BYTES;
    for i in 0..zip.len() {
        let mut file = zip
            .by_index(i)
            .map_err(|e| format!("读取压缩包出错: {}", e))?;
        if file.is_dir() {
            continue;
        }
        let Some(path) = file.enclosed_name() else {
            continue;
        };
        let name = path.to_string_lossy().replace('\\', "/");
        let Some((candidate, relative)) = candidates.iter_mut().find_map(|candidate| {
            let relative = if candidate.prefix.is_empty() {
                name.as_str()
            } else {
                name.strip_prefix(&candidate.prefix)?.strip_prefix('/')?
            };
            Some((candidate, relative))
        }) else {
            continue;
        };
        let Some(staged) = candidate.staged.as_ref() else {
            continue;
        };
        if candidate.error.is_some() {
            continue;
        }
        let extracted = if file.is_symlink() {
            Err("不支持符号链接".to_string())
        } else {
            read_entry(&mut file, &mut remaining)
                .and_then(|bytes| write_staged_file(&staged.join(relative), &bytes))
        };
        if let Err(error) = extracted {
            candidate.error = Some(format!("{}: {}", relative, error));
        }
    }
    drop(zip);

    // 4. Move complete skills into place.
    for candidate in candidates {
        let Some(staged) = candidate.staged else {
            continue;
        };
        let installed = match candidate.error {
            Some(error) => Err(error),
            None => install_staged_skill(root, &staged, &candidate.slug),
        };
        match installed {
            Ok(()) => result.imported.push(candidate.slug),
            Err(error) => result
                .errors
                .push(format!("{}: {}（未导入，原有版本保持不变）", candidate.slug, error)),
        }
    }
    Ok(result)
}

fn write_staged_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {}", e))?;
    }
    // `create_new`: names differing only in case collide on some systems.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| format!("写入失败: {}", e))?;
    file.write_all(bytes)
        .map_err(|e| format!("写入失败: {}", e))
}

/// Move a completely extracted skill to `<root>/<slug>`. An existing version
/// is set aside first and put back when the move fails.
fn install_staged_skill(root: &Path, staged: &Path, slug: &str) -> Result<(), String> {
    if !staged.join("SKILL.md").is_file() {
        return Err("缺少 SKILL.md".to_string());
    }
    let target = root.join(slug);
    if fs::symlink_metadata(&target).is_err() {
        return fs::rename(staged, &target).map_err(|e| format!("写入失败: {}", e));
    }
    let aside = TemporaryDir::create(root, "replaced")?;
    let previous = aside.0.join(slug);
    fs::rename(&target, &previous)
        .map_err(|e| format!("无法覆盖，原有版本可能正在使用: {}", e))?;
    if let Err(error) = fs::rename(staged, &target) {
        if let Err(rollback) = fs::rename(&previous, &target) {
            // Do not let the guard delete the only copy.
            let kept = aside.0.clone();
            std::mem::forget(aside);
            return Err(format!(
                "替换失败: {}；还原原有版本也失败: {}，原有版本保存在 {}",
                error,
                rollback,
                kept.display()
            ));
        }
        return Err(format!("替换失败: {}", error));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_frontmatter_basic() {
        let md = "---\nname: foo\ndescription: bar\n---\n# Body\n";
        let yaml = extract_frontmatter(md).unwrap();
        let fm: Frontmatter = yaml::from_str(&yaml).unwrap();
        assert_eq!(fm.name.as_deref(), Some("foo"));
        assert_eq!(fm.description.as_deref(), Some("bar"));
    }

    #[test]
    fn extract_frontmatter_ignores_extra_and_nested_keys() {
        let md = "---\nname: foo\nversion: 1.0.0\ndescription: \"a: colon, and quotes\"\nmetadata:\n  requires:\n    bins: [\"x\"]\nallowed-tools: Bash, Read\n---\nbody";
        let yaml = extract_frontmatter(md).unwrap();
        let fm: Frontmatter = yaml::from_str(&yaml).unwrap();
        assert_eq!(fm.name.as_deref(), Some("foo"));
        assert_eq!(fm.description.as_deref(), Some("a: colon, and quotes"));
    }

    #[test]
    fn extract_frontmatter_none_without_block() {
        assert!(extract_frontmatter("# Just a heading\n").is_none());
    }

    #[test]
    fn frontmatter_keeps_aliases_and_folded_text_after_yaml_migration() {
        let md = "---\nname: &name safe-skill\ndescription: >-\n  first line\n  second line\nmetadata:\n  alias: *name\n---\nbody";
        let frontmatter = extract_frontmatter(md).unwrap();
        let parsed: Frontmatter = yaml::from_str(&frontmatter).unwrap();
        assert_eq!(parsed.name.as_deref(), Some("safe-skill"));
        assert_eq!(parsed.description.as_deref(), Some("first line second line"));
    }

    #[test]
    fn rejects_parent_traversal() {
        assert!(read_skill_content("~/.claude/skills/../../secret/SKILL.md").is_err());
    }

    #[test]
    fn rejects_non_skill_filename() {
        let err = read_skill_content("/home/u/.claude/skills/foo/README.md").unwrap_err();
        assert!(err.contains("Not a SKILL.md"));
    }

    #[test]
    fn project_paths_must_be_known() {
        assert_eq!(
            project_of_skill_file(Path::new("/home/u/proj/.claude/skills/foo/SKILL.md")),
            Some(Path::new("/home/u/proj"))
        );
        assert!(
            project_of_skill_file(Path::new("/home/u/proj/.claude/agents/foo/SKILL.md")).is_none()
        );
        let known = ["/home/u/proj", ""];
        assert_eq!(
            find_project(known.into_iter(), Path::new("/home/u/proj/")),
            Some(PathBuf::from("/home/u/proj"))
        );
        for unknown in ["/home/u", "/home/u/proj/sub", "/home/u/proj/../other", ""] {
            assert!(find_project(known.into_iter(), Path::new(unknown)).is_none(), "{unknown}");
        }
    }

    struct SkillsRoot(PathBuf);

    impl SkillsRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("asv-skills-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn read(&self, relative: &str) -> Option<String> {
            fs::read_to_string(self.0.join(relative)).ok()
        }

        fn entries(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for SkillsRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn archive_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, content) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn failed_skill_keeps_the_old_version_and_is_not_reported_as_imported() {
        let root = SkillsRoot::new();
        for slug in ["good", "bad"] {
            fs::create_dir(root.0.join(slug)).unwrap();
            fs::write(root.0.join(slug).join("SKILL.md"), "old").unwrap();
            fs::write(root.0.join(slug).join("extra.txt"), "old").unwrap();
        }
        // `bad/note` is both a file and a directory, so it cannot be extracted.
        let archive = archive_of(&[
            ("good/SKILL.md", "new"),
            ("bad/SKILL.md", "new"),
            ("bad/note", "file"),
            ("bad/note/inner.txt", "nested"),
        ]);

        let result = import_into(&root.0, &archive, true, None).unwrap();
        assert_eq!(result.imported, ["good"]);
        assert_eq!(result.errors.len(), 1);
        assert!(result.errors[0].starts_with("bad: "));
        assert_eq!(root.read("good/SKILL.md").as_deref(), Some("new"));
        // A replaced skill does not keep files of the previous version.
        assert_eq!(root.read("good/extra.txt"), None);
        assert_eq!(root.read("bad/SKILL.md").as_deref(), Some("old"));
        assert_eq!(root.read("bad/extra.txt").as_deref(), Some("old"));
        assert_eq!(root.entries(), ["bad", "good"]);
    }

    #[test]
    fn existing_skills_are_skipped_without_overwrite_and_same_names_collide() {
        let root = SkillsRoot::new();
        fs::create_dir(root.0.join("kept")).unwrap();
        fs::write(root.0.join("kept").join("SKILL.md"), "old").unwrap();
        let archive = archive_of(&[
            ("kept/SKILL.md", "new"),
            ("a/twin/SKILL.md", "first"),
            ("bb/twin/SKILL.md", "second"),
        ]);
        let result = import_into(&root.0, &archive, false, None).unwrap();
        assert_eq!(result.skipped, ["kept"]);
        assert_eq!(result.imported, ["twin"]);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(root.read("kept/SKILL.md").as_deref(), Some("old"));
        assert_eq!(root.entries(), ["kept", "twin"]);
    }

    #[test]
    fn archives_are_limited_in_size_and_entries() {
        let names: Vec<String> = (0..=MAX_ARCHIVE_ENTRIES).map(|i| format!("s/{i}")).collect();
        let files: Vec<(&str, &str)> = names.iter().map(|name| (name.as_str(), "")).collect();
        assert!(open_archive(&archive_of(&files)).is_err());

        let mut remaining = 6;
        assert_eq!(read_entry(&mut &b"1234"[..], &mut remaining).unwrap(), b"1234");
        assert_eq!(remaining, 2);
        assert!(read_entry(&mut &b"123"[..], &mut remaining).is_err());
        assert_eq!(remaining, 0);
    }

    #[test]
    fn archives_skill_files_for_node_sync() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("asv-skill-sync-{}", stamp));
        fs::create_dir_all(root.join("assets")).unwrap();
        fs::write(root.join("SKILL.md"), "# test").unwrap();
        fs::write(root.join("assets").join("note.txt"), "asset").unwrap();

        let archive = archive_skill_dir(&root).unwrap();
        let files = archive_file_map(&archive).unwrap();
        assert_eq!(
            files.get("SKILL.md").map(Vec::as_slice),
            Some(&b"# test"[..])
        );
        assert_eq!(
            files.get("assets/note.txt").map(Vec::as_slice),
            Some(&b"asset"[..])
        );

        fs::remove_dir_all(root).unwrap();
    }
}
