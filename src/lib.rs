mod bridge;
mod frontmatter;
mod sidebar;
mod vault;
mod widget;
mod window;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wox_plugin::{
    export_wox_plugin, Context, CopyParams, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult,
    InitParams, LogLevel, MatchStringsOption, OpenFolderOption, OpenUrlOption, PluginResult, Query,
    QueryLayout, QueryRefinement, QueryRefinementOption, QueryResponse, QueryResult,
    QueryResultRestore, QueryType, RefreshQueryParam, RestoreQueryResultRequest,
    RunWidgetActionOption, RunWidgetActionResult, ShowToastMsgOption, WoxApi, WoxImage, WoxPlugin,
};

use crate::vault::{
    auto_detect_and_index, build_preview, create_markdown_file, current_unix_secs,
    ensure_vault_write_permission, format_relative_mod_time, is_image_ext, is_markdown_path,
    normalize_path_key, path_extension_lower, percent_encode, reindex_vaults,
    sanitize_filename_stem, strip_md_extension, time_bucket, toggle_favorite, NoteMetadata,
    ObsidianState, RelativeTimeLabels, TimeBucket, VaultFile,
};
use crate::window::{
    open_note_window, refresh_all_open_windows, toggle_windows, ObsidianWindows, OpenAction,
};

const OPEN_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M14 5h5v5M19 5l-9 9"/><path d="M13 7H6a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2v-7"/></svg>"#;
const EDIT_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M13.5 6.5l4 4M4 20h4l10.5-10.5a2.83 2.83 0 1 0-4-4L4 16v4z"/></svg>"#;
const OPEN_FOLDER_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"#;
const COPY_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/><path d="M16 12l-3 5"/></svg>"#;
const STAR_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 2.6 5.4 6 .9-4.3 4.2 1 5.9L12 16.8 6.7 19.4l1-5.9L3.4 9.3l6-.9z"/></svg>"#;
const UNSTAR_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 2.6 5.4 6 .9-4.3 4.2 1 5.9L12 16.8 6.7 19.4l1-5.9L3.4 9.3l6-.9z"/><path d="M5 5l14 14"/></svg>"#;
const LINK_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M9 15l6-6M10 7l1.8-1.8a5 5 0 0 1 7 7L17 14M14 17l-1.8 1.8a5 5 0 0 1-7-7L7 10"/></svg>"#;
const REFRESH_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M20 11a8 8 0 1 0-2.34 5.66M20 4v7h-7"/></svg>"#;
const ADD_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M5 12h14"/></svg>"#;
const TRASH_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/></svg>"#;
const EXECUTE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2 4.5 13.5h5.5L9 22l10-13h-6z"/></svg>"#;
const NOTE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="16" y1="13" x2="8" y2="13"/><line x1="16" y1="17" x2="8" y2="17"/><line x1="10" y1="9" x2="8" y2="9"/></svg>"#;
const FAVORITE_NOTE_ICON_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="#F5A623" stroke="#F5A623" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"##;
const IMAGE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="18" height="18" rx="2" ry="2"/><circle cx="8.5" cy="8.5" r="1.5"/><polyline points="21 15 16 10 5 21"/></svg>"#;
const FILE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/></svg>"#;
const NEW_NOTE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round"><path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8z"/><polyline points="14 2 14 8 20 8"/><line x1="12" y1="18" x2="12" y2="12"/><line x1="9" y1="15" x2="15" y2="15"/></svg>"#;

const MAX_RECENT_RESULTS: usize = 20;
const MAX_FOLDER_GROUP_RESULTS: usize = 30;
const MAX_SEARCH_RESULTS: usize = 25;

#[derive(Default)]
pub struct ObsidianPlugin {
    state: Arc<Mutex<ObsidianState>>,
    windows: Arc<Mutex<ObsidianWindows>>,
}

fn app_icon() -> WoxImage {
    WoxImage::relative_path("images/app.png")
}

fn default_layout() -> QueryLayout {
    QueryLayout::default().preview_width_ratio(0.4)
}

fn primary_hotkey(platform: &str, key: &str) -> String {
    let modifier = if platform == "darwin" { "cmd" } else { "ctrl" };
    format!("{modifier}+{key}")
}

fn refinement_hotkey(platform: &str, key: &str) -> String {
    let modifier = if platform == "darwin" { "cmd" } else { "ctrl" };
    format!("{modifier}+shift+{key}")
}

fn file_result_icon(file: &VaultFile, is_favorite: bool) -> WoxImage {
    if is_favorite {
        WoxImage::svg(FAVORITE_NOTE_ICON_SVG)
    } else if is_markdown_path(&file.path) {
        WoxImage::svg(NOTE_ICON_SVG)
    } else if is_image_ext(&path_extension_lower(&file.path)) {
        WoxImage::svg(IMAGE_ICON_SVG)
    } else {
        WoxImage::svg(FILE_ICON_SVG)
    }
}

