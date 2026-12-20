use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use wox_plugin::{
    Context, CreateDirOption, DeletePathOption, DeletePathResult, FilesystemAccessMode,
    FilesystemErrorCode, FilesystemGrantKind, FilesystemPermissionRequestOption, ListDirOption,
    ListFilesystemPermissionsOption, ListFilesystemPermissionsResult, LogLevel, MovePathOption,
    ReadCacheOption, ReadFileOption, RefreshQueryParam, SetSettingEdit, SetSettingsOption,
    ShowToastMsgOption, StatPathOption, WoxApi, WoxPreview, WoxPreviewTag, WoxPreviewType,
    WriteCacheOption, WriteFileOption,
};

use crate::frontmatter::{parse_utc_offset_secs, render_frontmatter_template, FrontmatterDoc};
pub use crate::frontmatter::split_front_matter;

pub const MAX_MARKDOWN_BYTES: usize = 256 * 1024;
pub const MAX_EDITABLE_MARKDOWN_BYTES: usize = 4 * 1024 * 1024;
const MAX_FRONTMATTER_SCAN_BYTES: usize = 8 * 1024;
const FAVORITES_SETTING_KEY: &str = "obsidian.favorites";
const METADATA_CACHE_KEY: &str = "frontmatter-index-v1";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteMetadata {
    pub mod_time_unix: i64,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultFile {
    pub path: String,
    pub rel_path: String,
    pub name: String,
    pub vault: String,
    pub vault_path: String,
    pub parent_dir: String,
    pub parent_name: String,
    pub mod_time_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultDir {
    pub path: String,
    pub rel_path: String,
    pub name: String,
    pub vault: String,
    pub vault_path: String,
    pub parent_dir: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultInfo {
    pub name: String,
    pub path: String,
    pub writable: bool,
}

#[derive(Debug, Default)]
pub struct ObsidianState {
    pub platform: String,
    pub vaults: Vec<VaultInfo>,
    pub dirs: Vec<VaultDir>,
    pub files: Vec<VaultFile>,
    pub favorites: HashSet<String>,
    pub metadata: HashMap<String, NoteMetadata>,
}

#[derive(Debug, Clone)]
pub struct LoadedMarkdown {
    pub content: String,
    pub version: String,
    pub mod_time_unix: i64,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveOutcome {
    Saved {
        version: String,
        mod_time_unix: i64,
    },
    Conflict {
        current_version: String,
        err_msg: String,
    },
    Error {
        code: Option<FilesystemErrorCode>,
        err_msg: String,
    },
}

#[derive(Debug, Deserialize)]
struct VaultSettingRow {
    #[serde(rename = "dirPath", default)]
    dir_path: String,
    #[serde(default)]
    disabled: bool,
}

#[derive(Debug, Deserialize)]
struct ObsidianConfig {
    #[serde(default)]
    vaults: HashMap<String, ObsidianConfigVault>,
}

#[derive(Debug, Deserialize)]
struct ObsidianConfigVault {
    #[serde(default)]
    path: String,
}

pub fn path_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => trimmed[idx + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

pub fn path_dirname(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(0) => trimmed[..1].to_string(),
        Some(idx) => trimmed[..idx].to_string(),
        None => String::new(),
    }
}

pub fn path_extension_lower(path: &str) -> String {
    let base = path_basename(path);
    match base.rfind('.') {
        Some(idx) if idx > 0 => base[idx..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

pub fn strip_md_extension(name: &str) -> &str {
    if name.len() > 3 && name[name.len() - 3..].eq_ignore_ascii_case(".md") {
        &name[..name.len() - 3]
    } else {
        name
    }
}

pub fn is_markdown_path(path: &str) -> bool {
    path_extension_lower(path) == ".md"
}

pub fn is_absolute_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

pub fn normalize_path_key(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() && !path.is_empty() {
        return path[..1].to_string();
    }
    trimmed.replace('\\', "/")
}

pub fn join_path(base: &str, rel: &str) -> String {
    let sep = if base.contains('\\') && !base.contains('/') {
        '\\'
    } else {
        '/'
    };
    let clean_base = base.trim_end_matches(['/', '\\']);
    let mut parts: Vec<String> = Vec::new();
    let (prefix, rest_base) = if clean_base.starts_with('/') {
        ("/".to_string(), &clean_base[1..])
    } else if clean_base.len() >= 2 && clean_base.as_bytes()[1] == b':' {
        let p = &clean_base[..2];
        let r = clean_base[2..].trim_start_matches(['/', '\\']);
        (format!("{p}{sep}"), r)
    } else {
        (String::new(), clean_base)
    };
    for seg in rest_base.split(['/', '\\']) {
        if !seg.is_empty() && seg != "." {
            parts.push(seg.to_string());
        }
    }
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            parts.pop();
            continue;
        }
        parts.push(seg.to_string());
    }
    format!("{prefix}{}", parts.join(&sep.to_string()))
}

pub fn relative_vault_path(vault_root: &str, file_path: &str) -> String {
    let norm_root = vault_root.trim_end_matches(['/', '\\']);
    let trimmed = if file_path.len() > norm_root.len() && file_path.starts_with(norm_root) {
        file_path[norm_root.len()..].trim_start_matches(['/', '\\'])
    } else {
        file_path.trim_start_matches(['/', '\\'])
    };
    trimmed.replace('\\', "/")
}

pub fn is_path_within_dir(root: &str, target: &str) -> bool {
    let nr = normalize_path_key(root);
    let nt = normalize_path_key(target);
    if nr.is_empty() || nt.is_empty() {
        return false;
    }
    if nr == nt {
        return true;
    }
    let prefix = if nr.ends_with('/') {
        nr
    } else {
        format!("{nr}/")
    };
    nt.starts_with(&prefix)
}

pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{:02X}", byte));
        }
    }
    out
}

pub fn obsidian_config_candidates(platform: &str) -> Vec<&'static str> {
    if platform.eq_ignore_ascii_case("linux") {
        vec![
            "$CONFIG_DIR/obsidian/obsidian.json",
            "~/.var/app/md.obsidian.Obsidian/config/obsidian/obsidian.json",
        ]
    } else {
        vec!["$CONFIG_DIR/obsidian/obsidian.json"]
    }
}

pub fn parse_obsidian_config(raw: &str) -> Vec<String> {
    let Ok(cfg) = serde_json::from_str::<ObsidianConfig>(raw) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    for entry in cfg.vaults.values() {
        let p = entry.path.trim();
        if p.is_empty() {
            continue;
        }
        let key = p.to_string();
        if seen.insert(key.clone()) {
            paths.push(key);
        }
    }
    paths.sort();
    paths
}

pub fn parse_enabled_vault_settings(raw: &str) -> Vec<String> {
    let Ok(rows) = serde_json::from_str::<Vec<VaultSettingRow>>(raw) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for row in rows {
        if row.disabled {
            continue;
        }
        let p = row.dir_path.trim();
        if p.is_empty() {
            continue;
        }
        let key = p.to_string();
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    out
}

pub fn is_ignored_dir(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules")
}

pub fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".bmp" | ".webp" | ".svg" | ".tiff" | ".heic" | ".ico"
    )
}

