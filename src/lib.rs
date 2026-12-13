mod widget;

use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use wox_plugin::{
    export_wox_plugin, Context, CopyParams, FilesystemPermissionRequestOption,
    GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, InitParams, ListDirOption,
    ListFilesystemPermissionsOption, LogLevel, MatchStringsOption, OpenFolderOption, OpenUrlOption,
    PluginResult, Query, QueryLayout, QueryResponse, QueryResult, QueryResultRestore,
    QueryResultTail, ReadFileOption, RefreshQueryParam, RestoreQueryResultRequest,
    RunWidgetActionOption, RunWidgetActionResult, ShowToastMsgOption, StatPathOption, WoxApi,
    WoxImage, WoxPlugin, WoxPreview, WoxPreviewTag, WoxPreviewType,
};

const OPEN_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 5h5v5M19 5l-9 9"/><path d="M13 7H6a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2v-7"/></svg>"#;
const OPEN_FOLDER_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"#;
const COPY_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg>"#;
const EXECUTE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2 4.5 13.5h5.5L9 22l10-13h-6z"/></svg>"#;

const MAX_RECENT_RESULTS: usize = 10;
const MAX_SEARCH_RESULTS: usize = 25;
const MAX_MARKDOWN_BYTES: usize = 256 * 1024;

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

#[derive(Debug, Default)]
struct ObsidianState {
    platform: String,
    files: Vec<VaultFile>,
    indexed_vaults: Vec<String>,
}

#[derive(Default)]
pub struct ObsidianPlugin {
    state: Arc<Mutex<ObsidianState>>,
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

fn app_icon() -> WoxImage {
    WoxImage::relative_path("images/app.png")
}

fn path_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return String::new();
    }
    match trimmed.rfind(['/', '\\']) {
        Some(idx) => trimmed[idx + 1..].to_string(),
        None => trimmed.to_string(),
    }
}

fn path_dirname(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    match trimmed.rfind(['/', '\\']) {
        Some(0) => trimmed[..1].to_string(),
        Some(idx) => trimmed[..idx].to_string(),
        None => String::new(),
    }
}