fn display_file_title(file: &VaultFile) -> String {
    if is_markdown_path(&file.path) {
        let stripped = strip_md_extension(&file.name);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    file.name.clone()
}

fn file_rel_folder(file: &VaultFile) -> String {
    let normalized = file.rel_path.replace('\\', "/");
    match normalized.rfind('/') {
        Some(idx) => normalized[..idx].to_string(),
        None => String::new(),
    }
}

fn file_folder_label(file: &VaultFile, multiple_vaults: bool) -> String {
    if !file.parent_name.is_empty() && file.parent_name != file.vault {
        if multiple_vaults && !file.vault.is_empty() {
            format!("{} / {}", file.vault, file.parent_name)
        } else {
            file.parent_name.clone()
        }
    } else if !file.vault.is_empty() {
        file.vault.clone()
    } else {
        String::new()
    }
}

fn file_search_folder_str(file: &VaultFile, multiple_vaults: bool) -> String {
    let rel_folder = file_rel_folder(file);
    if multiple_vaults {
        if !rel_folder.is_empty() && !file.vault.is_empty() {
            format!("{} / {rel_folder}", file.vault)
        } else if !rel_folder.is_empty() {
            rel_folder
        } else {
            file.vault.clone()
        }
    } else {
        rel_folder
    }
}

fn build_file_subtitle(
    file: &VaultFile,
    multiple_vaults: bool,
    time_label: &str,
    omit_folder: bool,
) -> String {
    let location = if omit_folder {
        if multiple_vaults {
            file.vault.clone()
        } else {
            String::new()
        }
    } else {
        file_folder_label(file, multiple_vaults)
    };
    match (!location.is_empty(), !time_label.is_empty()) {
        (true, true) => format!("{location} · {time_label}"),
        (true, false) => location,
        (false, true) => time_label.to_string(),
        (false, false) => String::new(),
    }
}

fn collect_folder_entries(
    files: &[VaultFile],
    multiple_vaults: bool,
) -> Vec<(String, String, i64, i64)> {
    // key -> (short_label, disambiguated_rel_label, count, max_mod_time)
    let mut map: HashMap<String, (String, String, i64, i64)> = HashMap::new();
    for f in files {
        if !is_markdown_path(&f.path) {
            continue;
        }
        let key = normalize_path_key(&f.parent_dir);
        let short_label = file_folder_label(f, multiple_vaults);
        let rel_folder = file_rel_folder(f);
        let rel_label = if !rel_folder.is_empty() {
            if multiple_vaults && !f.vault.is_empty() {
                format!("{} / {rel_folder}", f.vault)
            } else {
                rel_folder
            }
        } else {
            f.vault.clone()
        };
        let entry = map
            .entry(key)
            .or_insert_with(|| (short_label, rel_label, 0, i64::MIN));
        entry.2 += 1;
        if f.mod_time_unix > entry.3 {
            entry.3 = f.mod_time_unix;
        }
    }

    let mut label_counts: HashMap<String, usize> = HashMap::new();
    for (short_label, _, _, _) in map.values() {
        *label_counts.entry(short_label.clone()).or_insert(0) += 1;
    }

    let mut entries: Vec<(String, String, i64, i64)> = map
        .into_iter()
        .map(|(key, (short_label, rel_label, count, max_mod))| {
            let label = if label_counts.get(&short_label).copied().unwrap_or(0) > 1
                && !rel_label.is_empty()
            {
                rel_label
            } else {
                short_label
            };
            (key, label, count, max_mod)
        })
        .collect();

    entries.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
            .then_with(|| a.1.cmp(&b.1))
    });
    entries
}

fn collect_tag_entries(
    files: &[VaultFile],
    metadata: &HashMap<String, NoteMetadata>,
) -> Vec<(String, i64)> {
    // lower_tag -> (display_tag, distinct_file_count)
    let mut map: HashMap<String, (String, i64)> = HashMap::new();
    for f in files {
        if !is_markdown_path(&f.path) {
            continue;
        }
        let Some(meta) = metadata.get(&f.path) else {
            continue;
        };
        let mut seen_in_file = std::collections::HashSet::new();
        for tag in &meta.tags {
            let lower = tag.to_ascii_lowercase();
            if !seen_in_file.insert(lower.clone()) {
                continue;
            }
            let entry = map.entry(lower).or_insert_with(|| (tag.clone(), 0));
            entry.1 += 1;
        }
    }
    let mut entries: Vec<(String, i64)> = map.into_values().collect();
    entries.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.to_ascii_lowercase().cmp(&b.0.to_ascii_lowercase()))
            .then_with(|| a.0.cmp(&b.0))
    });
    entries
}

fn file_has_tag(
    metadata: &HashMap<String, NoteMetadata>,
    file_path: &str,
    active_tag: Option<&str>,
) -> bool {
    let Some(tag) = active_tag else {
        return true;
    };
    let Some(meta) = metadata.get(file_path) else {
        return false;
    };
    meta.tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
}

fn create_and_open_note(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    windows: &Arc<Mutex<ObsidianWindows>>,
    vault_path: &str,
    target_dir: &str,
    raw_name: &str,
    initial_content: &str,
) {
    match ensure_vault_write_permission(ctx, api, state, vault_path) {
        Ok(true) => {}
        Ok(false) => {
            let msg = api.get_translation(ctx, "i18n:write_permission_denied");
            api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
            return;
        }
        Err(err) => {
            api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
            return;
        }
    }
    match create_markdown_file(
        ctx,
        api,
        state,
        vault_path,
        target_dir,
        raw_name,
        initial_content,
    ) {
        Ok(file) => {
            if let Err(err) = open_note_window(windows, state, ctx, api, file, OpenAction::None) {
                api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
            } else {
                refresh_all_open_windows(windows, state, ctx, api, None);
            }
        }
        Err(err) => {
            api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
        }
    }
}