fn is_windows_reserved_name(seg: &str) -> bool {
    let base = seg.split('.').next().unwrap_or(seg);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn validate_entry_name(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return Err("Name cannot be empty".to_string());
    }
    if trimmed.starts_with('.') {
        return Err("Hidden names starting with '.' are not allowed".to_string());
    }
    if trimmed.contains(['/', '\\', ':']) {
        return Err("Name cannot contain '/', '\\', or ':'".to_string());
    }
    if trimmed.chars().any(|c| c == '\0' || (c as u32) < 0x20) {
        return Err("Name contains invalid control characters".to_string());
    }
    if trimmed.ends_with('.') || trimmed.ends_with(char::is_whitespace) {
        return Err("Name cannot end with '.' or whitespace".to_string());
    }
    if is_windows_reserved_name(trimmed) {
        return Err(format!("Reserved name '{trimmed}' is not allowed"));
    }
    Ok(trimmed.to_string())
}

pub fn ensure_md_filename(raw: &str) -> Result<String, String> {
    let valid = validate_entry_name(raw)?;
    if valid.len() > 3 && valid[valid.len() - 3..].eq_ignore_ascii_case(".md") {
        let stem = strip_md_extension(&valid);
        validate_entry_name(stem)?;
        Ok(valid)
    } else if valid.eq_ignore_ascii_case(".md") {
        Err("Note name cannot be empty".to_string())
    } else {
        Ok(format!("{valid}.md"))
    }
}

pub fn sanitize_filename_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || (c as u32) < 0x20 {
                ' '
            } else {
                c
            }
        })
        .collect();
    let collapsed: String = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim().trim_end_matches('.');
    trimmed.chars().take(80).collect::<String>()
}

pub fn vault_has_write_grant(perms: &ListFilesystemPermissionsResult, vault_path: &str) -> bool {
    if perms.write_grants.iter().any(|grant| {
        grant.kind == FilesystemGrantKind::Directory && is_path_within_dir(&grant.path, vault_path)
    }) {
        return true;
    }
    perms
        .granted_write_paths
        .iter()
        .any(|p| normalize_path_key(p) == normalize_path_key(vault_path))
}

fn collect_vault_directories(
    ctx: &Context,
    api: &WoxApi,
    perms: &ListFilesystemPermissionsResult,
) -> Vec<String> {
    let setting_raw = api.get_setting(ctx, "vaults");

    let mut seen = HashSet::new();
    let mut vaults = Vec::new();

    // 1. Enabled vaults explicitly configured in plugin settings.
    for path in parse_enabled_vault_settings(&setting_raw) {
        let stat = api.stat_path(ctx, StatPathOption::new(&path));
        if stat.success && stat.exists && stat.is_dir && seen.insert(stat.path.clone()) {
            vaults.push(stat.path);
        }
    }

    // 2. Runtime-granted paths (excluding obsidian.json config files, keeping directories).
    for granted in &perms.granted_paths {
        let stat = api.stat_path(ctx, StatPathOption::new(granted));
        if stat.success && stat.exists && stat.is_dir && seen.insert(stat.path.clone()) {
            vaults.push(stat.path);
        }
    }

    // 3. Write-granted directories.
    for grant in &perms.write_grants {
        if grant.kind != FilesystemGrantKind::Directory {
            continue;
        }
        let stat = api.stat_path(ctx, StatPathOption::new(&grant.path));
        if stat.success && stat.exists && stat.is_dir && seen.insert(stat.path.clone()) {
            vaults.push(stat.path);
        }
    }

    // 4. Any setting directories reported by Core not already captured.
    for dir in &perms.setting_directories {
        let stat = api.stat_path(ctx, StatPathOption::new(dir));
        if stat.success && stat.exists && stat.is_dir && seen.insert(stat.path.clone()) {
            vaults.push(stat.path);
        }
    }

    vaults
}

fn scan_vault(
    ctx: &Context,
    api: &WoxApi,
    vault_root: &str,
    dirs_out: &mut Vec<VaultDir>,
    files_out: &mut Vec<VaultFile>,
) {
    let vault_name = path_basename(vault_root);
    let mut visited_dirs = HashSet::new();
    let mut stack = vec![vault_root.to_string()];

    while let Some(dir) = stack.pop() {
        let listed = api.list_dir(ctx, ListDirOption::new(&dir));
        if !listed.success {
            continue;
        }
        let canonical_dir = if listed.path.is_empty() {
            dir.clone()
        } else {
            listed.path.clone()
        };
        if !visited_dirs.insert(canonical_dir) {
            continue;
        }

        for entry in listed.entries {
            if entry.is_dir {
                if entry.is_symlink || is_ignored_dir(&entry.name) {
                    continue;
                }
                let parent_dir = path_dirname(&entry.path);
                let rel_path = relative_vault_path(vault_root, &entry.path);
                dirs_out.push(VaultDir {
                    path: entry.path.clone(),
                    rel_path,
                    name: entry.name,
                    vault: vault_name.clone(),
                    vault_path: vault_root.to_string(),
                    parent_dir,
                });
                stack.push(entry.path);
                continue;
            }
            let parent_dir = path_dirname(&entry.path);
            let parent_name = path_basename(&parent_dir);
            let rel_path = relative_vault_path(vault_root, &entry.path);
            files_out.push(VaultFile {
                path: entry.path,
                rel_path,
                name: entry.name,
                vault: vault_name.clone(),
                vault_path: vault_root.to_string(),
                parent_dir,
                parent_name,
                mod_time_unix: entry.mod_time_unix,
            });
        }
    }
}

fn load_favorites(ctx: &Context, api: &WoxApi) -> HashSet<String> {
    let raw = api.get_setting(ctx, FAVORITES_SETTING_KEY);
    if raw.trim().is_empty() {
        return HashSet::new();
    }
    serde_json::from_str::<Vec<String>>(&raw)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.trim().is_empty())
        .collect()
}

fn save_favorites(ctx: &Context, api: &WoxApi, favorites: &HashSet<String>) {
    let mut sorted: Vec<String> = favorites.iter().cloned().collect();
    sorted.sort();
    if let Ok(json) = serde_json::to_string(&sorted) {
        let _ = api.set_settings(
            ctx,
            SetSettingsOption::new(vec![
                SetSettingEdit::upsert(FAVORITES_SETTING_KEY, json).is_local(true)
            ]),
        );
    }
}

pub fn toggle_favorite(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    path: &str,
) -> bool {
    let (is_fav, snapshot) = {
        let mut guard = state.lock().unwrap();
        let added = if guard.favorites.contains(path) {
            guard.favorites.remove(path);
            false
        } else {
            guard.favorites.insert(path.to_string());
            true
        };
        (added, guard.favorites.clone())
    };
    save_favorites(ctx, api, &snapshot);
    is_fav
}

