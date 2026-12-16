mod bridge;
mod sidebar;
mod vault;
mod widget;
mod window;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wox_plugin::{
    export_wox_plugin, Context, CopyParams, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult,
    InitParams, LogLevel, MatchStringsOption, OpenFolderOption, OpenUrlOption, PluginResult, Query,
    QueryLayout, QueryResponse, QueryResult, QueryResultRestore, QueryResultTail, QueryType,
    RefreshQueryParam, RestoreQueryResultRequest, RunWidgetActionOption, RunWidgetActionResult,
    ShowToastMsgOption, WoxApi, WoxImage, WoxPlugin,
};

use crate::vault::{
    auto_detect_and_index, build_preview, create_markdown_file, ensure_vault_write_permission,
    format_mod_time, is_markdown_path, percent_encode, reindex_vaults, sanitize_filename_stem,
    toggle_favorite, ObsidianState, VaultFile,
};
use crate::window::{
    open_note_window, refresh_all_open_windows, toggle_windows, ObsidianWindows, OpenAction,
};

const OPEN_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 5h5v5M19 5l-9 9"/><path d="M13 7H6a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2v-7"/></svg>"#;
const EDIT_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>"#;
const OPEN_FOLDER_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/></svg>"#;
const COPY_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg>"#;
const STAR_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/></svg>"#;
const TRASH_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 6h18"/><path d="M8 6V4h8v2"/><path d="M19 6l-1 14H6L5 6"/></svg>"#;
const EXECUTE_ICON_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="var(--wox-theme-icon-color)" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M13 2 4.5 13.5h5.5L9 22l10-13h-6z"/></svg>"#;

const MAX_RECENT_RESULTS: usize = 12;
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
    QueryLayout::default().preview_width_ratio(0.3)
}

fn create_and_open_note(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    windows: &Arc<Mutex<ObsidianWindows>>,
    vault_path: &str,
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
        vault_path,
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

        if default_open_obsidian {
            open_obsidian_action.is_default = true;
            open_obsidian_action
                .context_data
                .insert("path".to_string(), file.path.clone());
        } else {
            open_editor_action.is_default = true;
            open_editor_action
                .context_data
                .insert("path".to_string(), file.path.clone());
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
        fav_action.icon = WoxImage::svg(STAR_ICON_SVG);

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
        copy_link_action.icon = WoxImage::svg(COPY_ICON_SVG);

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

fn build_new_note_result(
    ctx: &Context,
    api: &WoxApi,
    state: &Arc<Mutex<ObsidianState>>,
    windows: &Arc<Mutex<ObsidianWindows>>,
    vault_name: &str,
    vault_path: &str,
    note_title: &str,
) -> QueryResult {
    let vp = vault_path.to_string();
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
            &raw_name,
            &initial,
        );
    });
    action.is_default = true;
    action.icon = WoxImage::svg(EDIT_ICON_SVG);

    let title = if note_title.is_empty() {
        api.get_translation(ctx, "i18n:new_note_title")
    } else {
        api.get_translation(ctx, "i18n:new_note_named")
            .replace("%s", note_title)
    };
    let subtitle = api
        .get_translation(ctx, "i18n:new_note_subtitle")
        .replace("%s", vault_name);

    let restore_data = HashMap::from([("command".to_string(), "new".to_string())]);
    QueryResult::new(title)
        .with_subtitle(subtitle)
        .with_icon(app_icon())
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
                build_new_note_result(ctx, api, &self.state, &self.windows, &v.name, &v.path, "")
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

        let (file, all_files, multiple_vaults, is_fav) = {
            let guard = self.state.lock().unwrap();
            let Some(file) = guard.files.iter().find(|f| f.path == path).cloned() else {
                return Ok(None);
            };
            let is_fav = guard.favorites.contains(&file.path);
            (
                file,
                guard.files.clone(),
                guard.vaults.len() > 1,
                is_fav,
            )
        };
        let default_open_obsidian = api.get_setting(ctx, "defaultOpenMode") == "obsidian";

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
                &note_title,
            )])
            .with_layout(default_layout()));
        }

        let (all_files, multiple_vaults, favorites) = {
            let guard = self.state.lock().unwrap();
            (
                guard.files.clone(),
                guard.vaults.len() > 1,
                guard.favorites.clone(),
            )
        };
        let default_open_obsidian = api.get_setting(ctx, "defaultOpenMode") == "obsidian";

        let search = query.search.trim();
        let results: Vec<QueryResult> = if search.is_empty() {
            let mut fav_files: Vec<&VaultFile> = all_files
                .iter()
                .filter(|f| is_markdown_path(&f.path) && favorites.contains(&f.path))
                .collect();
            fav_files.sort_by(|a, b| b.mod_time_unix.cmp(&a.mod_time_unix));

            let mut recent_files: Vec<&VaultFile> = all_files
                .iter()
                .filter(|f| is_markdown_path(&f.path) && !favorites.contains(&f.path))
                .collect();
            recent_files.sort_by(|a, b| b.mod_time_unix.cmp(&a.mod_time_unix));
            recent_files.truncate(MAX_RECENT_RESULTS);

            let mut rows = Vec::new();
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
                )
                .with_group("i18n:group_favorites", 100);
                rows.push(row);
            }
            for f in recent_files {
                let mut row = build_file_result(
                    ctx,
                    api,
                    &self.state,
                    &self.windows,
                    f,
                    &all_files,
                    multiple_vaults,
                    false,
                    default_open_obsidian,
                );
                if !favorites.is_empty() {
                    row = row.with_group("i18n:group_recent", 50);
                }
                rows.push(row);
            }
            rows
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
            scored
                .into_iter()
                .map(|(_, f)| {
                    build_file_result(
                        ctx,
                        api,
                        &self.state,
                        &self.windows,
                        f,
                        &all_files,
                        multiple_vaults,
                        favorites.contains(&f.path),
                        default_open_obsidian,
                    )
                })
                .collect()
        };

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
        widget::widget_action(&self.windows, &self.state, ctx, api, option)
    }
}

export_wox_plugin!(ObsidianPlugin);