fn build_file_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    windows: &Arc<Mutex<ObsidianWindows>>,
    file: &VaultFile,
    all_files: &[VaultFile],
    multiple_vaults: bool,
    is_favorite: bool,
    default_open_obsidian: bool,
    platform: &str,
    now_unix: i64,
    time_labels: &RelativeTimeLabels,
    omit_folder_in_subtitle: bool,
) -> QueryResult {
    let is_md = is_markdown_path(&file.path);

    let vault_for_url = file.vault.clone();
    let rel_for_url = file.rel_path.clone();
    let mut open_obsidian_action = api.action(ctx, "i18n:open_note", move |cb_ctx, cb_api, _| {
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
    open_obsidian_action.icon = WoxImage::svg(OPEN_ICON_SVG);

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

    let actions = if is_md {
        let file_for_editor = file.clone();
        let state_for_editor = Arc::clone(state);
        let windows_for_editor = Arc::clone(windows);
        let mut open_editor_action =
            api.action(ctx, "i18n:open_in_editor", move |cb_ctx, cb_api, _| {
                if let Err(err) = open_note_window(
                    &windows_for_editor,
                    &state_for_editor,
                    cb_ctx,
                    cb_api,
                    file_for_editor.clone(),
                    OpenAction::None,
                ) {
                    cb_api.show_toast_msg(cb_ctx, ShowToastMsgOption::new(err));
                }
            });
        open_editor_action.icon = WoxImage::svg(EDIT_ICON_SVG);

        let alt_hotkey = primary_hotkey(platform, "enter");
        if default_open_obsidian {
            open_obsidian_action.is_default = true;
            open_obsidian_action
                .context_data
                .insert("path".to_string(), file.path.clone());
            open_editor_action.hotkey = alt_hotkey;
        } else {
            open_editor_action.is_default = true;
            open_editor_action
                .context_data
                .insert("path".to_string(), file.path.clone());
            open_obsidian_action.hotkey = alt_hotkey;
        }

        let path_for_fav = file.path.clone();
        let state_for_fav = Arc::clone(state);
        let windows_for_fav = Arc::clone(windows);
        let mut fav_action = api.action(
            ctx,
            if is_favorite {
                "i18n:remove_favorite"
            } else {
                "i18n:add_favorite"
            },
            move |cb_ctx, cb_api, _| {
                toggle_favorite(cb_ctx, cb_api, &state_for_fav, &path_for_fav);
                refresh_all_open_windows(&windows_for_fav, &state_for_fav, cb_ctx, cb_api, None);
                let mut refresh = RefreshQueryParam::default();
                refresh.preserve_selected_index = true;
                cb_api.refresh_query(cb_ctx, refresh);
            },
        );
        fav_action.prevent_hide_after_action = true;
        fav_action.icon = WoxImage::svg(if is_favorite {
            UNSTAR_ICON_SVG
        } else {
            STAR_ICON_SVG
        });

        let vault_for_link = file.vault.clone();
        let rel_for_link = file.rel_path.clone();
        let mut copy_link_action =
            api.action(ctx, "i18n:copy_obsidian_link", move |cb_ctx, cb_api, _| {
                let url = format!(
                    "obsidian://open?vault={}&file={}",
                    percent_encode(&vault_for_link),
                    percent_encode(&rel_for_link)
                );
                cb_api.copy(cb_ctx, CopyParams::text(url));
            });
        copy_link_action.icon = WoxImage::svg(LINK_ICON_SVG);

        let file_for_del = file.clone();
        let state_for_del = Arc::clone(state);
        let windows_for_del = Arc::clone(windows);
        let mut del_action = api.action(ctx, "i18n:delete_note", move |cb_ctx, cb_api, _| {
            if let Err(err) = open_note_window(
                &windows_for_del,
                &state_for_del,
                cb_ctx,
                cb_api,
                file_for_del.clone(),
                OpenAction::Delete,
            ) {
                cb_api.show_toast_msg(cb_ctx, ShowToastMsgOption::new(err));
            }
        });
        del_action.icon = WoxImage::svg(TRASH_ICON_SVG);

        if default_open_obsidian {
            vec![
                open_obsidian_action,
                open_editor_action,
                fav_action,
                folder_action,
                copy_action,
                copy_link_action,
                del_action,
            ]
        } else {
            vec![
                open_editor_action,
                open_obsidian_action,
                fav_action,
                folder_action,
                copy_action,
                copy_link_action,
                del_action,
            ]
        }
    } else {
        open_obsidian_action.is_default = true;
        open_obsidian_action
            .context_data
            .insert("path".to_string(), file.path.clone());
        vec![open_obsidian_action, folder_action, copy_action]
    };

    let title = display_file_title(file);
    let time_label = format_relative_mod_time(file.mod_time_unix, now_unix, time_labels);
    let subtitle = build_file_subtitle(file, multiple_vaults, &time_label, omit_folder_in_subtitle);
    let icon = file_result_icon(file, is_favorite);
    let restore_data = HashMap::from([("path".to_string(), file.path.clone())]);

    QueryResult::new(title)
        .with_subtitle(subtitle)
        .with_icon(icon)
        .with_identity_key(format!("obsidian:{}", file.path))
        .with_restore(QueryResultRestore::new().with_data(restore_data))
        .with_preview(build_preview(ctx, api, file, all_files))
        .with_actions(actions)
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
    action.icon = WoxImage::svg(REFRESH_ICON_SVG);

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

fn build_new_note_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    windows: &Arc<Mutex<ObsidianWindows>>,
    location_label: &str,
    vault_path: &str,
    target_dir: &str,
    note_title: &str,
) -> QueryResult {
    let vp = vault_path.to_string();
    let td = target_dir.to_string();
    let raw_name = note_title.to_string();
    let initial = if raw_name.is_empty() {
        String::new()
    } else {
        format!("# {raw_name}\n\n")
    };
    let state_clone = Arc::clone(state);
    let windows_clone = Arc::clone(windows);
    let mut action = api.action(ctx, "i18n:new_note_action", move |cb_ctx, cb_api, _| {
        create_and_open_note(
            cb_ctx,
            cb_api,
            &state_clone,
            &windows_clone,
            &vp,
            &td,
            &raw_name,
            &initial,
        );
    });
    action.is_default = true;
    action.icon = WoxImage::svg(ADD_ICON_SVG);

    let title = if note_title.is_empty() {
        api.get_translation(ctx, "i18n:new_note_title")
    } else {
        api.get_translation(ctx, "i18n:new_note_named")
            .replace("%s", note_title)
    };
    let subtitle = api
        .get_translation(ctx, "i18n:new_note_subtitle")
        .replace("%s", location_label);

    let restore_data = HashMap::from([("command".to_string(), "new".to_string())]);
    QueryResult::new(title)
        .with_subtitle(subtitle)
        .with_icon(WoxImage::svg(NEW_NOTE_ICON_SVG))
        .with_identity_key("obsidian:command:new")
        .with_restore(
            QueryResultRestore::new()
                .with_data(restore_data)
                .with_exclude_from_homepage(true),
        )
        .with_actions(vec![action])
}

fn build_setup_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
) -> QueryResult {
    let state_clone = Arc::clone(state);
    let mut detect_action = api.action(ctx, "i18n:setup_action", move |cb_ctx, cb_api, _| {
        auto_detect_and_index(cb_ctx, cb_api, &state_clone);
    });
    detect_action.is_default = true;
    detect_action.prevent_hide_after_action = true;
    detect_action.icon = WoxImage::svg(EXECUTE_ICON_SVG);

    QueryResult::new("i18n:setup_title")
        .with_subtitle("i18n:setup_subtitle")
        .with_icon(app_icon())
        .with_actions(vec![detect_action])
}

impl WoxPlugin for ObsidianPlugin {
    fn init(&mut self, ctx: &Context, api: &WoxApi, params: InitParams) -> PluginResult<()> {
        self.state.lock().unwrap().platform = params.platform.clone();
        self.windows.lock().unwrap().set_platform(params.platform);
        reindex_vaults(ctx, api, &self.state);

        let state_for_setting = Arc::clone(&self.state);
        api.on_setting_changed(ctx, move |cb_ctx, cb_api, key, _value| {
            if key == "vaults" {
                reindex_vaults(cb_ctx, cb_api, &state_for_setting);
            }
        });

        let state_for_link = Arc::clone(&self.state);
        let windows_for_link = Arc::clone(&self.windows);
        api.on_deep_link(
            ctx,
            Box::new(move |cb_ctx, cb_api, args| {
                let action = args.get("action").map(|s| s.as_str()).unwrap_or("");
                if (action.is_empty() || action == "toggle")
                    && toggle_windows(&windows_for_link, cb_ctx, cb_api).unwrap_or(false)
                {
                    return;
                }
                if state_for_link.lock().unwrap().vaults.is_empty() {
                    reindex_vaults(cb_ctx, cb_api, &state_for_link);
                }
                if action == "new" {
                    let first_vault = state_for_link.lock().unwrap().vaults.first().cloned();
                    if let Some(v) = first_vault {
                        create_and_open_note(
                            cb_ctx,
                            cb_api,
                            &state_for_link,
                            &windows_for_link,
                            &v.path,
                            &v.path,
                            "",
                            "",
                        );
                    }
                    return;
                }
                let target_path = if action == "open" {
                    args.get("path").cloned().unwrap_or_default()
                } else {
                    cb_api.get_setting(cb_ctx, "lastOpenedPath")
                };
                let target_file = {
                    let guard = state_for_link.lock().unwrap();
                    guard
                        .files
                        .iter()
                        .find(|f| f.path == target_path && is_markdown_path(&f.path))
                        .cloned()
                        .or_else(|| {
                            guard
                                .files
                                .iter()
                                .filter(|f| is_markdown_path(&f.path))
                                .max_by_key(|f| f.mod_time_unix)
                                .cloned()
                        })
                };
                if let Some(file) = target_file {
                    let _ = open_note_window(
                        &windows_for_link,
                        &state_for_link,
                        cb_ctx,
                        cb_api,
                        file,
                        OpenAction::None,
                    );
                }
            }),
        );

        Ok(())
    }

    fn restore_query_result(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        request: RestoreQueryResultRequest,
    ) -> PluginResult<Option<QueryResult>> {
        let cmd = request.data.get("command").map(String::as_str);
        if cmd == Some("refresh") || request.identity_key == "obsidian:command:refresh" {
            return Ok(Some(build_refresh_result(ctx, api, &self.state)));
        }
        if cmd == Some("new") || request.identity_key == "obsidian:command:new" {
            let first_vault = self.state.lock().unwrap().vaults.first().cloned();
            return Ok(first_vault.map(|v| {
                build_new_note_result(
                    ctx,
                    api,
                    &self.state,
                    &self.windows,
                    &v.name,
                    &v.path,
                    &v.path,
                    "",
                )
            }));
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

        let (platform, file, all_files, multiple_vaults, is_fav) = {
            let guard = self.state.lock().unwrap();
            let Some(file) = guard.files.iter().find(|f| f.path == path).cloned() else {
                return Ok(None);
            };
            let is_fav = guard.favorites.contains(&file.path);
            (
                guard.platform.clone(),
                file,
                guard.files.clone(),
                guard.vaults.len() > 1,
                is_fav,
            )
        };
        let default_open_obsidian = api.get_setting(ctx, "defaultOpenMode") == "obsidian";
        let now_unix = current_unix_secs();
        let time_labels = RelativeTimeLabels::load(ctx, api);

        Ok(Some(build_file_result(
            ctx,
            api,
            &self.state,
            &self.windows,
            &file,
            &all_files,
            multiple_vaults,
            is_fav,
            default_open_obsidian,
            &platform,
            now_unix,
            &time_labels,
            false,
        )))
    }

    fn query(&mut self, ctx: &Context, api: &WoxApi, query: Query) -> PluginResult<QueryResponse> {
        if query.query_type == QueryType::Selection {
            if query.selection.selection_type != "text" {
                return Ok(QueryResponse::from_results(vec![]));
            }
            let text = query.selection.text.trim().to_string();
            if text.is_empty() {
                return Ok(QueryResponse::from_results(vec![]));
            }
            if self.state.lock().unwrap().vaults.is_empty() {
                reindex_vaults(ctx, api, &self.state);
            }
            let Some(first_vault) = self.state.lock().unwrap().vaults.first().cloned() else {
                return Ok(QueryResponse::from_results(vec![]));
            };
            let first_line = text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("Clipped Note")
                .trim_start_matches('#')
                .trim();
            let raw_name = sanitize_filename_stem(first_line);
            let vp = first_vault.path.clone();
            let state_clone = Arc::clone(&self.state);
            let windows_clone = Arc::clone(&self.windows);
            let mut act = api.action(ctx, "i18n:save_selection_action", move |cb_ctx, cb_api, _| {
                create_and_open_note(
                    cb_ctx,
                    cb_api,
                    &state_clone,
                    &windows_clone,
                    &vp,
                    &vp,
                    &raw_name,
                    &text,
                );
            });
            act.is_default = true;
            act.icon = WoxImage::svg(EDIT_ICON_SVG);

            let subtitle = api
                .get_translation(ctx, "i18n:save_selection_subtitle")
                .replace("%s", &first_vault.name);
            return Ok(QueryResponse::from_results(vec![
                QueryResult::new("i18n:save_selection_title")
                    .with_subtitle(subtitle)
                    .with_icon(app_icon())
                    .with_actions(vec![act]),
            ]));
        }

        if query.command == "refresh" {
            return Ok(
                QueryResponse::from_results(vec![build_refresh_result(ctx, api, &self.state)])
                    .with_layout(default_layout()),
            );
        }

        let has_vaults = !self.state.lock().unwrap().vaults.is_empty();
        if !has_vaults {
            reindex_vaults(ctx, api, &self.state);
            if self.state.lock().unwrap().vaults.is_empty() {
                return Ok(
                    QueryResponse::from_results(vec![build_setup_result(ctx, api, &self.state)])
                        .with_layout(default_layout()),
                );
            }
        }

        if query.command == "new" {
            let first_vault = self.state.lock().unwrap().vaults.first().cloned().unwrap();
            let note_title = sanitize_filename_stem(query.search.trim());
            return Ok(QueryResponse::from_results(vec![build_new_note_result(
                ctx,
                api,
                &self.state,
                &self.windows,
                &first_vault.name,
                &first_vault.path,
                &first_vault.path,
                &note_title,
            )])
            .with_layout(default_layout()));
        }

        let (platform, all_files, first_vault, multiple_vaults, favorites, metadata) = {
            let guard = self.state.lock().unwrap();
            (
                guard.platform.clone(),
                guard.files.clone(),
                guard.vaults.first().cloned(),
                guard.vaults.len() > 1,
                guard.favorites.clone(),
                guard.metadata.clone(),
            )
        };
        let default_open_obsidian = api.get_setting(ctx, "defaultOpenMode") == "obsidian";
        let now_unix = current_unix_secs();
        let time_labels = RelativeTimeLabels::load(ctx, api);

        let folder_entries = collect_folder_entries(&all_files, multiple_vaults);
        let folder_label_map: HashMap<String, String> = folder_entries
            .iter()
            .map(|(key, label, _, _)| (key.clone(), label.clone()))
            .collect();
        let tag_entries = collect_tag_entries(&all_files, &metadata);
        let valid_fav_count = all_files
            .iter()
            .filter(|f| is_markdown_path(&f.path) && favorites.contains(&f.path))
            .count() as i64;

        let mut refinements = Vec::new();
        if folder_entries.len() >= 2 {
            let folder_title = api.get_translation(ctx, "i18n:refinement_folder");
            let folder_all_title = api.get_translation(ctx, "i18n:refinement_folder_all");
            let mut folder_options = Vec::with_capacity(folder_entries.len() + 1);
            folder_options.push(QueryRefinementOption::new("all", folder_all_title));
            folder_options.extend(folder_entries.iter().map(|(key, label, count, _)| {
                QueryRefinementOption::new(key.clone(), label.clone()).with_count(*count)
            }));
            refinements.push(
                QueryRefinement::single_select("folder", folder_title, folder_options)
                    .with_default_value(vec!["all".to_string()])
                    .with_hotkey(refinement_hotkey(&platform, "t")),
            );
        }
        if !tag_entries.is_empty() {
            let tag_title = api.get_translation(ctx, "i18n:refinement_tag");
            let tag_all_title = api.get_translation(ctx, "i18n:refinement_tag_all");
            let mut tag_options = Vec::with_capacity(tag_entries.len() + 1);
            tag_options.push(QueryRefinementOption::new("all", tag_all_title));
            tag_options.extend(tag_entries.iter().map(|(tag, count)| {
                QueryRefinementOption::new(tag.to_ascii_lowercase(), format!("#{tag}"))
                    .with_count(*count)
            }));
            refinements.push(
                QueryRefinement::single_select("tag", tag_title, tag_options)
                    .with_default_value(vec!["all".to_string()])
                    .with_hotkey(refinement_hotkey(&platform, "k")),
            );
        }
        let group_title = api.get_translation(ctx, "i18n:refinement_group");
        let group_time_title = api.get_translation(ctx, "i18n:refinement_group_time");
        let group_folder_title = api.get_translation(ctx, "i18n:refinement_group_folder");
        refinements.push(
            QueryRefinement::single_select(
                "group",
                group_title,
                vec![
                    QueryRefinementOption::new("time", group_time_title),
                    QueryRefinementOption::new("folder", group_folder_title),
                ],
            )
            .with_default_value(vec!["time".to_string()])
            .with_hotkey(refinement_hotkey(&platform, "g"))
            .with_persist(true),
        );
        if valid_fav_count > 0 {
            let fav_title = api.get_translation(ctx, "i18n:refinement_favorites");
            refinements.push(
                QueryRefinement::toggle(
                    "favorites",
                    "",
                    vec![QueryRefinementOption::new("only", fav_title).with_count(valid_fav_count)],
                )
                .with_hotkey(refinement_hotkey(&platform, "s")),
            );
        }

        let active_folder = query
            .refinements
            .get("folder")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "all");
        let active_tag = query
            .refinements
            .get("tag")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "all");
        let group_by_folder = query
            .refinements
            .get("group")
            .map(|s| s.trim() == "folder")
            .unwrap_or(false);
        let favorites_only = query
            .refinements
            .get("favorites")
            .map(|s| matches!(s.trim(), "true" | "1" | "only" | "favorites"))
            .unwrap_or(false);

        let search = query.search.trim();
        let results: Vec<QueryResult> = if search.is_empty() {
            let md_files: Vec<&VaultFile> = all_files
                .iter()
                .filter(|f| is_markdown_path(&f.path))
                .filter(|f| match active_folder {
                    Some(folder) => normalize_path_key(&f.parent_dir) == folder,
                    None => true,
                })
                .filter(|f| file_has_tag(&metadata, &f.path, active_tag))
                .filter(|f| !favorites_only || favorites.contains(&f.path))
                .collect();

            if group_by_folder {
                let mut sorted_md = md_files;
                sorted_md.sort_by(|a, b| b.mod_time_unix.cmp(&a.mod_time_unix));
                sorted_md.truncate(MAX_FOLDER_GROUP_RESULTS);

                let mut folder_max_mod: HashMap<String, i64> = HashMap::new();
                for f in &sorted_md {
                    let key = normalize_path_key(&f.parent_dir);
                    let entry = folder_max_mod.entry(key).or_insert(i64::MIN);
                    if f.mod_time_unix > *entry {
                        *entry = f.mod_time_unix;
                    }
                }
                let mut ordered_folders: Vec<(String, String, i64)> = folder_max_mod
                    .into_iter()
                    .map(|(key, max_mod)| {
                        let label = folder_label_map
                            .get(&key)
                            .cloned()
                            .unwrap_or_else(|| key.clone());
                        (key, label, max_mod)
                    })
                    .collect();
                ordered_folders.sort_by(|a, b| {
                    b.2.cmp(&a.2)
                        .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
                        .then_with(|| a.1.cmp(&b.1))
                });
                let folder_score_map: HashMap<String, (String, i64)> = ordered_folders
                    .into_iter()
                    .enumerate()
                    .map(|(rank, (key, label, _))| (key, (label, 900 - rank as i64)))
                    .collect();

                let mut rows = Vec::with_capacity(sorted_md.len());
                for f in sorted_md {
                    let key = normalize_path_key(&f.parent_dir);
                    let (label, score) = folder_score_map
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| (file_folder_label(f, multiple_vaults), 100));
                    let row = build_file_result(
                        ctx,
                        api,
                        &self.state,
                        &self.windows,
                        f,
                        &all_files,
                        multiple_vaults,
                        favorites.contains(&f.path),
                        default_open_obsidian,
                        &platform,
                        now_unix,
                        &time_labels,
                        true,
                    )
                    .with_group(label, score);
                    rows.push(row);
                }
                rows
            } else {
                let mut fav_files: Vec<&VaultFile> = md_files
                    .iter()
                    .copied()
                    .filter(|f| favorites.contains(&f.path))
                    .collect();
                fav_files.sort_by(|a, b| b.mod_time_unix.cmp(&a.mod_time_unix));

                let mut other_files: Vec<&VaultFile> = md_files
                    .into_iter()
                    .filter(|f| !favorites.contains(&f.path))
                    .collect();
                other_files.sort_by(|a, b| b.mod_time_unix.cmp(&a.mod_time_unix));
                other_files.truncate(MAX_RECENT_RESULTS);

                let mut rows = Vec::with_capacity(fav_files.len() + other_files.len());
                for f in fav_files {
                    let row = build_file_result(
                        ctx,
                        api,
                        &self.state,
                        &self.windows,
                        f,
                        &all_files,
                        multiple_vaults,
                        true,
                        default_open_obsidian,
                        &platform,
                        now_unix,
                        &time_labels,
                        false,
                    )
                    .with_group("i18n:group_favorites", 1000);
                    rows.push(row);
                }
                for f in other_files {
                    let (group_key, group_score) = match time_bucket(f.mod_time_unix, now_unix) {
                        Some(TimeBucket::Today) => ("i18n:group_today", 800),
                        Some(TimeBucket::Past7Days) => ("i18n:group_this_week", 600),
                        Some(TimeBucket::Past30Days) => ("i18n:group_this_month", 400),
                        Some(TimeBucket::Earlier) => ("i18n:group_earlier", 200),
                        None => ("i18n:group_recent", 500),
                    };
                    let row = build_file_result(
                        ctx,
                        api,
                        &self.state,
                        &self.windows,
                        f,
                        &all_files,
                        multiple_vaults,
                        false,
                        default_open_obsidian,
                        &platform,
                        now_unix,
                        &time_labels,
                        false,
                    )
                    .with_group(group_key, group_score);
                    rows.push(row);
                }
                rows
            }
        } else {
            let scoped_files: Vec<&VaultFile> = all_files
                .iter()
                .filter(|f| match active_folder {
                    Some(folder) => normalize_path_key(&f.parent_dir) == folder,
                    None => true,
                })
                .filter(|f| file_has_tag(&metadata, &f.path, active_tag))
                .filter(|f| !favorites_only || favorites.contains(&f.path))
                .collect();

            let is_pure_tag_search = search.starts_with('#');
            let mut title_hits: Vec<(i64, &VaultFile)> = Vec::new();
            let mut meta_hits: Vec<(i64, &VaultFile)> = Vec::new();
            let mut folder_hits: Vec<(i64, &VaultFile)> = Vec::new();

            if is_pure_tag_search {
                let tag_query = search.trim_start_matches('#').trim();
                let tagged_files: Vec<(&VaultFile, String)> = scoped_files
                    .into_iter()
                    .filter_map(|f| {
                        let meta = metadata.get(&f.path)?;
                        if meta.tags.is_empty() {
                            return None;
                        }
                        Some((f, meta.tags.join(" ")))
                    })
                    .collect();
                if tag_query.is_empty() {
                    for (f, _) in tagged_files {
                        title_hits.push((100, f));
                    }
                } else if !tagged_files.is_empty() {
                    let mut tag_opt = MatchStringsOption::default();
                    tag_opt.query = tag_query.to_string();
                    tag_opt.candidates = tagged_files.iter().map(|(_, s)| s.clone()).collect();
                    let tag_res = api.match_strings(ctx, tag_opt);
                    for ((f, _), m) in tagged_files.into_iter().zip(tag_res.matches.into_iter()) {
                        if m.matched {
                            title_hits.push((m.score, f));
                        }
                    }
                }
            } else {
                let title_candidates: Vec<String> =
                    scoped_files.iter().map(|f| display_file_title(f)).collect();
                let mut title_opt = MatchStringsOption::default();
                title_opt.query = search.to_string();
                title_opt.candidates = title_candidates;
                let title_res = api.match_strings(ctx, title_opt);

                let mut unmatched_for_meta: Vec<(&VaultFile, String)> = Vec::new();
                let mut unmatched_for_folder: Vec<(&VaultFile, String)> = Vec::new();
                for (f, m) in scoped_files.into_iter().zip(title_res.matches.into_iter()) {
                    if m.matched {
                        title_hits.push((m.score, f));
                    } else if let Some(meta) = metadata.get(&f.path) {
                        if !meta.aliases.is_empty() || !meta.tags.is_empty() {
                            let mut parts = Vec::new();
                            parts.extend(meta.aliases.iter().cloned());
                            parts.extend(meta.tags.iter().cloned());
                            unmatched_for_meta.push((f, parts.join(" ")));
                        } else {
                            let folder_str = file_search_folder_str(f, multiple_vaults);
                            if !folder_str.is_empty() {
                                unmatched_for_folder.push((f, folder_str));
                            }
                        }
                    } else {
                        let folder_str = file_search_folder_str(f, multiple_vaults);
                        if !folder_str.is_empty() {
                            unmatched_for_folder.push((f, folder_str));
                        }
                    }
                }

                if !unmatched_for_meta.is_empty() {
                    let mut meta_opt = MatchStringsOption::default();
                    meta_opt.query = search.to_string();
                    meta_opt.candidates = unmatched_for_meta
                        .iter()
                        .map(|(_, s)| s.clone())
                        .collect();
                    let meta_res = api.match_strings(ctx, meta_opt);
                    for ((f, _), m) in unmatched_for_meta
                        .into_iter()
                        .zip(meta_res.matches.into_iter())
                    {
                        if m.matched {
                            meta_hits.push((m.score, f));
                        } else {
                            let folder_str = file_search_folder_str(f, multiple_vaults);
                            if !folder_str.is_empty() {
                                unmatched_for_folder.push((f, folder_str));
                            }
                        }
                    }
                }

                if !unmatched_for_folder.is_empty() {
                    let mut folder_opt = MatchStringsOption::default();
                    folder_opt.query = search.to_string();
                    folder_opt.candidates = unmatched_for_folder
                        .iter()
                        .map(|(_, s)| s.clone())
                        .collect();
                    let folder_res = api.match_strings(ctx, folder_opt);
                    for ((f, _), m) in unmatched_for_folder
                        .into_iter()
                        .zip(folder_res.matches.into_iter())
                    {
                        if m.matched {
                            folder_hits.push((m.score, f));
                        }
                    }
                }
            }

            title_hits.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.mod_time_unix.cmp(&a.1.mod_time_unix))
            });
            meta_hits.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.mod_time_unix.cmp(&a.1.mod_time_unix))
            });
            folder_hits.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.mod_time_unix.cmp(&a.1.mod_time_unix))
            });

            title_hits.truncate(MAX_SEARCH_RESULTS);
            let rem_after_title = MAX_SEARCH_RESULTS.saturating_sub(title_hits.len());
            meta_hits.truncate(rem_after_title);
            let remaining = rem_after_title.saturating_sub(meta_hits.len());
            folder_hits.truncate(remaining);

            let sanitized = sanitize_filename_stem(search);
            let has_exact_title = title_hits.iter().any(|(_, f)| {
                let t = display_file_title(f);
                t.eq_ignore_ascii_case(search) || t.eq_ignore_ascii_case(&sanitized)
            });

            let quick_create = if !is_pure_tag_search
                && !sanitized.is_empty()
                && !has_exact_title
                && !favorites_only
            {
                let target = active_folder
                    .and_then(|folder| {
                        let matching_file = all_files
                            .iter()
                            .find(|f| normalize_path_key(&f.parent_dir) == folder);
                        if let Some(f) = matching_file {
                            let label = folder_label_map
                                .get(folder)
                                .cloned()
                                .unwrap_or_else(|| file_folder_label(f, multiple_vaults));
                            Some((label, f.vault_path.clone(), f.parent_dir.clone()))
                        } else {
                            let guard = self.state.lock().unwrap();
                            guard
                                .dirs
                                .iter()
                                .find(|d| normalize_path_key(&d.path) == folder)
                                .map(|d| (d.name.clone(), d.vault_path.clone(), d.path.clone()))
                        }
                    })
                    .or_else(|| {
                        first_vault
                            .as_ref()
                            .map(|v| (v.name.clone(), v.path.clone(), v.path.clone()))
                    });
                target.map(|(location_label, vault_path, target_dir)| {
                    build_new_note_result(
                        ctx,
                        api,
                        &self.state,
                        &self.windows,
                        &location_label,
                        &vault_path,
                        &target_dir,
                        &sanitized,
                    )
                })
            } else {
                None
            };

            let show_groups = !meta_hits.is_empty() || !folder_hits.is_empty() || quick_create.is_some();
            let mut rows = Vec::with_capacity(
                title_hits.len()
                    + meta_hits.len()
                    + folder_hits.len()
                    + usize::from(quick_create.is_some()),
            );
            for (score, f) in title_hits {
                let mut row = build_file_result(
                    ctx,
                    api,
                    &self.state,
                    &self.windows,
                    f,
                    &all_files,
                    multiple_vaults,
                    favorites.contains(&f.path),
                    default_open_obsidian,
                    &platform,
                    now_unix,
                    &time_labels,
                    false,
                )
                .with_score(score);
                if show_groups {
                    row = row.with_group("i18n:group_notes", 800);
                }
                rows.push(row);
            }
            for (score, f) in meta_hits {
                let row = build_file_result(
                    ctx,
                    api,
                    &self.state,
                    &self.windows,
                    f,
                    &all_files,
                    multiple_vaults,
                    favorites.contains(&f.path),
                    default_open_obsidian,
                    &platform,
                    now_unix,
                    &time_labels,
                    false,
                )
                .with_score(score)
                .with_group("i18n:group_tag_matches", 650);
                rows.push(row);
            }
            for (score, f) in folder_hits {
                let row = build_file_result(
                    ctx,
                    api,
                    &self.state,
                    &self.windows,
                    f,
                    &all_files,
                    multiple_vaults,
                    favorites.contains(&f.path),
                    default_open_obsidian,
                    &platform,
                    now_unix,
                    &time_labels,
                    false,
                )
                .with_score(score)
                .with_group("i18n:group_folder_matches", 500);
                rows.push(row);
            }
            if let Some(create_row) = quick_create {
                rows.push(create_row.with_group("i18n:group_actions", 100));
            }
            rows
        };

        Ok(QueryResponse::from_results(results)
            .with_layout(default_layout())
            .with_refinements(refinements))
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
        widget::widget_action(&self.windows, &self.state, ctx, api, option)
    }
}