fn load_metadata_cache(ctx: &Context, api: &WoxApi) -> HashMap<String, NoteMetadata> {
    let res = api.read_cache(ctx, ReadCacheOption::new(METADATA_CACHE_KEY));
    if !res.success || !res.found || res.data.trim().is_empty() {
        return HashMap::new();
    }
    serde_json::from_str::<HashMap<String, NoteMetadata>>(&res.data).unwrap_or_default()
}

fn save_metadata_cache(ctx: &Context, api: &WoxApi, metadata: &HashMap<String, NoteMetadata>) {
    if let Ok(json) = serde_json::to_string(metadata) {
        let _ = api.write_cache(ctx, WriteCacheOption::new(METADATA_CACHE_KEY, json));
    }
}

fn refresh_metadata_index(
    ctx: &Context,
    api: &WoxApi,
    files: &[VaultFile],
) -> HashMap<String, NoteMetadata> {
    let cached = load_metadata_cache(ctx, api);
    let mut next: HashMap<String, NoteMetadata> = HashMap::new();
    let mut changed = false;

    for f in files {
        if !is_markdown_path(&f.path) {
            continue;
        }
        if let Some(entry) = cached.get(&f.path) {
            if f.mod_time_unix > 0 && entry.mod_time_unix == f.mod_time_unix {
                next.insert(f.path.clone(), entry.clone());
                continue;
            }
        }
        if ctx.is_canceled() {
            if let Some(entry) = cached.get(&f.path) {
                next.insert(f.path.clone(), entry.clone());
            }
            continue;
        }
        let read = api.read_file(
            ctx,
            ReadFileOption::new(&f.path).with_max_bytes(MAX_FRONTMATTER_SCAN_BYTES),
        );
        if read.success {
            let (fm, _) = split_front_matter(&read.data);
            let doc = FrontmatterDoc::parse(fm);
            let meta = NoteMetadata {
                mod_time_unix: f.mod_time_unix,
                tags: doc.tags(),
                aliases: doc.aliases(),
            };
            next.insert(f.path.clone(), meta);
            changed = true;
        } else if let Some(entry) = cached.get(&f.path) {
            next.insert(f.path.clone(), entry.clone());
        }
    }

    if cached.len() != next.len() {
        changed = true;
    }
    if changed {
        save_metadata_cache(ctx, api, &next);
    }
    next
}

pub fn update_file_metadata(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    path: &str,
    mod_time_unix: i64,
    doc: &FrontmatterDoc,
) {
    let meta = NoteMetadata {
        mod_time_unix,
        tags: doc.tags(),
        aliases: doc.aliases(),
    };
    let snapshot = {
        let mut guard = state.lock().unwrap();
        let changed = guard.metadata.get(path) != Some(&meta);
        if changed {
            guard.metadata.insert(path.to_string(), meta);
            Some(guard.metadata.clone())
        } else {
            None
        }
    };
    if let Some(all) = snapshot {
        save_metadata_cache(ctx, api, &all);
    }
}

pub fn reindex_vaults(ctx: &Context, api: &WoxApi, state: &Arc<Mutex<ObsidianState>>) {
    let perms = api.list_filesystem_permissions(ctx, ListFilesystemPermissionsOption {});
    let vault_paths = collect_vault_directories(ctx, api, &perms);
    let mut vaults = Vec::with_capacity(vault_paths.len());
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for vault_path in &vault_paths {
        let writable = vault_has_write_grant(&perms, vault_path);
        vaults.push(VaultInfo {
            name: path_basename(vault_path),
            path: vault_path.clone(),
            writable,
        });
        scan_vault(ctx, api, vault_path, &mut dirs, &mut files);
    }
    let favorites = load_favorites(ctx, api);
    let metadata = refresh_metadata_index(ctx, api, &files);
    let count = files.len();
    let vault_count = vaults.len();
    {
        let mut guard = state.lock().unwrap();
        guard.vaults = vaults;
        guard.dirs = dirs;
        guard.files = files;
        guard.favorites = favorites;
        guard.metadata = metadata;
    }
    api.log(
        ctx,
        LogLevel::Info,
        format!("Indexed {count} files across {vault_count} Obsidian vault(s)"),
    );
}

pub fn refresh_vault_write_flags(ctx: &Context, api: &WoxApi, state: &Arc<Mutex<ObsidianState>>) {
    let perms = api.list_filesystem_permissions(ctx, ListFilesystemPermissionsOption {});
    let mut guard = state.lock().unwrap();
    for v in &mut guard.vaults {
        v.writable = vault_has_write_grant(&perms, &v.path);
    }
}

pub fn ensure_vault_write_permission(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    vault_path: &str,
) -> Result<bool, String> {
    let perms = api.list_filesystem_permissions(ctx, ListFilesystemPermissionsOption {});
    if vault_has_write_grant(&perms, vault_path) {
        refresh_vault_write_flags(ctx, api, state);
        return Ok(true);
    }

    let reason = {
        let t = api.get_translation(ctx, "i18n:write_permission_reason");
        if t.is_empty() || t == "i18n:write_permission_reason" {
            "Allow editing, creating, renaming, moving, and trashing Markdown notes in this Obsidian vault".to_string()
        } else {
            t
        }
    };
    let req = FilesystemPermissionRequestOption::new(vec![vault_path.to_string()], reason)
        .with_access(FilesystemAccessMode::ReadWrite);
    let res = api.request_filesystem_permission(ctx, req);
    if res.error_code == Some(FilesystemErrorCode::Unsupported) {
        let msg = api.get_translation(ctx, "i18n:write_unsupported");
        api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
        return Ok(false);
    }
    refresh_vault_write_flags(ctx, api, state);
    let updated_perms = api.list_filesystem_permissions(ctx, ListFilesystemPermissionsOption {});
    Ok(vault_has_write_grant(&updated_perms, vault_path))
}

pub fn auto_detect_and_index(ctx: &Context, api: &WoxApi, state: &Arc<Mutex<ObsidianState>>) {
    let platform = state.lock().unwrap().platform.clone();
    let candidates = obsidian_config_candidates(&platform);
    let reason = api.get_translation(ctx, "i18n:setup_subtitle");

    let mut discovered_vaults = Vec::new();
    for candidate in candidates {
        let perm = api.request_filesystem_permission(
            ctx,
            FilesystemPermissionRequestOption::new(vec![candidate.to_string()], reason.clone())
                .with_access(FilesystemAccessMode::Read),
        );
        if !perm.success || perm.granted_paths.is_empty() {
            continue;
        }
        let cfg_path = &perm.granted_paths[0];
        let read = api.read_file(ctx, ReadFileOption::new(cfg_path).with_max_bytes(512 * 1024));
        if read.success {
            discovered_vaults.extend(parse_obsidian_config(&read.data));
        }
        if !discovered_vaults.is_empty() {
            break;
        }
    }

    if !discovered_vaults.is_empty() {
        let _ = api.request_filesystem_permission(
            ctx,
            FilesystemPermissionRequestOption::new(discovered_vaults, reason)
                .with_access(FilesystemAccessMode::Read),
        );
    }

    reindex_vaults(ctx, api, state);
    let (file_count, vault_count) = {
        let guard = state.lock().unwrap();
        (guard.files.len(), guard.vaults.len())
    };
    if vault_count == 0 {
        let msg = api.get_translation(ctx, "i18n:no_vaults_found");
        api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
    } else {
        let template = api.get_translation(ctx, "i18n:refreshed_count");
        let msg = template
            .replacen("%d", &file_count.to_string(), 1)
            .replacen("%d", &vault_count.to_string(), 1);
        api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
    }
    api.refresh_query(ctx, RefreshQueryParam::default());
}