fn path_extension_lower(path: &str) -> String {
    let base = path_basename(path);
    match base.rfind('.') {
        Some(idx) if idx > 0 => base[idx..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn is_absolute_path(path: &str) -> bool {
    if path.starts_with('/') || path.starts_with('\\') {
        return true;
    }
    let bytes = path.as_bytes();
    bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn join_path(base: &str, rel: &str) -> String {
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

fn relative_vault_path(vault_root: &str, file_path: &str) -> String {
    let norm_root = vault_root.trim_end_matches(['/', '\\']);
    let trimmed = if file_path.len() > norm_root.len() && file_path.starts_with(norm_root) {
        file_path[norm_root.len()..].trim_start_matches(['/', '\\'])
    } else {
        file_path.trim_start_matches(['/', '\\'])
    };
    trimmed.replace('\\', "/")
}

fn percent_encode(input: &str) -> String {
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

fn obsidian_config_candidates(platform: &str) -> Vec<&'static str> {
    if platform.eq_ignore_ascii_case("linux") {
        vec![
            "$CONFIG_DIR/obsidian/obsidian.json",
            "~/.var/app/md.obsidian.Obsidian/config/obsidian/obsidian.json",
        ]
    } else {
        vec!["$CONFIG_DIR/obsidian/obsidian.json"]
    }
}

fn parse_obsidian_config(raw: &str) -> Vec<String> {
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

fn parse_enabled_vault_settings(raw: &str) -> Vec<String> {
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

fn is_ignored_dir(name: &str) -> bool {
    matches!(name, ".obsidian" | ".trash" | ".git" | "node_modules")
}

fn is_image_ext(ext: &str) -> bool {
    matches!(
        ext,
        ".png" | ".jpg" | ".jpeg" | ".gif" | ".bmp" | ".webp" | ".svg" | ".tiff" | ".heic" | ".ico"
    )
}

fn collect_vault_directories(ctx: &Context, api: &WoxApi) -> Vec<String> {
    let perms = api.list_filesystem_permissions(ctx, ListFilesystemPermissionsOption {});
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

    // 3. Any setting directories reported by Core not already captured.
    for dir in &perms.setting_directories {
        let stat = api.stat_path(ctx, StatPathOption::new(dir));
        if stat.success && stat.exists && stat.is_dir && seen.insert(stat.path.clone()) {
            vaults.push(stat.path);
        }
    }

    vaults
}

fn scan_vault_files(ctx: &Context, api: &WoxApi, vault_root: &str, out: &mut Vec<VaultFile>) {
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
                stack.push(entry.path);
                continue;
            }
            let parent_dir = path_dirname(&entry.path);
            let parent_name = path_basename(&parent_dir);
            let rel_path = relative_vault_path(vault_root, &entry.path);
            out.push(VaultFile {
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

fn reindex_vaults(ctx: &Context, api: &WoxApi, state: &Arc<Mutex<ObsidianState>>) {
    let vaults = collect_vault_directories(ctx, api);
    let mut files = Vec::new();
    for vault in &vaults {
        scan_vault_files(ctx, api, vault, &mut files);
    }
    let count = files.len();
    let vault_count = vaults.len();
    {
        let mut guard = state.lock().unwrap();
        guard.indexed_vaults = vaults;
        guard.files = files;
    }
    api.log(
        ctx,
        LogLevel::Info,
        format!("Indexed {count} files across {vault_count} Obsidian vault(s)"),
    );
}

fn auto_detect_and_index(ctx: &Context, api: &WoxApi, state: &Arc<Mutex<ObsidianState>>) {
    let platform = state.lock().unwrap().platform.clone();
    let candidates = obsidian_config_candidates(&platform);
    let reason = api.get_translation(ctx, "i18n:setup_subtitle");

    let mut discovered_vaults = Vec::new();
    for candidate in candidates {
        let perm = api.request_filesystem_permission(
            ctx,
            FilesystemPermissionRequestOption::new(vec![candidate.to_string()], reason.clone()),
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
            FilesystemPermissionRequestOption::new(discovered_vaults, reason),
        );
    }

    reindex_vaults(ctx, api, state);
    let (file_count, vault_count) = {
        let guard = state.lock().unwrap();
        (guard.files.len(), guard.indexed_vaults.len())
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

fn parse_front_matter(raw: &str) -> (Vec<WoxPreviewTag>, &str) {
    let Some(rest) = raw.strip_prefix("---") else {
        return (Vec::new(), raw);
    };
    let rest_after_open = if let Some(s) = rest.strip_prefix("\r\n") {
        s
    } else if let Some(s) = rest.strip_prefix('\n') {
        s
    } else {
        let trimmed = rest.trim_start_matches([' ', '\t']);
        if let Some(s) = trimmed.strip_prefix("\r\n") {
            s
        } else if let Some(s) = trimmed.strip_prefix('\n') {
            s
        } else {
            return (Vec::new(), raw);
        }
    };

    let mut offset = 0usize;
    let mut end_of_fm = None;
    let mut body_start = None;
    for line in rest_after_open.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "---" {
            end_of_fm = Some(offset);
            body_start = Some(offset + line.len());
            break;
        }
        offset += line.len();
    }

    let (Some(fm_end), Some(b_start)) = (end_of_fm, body_start) else {
        return (Vec::new(), raw);
    };

    let fm_text = &rest_after_open[..fm_end];
    let body = &rest_after_open[b_start..];
    let mut tags = Vec::new();
    for line in fm_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let value = v.trim().trim_matches('"').trim_matches('\'');
            if key.is_empty() || value.is_empty() || key.eq_ignore_ascii_case("title") {
                continue;
            }
            tags.push(WoxPreviewTag {
                label: value.to_string(),
                tooltip: key.to_string(),
            });
        }
    }
    (tags, body)
}

fn resolve_embed_path(target: &str, base_dir: &str, all_files: &[VaultFile]) -> String {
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

fn rewrite_obsidian_embeds(body: &str, base_dir: &str, all_files: &[VaultFile]) -> String {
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
                out.push_str(&format!("![{alt}]({abs})"));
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

fn rewrite_markdown_image_links(body: &str, base_dir: &str) -> String {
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
                if let Some(close_paren) = body[paren_start..].find(')') {
                    let inside = &body[paren_start..paren_start + close_paren];
                    if !inside.contains('\n') {
                        let trimmed = inside.trim();
                        let (link, rest) = match trimmed.find(char::is_whitespace) {
                            Some(ws) => (&trimmed[..ws], &trimmed[ws..]),
                            None => (trimmed, ""),
                        };
                        let resolved = if link.starts_with("http://")
                            || link.starts_with("https://")
                            || link.starts_with("file://")
                            || is_absolute_path(link)
                        {
                            link.to_string()
                        } else {
                            join_path(base_dir, link)
                        };
                        out.push_str(&body[start..paren_start]);
                        out.push_str(&resolved);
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

fn transform_markdown_preview(raw: &str, base_dir: &str, all_files: &[VaultFile]) -> WoxPreview {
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

fn build_preview(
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

fn format_mod_time(mod_time_unix: i64) -> String {
    if mod_time_unix <= 0 {
        return String::new();
    }
    // Convert Unix seconds (UTC) to YYYY-MM-DD HH:MM without external time crates.
    let days_since_epoch = mod_time_unix.div_euclid(86_400);
    let secs_of_day = mod_time_unix.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;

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
    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
}

fn build_file_result(
    ctx: &Context,
    api: &WoxApi,
    file: &VaultFile,
    all_files: &[VaultFile],
    multiple_vaults: bool,
) -> QueryResult {
    let vault_for_url = file.vault.clone();
    let rel_for_url = file.rel_path.clone();
    let mut open_action = api.action(ctx, "i18n:open_note", move |cb_ctx, cb_api, _| {
        let url = format!(
            "obsidian://open?vault={}&file={}",
            percent_encode(&vault_for_url),
            percent_encode(&rel_for_url)
        );
        cb_api.log(cb_ctx, LogLevel::Info, format!("Opening {url}"));
        let res = cb_api.open_url(cb_ctx, OpenUrlOption::new(url));
        if !res.success && !res.err_msg.is_empty() {
            cb_api.show_toast_msg(cb_ctx, ShowToastMsgOption::new(res.err_msg));
        }
    });
    open_action.is_default = true;
    open_action.icon = WoxImage::svg(OPEN_ICON_SVG);
    open_action
        .context_data
        .insert("path".to_string(), file.path.clone());

    let folder_path = file.parent_dir.clone();
    let mut folder_action = api.action(
        ctx,
        "i18n:open_containing_folder",
        move |cb_ctx, cb_api, _| {
            let res = cb_api.open_folder(cb_ctx, OpenFolderOption::new(&folder_path));
            if !res.success && !res.err_msg.is_empty() {
                cb_api.show_toast_msg(cb_ctx, ShowToastMsgOption::new(res.err_msg));
            }
        },
    );
    folder_action.icon = WoxImage::svg(OPEN_FOLDER_ICON_SVG);

    let copy_path = file.path.clone();
    let mut copy_action = api.action(ctx, "i18n:copy_file_path", move |cb_ctx, cb_api, _| {
        cb_api.copy(cb_ctx, CopyParams::text(&copy_path));
    });
    copy_action.icon = WoxImage::svg(COPY_ICON_SVG);

    let mut tails = Vec::new();
    if !file.parent_name.is_empty() && file.parent_name != file.vault {
        tails.push(QueryResultTail::text(&file.parent_name));
    }
    if multiple_vaults || tails.is_empty() {
        if !file.vault.is_empty() {
            tails.push(QueryResultTail::text(&file.vault));
        }
    }

    let restore_data = HashMap::from([("path".to_string(), file.path.clone())]);

    QueryResult::new(&file.name)
        .with_subtitle(format_mod_time(file.mod_time_unix))
        .with_icon(app_icon())
        .with_identity_key(format!("obsidian:{}", file.path))
        .with_restore(QueryResultRestore::new().with_data(restore_data))
        .with_preview(build_preview(ctx, api, file, all_files))
        .with_tails(tails)
        .with_actions(vec![open_action, folder_action, copy_action])
}

fn build_refresh_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
) -> QueryResult {
    let state_clone = Arc::clone(state);
    let mut action = api.action(ctx, "i18n:refresh_action", move |cb_ctx, cb_api, _| {
        auto_detect_and_index(cb_ctx, cb_api, &state_clone);
    });
    action.is_default = true;
    action.prevent_hide_after_action = true;
    action.icon = WoxImage::svg(EXECUTE_ICON_SVG);

    let restore_data = HashMap::from([("command".to_string(), "refresh".to_string())]);
    QueryResult::new("i18n:refresh_title")
        .with_subtitle("i18n:refresh_subtitle")
        .with_icon(app_icon())
        .with_identity_key("obsidian:command:refresh")
        .with_restore(
            QueryResultRestore::new()
                .with_data(restore_data)
                .with_exclude_from_homepage(true),
        )
        .with_actions(vec![action])
}

fn default_layout() -> QueryLayout {
    QueryLayout::default().preview_width_ratio(0.3)
}

impl WoxPlugin for ObsidianPlugin {
    fn init(&mut self, ctx: &Context, api: &WoxApi, params: InitParams) -> PluginResult<()> {
        self.state.lock().unwrap().platform = params.platform;
        reindex_vaults(ctx, api, &self.state);

        let state_for_setting = Arc::clone(&self.state);
        api.on_setting_changed(ctx, move |cb_ctx, cb_api, key, _value| {
            if key == "vaults" {
                reindex_vaults(cb_ctx, cb_api, &state_for_setting);
            }
        });

        Ok(())
    }

    fn restore_query_result(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        request: RestoreQueryResultRequest,
    ) -> PluginResult<Option<QueryResult>> {
        let is_refresh = request
            .data
            .get("command")
            .is_some_and(|c| c == "refresh")
            || request.identity_key == "obsidian:command:refresh";
        if is_refresh {
            return Ok(Some(build_refresh_result(ctx, api, &self.state)));
        }

        let path = request
            .data
            .get("path")
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| request.identity_key.strip_prefix("obsidian:"))
            .unwrap_or("");
        if path.is_empty() {
            return Ok(None);
        }

        let guard = self.state.lock().unwrap();
        let Some(file) = guard.files.iter().find(|f| f.path == path).cloned() else {
            return Ok(None);
        };
        let all_files = guard.files.clone();
        let multiple_vaults = guard.indexed_vaults.len() > 1;
        drop(guard);

        Ok(Some(build_file_result(
            ctx,
            api,
            &file,
            &all_files,
            multiple_vaults,
        )))
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        if query.command == "refresh" {
            return Ok(
                QueryResponse::from_results(vec![build_refresh_result(ctx, api, &self.state)])
                    .with_layout(default_layout()),
            );
        }

        let (has_vaults, all_files, multiple_vaults) = {
            let guard = self.state.lock().unwrap();
            (
                !guard.indexed_vaults.is_empty(),
                guard.files.clone(),
                guard.indexed_vaults.len() > 1,
            )
        };

        if !has_vaults {
            // Re-check once in case Settings changed outside on_setting_changed.
            reindex_vaults(ctx, api, &self.state);
            let guard = self.state.lock().unwrap();
            if guard.indexed_vaults.is_empty() {
                drop(guard);
                let state_clone = Arc::clone(&self.state);
                let mut detect_action = api.action(ctx, "i18n:setup_action", move |cb_ctx, cb_api, _| {
                    auto_detect_and_index(cb_ctx, cb_api, &state_clone);
                });
                detect_action.is_default = true;
                detect_action.prevent_hide_after_action = true;
                detect_action.icon = WoxImage::svg(EXECUTE_ICON_SVG);

                return Ok(QueryResponse::from_results(vec![
                    QueryResult::new("i18n:setup_title")
                        .with_subtitle("i18n:setup_subtitle")
                        .with_icon(app_icon())
                        .with_actions(vec![detect_action]),
                ])
                .with_layout(default_layout()));
            }
        }

        let (all_files, multiple_vaults) = {
            let guard = self.state.lock().unwrap();
            if !all_files.is_empty() {
                (all_files, multiple_vaults)
            } else {
                (guard.files.clone(), guard.indexed_vaults.len() > 1)
            }
        };

        let search = query.search.trim();
        let selected: Vec<&VaultFile> = if search.is_empty() {
            let mut md_files: Vec<&VaultFile> = all_files
                .iter()
                .filter(|f| f.name.to_ascii_lowercase().ends_with(".md"))
                .collect();
            md_files.sort_by(|a, b| b.mod_time_unix.cmp(&a.mod_time_unix));
            md_files.truncate(MAX_RECENT_RESULTS);
            md_files
        } else {
            let candidates: Vec<String> = all_files.iter().map(|f| f.name.clone()).collect();
            let mut opt = MatchStringsOption::default();
            opt.query = search.to_string();
            opt.candidates = candidates;
            let match_res = api.match_strings(ctx, opt);
            let mut scored: Vec<(i64, &VaultFile)> = all_files
                .iter()
                .zip(match_res.matches.into_iter())
                .filter(|(_, m)| m.matched)
                .map(|(f, m)| (m.score, f))
                .collect();
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.mod_time_unix.cmp(&a.1.mod_time_unix))
            });
            scored.truncate(MAX_SEARCH_RESULTS);
            scored.into_iter().map(|(_, f)| f).collect()
        };

        let results: Vec<QueryResult> = selected
            .into_iter()
            .map(|f| build_file_result(ctx, api, f, &all_files, multiple_vaults))
            .collect();

        Ok(QueryResponse::from_results(results).with_layout(default_layout()))
    }

    fn get_widget_snapshots(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: GetWidgetSnapshotsOption,
    ) -> PluginResult<GetWidgetSnapshotsResult> {
        widget::snapshots(&self.state, ctx, api, option)
    }

    fn run_widget_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        option: RunWidgetActionOption,
    ) -> PluginResult<RunWidgetActionResult> {
        widget::widget_action(&self.state, ctx, api, option)
    }
}

export_wox_plugin!(ObsidianPlugin);

#[cfg(test)]
mod tests {
    use super::*;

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
        let files = vec![VaultFile {
            path: "/vault/assets/diagram.png".to_string(),
            rel_path: "assets/diagram.png".to_string(),
            name: "diagram.png".to_string(),
            vault: "vault".to_string(),
            vault_path: "/vault".to_string(),
            parent_dir: "/vault/assets".to_string(),
            parent_name: "assets".to_string(),
            mod_time_unix: 100,
        }];
        let md = "---\ntitle: Ignored\ntags: design\nstatus: \"draft\"\n---\n\n![[diagram.png|Architecture]]\n\n![local](img/local.png)\n![web](https://example.com/a.png)\n";
        let preview = transform_markdown_preview(md, "/vault/notes", &files);
        assert_eq!(preview.preview_type, WoxPreviewType::Markdown);
        assert_eq!(preview.preview_tags.len(), 2);
        assert_eq!(preview.preview_tags[0].tooltip, "tags");
        assert_eq!(preview.preview_tags[0].label, "design");
        assert_eq!(preview.preview_tags[1].tooltip, "status");
        assert_eq!(preview.preview_tags[1].label, "draft");
        assert!(preview
            .preview_data
            .contains("![Architecture](/vault/assets/diagram.png)"));
        assert!(preview
            .preview_data
            .contains("![local](/vault/notes/img/local.png)"));
        assert!(preview
            .preview_data
            .contains("![web](https://example.com/a.png)"));
    }

    #[test]
    fn percent_encodes_obsidian_uri_components() {
        assert_eq!(percent_encode("My Vault"), "My%20Vault");
        assert_eq!(percent_encode("notes/hello world.md"), "notes%2Fhello%20world.md");
    }

    #[test]
    fn path_helpers_handle_unix_and_windows_paths() {
        assert_eq!(path_basename("/Users/demo/Vault/"), "Vault");
        assert_eq!(path_dirname("/Users/demo/Vault/sub/note.md"), "/Users/demo/Vault/sub");
        assert_eq!(
            relative_vault_path(r"C:\Users\demo\Vault", r"C:\Users\demo\Vault\sub\note.md"),
            "sub/note.md"
        );
        assert_eq!(
            join_path(r"C:\Users\demo\Vault\notes", "../img/pic.png"),
            r"C:\Users\demo\Vault\img\pic.png"
        );
    }
}