export_wox_plugin!(ObsidianPlugin);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{path_basename, path_dirname};

    fn make_file(vault: &str, rel_path: &str, mod_time_unix: i64) -> VaultFile {
        let vault_path = format!("/vaults/{vault}");
        let full = format!("{vault_path}/{rel_path}");
        let parent_dir = path_dirname(&full);
        VaultFile {
            path: full,
            rel_path: rel_path.to_string(),
            name: path_basename(rel_path),
            vault: vault.to_string(),
            vault_path,
            parent_dir: parent_dir.clone(),
            parent_name: path_basename(&parent_dir),
            mod_time_unix,
        }
    }

    #[test]
    fn formats_display_title_subtitle_and_search_folder() {
        let md = make_file("Notes", "技术/Wox 2.0.md", 1_700_000_000);
        let root_md = make_file("Notes", "Index.md", 1_700_000_000);
        let pdf = make_file("Notes", "docs/Manual.pdf", 1_700_000_000);

        assert_eq!(display_file_title(&md), "Wox 2.0");
        assert_eq!(display_file_title(&root_md), "Index");
        assert_eq!(display_file_title(&pdf), "Manual.pdf");

        assert_eq!(build_file_subtitle(&md, false, "2d ago", false), "技术 · 2d ago");
        assert_eq!(build_file_subtitle(&md, false, "2d ago", true), "2d ago");
        assert_eq!(
            build_file_subtitle(&md, true, "2d ago", false),
            "Notes / 技术 · 2d ago"
        );
        assert_eq!(
            build_file_subtitle(&md, true, "2d ago", true),
            "Notes · 2d ago"
        );
        assert_eq!(
            build_file_subtitle(&root_md, false, "Just now", false),
            "Notes · Just now"
        );
        assert_eq!(build_file_subtitle(&md, false, "", false), "技术");

        assert_eq!(file_search_folder_str(&md, false), "技术");
        assert_eq!(file_search_folder_str(&md, true), "Notes / 技术");
        assert_eq!(file_search_folder_str(&root_md, false), "");
        assert_eq!(file_search_folder_str(&root_md, true), "Notes");
    }

    #[test]
    fn collect_folder_entries_disambiguates_duplicate_names_and_ignores_non_md() {
        let files = vec![
            make_file("Notes", "Work/Archive/a.md", 100),
            make_file("Notes", "Work/Archive/b.md", 200),
            make_file("Notes", "Life/Archive/c.md", 150),
            make_file("Notes", "Tech/wox.md", 300),
            make_file("Notes", "Tech/cover.png", 500),
        ];
        let entries = collect_folder_entries(&files, false);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].1, "Work/Archive");
        assert_eq!(entries[0].2, 2);
        assert_eq!(entries[0].3, 200);

        let labels: std::collections::HashSet<&str> = entries.iter().map(|e| e.1.as_str()).collect();
        assert!(labels.contains("Work/Archive"));
        assert!(labels.contains("Life/Archive"));
        assert!(labels.contains("Tech"));
    }

    #[test]
    fn formats_platform_refinement_hotkeys() {
        assert_eq!(primary_hotkey("darwin", "enter"), "cmd+enter");
        assert_eq!(primary_hotkey("windows", "enter"), "ctrl+enter");
        assert_eq!(primary_hotkey("linux", "enter"), "ctrl+enter");
        assert_eq!(refinement_hotkey("darwin", "g"), "cmd+shift+g");
        assert_eq!(refinement_hotkey("windows", "g"), "ctrl+shift+g");
        assert_eq!(refinement_hotkey("linux", "t"), "ctrl+shift+t");
    }

    #[test]
    fn collect_tag_entries_counts_distinct_files_and_sorts() {
        let a = make_file("Notes", "a.md", 100);
        let b = make_file("Notes", "b.md", 200);
        let img = make_file("Notes", "c.png", 300);
        let mut meta = HashMap::new();
        meta.insert(
            a.path.clone(),
            NoteMetadata {
                mod_time_unix: 100,
                tags: vec!["Rust".into(), "rust".into(), "Wox".into()],
                aliases: vec!["Alpha".into()],
            },
        );
        meta.insert(
            b.path.clone(),
            NoteMetadata {
                mod_time_unix: 200,
                tags: vec!["rust".into()],
                aliases: vec![],
            },
        );
        meta.insert(
            img.path.clone(),
            NoteMetadata {
                mod_time_unix: 300,
                tags: vec!["ignored".into()],
                aliases: vec![],
            },
        );

        let entries = collect_tag_entries(&[a, b, img], &meta);
        assert_eq!(entries, vec![("Rust".into(), 2), ("Wox".into(), 1)]);
        assert!(file_has_tag(&meta, "/vaults/Notes/a.md", Some("rust")));
        assert!(!file_has_tag(&meta, "/vaults/Notes/b.md", Some("wox")));
    }
}