pub fn read_markdown_file(
    _ctx: &Context,
    api: &WoxApi,
    path: &str,
) -> Result<LoadedMarkdown, String> {
    let res = api.read_file(
        _ctx,
        ReadFileOption::new(path).with_max_bytes(MAX_EDITABLE_MARKDOWN_BYTES),
    );
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            format!("Failed to read {path}")
        } else {
            res.err_msg
        });
    }
    Ok(LoadedMarkdown {
        content: res.data,
        version: res.version,
        mod_time_unix: res.mod_time_unix,
        truncated: res.truncated,
    })
}

pub fn save_markdown_file(
    ctx: &Context,
    api: &WoxApi,
    path: &str,
    content: &str,
    expected_version: Option<&str>,
) -> SaveOutcome {
    let mut opt = WriteFileOption::text(path, content);
    if let Some(ver) = expected_version.filter(|v| !v.is_empty()) {
        opt = opt.with_expected_version(ver);
    }
    let res = api.write_file(ctx, opt);
    if res.success {
        return SaveOutcome::Saved {
            version: res.version,
            mod_time_unix: res.mod_time_unix,
        };
    }
    if res.conflict || res.error_code == Some(FilesystemErrorCode::Conflict) {
        return SaveOutcome::Conflict {
            current_version: res.version,
            err_msg: res.err_msg,
        };
    }
    SaveOutcome::Error {
        code: res.error_code,
        err_msg: if res.err_msg.is_empty() {
            "Failed to save file".to_string()
        } else {
            res.err_msg
        },
    }
}

pub fn create_markdown_file(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    vault_path: &str,
    dir_path: &str,
    raw_name: &str,
    initial_content: &str,
) -> Result<VaultFile, String> {
    let target_dir = if dir_path.trim().is_empty() || !is_path_within_dir(vault_path, dir_path) {
        vault_path.to_string()
    } else {
        dir_path.to_string()
    };

    let mut attempts: Vec<String> = if raw_name.trim().is_empty() {
        let mut names = vec!["Untitled.md".to_string()];
        for n in 2..=50 {
            names.push(format!("Untitled {n}.md"));
        }
        names
    } else {
        let name = ensure_md_filename(raw_name)?;
        vec![name]
    };

    let existing_keys: HashSet<String> = {
        let guard = state.lock().unwrap();
        guard
            .files
            .iter()
            .map(|f| normalize_path_key(&f.path).to_ascii_lowercase())
            .collect()
    };
    if raw_name.trim().is_empty() {
        attempts.retain(|name| {
            let candidate = join_path(&target_dir, name);
            !existing_keys.contains(&normalize_path_key(&candidate).to_ascii_lowercase())
        });
        if attempts.is_empty() {
            attempts.push("Untitled Note.md".to_string());
        }
    }

    let tpl_raw = api.get_setting(ctx, "newNoteFrontmatter");
    let tpl_offset = parse_utc_offset_secs(&api.get_setting(ctx, "templateTimezoneOffset"));
    let now_unix = current_unix_secs();
    let already_has_fm = {
        let trimmed = initial_content.trim_start_matches('\u{FEFF}');
        trimmed.starts_with("---\n") || trimmed.starts_with("---\r\n")
    };

    let mut last_err = String::new();
    for filename in attempts {
        let candidate = join_path(&target_dir, &filename);
        let content_to_write = if !already_has_fm && !tpl_raw.trim().is_empty() {
            let prefix = render_frontmatter_template(
                &tpl_raw,
                strip_md_extension(&filename),
                now_unix,
                tpl_offset,
            );
            format!("{prefix}{initial_content}")
        } else {
            initial_content.to_string()
        };
        let res = api.write_file(
            ctx,
            WriteFileOption::text(&candidate, &content_to_write).create_only(true),
        );
        if res.success {
            let final_path = if res.path.is_empty() {
                candidate
            } else {
                res.path
            };
            let parent_dir = path_dirname(&final_path);
            let parent_name = path_basename(&parent_dir);
            let file = VaultFile {
                path: final_path.clone(),
                rel_path: relative_vault_path(vault_path, &final_path),
                name: path_basename(&final_path),
                vault: path_basename(vault_path),
                vault_path: vault_path.to_string(),
                parent_dir,
                parent_name,
                mod_time_unix: res.mod_time_unix,
            };
            {
                let mut guard = state.lock().unwrap();
                guard.files.retain(|f| f.path != file.path);
                guard.files.push(file.clone());
            }
            let (fm, _) = split_front_matter(&content_to_write);
            if !fm.is_empty() {
                let doc = FrontmatterDoc::parse(fm);
                update_file_metadata(ctx, api, state, &file.path, file.mod_time_unix, &doc);
            }
            return Ok(file);
        }
        last_err = res.err_msg;
        if res.error_code != Some(FilesystemErrorCode::AlreadyExists) {
            break;
        }
    }

    Err(if last_err.is_empty() {
        "Failed to create note".to_string()
    } else {
        last_err
    })
}

pub fn create_folder(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    vault_path: &str,
    parent_dir: &str,
    raw_name: &str,
) -> Result<VaultDir, String> {
    let folder_name = validate_entry_name(raw_name)?;
    let target_parent =
        if parent_dir.trim().is_empty() || !is_path_within_dir(vault_path, parent_dir) {
            vault_path.to_string()
        } else {
            parent_dir.to_string()
        };
    let full_path = join_path(&target_parent, &folder_name);
    let res = api.create_dir(ctx, CreateDirOption::new(&full_path));
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            "Failed to create folder".to_string()
        } else {
            res.err_msg
        });
    }
    let final_path = if res.path.is_empty() {
        full_path
    } else {
        res.path
    };
    let dir = VaultDir {
        path: final_path.clone(),
        rel_path: relative_vault_path(vault_path, &final_path),
        name: path_basename(&final_path),
        vault: path_basename(vault_path),
        vault_path: vault_path.to_string(),
        parent_dir: path_dirname(&final_path),
    };
    let mut guard = state.lock().unwrap();
    if !guard.dirs.iter().any(|d| d.path == dir.path) {
        guard.dirs.push(dir.clone());
    }
    Ok(dir)
}

pub fn move_or_rename_note(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    src_path: &str,
    dst_path: &str,
) -> Result<VaultFile, String> {
    if !is_markdown_path(dst_path) {
        return Err("Only .md files can be moved or renamed".to_string());
    }
    let vault_path = {
        let guard = state.lock().unwrap();
        guard
            .files
            .iter()
            .find(|f| f.path == src_path)
            .map(|f| f.vault_path.clone())
            .ok_or_else(|| "Source note not found".to_string())?
    };
    if !is_path_within_dir(&vault_path, dst_path) {
        return Err("Cannot move note outside its vault".to_string());
    }
    let res = api.move_path(ctx, MovePathOption::new(src_path, dst_path).overwrite(false));
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            "Failed to move note".to_string()
        } else {
            res.err_msg
        });
    }
    let final_path = if res.path.is_empty() {
        dst_path.to_string()
    } else {
        res.path
    };
    let (updated_favs, updated_meta) = {
        let mut guard = state.lock().unwrap();
        let existing_mtime = guard
            .files
            .iter()
            .find(|f| f.path == src_path)
            .map(|f| f.mod_time_unix)
            .unwrap_or(0);
        guard.files.retain(|f| f.path != src_path && f.path != final_path);
        let parent_dir = path_dirname(&final_path);
        let parent_name = path_basename(&parent_dir);
        let updated = VaultFile {
            path: final_path.clone(),
            rel_path: relative_vault_path(&vault_path, &final_path),
            name: path_basename(&final_path),
            vault: path_basename(&vault_path),
            vault_path: vault_path.clone(),
            parent_dir,
            parent_name,
            mod_time_unix: existing_mtime,
        };
        guard.files.push(updated.clone());
        let fav_changed = guard.favorites.remove(src_path);
        if fav_changed {
            guard.favorites.insert(final_path.clone());
        }
        let meta_changed = if let Some(m) = guard.metadata.remove(src_path) {
            guard.metadata.insert(final_path, m);
            true
        } else {
            false
        };
        (
            fav_changed.then(|| guard.favorites.clone()),
            meta_changed.then(|| guard.metadata.clone()),
        )
    };
    if let Some(favs) = updated_favs {
        save_favorites(ctx, api, &favs);
    }
    if let Some(meta) = updated_meta {
        save_metadata_cache(ctx, api, &meta);
    }
    let guard = state.lock().unwrap();
    guard
        .files
        .iter()
        .find(|f| f.path == dst_path || normalize_path_key(&f.path) == normalize_path_key(dst_path))
        .cloned()
        .ok_or_else(|| "Moved note not found in index".to_string())
}

pub fn delete_entry(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    path: &str,
) -> Result<DeletePathResult, String> {
    let res = api.delete_path(ctx, DeletePathOption::new(path));
    if !res.success {
        return Err(if res.err_msg.is_empty() {
            "Failed to delete item".to_string()
        } else {
            res.err_msg
        });
    }
    let (favs_to_save, meta_to_save) = {
        let mut guard = state.lock().unwrap();
        guard.files.retain(|f| !is_path_within_dir(path, &f.path));
        guard.dirs.retain(|d| !is_path_within_dir(path, &d.path));
        let before = guard.favorites.len();
        guard.favorites.retain(|p| !is_path_within_dir(path, p));
        let before_meta = guard.metadata.len();
        guard.metadata.retain(|p, _| !is_path_within_dir(path, p));
        (
            (guard.favorites.len() != before).then(|| guard.favorites.clone()),
            (guard.metadata.len() != before_meta).then(|| guard.metadata.clone()),
        )
    };
    if let Some(favs) = favs_to_save {
        save_favorites(ctx, api, &favs);
    }
    if let Some(meta) = meta_to_save {
        save_metadata_cache(ctx, api, &meta);
    }
    Ok(res)
}

pub fn resolve_wikilink<'a>(
    raw_target: &str,
    current_vault_path: &str,
    current_dir: &str,
    files: &'a [VaultFile],
) -> Option<&'a VaultFile> {
    let trimmed = raw_target
        .trim()
        .strip_prefix("[[")
        .unwrap_or(raw_target.trim())
        .strip_suffix("]]")
        .unwrap_or_else(|| {
            raw_target
                .trim()
                .strip_prefix("[[")
                .unwrap_or(raw_target.trim())
        })
        .trim();
    if trimmed.is_empty() {
        return None;
    }
    let before_alias = trimmed.split('|').next().unwrap_or(trimmed).trim();
    let without_heading = before_alias.split('#').next().unwrap_or(before_alias).trim();
    if without_heading.is_empty() {
        return None;
    }

    let norm_target = without_heading
        .trim_start_matches("./")
        .trim_start_matches('/')
        .replace('\\', "/");
    let target_with_md = if norm_target.to_ascii_lowercase().ends_with(".md") {
        norm_target.clone()
    } else {
        format!("{norm_target}.md")
    };
    let target_base = path_basename(&norm_target);
    let target_base_md = if target_base.to_ascii_lowercase().ends_with(".md") {
        target_base.clone()
    } else {
        format!("{target_base}.md")
    };

    // 1. Relative to current directory inside current vault.
    let rel_candidate = join_path(current_dir, &target_with_md);
    if let Some(f) = files
        .iter()
        .find(|f| f.vault_path == current_vault_path && normalize_path_key(&f.path).eq_ignore_ascii_case(&normalize_path_key(&rel_candidate)))
    {
        return Some(f);
    }

    // 2. Exact rel_path match inside current vault.
    if let Some(f) = files
        .iter()
        .find(|f| f.vault_path == current_vault_path && f.rel_path.eq_ignore_ascii_case(&target_with_md))
    {
        return Some(f);
    }

    // 3. Basename match inside current vault.
    if let Some(f) = files
        .iter()
        .find(|f| f.vault_path == current_vault_path && f.name.eq_ignore_ascii_case(&target_base_md))
    {
        return Some(f);
    }

    // 4. Fallback across all vaults.
    files
        .iter()
        .find(|f| f.rel_path.eq_ignore_ascii_case(&target_with_md))
        .or_else(|| files.iter().find(|f| f.name.eq_ignore_ascii_case(&target_base_md)))
}

pub fn parse_front_matter(raw: &str) -> (Vec<WoxPreviewTag>, &str) {
    let (fm, body) = split_front_matter(raw);
    if fm.is_empty() {
        return (Vec::new(), raw);
    }
    let tags = FrontmatterDoc::parse(fm).build_preview_tags(12);
    (tags, body)
}

pub fn resolve_embed_path(target: &str, base_dir: &str, all_files: &[VaultFile]) -> String {
    let trimmed = target.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("file://")
    {
        return trimmed.to_string();
    }
    let slash_suffix = format!("/{}", trimmed.trim_start_matches(['/', '\\']));
    if let Some(found) = all_files.iter().find(|f| {
        f.name == trimmed || f.path.ends_with(&slash_suffix) || f.rel_path == trimmed
    }) {
        return found.path.clone();
    }
    if is_absolute_path(trimmed) {
        return trimmed.to_string();
    }
    join_path(base_dir, trimmed)
}

pub fn path_to_file_url(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("file://")
    {
        return trimmed.to_string();
    }
    let normalized = trimmed.replace('\\', "/");
    let bytes = normalized.as_bytes();
    let has_drive_prefix =
        bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let mut encoded = String::with_capacity(normalized.len() + 16);
    for (idx, &b) in bytes.iter().enumerate() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/')
            || (has_drive_prefix && idx == 1 && b == b':');
        if keep {
            encoded.push(b as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{b:02X}"));
        }
    }
    if normalized.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

pub fn rewrite_obsidian_embeds(body: &str, base_dir: &str, all_files: &[VaultFile]) -> String {
    let mut out = String::with_capacity(body.len());
    let mut cursor = 0usize;
    while let Some(rel_start) = body[cursor..].find("![[") {
        let start = cursor + rel_start;
        out.push_str(&body[cursor..start]);
        let inner_start = start + 3;
        if let Some(rel_end) = body[inner_start..].find("]]") {
            let inner = &body[inner_start..inner_start + rel_end];
            if !inner.contains('\n') {
                let (target, alt) = match inner.split_once('|') {
                    Some((t, a)) => (t.trim(), a.trim()),
                    None => (inner.trim(), inner.trim()),
                };
                let abs = resolve_embed_path(target, base_dir, all_files);
                let dest = path_to_file_url(&abs);
                let after = &body[inner_start + rel_end + 2..];
                let is_img = is_image_ext(&path_extension_lower(&abs));
                let starts_line = out.is_empty() || out.ends_with('\n');
                let ends_line = after.is_empty() || after.starts_with('\n') || after.starts_with("\r\n");
                if is_img && starts_line && ends_line {
                    if !out.is_empty() && !out.ends_with("\n\n") {
                        out.push('\n');
                    }
                    out.push_str(&format!("![{alt}]({dest})"));
                    if (after.starts_with('\n') && !after.starts_with("\n\n"))
                        || (after.starts_with("\r\n") && !after.starts_with("\r\n\r\n"))
                    {
                        out.push('\n');
                    }
                } else {
                    out.push_str(&format!("![{alt}]({dest})"));
                }
                cursor = inner_start + rel_end + 2;
                continue;
            }
        }
        out.push_str("![[");
        cursor = inner_start;
    }
    out.push_str(&body[cursor..]);
    out
}

fn split_markdown_image_target(inside: &str) -> (&str, &str) {
    let trimmed = inside.trim();
    if let Some(after_open) = trimmed.strip_prefix('<') {
        if let Some(close) = after_open.find('>') {
            return (&after_open[..close], &after_open[close + 1..]);
        }
    }
    if trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("file://")
    {
        return match trimmed.find(char::is_whitespace) {
            Some(ws) => (&trimmed[..ws], &trimmed[ws..]),
            None => (trimmed, ""),
        };
    }
    if trimmed.ends_with('"') || trimmed.ends_with('\'') {
        let quote = trimmed.chars().last().unwrap();
        if let Some(open_quote) = trimmed[..trimmed.len() - 1].rfind(quote) {
            let before = &trimmed[..open_quote];
            let trimmed_before = before.trim_end();
            if trimmed_before.len() < before.len() {
                return (trimmed_before, &trimmed[trimmed_before.len()..]);
            }
        }
    }
    (trimmed, "")
}

fn find_matching_image_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'<' {
        if let Some(rel_gt) = s[i + 1..].find('>') {
            let after_gt = i + 1 + rel_gt + 1;
            if let Some(rel_close) = s[after_gt..].find(')') {
                return Some(after_gt + rel_close);
            }
            return None;
        }
    }
    let mut depth = 0usize;
    for (idx, b) in bytes.iter().enumerate() {
        match b {
            b'\n' => return None,
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    return Some(idx);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

pub fn rewrite_markdown_image_links(body: &str, base_dir: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut cursor = 0usize;
    while let Some(rel_start) = body[cursor..].find("![") {
        let start = cursor + rel_start;
        out.push_str(&body[cursor..start]);
        let after_bang = start + 2;
        if let Some(close_bracket) = body[after_bang..].find(']') {
            let bracket_end = after_bang + close_bracket;
            if body.as_bytes().get(bracket_end + 1) == Some(&b'(') {
                let paren_start = bracket_end + 2;
                if let Some(close_paren) = find_matching_image_paren(&body[paren_start..]) {
                    let inside = &body[paren_start..paren_start + close_paren];
                    if !inside.contains('\n') {
                        let (raw_link, rest) = split_markdown_image_target(inside);
                        let link = raw_link.trim();
                        let dest = if link.starts_with("http://")
                            || link.starts_with("https://")
                            || link.starts_with("file://")
                        {
                            link.to_string()
                        } else {
                            let decoded = crate::bridge::percent_decode(link);
                            let resolved = if is_absolute_path(&decoded) {
                                decoded
                            } else {
                                join_path(base_dir, &decoded)
                            };
                            path_to_file_url(&resolved)
                        };
                        out.push_str(&body[start..paren_start]);
                        out.push_str(&dest);
                        out.push_str(rest);
                        out.push(')');
                        cursor = paren_start + close_paren + 1;
                        continue;
                    }
                }
            }
        }
        out.push_str("![");
        cursor = after_bang;
    }
    out.push_str(&body[cursor..]);
    out
}

pub fn transform_markdown_preview(
    raw: &str,
    base_dir: &str,
    all_files: &[VaultFile],
) -> WoxPreview {
    let (tags, body) = parse_front_matter(raw);
    let step1 = rewrite_obsidian_embeds(body, base_dir, all_files);
    let step2 = rewrite_markdown_image_links(&step1, base_dir);
    WoxPreview {
        preview_type: WoxPreviewType::Markdown,
        preview_data: step2,
        preview_tags: tags,
        ..Default::default()
    }
}

pub fn build_preview(
    ctx: &Context,
    api: &WoxApi,
    file: &VaultFile,
    all_files: &[VaultFile],
) -> WoxPreview {
    let ext = path_extension_lower(&file.path);
    if is_image_ext(&ext) {
        return WoxPreview {
            preview_type: WoxPreviewType::Image,
            preview_data: format!("absolute:{}", file.path),
            ..Default::default()
        };
    }
    if ext == ".pdf" {
        return WoxPreview {
            preview_type: WoxPreviewType::File,
            preview_data: file.path.clone(),
            ..Default::default()
        };
    }
    if ext == ".md" {
        let read = api.read_file(
            ctx,
            ReadFileOption::new(&file.path).with_max_bytes(MAX_MARKDOWN_BYTES),
        );
        if read.success {
            return transform_markdown_preview(&read.data, &file.parent_dir, all_files);
        }
    }
    WoxPreview {
        preview_type: WoxPreviewType::File,
        preview_data: file.path.clone(),
        ..Default::default()
    }
}

pub fn civil_ymd_from_unix(unix_secs: i64) -> (i64, u32, u32) {
    let days_since_epoch = unix_secs.div_euclid(86_400);
    // Howard Hinnant's civil_from_days algorithm.
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

pub fn current_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct RelativeTimeLabels {
    pub just_now: String,
    pub minutes_ago: String,
    pub hours_ago: String,
    pub days_ago: String,
}

impl RelativeTimeLabels {
    pub fn load(ctx: &Context, api: &WoxApi) -> Self {
        Self {
            just_now: api.get_translation(ctx, "i18n:time_just_now"),
            minutes_ago: api.get_translation(ctx, "i18n:time_minutes_ago"),
            hours_ago: api.get_translation(ctx, "i18n:time_hours_ago"),
            days_ago: api.get_translation(ctx, "i18n:time_days_ago"),
        }
    }
}

pub fn format_relative_mod_time(
    mod_time_unix: i64,
    now_unix: i64,
    labels: &RelativeTimeLabels,
) -> String {
    if mod_time_unix <= 0 {
        return String::new();
    }
    let (y, m, d) = civil_ymd_from_unix(mod_time_unix);
    if now_unix <= 0 {
        return format!("{y:04}-{m:02}-{d:02}");
    }
    let diff = now_unix - mod_time_unix;
    if diff >= 0 {
        if diff < 60 {
            return labels.just_now.clone();
        }
        if diff < 3_600 {
            return labels.minutes_ago.replace("%d", &(diff / 60).to_string());
        }
        if diff < 86_400 {
            return labels.hours_ago.replace("%d", &(diff / 3_600).to_string());
        }
        if diff < 7 * 86_400 {
            return labels.days_ago.replace("%d", &(diff / 86_400).to_string());
        }
    }
    let (now_y, _, _) = civil_ymd_from_unix(now_unix);
    if y == now_y {
        format!("{m:02}-{d:02}")
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeBucket {
    Today,
    Past7Days,
    Past30Days,
    Earlier,
}

pub fn time_bucket(mod_time_unix: i64, now_unix: i64) -> Option<TimeBucket> {
    if now_unix <= 0 || mod_time_unix <= 0 {
        return None;
    }
    let diff = now_unix - mod_time_unix;
    if diff < 86_400 {
        Some(TimeBucket::Today)
    } else if diff < 7 * 86_400 {
        Some(TimeBucket::Past7Days)
    } else if diff < 30 * 86_400 {
        Some(TimeBucket::Past30Days)
    } else {
        Some(TimeBucket::Earlier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wox_plugin::FilesystemWriteGrant;

    fn sample_file(vault: &str, rel_path: &str) -> VaultFile {
        let full = format!("/{vault}/{rel_path}");
        let parent_dir = path_dirname(&full);
        VaultFile {
            path: full,
            rel_path: rel_path.to_string(),
            name: path_basename(rel_path),
            vault: vault.to_string(),
            vault_path: format!("/{vault}"),
            parent_dir: parent_dir.clone(),
            parent_name: path_basename(&parent_dir),
            mod_time_unix: 100,
        }
    }

    #[test]
    fn parses_obsidian_config_and_deduplicates_vaults() {
        let raw = r#"{
            "vaults": {
                "a": { "path": "/Users/demo/Notes", "ts": 1 },
                "b": { "path": "/Users/demo/Work", "ts": 2 },
                "c": { "path": "/Users/demo/Notes", "ts": 3 },
                "d": { "path": "   " }
            }
        }"#;
        assert_eq!(
            parse_obsidian_config(raw),
            vec!["/Users/demo/Notes", "/Users/demo/Work"]
        );
    }

    #[test]
    fn parses_front_matter_and_rewrites_embeds() {
        let files = vec![sample_file("vault", "assets/diagram.png")];
        let md = "---\ntitle: Ignored\n创建时间: 2023-05-31 17:05:16\ntags:\n  - design\n  - rust\nstatus: \"draft\"\n---\n\n![[diagram.png|Architecture]]\n\n![local](img/local.png)\n![web](https://example.com/a.png)\n";
        let preview = transform_markdown_preview(md, "/vault/notes", &files);
        assert_eq!(preview.preview_type, WoxPreviewType::Markdown);
        assert_eq!(preview.preview_tags.len(), 4);
        assert_eq!(preview.preview_tags[0].tooltip, "tags");
        assert_eq!(preview.preview_tags[0].label, "#design");
        assert_eq!(preview.preview_tags[1].label, "#rust");
        assert_eq!(preview.preview_tags[2].label, "创建时间: 2023-05-31 17:05:16");
        assert_eq!(preview.preview_tags[3].label, "status: draft");
        assert!(preview
            .preview_data
            .contains("![Architecture](file:///vault/assets/diagram.png)"));
        assert!(preview
            .preview_data
            .contains("![local](file:///vault/notes/img/local.png)"));
        assert!(preview
            .preview_data
            .contains("![web](https://example.com/a.png)"));
    }

    #[test]
    fn rewrites_icloud_and_spaced_image_paths_to_file_urls_and_standalone_paragraphs() {
        let vault_path = "/Users/qianlifeng/Library/Mobile Documents/iCloud~md~obsidian/Documents/qlf";
        let attach_file = VaultFile {
            path: format!("{vault_path}/附件 /Pasted image 20240716222456.png"),
            rel_path: "附件 /Pasted image 20240716222456.png".into(),
            name: "Pasted image 20240716222456.png".into(),
            vault: "qlf".into(),
            vault_path: vault_path.into(),
            parent_dir: format!("{vault_path}/附件 "),
            parent_name: "附件 ".into(),
            mod_time_unix: 10,
        };
        let md = "中文:\n![[Pasted image 20240716222456.png]]\n英文:\n![alt](附件 /pic.png)\n![angled](<附件 /pic (1).png>)\n";
        let preview = transform_markdown_preview(md, vault_path, &[attach_file]);
        let expected_embed = "file:///Users/qianlifeng/Library/Mobile%20Documents/iCloud~md~obsidian/Documents/qlf/%E9%99%84%E4%BB%B6%20/Pasted%20image%2020240716222456.png";
        assert!(
            preview.preview_data.contains(&format!("中文:\n\n![Pasted image 20240716222456.png]({expected_embed})\n\n英文:")),
            "unexpected preview_data:\n{}",
            preview.preview_data
        );
        assert!(preview.preview_data.contains("![alt](file:///Users/qianlifeng/Library/Mobile%20Documents/iCloud~md~obsidian/Documents/qlf/%E9%99%84%E4%BB%B6%20/pic.png)"));
        assert!(preview.preview_data.contains("![angled](file:///Users/qianlifeng/Library/Mobile%20Documents/iCloud~md~obsidian/Documents/qlf/%E9%99%84%E4%BB%B6%20/pic%20%281%29.png)"));
        assert_eq!(
            path_to_file_url(r"C:\Users\My Name\pic (1).png"),
            "file:///C:/Users/My%20Name/pic%20%281%29.png"
        );
    }

    #[test]
    fn percent_encodes_obsidian_uri_components() {
        assert_eq!(percent_encode("My Vault"), "My%20Vault");
        assert_eq!(
            percent_encode("notes/hello world.md"),
            "notes%2Fhello%20world.md"
        );
    }

    #[test]
    fn path_helpers_handle_unix_and_windows_paths() {
        assert_eq!(path_basename("/Users/demo/Vault/"), "Vault");
        assert_eq!(
            path_dirname("/Users/demo/Vault/sub/note.md"),
            "/Users/demo/Vault/sub"
        );
        assert_eq!(
            relative_vault_path(r"C:\Users\demo\Vault", r"C:\Users\demo\Vault\sub\note.md"),
            "sub/note.md"
        );
        assert_eq!(
            join_path(r"C:\Users\demo\Vault\notes", "../img/pic.png"),
            r"C:\Users\demo\Vault\img\pic.png"
        );
    }

    #[test]
    fn validate_entry_name_and_md_filename_reject_unsafe_names() {
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name(".").is_err());
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name(".obsidian").is_err());
        assert!(validate_entry_name("sub/note").is_err());
        assert!(validate_entry_name("sub\\note").is_err());
        assert!(validate_entry_name("C:note").is_err());
        assert!(validate_entry_name("note.").is_err());
        assert!(validate_entry_name("CON").is_err());
        assert!(validate_entry_name("nul.md").is_err());
        assert_eq!(validate_entry_name("  Meeting  ").unwrap(), "Meeting");

        assert_eq!(ensure_md_filename("Design").unwrap(), "Design.md");
        assert_eq!(ensure_md_filename("Design.MD").unwrap(), "Design.MD");
        assert!(ensure_md_filename(".md").is_err());
    }

    #[test]
    fn resolve_wikilink_handles_aliases_headings_and_folders() {
        let files = vec![
            sample_file("Work", "Daily/2026-12-16.md"),
            sample_file("Work", "Projects/Alpha.md"),
            sample_file("Personal", "Books/Alpha.md"),
        ];
        assert_eq!(
            resolve_wikilink("[[2026-12-16|Today]]", "/Work", "/Work/Projects", &files)
                .map(|f| f.path.as_str()),
            Some("/Work/Daily/2026-12-16.md")
        );
        assert_eq!(
            resolve_wikilink("Projects/Alpha#Milestones", "/Work", "/Work", &files)
                .map(|f| f.path.as_str()),
            Some("/Work/Projects/Alpha.md")
        );
        assert_eq!(
            resolve_wikilink("Alpha", "/Personal", "/Personal", &files)
                .map(|f| f.path.as_str()),
            Some("/Personal/Books/Alpha.md")
        );
    }

    #[test]
    fn vault_has_write_grant_checks_directory_grants() {
        let perms = ListFilesystemPermissionsResult {
            success: true,
            write_grants: vec![
                FilesystemWriteGrant {
                    path: "/Users/demo/obsidian.json".into(),
                    kind: FilesystemGrantKind::File,
                },
                FilesystemWriteGrant {
                    path: "/Users/demo/Vaults/Work".into(),
                    kind: FilesystemGrantKind::Directory,
                },
            ],
            ..Default::default()
        };
        assert!(vault_has_write_grant(&perms, "/Users/demo/Vaults/Work"));
        assert!(!vault_has_write_grant(&perms, "/Users/demo/Vaults/Personal"));
        assert!(!vault_has_write_grant(&perms, "/Users/demo/obsidian.json"));
    }

    #[test]
    fn split_front_matter_roundtrips_verbatim() {
        let lf = "---\ntags: [a, b]\nstatus: draft\n---\n\n# Body\nHello";
        let (fm, body) = split_front_matter(lf);
        assert_eq!(fm, "---\ntags: [a, b]\nstatus: draft\n---\n");
        assert_eq!(body, "\n# Body\nHello");
        assert_eq!(format!("{fm}{body}"), lf);

        let crlf = "---\r\ntitle: Test\r\n---\r\nBody";
        let (fm2, body2) = split_front_matter(crlf);
        assert_eq!(fm2, "---\r\ntitle: Test\r\n---\r\n");
        assert_eq!(body2, "Body");
        assert_eq!(format!("{fm2}{body2}"), crlf);

        let plain = "# No Frontmatter\n---\nHorizontal rule";
        let (fm3, body3) = split_front_matter(plain);
        assert_eq!(fm3, "");
        assert_eq!(body3, plain);
    }

    #[test]
    fn formats_relative_mod_time_and_buckets() {
        let labels = RelativeTimeLabels {
            just_now: "Just now".to_string(),
            minutes_ago: "%dm ago".to_string(),
            hours_ago: "%dh ago".to_string(),
            days_ago: "%dd ago".to_string(),
        };
        // 2026-12-20 06:00:00 UTC
        let now = 1_797_746_400;
        assert_eq!(civil_ymd_from_unix(now), (2026, 12, 20));

        assert_eq!(format_relative_mod_time(0, now, &labels), "");
        assert_eq!(format_relative_mod_time(-5, now, &labels), "");
        assert_eq!(format_relative_mod_time(now, 0, &labels), "2026-12-20");
        assert_eq!(format_relative_mod_time(now - 30, now, &labels), "Just now");
        assert_eq!(format_relative_mod_time(now - 300, now, &labels), "5m ago");
        assert_eq!(
            format_relative_mod_time(now - 7_200, now, &labels),
            "2h ago"
        );
        assert_eq!(
            format_relative_mod_time(now - 4 * 86_400, now, &labels),
            "4d ago"
        );
        // Same year, older than 7 days -> MM-DD
        assert_eq!(
            format_relative_mod_time(now - 10 * 86_400, now, &labels),
            "12-10"
        );
        // Previous year -> YYYY-MM-DD
        assert_eq!(
            format_relative_mod_time(now - 365 * 86_400, now, &labels),
            "2025-12-20"
        );
        // Slight future clock skew falls back to MM-DD
        assert_eq!(format_relative_mod_time(now + 120, now, &labels), "12-20");

        assert_eq!(time_bucket(0, now), None);
        assert_eq!(time_bucket(now, 0), None);
        assert_eq!(time_bucket(now + 60, now), Some(TimeBucket::Today));
        assert_eq!(time_bucket(now - 3_600, now), Some(TimeBucket::Today));
        assert_eq!(
            time_bucket(now - 3 * 86_400, now),
            Some(TimeBucket::Past7Days)
        );
        assert_eq!(
            time_bucket(now - 15 * 86_400, now),
            Some(TimeBucket::Past30Days)
        );
        assert_eq!(
            time_bucket(now - 45 * 86_400, now),
            Some(TimeBucket::Earlier)
        );
    }
}
