use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wox_plugin::{
    callback::WindowEventHandler, Context, CopyParams, CreateWindowOption, LogLevel,
    MatchStringsOption, OpenFolderOption, OpenUrlOption, SetSettingEdit, SetSettingsOption,
    ShowToastMsgOption, WindowAnchor, WindowBounds, WindowCloseOption, WindowContent,
    WindowContentCommandOption, WindowContentUpdateOption, WindowEvent, WindowEventType,
    WindowHideOption, WindowOptions, WindowPresentation, WindowSaveFileOption,
    WindowSetOptionsOption, WindowShowOption, WoxApi,
};

use crate::bridge::{
    bridge_to_rich_markdown, find_backlinks, percent_decode, unbridge_from_editor, EmbedMap,
};
use crate::sidebar::build_sidebar_rows;
use crate::vault::{
    create_folder, create_markdown_file, delete_entry, ensure_md_filename,
    ensure_vault_write_permission, is_markdown_path, is_path_within_dir, join_path,
    move_or_rename_note, path_basename, path_dirname, percent_encode, read_markdown_file,
    refresh_vault_write_flags, resolve_wikilink, sanitize_filename_stem, save_markdown_file,
    split_front_matter, strip_md_extension, toggle_favorite, ObsidianState, SaveOutcome,
    VaultFile,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Md,
    Txt,
}

impl ExportFormat {
    pub fn ext(self) -> &'static str {
        match self {
            Self::Md => "md",
            Self::Txt => "txt",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "md" => Some(Self::Md),
            "txt" => Some(Self::Txt),
            _ => None,
        }
    }
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAction {
    None,
    Browse,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    None,
    Browse,
}

impl Panel {
    fn is_some(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum InlineInputMode {
    NewNote { vault_path: String, dir_path: String },
    NewFolder { vault_path: String, parent_dir: String },
    RenameNote { file_path: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeleteKind {
    Note,
    Folder,
}

#[derive(Debug, Clone)]
struct DeletionPrompt {
    kind: DeleteKind,
    path: String,
    name: String,
    token: u64,
}

#[derive(Debug, Clone)]
struct TreeRowMeta {
    key: String,
    parent_key: String,
    expanded: Option<bool>,
}

#[derive(Debug, Default)]
struct PathTokens {
    path_to_token: HashMap<String, String>,
    token_to_path: HashMap<String, String>,
    next_token: u64,
}

impl PathTokens {
    fn token_for(&mut self, path: &str) -> String {
        if let Some(tok) = self.path_to_token.get(path) {
            return tok.clone();
        }
        self.next_token += 1;
        let tok = format!("p{}", self.next_token);
        self.path_to_token.insert(path.to_string(), tok.clone());
        self.token_to_path.insert(tok.clone(), path.to_string());
        tok
    }

    fn resolve(&self, token: &str) -> Option<String> {
        self.token_to_path.get(token).cloned()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClosedEditorSnapshot {
    key: String,
    #[serde(default)]
    markdown: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClosedEventData {
    bounds: Option<WindowBounds>,
    restore_bounds: Option<WindowBounds>,
    editors: Option<Vec<ClosedEditorSnapshot>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct WoxViewEventData {
    handler: String,
    #[serde(default)]
    args: Vec<Value>,
    key: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct Node {
    #[serde(rename = "type")]
    node_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    props: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<Node>>,
}

fn handler_ref(name: &str) -> Value {
    json!({ "$handler": name })
}

fn btn_node(label: &str, id: &str) -> Node {
    Node {
        node_type: "button",
        key: Some(id.to_string()),
        props: Some(json!({
            "label": label,
            "variant": "text",
            "onPress": handler_ref(id),
        })),
        children: None,
    }
}

fn field_node(id: &str, placeholder: &str, on_submit: &str, value: &str) -> Node {
    Node {
        node_type: "text-field",
        key: Some(id.to_string()),
        props: Some(json!({
            "value": value,
            "placeholder": placeholder,
            "onChange": handler_ref(id),
            "onSubmit": handler_ref(on_submit),
        })),
        children: None,
    }
}

fn menu_action(label: &str, id: &str, icon: &str, icon_color: Option<&str>) -> Value {
    let mut obj = json!({
        "label": label,
        "icon": icon,
        "onPress": handler_ref(id),
    });
    if let Some(c) = icon_color {
        obj["iconColor"] = json!(c);
    }
    obj
}

fn nav_icon_button(label: &str, icon: &str, key: &str, size: u32, disabled: bool) -> Node {
    let mut node = icon_button(label, icon, key, size);
    if let Some(props) = node.props.as_mut().and_then(|v| v.as_object_mut()) {
        props.insert("disabled".to_string(), json!(disabled));
    }
    node
}

fn icon_button(label: &str, icon: &str, key: &str, size: u32) -> Node {
    Node {
        node_type: "icon-button",
        key: Some(key.to_string()),
        props: Some(json!({
            "label": label,
            "tooltip": label,
            "icon": icon,
            "iconColorMode": "tint",
            "onPress": handler_ref(key),
            "style": {
                "width": size,
                "height": size,
                "color": "$textSecondary",
            },
        })),
        children: None,
    }
}

fn glyph_node(icon: &str, size: u32) -> Node {
    glyph_node_colored(icon, size, "$textSecondary")
}

fn glyph_node_colored(icon: &str, size: u32, color: &str) -> Node {
    Node {
        node_type: "image",
        key: None,
        props: Some(json!({
            "icon": icon,
            "iconColorMode": "tint",
            "style": {
                "width": size,
                "height": size,
                "color": color,
            },
        })),
        children: None,
    }
}

fn text_node(value: &str) -> Node {
    text_node_colored(value, None)
}

fn text_node_colored(value: &str, color: Option<&str>) -> Node {
    let mut style = json!({
        "fontSize": 13,
        "maxLines": 1,
    });
    if let Some(c) = color {
        style["color"] = json!(c);
    }
    Node {
        node_type: "text",
        key: None,
        props: Some(json!({
            "text": value,
            "style": style,
        })),
        children: None,
    }
}

pub struct ObsidianWindows {
    open_windows: HashMap<String, EditorWindow>,
    platform: String,
}

impl Default for ObsidianWindows {
    fn default() -> Self {
        Self::new(String::new())
    }
}

impl ObsidianWindows {
    pub fn new(platform: String) -> Self {
        Self {
            open_windows: HashMap::new(),
            platform,
        }
    }

    pub fn set_platform(&mut self, platform: String) {
        self.platform = platform;
    }
}

fn make_event_handler(
    windows: Arc<Mutex<ObsidianWindows>>,
    state: Arc<Mutex<ObsidianState>>,
) -> WindowEventHandler {
    Box::new(move |ctx, api, event| {
        handle_window_event(&windows, &state, ctx, api, event);
    })
}

pub fn toggle_windows(
    windows: &Arc<Mutex<ObsidianWindows>>,
    ctx: &Context,
    api: &WoxApi,
) -> Result<bool, String> {
    let mut guard = windows.lock().unwrap();
    if guard.open_windows.is_empty() {
        return Ok(false);
    }
    let any_visible = guard.open_windows.values().any(|w| w.visible);
    if any_visible {
        for w in guard.open_windows.values_mut() {
            if w.visible {
                w.hide(ctx, api)?;
            }
        }
    } else {
        let active_path = api.get_setting(ctx, "lastOpenedPath");
        let keys: Vec<String> = guard.open_windows.keys().cloned().collect();
        for k in &keys {
            if k != &active_path {
                if let Some(w) = guard.open_windows.get_mut(k) {
                    w.show_simple(ctx, api)?;
                }
            }
        }
        if let Some(w) = guard.open_windows.get_mut(&active_path) {
            w.show_simple(ctx, api)?;
        }
    }
    Ok(true)
}

pub fn focus_existing_window(
    windows: &Arc<Mutex<ObsidianWindows>>,
    ctx: &Context,
    api: &WoxApi,
    file_path: &str,
) -> Result<bool, String> {
    let mut guard = windows.lock().unwrap();
    let Some(w) = guard.open_windows.get_mut(file_path) else {
        return Ok(false);
    };
    w.show_simple(ctx, api)?;
    Ok(true)
}

pub fn open_note_window(
    windows: &Arc<Mutex<ObsidianWindows>>,
    state: &Arc<Mutex<ObsidianState>>,
    ctx: &Context,
    api: &WoxApi,
    file: VaultFile,
    action: OpenAction,
) -> Result<(), String> {
    let platform = {
        let guard = windows.lock().unwrap();
        if !guard.platform.is_empty() {
            guard.platform.clone()
        } else {
            state.lock().unwrap().platform.clone()
        }
    };

    let existing = {
        let mut guard = windows.lock().unwrap();
        guard.open_windows.remove(&file.path)
    };

    if let Some(mut win) = existing {
        let res = win.show_with_action(ctx, api, state, &platform, action);
        if !win.closed {
            windows
                .lock()
                .unwrap()
                .open_windows
                .insert(win.file.path.clone(), win);
        }
        return res;
    }

    let mut win = EditorWindow::new(file);
    let handler = make_event_handler(Arc::clone(windows), Arc::clone(state));
    let res = win.create(ctx, api, state, &platform, action, handler);
    if res.is_ok() && !win.closed {
        windows
            .lock()
            .unwrap()
            .open_windows
            .insert(win.file.path.clone(), win);
    }
    res
}

fn handle_window_event(
    windows: &Arc<Mutex<ObsidianWindows>>,
    state: &Arc<Mutex<ObsidianState>>,
    ctx: &Context,
    api: &WoxApi,
    event: WindowEvent,
) {
    let (platform, existing) = {
        let mut guard = windows.lock().unwrap();
        let target_key = guard
            .open_windows
            .iter()
            .find(|(_, w)| w.window_id == event.window_id)
            .map(|(k, _)| k.clone());
        let win = target_key.and_then(|k| guard.open_windows.remove(&k));
        let plat = if !guard.platform.is_empty() {
            guard.platform.clone()
        } else {
            state.lock().unwrap().platform.clone()
        };
        (plat, win)
    };

    let Some(mut win) = existing else {
        return;
    };

    let err_prefix = win.label("editor_save_error").to_string();
    let res = win.handle_event(ctx, api, windows, state, &platform, event);
    let final_key = win.file.path.clone();
    if !win.closed {
        windows
            .lock()
            .unwrap()
            .open_windows
            .insert(final_key, win);
    }
    if let Err(err) = res {
        let msg = format!("{err_prefix}: {err}");
        api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
    }
}

pub fn refresh_all_open_windows(
    windows: &Arc<Mutex<ObsidianWindows>>,
    state: &Arc<Mutex<ObsidianState>>,
    ctx: &Context,
    api: &WoxApi,
    exclude_window_id: Option<&str>,
) {
    let (platform, keys) = {
        let guard = windows.lock().unwrap();
        let plat = guard.platform.clone();
        let keys: Vec<String> = guard
            .open_windows
            .iter()
            .filter(|(_, w)| exclude_window_id.is_none_or(|ex| w.window_id != ex))
            .map(|(k, _)| k.clone())
            .collect();
        (plat, keys)
    };

    for key in keys {
        let win = {
            let mut guard = windows.lock().unwrap();
            guard.open_windows.remove(&key)
        };
        let Some(mut win) = win else {
            continue;
        };
        let still_exists = {
            let s_guard = state.lock().unwrap();
            s_guard.files.iter().any(|f| f.path == win.file.path)
        };
        if !still_exists {
            let _ = api.window_close(ctx, &win.window_id, WindowCloseOption {});
            win.closed = true;
            continue;
        }
        win.sync_writable_from_state(state);
        let _ = win.render(ctx, api, state, &platform);
        if !win.closed {
            windows
                .lock()
                .unwrap()
                .open_windows
                .insert(win.file.path.clone(), win);
        }
    }
}

struct EditorWindow {
    window_id: String,
    file: VaultFile,
    writable: bool,
    frontmatter: String,
    content: String,
    saved_content: String,
    version: String,
    truncated: bool,
    dirty: bool,
    conflict_message: Option<String>,
    panel: Panel,
    inline_input: Option<InlineInputMode>,
    inline_text: String,
    deletion: Option<DeletionPrompt>,
    deletion_sequence: u64,
    sequence: u64,
    minimum_width: f64,
    pinned: bool,
    sidebar_open: bool,
    format_visible: bool,
    source_mode: bool,
    zoom: f64,
    revision: u64,
    mounted_revision: u64,
    editor_key: String,
    mounted_editor_key: String,
    search: String,
    search_index: usize,
    search_ids: Vec<String>,
    search_navigating: bool,
    shown: usize,
    selected_dir: String,
    expanded: HashMap<String, bool>,
    tree_rows: Vec<TreeRowMeta>,
    sidebar_offset: f64,
    visible: bool,
    closed: bool,
    embed_map: EmbedMap,
    backlinks: Vec<VaultFile>,
    active_trigger_id: Option<String>,
    active_trigger_query: String,
    completions: Vec<Value>,
    nav_back: Vec<String>,
    nav_forward: Vec<String>,
    tokens: PathTokens,
    labels: HashMap<String, String>,
}

impl EditorWindow {
    fn new(file: VaultFile) -> Self {
        let mut tokens = PathTokens::default();
        let editor_key = format!("ed/{}", tokens.token_for(&file.path));
        let selected_dir = file.parent_dir.clone();
        Self {
            window_id: String::new(),
            file,
            writable: false,
            frontmatter: String::new(),
            content: String::new(),
            saved_content: String::new(),
            version: String::new(),
            truncated: false,
            dirty: false,
            conflict_message: None,
            panel: Panel::None,
            inline_input: None,
            inline_text: String::new(),
            deletion: None,
            deletion_sequence: 0,
            sequence: 0,
            minimum_width: 0.0,
            pinned: false,
            sidebar_open: true,
            format_visible: true,
            source_mode: false,
            zoom: 1.0,
            revision: 0,
            mounted_revision: u64::MAX,
            editor_key,
            mounted_editor_key: String::new(),
            search: String::new(),
            search_index: 0,
            search_ids: Vec::new(),
            search_navigating: false,
            shown: 80,
            selected_dir,
            expanded: HashMap::new(),
            tree_rows: Vec::new(),
            sidebar_offset: 0.0,
            visible: false,
            closed: false,
            embed_map: HashMap::new(),
            backlinks: Vec::new(),
            active_trigger_id: None,
            active_trigger_query: String::new(),
            completions: Vec::new(),
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            tokens,
            labels: HashMap::new(),
        }
    }

    fn can_edit(&self) -> bool {
        self.writable && !self.truncated
    }

    fn label<'a>(&'a self, key: &'a str) -> &'a str {
        self.labels.get(key).map(|s| s.as_str()).unwrap_or(key)
    }

    fn sync_writable_from_state(&mut self, state: &Arc<Mutex<ObsidianState>>) {
        let guard = state.lock().unwrap();
        self.writable = guard
            .vaults
            .iter()
            .find(|v| v.path == self.file.vault_path)
            .is_some_and(|v| v.writable);
    }

    fn load_from_disk(&mut self, ctx: &Context, api: &WoxApi) -> Result<(), String> {
        let loaded = read_markdown_file(ctx, api, &self.file.path)?;
        let (fm, body) = split_front_matter(&loaded.content);
        self.frontmatter = fm.to_string();
        self.content = body.to_string();
        self.saved_content = body.to_string();
        self.version = loaded.version;
        self.truncated = loaded.truncated;
        self.dirty = false;
        self.conflict_message = None;
        self.file.mod_time_unix = loaded.mod_time_unix;
        Ok(())
    }

    fn full_markdown(&self) -> String {
        format!("{}{}", self.frontmatter, self.content)
    }

    fn refresh_backlinks(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
    ) {
        let all_files = state.lock().unwrap().files.clone();
        self.backlinks = find_backlinks(ctx, api, &self.file, &all_files);
    }

    fn editor_display_value(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
    ) -> String {
        if self.source_mode {
            return self.content.clone();
        }
        let all_files = state.lock().unwrap().files.clone();
        self.embed_map.clear();
        bridge_to_rich_markdown(
            ctx,
            api,
            &self.content,
            &self.file,
            &all_files,
            &mut self.embed_map,
        )
    }

    fn clear_completion_state(&mut self) {
        self.active_trigger_id = None;
        self.active_trigger_query.clear();
        self.completions.clear();
    }

    fn hide(&mut self, ctx: &Context, api: &WoxApi) -> Result<(), String> {
        if !self.window_id.is_empty() {
            let res = api.window_hide(ctx, &self.window_id, WindowHideOption {});
            if !res.success {
                return Err(res.err_msg);
            }
        }
        self.visible = false;
        Ok(())
    }

    fn show_simple(&mut self, ctx: &Context, api: &WoxApi) -> Result<(), String> {
        if !self.window_id.is_empty() {
            let res = api.window_show(ctx, &self.window_id, WindowShowOption { activate: true });
            if !res.success {
                return Err(res.err_msg);
            }
        }
        self.visible = true;
        Ok(())
    }

    fn request_deletion(&mut self, kind: DeleteKind, path: String, name: String) {
        self.deletion_sequence += 1;
        self.deletion = Some(DeletionPrompt {
            kind,
            path,
            name,
            token: self.deletion_sequence,
        });
    }

    fn expand_ancestors(&mut self, file: &VaultFile) {
        if !file.vault_path.is_empty() {
            self.expanded.insert(file.vault_path.clone(), true);
        }
        let mut cur = file.parent_dir.clone();
        while !cur.is_empty() && cur != file.vault_path && is_path_within_dir(&file.vault_path, &cur)
        {
            self.expanded.insert(cur.clone(), true);
            let parent = path_dirname(&cur);
            if parent == cur {
                break;
            }
            cur = parent;
        }
    }

    fn create(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        action: OpenAction,
        on_event: WindowEventHandler,
    ) -> Result<(), String> {
        let keys = [
            "plugin_name",
            "editor_readonly_suffix",
            "editor_conflict_suffix",
            "editor_readonly_banner",
            "editor_enable_editing",
            "editor_truncated_banner",
            "editor_conflict_banner",
            "editor_reload_disk",
            "editor_overwrite",
            "editor_save_error",
            "editor_browse",
            "editor_topmost",
            "editor_unpin",
            "editor_toggle_toolbar",
            "editor_new_note",
            "editor_new_folder",
            "editor_new_subfolder",
            "editor_new_note_here",
            "editor_rename_note",
            "editor_toggle_groups",
            "editor_menu",
            "editor_view_markdown",
            "editor_view_rich",
            "editor_export_markdown",
            "editor_export_text",
            "editor_export_title",
            "editor_search_hint",
            "editor_all_notes",
            "editor_backlinks",
            "editor_nav_back",
            "editor_nav_forward",
            "editor_create_linked_note",
            "editor_more",
            "editor_close",
            "editor_new_note_placeholder",
            "editor_new_folder_placeholder",
            "editor_rename_placeholder",
            "editor_delete_folder",
            "add_favorite",
            "remove_favorite",
            "open_note",
            "open_containing_folder",
            "copy_file_path",
            "copy_obsidian_link",
            "delete_note",
            "confirm_trash_note_title",
            "confirm_trash_note_message",
            "confirm_trash_folder_title",
            "confirm_trash_folder_message",
            "confirm_cancel",
            "confirm_trash_action",
            "write_permission_denied",
        ];
        for k in keys {
            let val = api.get_translation(ctx, k);
            self.labels
                .insert(k.to_string(), if val.is_empty() { k.to_string() } else { val });
        }

        refresh_vault_write_flags(ctx, api, state);
        self.sync_writable_from_state(state);
        self.load_from_disk(ctx, api)?;
        self.refresh_backlinks(ctx, api, state);

        self.panel = match action {
            OpenAction::Browse => Panel::Browse,
            _ => Panel::None,
        };
        if action == OpenAction::Delete {
            self.request_deletion(
                DeleteKind::Note,
                self.file.path.clone(),
                strip_md_extension(&self.file.name).to_string(),
            );
        }

        self.sidebar_offset = api
            .get_setting(ctx, "sidebar.scroll")
            .parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        self.sidebar_open = api.get_setting(ctx, "sidebar.open") != "0";
        if self.panel == Panel::None && self.sidebar_open {
            self.panel = Panel::Browse;
        }
        let exp_raw = api.get_setting(ctx, "sidebar.expanded");
        if !exp_raw.is_empty() {
            if let Ok(map) = serde_json::from_str::<HashMap<String, bool>>(&exp_raw) {
                self.expanded = map;
            }
        }
        self.expand_ancestors(&self.file.clone());

        self.zoom = parse_zoom(&api.get_setting(ctx, "editor.zoom"));
        self.pinned = api.get_setting(ctx, "windowPinned") == "1";
        let view_mode = api.get_setting(ctx, "defaultViewMode");
        self.source_mode = view_mode == "source";

        let bounds_raw = api.get_setting(ctx, "windowBounds");
        let parsed_bounds: Option<WindowBounds> = if bounds_raw.is_empty() {
            None
        } else {
            serde_json::from_str(&bounds_raw).ok()
        };
        let valid_bounds = parsed_bounds.filter(|b| {
            b.x.is_finite()
                && b.y.is_finite()
                && b.width.is_finite()
                && b.height.is_finite()
                && b.width > 0.0
                && b.width <= 16384.0
                && b.height > 0.0
                && b.height <= 16384.0
        });
        let maximized = api.get_setting(ctx, "windowMaximized") == "1";
        let minimum_width = if self.panel.is_some() { 716.0 } else { 460.0 };
        self.minimum_width = minimum_width;
        let initial_width = valid_bounds
            .as_ref()
            .map(|b| b.width)
            .unwrap_or(920.0)
            .min(1800.0)
            .max(minimum_width);
        let initial_height = valid_bounds
            .as_ref()
            .map(|b| b.height)
            .unwrap_or(620.0)
            .max(320.0);

        let content_json = self.build_content(ctx, api, state, platform, true)?;
        let win_title = self.window_title();
        let created = api.create_window(
            ctx,
            CreateWindowOption {
                content: WindowContent::wox_view(content_json),
                window: WindowOptions {
                    maximized,
                    bounds: valid_bounds,
                    title: win_title,
                    min_width: Some(minimum_width),
                    min_height: Some(320.0),
                    width: Some(initial_width),
                    height: Some(initial_height),
                    topmost: Some(self.pinned),
                    presentation: Some(WindowPresentation::Window),
                    anchor: Some(WindowAnchor::Center),
                    offset_y: Some(0.0),
                    movable: Some(true),
                    focusable: Some(true),
                    resizable: Some(true),
                    closable: Some(true),
                    ..Default::default()
                },
            },
            on_event,
        );
        if !created.success || created.window_id.is_empty() {
            return Err(if created.err_msg.is_empty() {
                "Cannot create Obsidian editor window".to_string()
            } else {
                created.err_msg
            });
        }
        self.mounted_editor_key = self.editor_key.clone();
        self.mounted_revision = self.revision;
        self.window_id = created.window_id;

        let shown = api.window_show(ctx, &self.window_id, WindowShowOption { activate: true });
        if !shown.success {
            let _ = api.window_close(ctx, &self.window_id, WindowCloseOption {});
            return Err(shown.err_msg);
        }
        self.visible = true;
        let _ = api.set_settings(
            ctx,
            SetSettingsOption::new(vec![
                SetSettingEdit::upsert("lastOpenedPath", &self.file.path).is_local(true)
            ]),
        );
        Ok(())
    }

    fn show_with_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        action: OpenAction,
    ) -> Result<(), String> {
        refresh_vault_write_flags(ctx, api, state);
        self.sync_writable_from_state(state);
        match action {
            OpenAction::Delete => {
                self.request_deletion(
                    DeleteKind::Note,
                    self.file.path.clone(),
                    strip_md_extension(&self.file.name).to_string(),
                );
                self.render(ctx, api, state, platform)?;
            }
            OpenAction::Browse => {
                self.panel = Panel::Browse;
                self.deletion = None;
                self.render(ctx, api, state, platform)?;
            }
            OpenAction::None => {
                self.render(ctx, api, state, platform)?;
            }
        }
        self.show_simple(ctx, api)
    }

    fn window_title(&self) -> String {
        let base = strip_md_extension(&self.file.name);
        if self.conflict_message.is_some() {
            format!("{base} · {}", self.label("editor_conflict_suffix"))
        } else if !self.can_edit() {
            format!("{base} · {}", self.label("editor_readonly_suffix"))
        } else {
            base.to_string()
        }
    }

    fn build_content(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        include_value: bool,
    ) -> Result<String, String> {
        let shortcut = if platform == "darwin" { "Cmd" } else { "Ctrl" };
        let is_favorite = {
            let guard = state.lock().unwrap();
            guard.favorites.contains(&self.file.path)
        };

        let source_label = format!(
            "{} ({}+E)",
            if self.source_mode {
                self.label("editor_view_rich")
            } else {
                self.label("editor_view_markdown")
            },
            shortcut
        );
        let source_icon = if self.source_mode {
            "control.article"
        } else {
            "control.code"
        };

        let current_file_tok = self.tokens.token_for(&self.file.path);
        let current_vault_tok = self.tokens.token_for(&self.file.vault_path);

        let mut menu_items = vec![menu_action(&source_label, "source", source_icon, None)];
        if !self.writable && !self.truncated {
            menu_items.push(menu_action(
                self.label("editor_enable_editing"),
                "enableWrite",
                "control.edit",
                None,
            ));
        }
        menu_items.push(menu_action(
            if is_favorite {
                self.label("remove_favorite")
            } else {
                self.label("add_favorite")
            },
            &format!("fav/{current_file_tok}"),
            if is_favorite {
                "action.unstar"
            } else {
                "action.star"
            },
            None,
        ));
        menu_items.push(menu_action(
            self.label("editor_rename_note"),
            &format!("renameNote/{current_file_tok}"),
            "control.edit",
            None,
        ));
        menu_items.push(menu_action(
            self.label("open_note"),
            "openObsidian",
            "control.link",
            None,
        ));
        menu_items.push(menu_action(
            self.label("open_containing_folder"),
            "openFolder",
            "control.folder-open",
            None,
        ));
        menu_items.push(menu_action(
            self.label("copy_file_path"),
            "copyPath",
            "control.document",
            None,
        ));
        menu_items.push(menu_action(
            self.label("copy_obsidian_link"),
            "copyObsidianLink",
            "control.link",
            None,
        ));
        menu_items.push(menu_action(
            self.label("editor_export_markdown"),
            "export/md",
            "control.markdown",
            None,
        ));
        menu_items.push(menu_action(
            self.label("editor_export_text"),
            "export/txt",
            "control.document",
            None,
        ));
        menu_items.push(menu_action(
            self.label("delete_note"),
            "delete",
            "control.delete",
            Some("$error"),
        ));

        let mut menu_node = icon_button(self.label("editor_menu"), "control.menu", "menu", 32);
        if let Some(props) = menu_node.props.as_mut().and_then(|v| v.as_object_mut()) {
            props.remove("onPress");
            props.insert("menuOnPress".to_string(), json!(true));
            props.insert("contextMenu".to_string(), json!(menu_items));
        }

        let titlebar = Node {
            node_type: "window-titlebar",
            key: Some("titlebar".to_string()),
            props: Some(json!({ "title": self.window_title() })),
            children: Some(vec![
                Node {
                    node_type: "row",
                    key: Some("leading".to_string()),
                    props: Some(json!({ "style": { "width": 96, "gap": 2, "alignItems": "center" } })),
                    children: Some(vec![
                        icon_button(
                            self.label("editor_browse"),
                            if self.panel.is_some() {
                                "control.sidebar-open"
                            } else {
                                "control.sidebar"
                            },
                            "browse",
                            32,
                        ),
                        nav_icon_button(
                            self.label("editor_nav_back"),
                            "control.arrow-left",
                            "navBack",
                            30,
                            self.nav_back.is_empty(),
                        ),
                        nav_icon_button(
                            self.label("editor_nav_forward"),
                            "control.arrow-right",
                            "navForward",
                            30,
                            self.nav_forward.is_empty(),
                        ),
                    ]),
                },
                Node {
                    node_type: "row",
                    key: Some("trailing".to_string()),
                    props: Some(
                        json!({ "style": { "width": 134, "gap": 2, "alignItems": "center" } }),
                    ),
                    children: Some(vec![
                        icon_button(
                            if self.pinned {
                                self.label("editor_unpin")
                            } else {
                                self.label("editor_topmost")
                            },
                            if self.pinned {
                                "control.pin-filled"
                            } else {
                                "control.pin"
                            },
                            "topmost",
                            32,
                        ),
                        icon_button(
                            self.label("editor_toggle_toolbar"),
                            if self.format_visible {
                                "control.toolbar-toggle"
                            } else {
                                "control.toolbar-hidden"
                            },
                            "format",
                            32,
                        ),
                        icon_button(
                            self.label("editor_new_note"),
                            "control.add",
                            "newNoteQuick",
                            32,
                        ),
                        menu_node,
                    ]),
                },
            ]),
        };

        let mut workspace_children: Vec<Node> = Vec::new();
        if self.panel.is_some() {
            let (vaults, dirs, files, favorites) = {
                let guard = state.lock().unwrap();
                (
                    guard.vaults.clone(),
                    guard.dirs.clone(),
                    guard.files.clone(),
                    guard.favorites.clone(),
                )
            };

            let mut navigation: Vec<Node> = Vec::new();
            let mut choices: Vec<Node> = Vec::new();

            if self.panel == Panel::Browse {
                let any_expanded = dirs
                    .iter()
                    .any(|d| self.expanded.get(&d.path).copied().unwrap_or(false));
                navigation.push(Node {
                    node_type: "row",
                    key: Some("organize".to_string()),
                    props: Some(
                        json!({ "style": { "height": 32, "alignItems": "center", "justifyContent": "end" } }),
                    ),
                    children: Some(vec![
                        icon_button(
                            self.label("editor_new_folder"),
                            "control.folder-open",
                            "promptNewFolder",
                            28,
                        ),
                        icon_button(
                            self.label("editor_new_note"),
                            "control.add",
                            "promptNewNote",
                            28,
                        ),
                        icon_button(
                            self.label("editor_toggle_groups"),
                            if any_expanded {
                                "control.collapse-all"
                            } else {
                                "control.expand-all"
                            },
                            "toggleAll",
                            28,
                        ),
                    ]),
                });

                if let Some(mode) = &self.inline_input {
                    let placeholder = match mode {
                        InlineInputMode::NewNote { .. } => self.label("editor_new_note_placeholder"),
                        InlineInputMode::NewFolder { .. } => {
                            self.label("editor_new_folder_placeholder")
                        }
                        InlineInputMode::RenameNote { .. } => {
                            self.label("editor_rename_placeholder")
                        }
                    };
                    let mut input_node =
                        field_node("inlineInput", placeholder, "inlineSubmit", &self.inline_text);
                    if let Some(props) = input_node.props.as_mut().and_then(|v| v.as_object_mut()) {
                        props.insert(
                            "shortcuts".to_string(),
                            json!([{ "key": "escape", "onPress": handler_ref("inlineCancel") }]),
                        );
                    }
                    navigation.push(input_node);
                }

                let search_hint = self
                    .label("editor_search_hint")
                    .replace("%s", &format!("{shortcut}+P"));
                let mut search_node = field_node("search", &search_hint, "searchOpen", &self.search);
                if let Some(props) = search_node.props.as_mut().and_then(|v| v.as_object_mut()) {
                    props.insert(
                        "shortcuts".to_string(),
                        json!([
                            { "key": "down", "onPress": handler_ref("searchNext") },
                            { "key": "up", "onPress": handler_ref("searchPrev") },
                            { "key": "escape", "onPress": handler_ref("searchEscape") },
                        ]),
                    );
                    props.insert(
                        "style".to_string(),
                        json!({
                            "height": 32,
                            "borderRadius": 8,
                            "borderColor": "#00000000",
                            "backgroundColor": { "light": "#0000000d", "dark": "#ffffff0f" },
                        }),
                    );
                }
                navigation.push(search_node);

                let trimmed_search = self.search.trim().to_string();
                let scores: Option<HashMap<String, i64>> = if trimmed_search.is_empty() {
                    None
                } else {
                    let md_files: Vec<&VaultFile> = files
                        .iter()
                        .filter(|f| f.name.to_ascii_lowercase().ends_with(".md"))
                        .collect();
                    let candidates: Vec<String> = md_files
                        .iter()
                        .map(|f| format!("{} {}", strip_md_extension(&f.name), f.rel_path))
                        .collect();
                    let mut opt = MatchStringsOption::default();
                    opt.query = trimmed_search.clone();
                    opt.candidates = candidates;
                    let match_res = api.match_strings(ctx, opt);
                    let mut map = HashMap::new();
                    for (f, m) in md_files.into_iter().zip(match_res.matches.into_iter()) {
                        if m.matched {
                            map.insert(f.path.clone(), m.score);
                        }
                    }
                    Some(map)
                };

                let rows = build_sidebar_rows(
                    &vaults,
                    &dirs,
                    &files,
                    &self.expanded,
                    &self.search,
                    scores.as_ref(),
                );
                self.search_ids = rows
                    .iter()
                    .filter(|r| !r.is_dir)
                    .map(|r| r.path.clone())
                    .collect();
                self.search_index = self
                    .search_index
                    .min(self.search_ids.len().saturating_sub(1));

                let fav_add = self.label("add_favorite").to_string();
                let fav_rem = self.label("remove_favorite").to_string();
                let rename_lbl = self.label("editor_rename_note").to_string();
                let open_ob_lbl = self.label("open_note").to_string();
                let copy_lbl = self.label("copy_file_path").to_string();
                let del_lbl = self.label("delete_note").to_string();

                let note_menu = |path: &str, tok: &str| {
                    let is_fav = favorites.contains(path);
                    json!([
                        menu_action(
                            if is_fav { &fav_rem } else { &fav_add },
                            &format!("fav/{tok}"),
                            if is_fav { "action.unstar" } else { "action.star" },
                            None,
                        ),
                        menu_action(&rename_lbl, &format!("renameNote/{tok}"), "control.edit", None),
                        menu_action(&open_ob_lbl, &format!("openOb/{tok}"), "control.link", None),
                        menu_action(&copy_lbl, &format!("copyPathOf/{tok}"), "control.document", None),
                        menu_action(&del_lbl, &format!("deleteNote/{tok}"), "control.delete", Some("$error")),
                    ])
                };

                let tree_shortcuts = json!([
                    { "key": "up", "onPress": handler_ref("tree/up") },
                    { "key": "down", "onPress": handler_ref("tree/down") },
                    { "key": "left", "onPress": handler_ref("tree/left") },
                    { "key": "right", "onPress": handler_ref("tree/right") },
                ]);

                self.tree_rows.clear();
                if trimmed_search.is_empty() && !favorites.is_empty() {
                    let mut fav_files: Vec<&VaultFile> = files
                        .iter()
                        .filter(|f| favorites.contains(&f.path))
                        .collect();
                    fav_files.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
                    if !fav_files.is_empty() {
                        choices.push(text_node(self.label("group_favorites")));
                        for f in fav_files.into_iter().take(self.shown) {
                            let lbl = strip_md_extension(&f.name).to_string();
                            let tok = self.tokens.token_for(&f.path);
                            let fkey = format!("favorite/{tok}");
                            self.tree_rows.push(TreeRowMeta {
                                key: fkey.clone(),
                                parent_key: String::new(),
                                expanded: None,
                            });
                            choices.push(Node {
                                node_type: "row",
                                key: Some(fkey),
                                props: Some(json!({
                                    "label": lbl,
                                    "tooltip": lbl,
                                    "tooltipOnlyWhenTruncated": true,
                                    "shortcuts": tree_shortcuts,
                                    "contextMenu": note_menu(&f.path, &tok),
                                    "onPress": handler_ref(&format!("open/{tok}")),
                                    "style": { "height": 34, "alignItems": "center", "gap": 6, "padding": { "left": 8, "right": 6 } },
                                })),
                                children: Some(vec![glyph_node("control.pin", 14), text_node(&lbl)]),
                            });
                        }
                        choices.push(text_node(self.label("editor_all_notes")));
                    }
                }

                for item in rows.iter().take(self.shown) {
                    let tok = self.tokens.token_for(&item.path);
                    let id = format!(
                        "{}{}",
                        if item.is_dir { "expand/" } else { "open/" },
                        tok
                    );
                    let parent_key = if item.parent_dir.is_empty() {
                        String::new()
                    } else {
                        format!("expand/{}", self.tokens.token_for(&item.parent_dir))
                    };
                    self.tree_rows.push(TreeRowMeta {
                        key: id.clone(),
                        parent_key,
                        expanded: item.is_dir.then_some(item.expanded),
                    });

                    let selected = if self.search_navigating {
                        !item.is_dir
                            && self.search_ids.get(self.search_index).map(|s| s.as_str())
                                == Some(item.path.as_str())
                    } else if item.is_dir {
                        item.path == self.selected_dir
                    } else {
                        self.selected_dir.is_empty() && item.path == self.file.path
                    };

                    let mut style = json!({
                        "height": 34,
                        "width": 224,
                        "padding": { "left": 8 + item.depth.min(7) * 14, "right": 6 },
                        "justifyContent": "center",
                        "borderRadius": 5,
                    });
                    if selected {
                        style["backgroundColor"] = json!("$accent");
                    }

                    let tooltip = if item.subtitle.is_empty() {
                        item.label.clone()
                    } else {
                        format!("{} ({})", item.label, item.subtitle)
                    };
                    let mut props = json!({
                        "label": item.label,
                        "onPress": handler_ref(&id),
                        "tooltip": tooltip,
                        "tooltipOnlyWhenTruncated": true,
                        "shortcuts": tree_shortcuts,
                        "style": style,
                        "focusStyle": { "borderColor": "$focus", "borderWidth": 1 },
                    });
                    if !selected {
                        props["hoverStyle"] = json!({ "backgroundColor": "$hover" });
                    }

                    if trimmed_search.is_empty() {
                        if item.is_dir {
                            let mut drop_target = json!({
                                "accept": [{ "type": "note", "positions": ["inside"] }],
                                "onDrop": handler_ref(&format!("dropDir/{tok}")),
                            });
                            if !item.expanded {
                                drop_target["onHoverInside"] =
                                    handler_ref(&format!("hover/{tok}"));
                            }
                            props["dropTarget"] = drop_target;
                        } else {
                            props["dragType"] = json!("note");
                        }
                    }

                    if item.is_dir {
                        let mut dir_menu = vec![
                            menu_action(
                                self.label("editor_new_note_here"),
                                &format!("newNoteIn/{tok}"),
                                "control.document-add",
                                None,
                            ),
                            menu_action(
                                self.label("editor_new_subfolder"),
                                &format!("newFolderIn/{tok}"),
                                "control.folder-add",
                                None,
                            ),
                            menu_action(
                                self.label("open_containing_folder"),
                                &format!("openDir/{tok}"),
                                "control.folder-open",
                                None,
                            ),
                        ];
                        if !item.is_vault {
                            dir_menu.push(menu_action(
                                self.label("editor_delete_folder"),
                                &format!("deleteFolder/{tok}"),
                                "control.delete",
                                Some("$error"),
                            ));
                        }
                        props["contextMenu"] = json!(dir_menu);
                    } else {
                        props["contextMenu"] = note_menu(&item.path, &tok);
                    }

                    let mut row_children = Vec::new();
                    let icon_color = if selected { "$accentText" } else { "$textSecondary" };
                    if item.is_dir {
                        row_children.push(glyph_node_colored(
                            if item.expanded {
                                "control.chevron-down"
                            } else {
                                "control.chevron-right"
                            },
                            12,
                            icon_color,
                        ));
                        row_children.push(glyph_node_colored("control.folder-open", 16, icon_color));
                    }
                    row_children.push(text_node_colored(
                        &item.label,
                        selected.then_some("$accentText"),
                    ));
                    choices.push(Node {
                        node_type: "column",
                        key: Some(id),
                        props: Some(props),
                        children: Some(vec![Node {
                            node_type: "row",
                            key: None,
                            props: Some(json!({ "style": { "gap": 6, "alignItems": "center" } })),
                            children: Some(row_children),
                        }]),
                    });
                }

                if rows.len() > self.shown {
                    choices.push(btn_node(self.label("editor_more"), "more"));
                }

                if trimmed_search.is_empty() && !self.backlinks.is_empty() {
                    choices.push(text_node(self.label("editor_backlinks")));
                    let backlinks_snapshot = self.backlinks.clone();
                    for bf in backlinks_snapshot {
                        let lbl = strip_md_extension(&bf.name).to_string();
                        let tok = self.tokens.token_for(&bf.path);
                        let bkey = format!("backlink/{tok}");
                        self.tree_rows.push(TreeRowMeta {
                            key: bkey.clone(),
                            parent_key: String::new(),
                            expanded: None,
                        });
                        choices.push(Node {
                            node_type: "row",
                            key: Some(bkey),
                            props: Some(json!({
                                "label": lbl,
                                "tooltip": bf.rel_path,
                                "tooltipOnlyWhenTruncated": true,
                                "shortcuts": tree_shortcuts,
                                "contextMenu": note_menu(&bf.path, &tok),
                                "onPress": handler_ref(&format!("open/{tok}")),
                                "style": { "height": 34, "alignItems": "center", "gap": 6, "padding": { "left": 8, "right": 6 } },
                            })),
                            children: Some(vec![glyph_node("control.link", 14), text_node(&lbl)]),
                        });
                    }
                }
            }

            let scroll_key = if self.search.trim().is_empty() {
                "tree-scroll"
            } else {
                "filtered-scroll"
            };
            let mut scroll_props = json!({ "style": { "flex": 1 } });
            if scroll_key == "tree-scroll" {
                scroll_props["initialOffset"] = json!(self.sidebar_offset);
                scroll_props["onOffsetChange"] = handler_ref("treeOffset");
                scroll_props["dragAutoScroll"] = json!(true);
                scroll_props["dropTarget"] = json!({
                    "accept": [{ "type": "note" }],
                    "onDrop": handler_ref(&format!("dropDir/{current_vault_tok}")),
                });
            }
            navigation.push(Node {
                node_type: "scroll",
                key: Some(scroll_key.to_string()),
                props: Some(scroll_props),
                children: Some(vec![Node {
                    node_type: "column",
                    key: None,
                    props: Some(json!({ "style": { "alignItems": "stretch" } })),
                    children: Some(choices),
                }]),
            });

            workspace_children.push(Node {
                node_type: "column",
                key: Some("sidebar".to_string()),
                props: Some(json!({
                    "style": {
                        "width": 240,
                        "margin": 8,
                        "padding": 8,
                        "gap": 8,
                        "alignItems": "stretch",
                        "borderRadius": 12,
                        "borderWidth": 1,
                        "backgroundColor": { "light": "#00000006", "dark": "#ffffff08" },
                        "borderColor": { "light": "#00000018", "dark": "#ffffff14" },
                    },
                })),
                children: Some(navigation),
            });
        }

        let mut editor_column_children: Vec<Node> = Vec::new();
        if let Some(msg) = &self.conflict_message {
            editor_column_children.push(banner_node(
                "conflict-banner",
                &format!("{} ({})", self.label("editor_conflict_banner"), msg),
                vec![
                    btn_node(self.label("editor_reload_disk"), "conflictReload"),
                    btn_node(self.label("editor_overwrite"), "conflictForceSave"),
                ],
            ));
        } else if self.truncated {
            editor_column_children.push(banner_node(
                "truncated-banner",
                self.label("editor_truncated_banner"),
                vec![],
            ));
        } else if !self.writable {
            editor_column_children.push(banner_node(
                "readonly-banner",
                self.label("editor_readonly_banner"),
                vec![btn_node(
                    self.label("editor_enable_editing"),
                    "enableWrite",
                )],
            ));
        }

        let mut editor_props = json!({
            "zoom": self.zoom,
            "onZoomChange": handler_ref("zoom"),
            "attachmentDirectory": "attachments",
            "autofocus": true,
            "label": strip_md_extension(&self.file.name),
            "contentPadding": { "left": 40, "right": 40, "top": 12, "bottom": 24 },
            "edgeFade": 24,
            "toolbarAlign": "end",
            "showSourceToggle": false,
            "showCharacterCount": true,
            "showToolbar": self.format_visible && self.can_edit(),
            "sourceMode": self.source_mode,
            "readOnly": !self.can_edit(),
            "revision": self.revision,
            "changeDebounce": 400,
            "customLinkSchemes": ["obsidian-wiki"],
            "triggers": [{ "id": "wikilink", "prefix": "[[" }],
            "completions": self.completions,
            "onChange": handler_ref("edit"),
            "onLinkPress": handler_ref("link"),
            "onTriggerChange": handler_ref("trigger"),
            "onCompletionSelect": handler_ref("completionSelect"),
            "style": { "flex": 1 },
        });
        if include_value {
            let display_val = self.editor_display_value(ctx, api, state);
            editor_props["value"] = json!(display_val);
        }
        editor_column_children.push(Node {
            node_type: "markdown-editor",
            key: Some(self.editor_key.clone()),
            props: Some(editor_props),
            children: None,
        });

        workspace_children.push(Node {
            node_type: "column",
            key: Some("editor-pane".to_string()),
            props: Some(json!({ "style": { "flex": 1, "alignItems": "stretch" } })),
            children: Some(editor_column_children),
        });

        let mut shortcuts = vec![
            json!({ "key": "mod+shift+p", "onPress": handler_ref("topmost") }),
            json!({ "key": "mod+p", "onPress": handler_ref("findNote") }),
            json!({ "key": "mod+b", "onPress": handler_ref("browse") }),
            json!({ "key": "mod+e", "onPress": handler_ref("source") }),
            json!({ "key": "mod+n", "onPress": handler_ref("newNoteQuick") }),
            json!({ "key": "mod+alt+left", "onPress": handler_ref("navBack") }),
            json!({ "key": "mod+alt+right", "onPress": handler_ref("navForward") }),
        ];
        for i in 0..9 {
            shortcuts.push(json!({
                "key": format!("mod+{}", i + 1),
                "onPress": handler_ref(&format!("favoriteIndex/{}", i)),
            }));
        }

        let mut layers = vec![Node {
            node_type: "column",
            key: Some("page".to_string()),
            props: Some(json!({
                "style": { "left": 0, "top": 0, "right": 0, "bottom": 0, "alignItems": "stretch" }
            })),
            children: Some(vec![
                titlebar,
                Node {
                    node_type: "row",
                    key: Some("workspace".to_string()),
                    props: Some(json!({ "style": { "flex": 1, "alignItems": "stretch" } })),
                    children: Some(workspace_children),
                },
            ]),
        }];

        if let Some(prompt) = &self.deletion {
            let tpl = match prompt.kind {
                DeleteKind::Folder => self.label("confirm_trash_folder_title"),
                DeleteKind::Note => self.label("confirm_trash_note_title"),
            };
            let message = match prompt.kind {
                DeleteKind::Folder => self.label("confirm_trash_folder_message"),
                DeleteKind::Note => self.label("confirm_trash_note_message"),
            };
            layers.push(Node {
                node_type: "confirm-dialog",
                key: Some(format!("deletion-{}", prompt.token)),
                props: Some(json!({
                    "title": tpl.replace("%s", &prompt.name),
                    "message": message,
                    "cancelLabel": self.label("confirm_cancel"),
                    "confirmLabel": self.label("confirm_trash_action"),
                    "destructive": true,
                    "onCancel": handler_ref(&format!("cancelDelete/{}", prompt.token)),
                    "onConfirm": handler_ref(&format!("confirmDelete/{}", prompt.token)),
                })),
                children: None,
            });
        }

        serde_json::to_string(&json!({
            "version": 1,
            "root": {
                "type": "stack",
                "props": { "shortcuts": shortcuts },
                "children": layers,
            }
        }))
        .map_err(|e| e.to_string())
    }

    fn render(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
    ) -> Result<(), String> {
        if self.window_id.is_empty() {
            return Ok(());
        }
        self.sequence += 1;
        let sequence = self.sequence;
        let include_value =
            self.editor_key != self.mounted_editor_key || self.revision != self.mounted_revision;
        let data = self.build_content(ctx, api, state, platform, include_value)?;
        let minimum = if self.panel.is_some() { 716.0 } else { 460.0 };
        if (minimum - self.minimum_width).abs() > f64::EPSILON {
            let sized = api.window_set_options(
                ctx,
                &self.window_id,
                WindowSetOptionsOption {
                    min_width: Some(minimum),
                    min_height: Some(320.0),
                    ..Default::default()
                },
            );
            if !sized.success {
                return Err(sized.err_msg);
            }
            self.minimum_width = minimum;
        }
        let res = api.window_content_update(
            ctx,
            &self.window_id,
            WindowContentUpdateOption {
                data,
                sequence,
                ..Default::default()
            },
        );
        if !res.success {
            return Err(res.err_msg);
        }
        self.mounted_editor_key = self.editor_key.clone();
        self.mounted_revision = self.revision;
        Ok(())
    }

    fn save_current(&mut self, ctx: &Context, api: &WoxApi, force: bool) -> Result<(), String> {
        if !self.can_edit() {
            return Ok(());
        }
        if !force && !self.dirty && self.content == self.saved_content {
            return Ok(());
        }
        let expected = if force { None } else { Some(self.version.as_str()) };
        let full = self.full_markdown();
        match save_markdown_file(ctx, api, &self.file.path, &full, expected) {
            SaveOutcome::Saved {
                version,
                mod_time_unix,
            } => {
                self.version = version;
                self.saved_content = self.content.clone();
                self.file.mod_time_unix = mod_time_unix;
                self.dirty = false;
                self.conflict_message = None;
                Ok(())
            }
            SaveOutcome::Conflict { err_msg, .. } => {
                self.conflict_message = Some(err_msg);
                Ok(())
            }
            SaveOutcome::Error { err_msg, .. } => Err(err_msg),
        }
    }

    fn remember_bounds(&self, ctx: &Context, api: &WoxApi, bounds: &WindowBounds, restore: Option<&WindowBounds>) {
        let chosen = restore.unwrap_or(bounds);
        if let Ok(bounds_json) = serde_json::to_string(chosen) {
            let _ = api.set_settings(
                ctx,
                SetSettingsOption::new(vec![
                    SetSettingEdit::upsert("windowBounds", bounds_json).is_local(true),
                    SetSettingEdit::upsert("sidebar.scroll", self.sidebar_offset.to_string())
                        .is_local(true),
                    SetSettingEdit::upsert(
                        "windowMaximized",
                        if restore.is_some() { "1" } else { "0" },
                    )
                    .is_local(true),
                ]),
            );
        }
    }

    fn export_file(&mut self, ctx: &Context, api: &WoxApi, format: ExportFormat) -> Result<(), String> {
        let _ = self.save_current(ctx, api, false);
        let stem = sanitize_filename_stem(strip_md_extension(&self.file.name));
        let base_name = if stem.is_empty() {
            "note".to_string()
        } else {
            stem
        };
        let ext = format.ext();
        let mut content = self.full_markdown();
        if content.is_empty() {
            content.push('\n');
        }
        let res = api.window_save_file(
            ctx,
            &self.window_id,
            WindowSaveFileOption::new(
                self.label("editor_export_title"),
                format!("{base_name}.{ext}"),
                ext,
            )
            .with_content(content),
        );
        if !res.success {
            return Err(res.err_msg);
        }
        Ok(())
    }

    fn handle_event(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        windows: &Arc<Mutex<ObsidianWindows>>,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        event: WindowEvent,
    ) -> Result<(), String> {
        match event.event_type {
            WindowEventType::Closed => {
                self.closed = true;
                let data: Option<ClosedEventData> = serde_json::from_value(event.data).ok();
                if let Some(last_md) = data
                    .as_ref()
                    .and_then(|d| d.editors.as_ref())
                    .and_then(|eds| eds.iter().find(|e| e.key == self.editor_key))
                    .map(|e| e.markdown.clone())
                {
                    let native_md = unbridge_from_editor(&last_md, &self.embed_map);
                    if native_md != self.saved_content {
                        self.content = native_md;
                        self.dirty = true;
                    }
                }
                if self.dirty && self.can_edit() {
                    self.save_current(ctx, api, false)?;
                }
                if let Some(b) = data.as_ref().and_then(|d| d.bounds.as_ref()) {
                    self.remember_bounds(
                        ctx,
                        api,
                        b,
                        data.as_ref().and_then(|d| d.restore_bounds.as_ref()),
                    );
                }
                Ok(())
            }
            WindowEventType::WoxViewEvent => {
                let data: WoxViewEventData =
                    serde_json::from_value(event.data).map_err(|e| e.to_string())?;
                if (data.handler == "edit" || data.handler == "zoom")
                    && data
                        .key
                        .as_deref()
                        .is_some_and(|k| k != self.editor_key)
                {
                    return Ok(());
                }
                self.handle_woxview_action(
                    ctx,
                    api,
                    windows,
                    state,
                    platform,
                    &data.handler,
                    &data.args,
                    data.key.as_deref(),
                )
            }
            WindowEventType::Error => Err(event.err_msg),
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_woxview_action(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        windows: &Arc<Mutex<ObsidianWindows>>,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        id: &str,
        args: &[Value],
        key: Option<&str>,
    ) -> Result<(), String> {
        if id == "treeOffset" {
            if let Some(offset) = args.first().and_then(|v| v.as_f64()) {
                if offset.is_finite() && offset >= 0.0 {
                    self.sidebar_offset = offset;
                }
            }
            return Ok(());
        }

        if let Some(direction) = id.strip_prefix("tree/") {
            let Some(cur_key) = key else {
                return Ok(());
            };
            let Some(index) = self.tree_rows.iter().position(|r| r.key == cur_key) else {
                return Ok(());
            };
            let row = self.tree_rows[index].clone();
            if (direction == "right" && row.expanded == Some(false))
                || (direction == "left" && row.expanded == Some(true))
            {
                return self.handle_woxview_action(
                    ctx,
                    api,
                    windows,
                    state,
                    platform,
                    &row.key,
                    &[],
                    None,
                );
            }
            let next_key = match direction {
                "left" => self
                    .tree_rows
                    .iter()
                    .find(|r| r.key == row.parent_key)
                    .map(|r| r.key.clone()),
                "right" if row.expanded.is_none() => None,
                "up" => index
                    .checked_sub(1)
                    .and_then(|i| self.tree_rows.get(i))
                    .map(|r| r.key.clone()),
                _ => self.tree_rows.get(index + 1).map(|r| r.key.clone()),
            };
            if let Some(nk) = next_key {
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "scrollTo".to_string(),
                        key: nk.clone(),
                        ..Default::default()
                    },
                );
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "focus".to_string(),
                        key: nk,
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        }

        if id == "zoom" {
            let raw = args
                .first()
                .and_then(|v| {
                    v.as_f64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(str::to_string))
                })
                .unwrap_or_default();
            self.zoom = parse_zoom(&raw);
            let _ = api.set_settings(
                ctx,
                SetSettingsOption::new(vec![SetSettingEdit::upsert(
                    "editor.zoom",
                    format!("{:.2}", self.zoom),
                )
                .is_local(true)]),
            );
            return Ok(());
        }

        if id == "edit" {
            if let Some(md) = args.first().and_then(|v| v.as_str()) {
                let native_md = unbridge_from_editor(md, &self.embed_map);
                if native_md != self.saved_content {
                    self.content = native_md;
                    self.dirty = true;
                    let had_conflict = self.conflict_message.is_some();
                    if let Err(err) = self.save_current(ctx, api, false) {
                        api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                    } else if had_conflict != self.conflict_message.is_some() {
                        self.render(ctx, api, state, platform)?;
                    }
                }
            }
            return Ok(());
        }

        if id == "trigger" {
            let active = args
                .first()
                .and_then(|v| v.get("active"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !active {
                if self.active_trigger_id.is_some() || !self.completions.is_empty() {
                    self.clear_completion_state();
                    self.render(ctx, api, state, platform)?;
                }
                return Ok(());
            }
            let trigger_id = args
                .first()
                .and_then(|v| v.get("triggerId"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let query = args
                .first()
                .and_then(|v| v.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            self.active_trigger_id = Some(trigger_id.clone());
            self.active_trigger_query = query.clone();
            if trigger_id == "wikilink" {
                self.completions = self.build_wikilink_completions(ctx, api, state, &query);
            } else {
                self.completions.clear();
            }
            return self.render(ctx, api, state, platform);
        }

        if id == "completionSelect" {
            let selected_id = args
                .first()
                .and_then(|v| v.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let query = args
                .first()
                .and_then(|v| v.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            self.clear_completion_state();
            if selected_id == "create" && !query.is_empty() {
                let vault_path = self.file.vault_path.clone();
                if ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                    let _ = create_markdown_file(
                        ctx,
                        api,
                        state,
                        &vault_path,
                        &vault_path,
                        query,
                        &format!("# {query}\n\n"),
                    );
                    refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
                }
            }
            return self.render(ctx, api, state, platform);
        }

        if id == "inlineInput" {
            self.inline_text = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        }
        if id == "inlineCancel" {
            self.inline_input = None;
            self.inline_text.clear();
            return self.render(ctx, api, state, platform);
        }

        if id == "enableWrite" {
            let vault_path = self.file.vault_path.clone();
            if ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                self.writable = true;
            } else {
                api.show_toast_msg(
                    ctx,
                    ShowToastMsgOption::new(self.label("write_permission_denied")),
                );
            }
            return self.render(ctx, api, state, platform);
        }

        if id == "conflictReload" {
            self.load_from_disk(ctx, api)?;
            self.refresh_backlinks(ctx, api, state);
            self.clear_completion_state();
            self.revision += 1;
            return self.render(ctx, api, state, platform);
        }

        if id == "conflictForceSave" {
            self.save_current(ctx, api, true)?;
            return self.render(ctx, api, state, platform);
        }

        // Flush pending edits before navigating or mutating files.
        if self.dirty && self.can_edit() {
            let _ = self.save_current(ctx, api, false);
        }

        if let Some(target) = self.deletion.clone() {
            if id == format!("confirmDelete/{}", target.token) {
                let vault_path = self.vault_for_path(state, &target.path);
                if !ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                    api.show_toast_msg(
                        ctx,
                        ShowToastMsgOption::new(self.label("write_permission_denied")),
                    );
                    self.deletion = None;
                    return self.render(ctx, api, state, platform);
                }
                delete_entry(ctx, api, state, &target.path)?;
                self.nav_history_remove(&target.path);
                self.deletion = None;
                let deleted_current = is_path_within_dir(&target.path, &self.file.path);
                refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
                if deleted_current {
                    let _ = api.window_close(ctx, &self.window_id, WindowCloseOption {});
                    self.closed = true;
                    return Ok(());
                }
                return self.render(ctx, api, state, platform);
            } else if id != format!("cancelDelete/{}", target.token) {
                return Ok(());
            }
            self.deletion = None;
            return self.render(ctx, api, state, platform);
        }
        if id.starts_with("confirmDelete/") || id.starts_with("cancelDelete/") {
            return Ok(());
        }

        if id == "inlineSubmit" {
            let fallback = args.first().and_then(|v| v.as_str()).unwrap_or("").trim();
            let raw_name = if self.inline_text.trim().is_empty() {
                fallback.to_string()
            } else {
                self.inline_text.trim().to_string()
            };
            let Some(mode) = self.inline_input.clone() else {
                return Ok(());
            };
            if raw_name.is_empty() {
                self.inline_input = None;
                self.inline_text.clear();
                return self.render(ctx, api, state, platform);
            }
            match mode {
                InlineInputMode::NewNote {
                    vault_path,
                    dir_path,
                } => {
                    if !ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                        api.show_toast_msg(
                            ctx,
                            ShowToastMsgOption::new(self.label("write_permission_denied")),
                        );
                        return Ok(());
                    }
                    let created = create_markdown_file(
                        ctx,
                        api,
                        state,
                        &vault_path,
                        &dir_path,
                        &raw_name,
                        &format!("# {}\n\n", strip_md_extension(&raw_name)),
                    )?;
                    self.inline_input = None;
                    self.inline_text.clear();
                    self.sync_writable_from_state(state);
                    self.switch_to_file(ctx, api, state, platform, created, windows)?;
                    refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
                    return Ok(());
                }
                InlineInputMode::NewFolder {
                    vault_path,
                    parent_dir,
                } => {
                    if !ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                        api.show_toast_msg(
                            ctx,
                            ShowToastMsgOption::new(self.label("write_permission_denied")),
                        );
                        return Ok(());
                    }
                    let created = create_folder(ctx, api, state, &vault_path, &parent_dir, &raw_name)?;
                    self.expanded.insert(vault_path, true);
                    self.expanded.insert(parent_dir, true);
                    self.expanded.insert(created.path.clone(), true);
                    self.selected_dir = created.path;
                    self.inline_input = None;
                    self.inline_text.clear();
                    self.save_expanded(ctx, api);
                    self.render(ctx, api, state, platform)?;
                    refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
                    return Ok(());
                }
                InlineInputMode::RenameNote { file_path } => {
                    let vault_path = self.vault_for_path(state, &file_path);
                    if !ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                        api.show_toast_msg(
                            ctx,
                            ShowToastMsgOption::new(self.label("write_permission_denied")),
                        );
                        return Ok(());
                    }
                    let new_name = ensure_md_filename(&raw_name)?;
                    let dst_path = join_path(&path_dirname(&file_path), &new_name);
                    let moved = move_or_rename_note(ctx, api, state, &file_path, &dst_path)?;
                    self.nav_history_rename(&file_path, &moved.path);
                    self.inline_input = None;
                    self.inline_text.clear();
                    if file_path == self.file.path {
                        self.file = moved;
                        self.editor_key = format!("ed/{}", self.tokens.token_for(&self.file.path));
                        let _ = api.set_settings(
                            ctx,
                            SetSettingsOption::new(vec![SetSettingEdit::upsert(
                                "lastOpenedPath",
                                &self.file.path,
                            )
                            .is_local(true)]),
                        );
                    }
                    self.render(ctx, api, state, platform)?;
                    refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
                    return Ok(());
                }
            }
        }

        if id == "newNoteQuick" {
            let vault_path = self.file.vault_path.clone();
            let dir_path = if !self.selected_dir.is_empty()
                && is_path_within_dir(&vault_path, &self.selected_dir)
            {
                self.selected_dir.clone()
            } else {
                self.file.parent_dir.clone()
            };
            if !ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                api.show_toast_msg(
                    ctx,
                    ShowToastMsgOption::new(self.label("write_permission_denied")),
                );
                return self.render(ctx, api, state, platform);
            }
            let created = create_markdown_file(ctx, api, state, &vault_path, &dir_path, "", "")?;
            self.sync_writable_from_state(state);
            self.switch_to_file(ctx, api, state, platform, created, windows)?;
            refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
            return Ok(());
        }

        if id == "promptNewNote" {
            let vault_path = self.file.vault_path.clone();
            let dir_path = if !self.selected_dir.is_empty()
                && is_path_within_dir(&vault_path, &self.selected_dir)
            {
                self.selected_dir.clone()
            } else {
                self.file.parent_dir.clone()
            };
            self.inline_input = Some(InlineInputMode::NewNote {
                vault_path,
                dir_path,
            });
            self.inline_text.clear();
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "inlineInput");
            return Ok(());
        }

        if let Some(dir_tok) = id.strip_prefix("newNoteIn/") {
            let Some(dir_path) = self.tokens.resolve(dir_tok) else {
                return Ok(());
            };
            let vault_path = self.vault_for_path(state, &dir_path);
            self.inline_input = Some(InlineInputMode::NewNote {
                vault_path,
                dir_path,
            });
            self.inline_text.clear();
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "inlineInput");
            return Ok(());
        }

        if id == "promptNewFolder" {
            let vault_path = self.file.vault_path.clone();
            let parent_dir = if !self.selected_dir.is_empty()
                && is_path_within_dir(&vault_path, &self.selected_dir)
            {
                self.selected_dir.clone()
            } else {
                vault_path.clone()
            };
            self.inline_input = Some(InlineInputMode::NewFolder {
                vault_path,
                parent_dir,
            });
            self.inline_text.clear();
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "inlineInput");
            return Ok(());
        }

        if let Some(parent_tok) = id.strip_prefix("newFolderIn/") {
            let Some(parent_dir) = self.tokens.resolve(parent_tok) else {
                return Ok(());
            };
            let vault_path = self.vault_for_path(state, &parent_dir);
            self.inline_input = Some(InlineInputMode::NewFolder {
                vault_path,
                parent_dir,
            });
            self.inline_text.clear();
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "inlineInput");
            return Ok(());
        }

        if let Some(file_tok) = id.strip_prefix("renameNote/") {
            let Some(file_path) = self.tokens.resolve(file_tok) else {
                return Ok(());
            };
            let stem = strip_md_extension(&path_basename(&file_path)).to_string();
            self.panel = Panel::Browse;
            self.inline_input = Some(InlineInputMode::RenameNote { file_path });
            self.inline_text = stem;
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "inlineInput");
            return Ok(());
        }

        if id == "searchNext" || id == "searchPrev" {
            if self.search_ids.is_empty() {
                return Ok(());
            }
            self.search_navigating = true;
            if id == "searchNext" {
                self.search_index = (self.search_index + 1).min(self.search_ids.len() - 1);
            } else {
                self.search_index = self.search_index.saturating_sub(1);
            }
            self.shown = self.shown.max(self.search_index + 1);
            self.render(ctx, api, state, platform)?;
            if let Some(target_path) = self.search_ids.get(self.search_index).cloned() {
                let tok = self.tokens.token_for(&target_path);
                let _ = api.window_content_command(
                    ctx,
                    &self.window_id,
                    WindowContentCommandOption {
                        command: "scrollTo".to_string(),
                        key: format!("open/{tok}"),
                        ..Default::default()
                    },
                );
            }
            return Ok(());
        }

        if id == "searchEscape" || id == "searchOpen" {
            let target = if id == "searchOpen" {
                self.search_ids.get(self.search_index).cloned()
            } else {
                None
            };
            self.search.clear();
            self.search_navigating = false;
            if let Some(path) = target {
                if let Some(next_file) = self.find_file(state, &path) {
                    if next_file.path == self.file.path {
                        self.render(ctx, api, state, platform)?;
                        self.focus_key(ctx, api, &self.editor_key.clone());
                        return Ok(());
                    }
                    self.switch_to_file(ctx, api, state, platform, next_file.clone(), windows)?;
                    if self.file.path == next_file.path {
                        self.focus_key(ctx, api, &self.editor_key.clone());
                    } else {
                        // Focused another existing window; still clear search in this window.
                        self.render(ctx, api, state, platform)?;
                    }
                    return Ok(());
                }
            }
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, &self.editor_key.clone());
            return Ok(());
        }

        if let Some(fav_tok) = id.strip_prefix("fav/") {
            if let Some(fav_path) = self.tokens.resolve(fav_tok) {
                toggle_favorite(ctx, api, state, &fav_path);
            }
            return self.render(ctx, api, state, platform);
        }

        if let Some(idx_str) = id.strip_prefix("favoriteIndex/") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                let target_file = {
                    let guard = state.lock().unwrap();
                    let mut favs: Vec<VaultFile> = guard
                        .files
                        .iter()
                        .filter(|f| guard.favorites.contains(&f.path))
                        .cloned()
                        .collect();
                    favs.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
                    favs.get(idx).cloned()
                };
                if let Some(f) = target_file {
                    return self.switch_to_file(ctx, api, state, platform, f, windows);
                }
            }
            return Ok(());
        }

        if let Some(open_tok) = id.strip_prefix("open/") {
            let had_search = !self.search.is_empty();
            self.search.clear();
            self.search_navigating = false;
            self.selected_dir.clear();
            if let Some(open_path) = self.tokens.resolve(open_tok) {
                if let Some(next_file) = self.find_file(state, &open_path) {
                    if next_file.path == self.file.path {
                        if had_search {
                            self.render(ctx, api, state, platform)?;
                        }
                        self.focus_key(ctx, api, &self.editor_key.clone());
                        return Ok(());
                    }
                    self.switch_to_file(ctx, api, state, platform, next_file.clone(), windows)?;
                    if self.file.path == next_file.path {
                        self.focus_key(ctx, api, &self.editor_key.clone());
                    } else if had_search {
                        self.render(ctx, api, state, platform)?;
                    }
                    return Ok(());
                }
            }
            return Ok(());
        }

        if let Some(note_tok) = id.strip_prefix("deleteNote/") {
            if let Some(note_path) = self.tokens.resolve(note_tok) {
                let name = strip_md_extension(&path_basename(&note_path)).to_string();
                self.request_deletion(DeleteKind::Note, note_path, name);
            }
            return self.render(ctx, api, state, platform);
        }

        if let Some(dir_tok) = id.strip_prefix("deleteFolder/") {
            if let Some(dir_path) = self.tokens.resolve(dir_tok) {
                let name = path_basename(&dir_path);
                self.request_deletion(DeleteKind::Folder, dir_path, name);
            }
            return self.render(ctx, api, state, platform);
        }

        if id == "delete" {
            self.request_deletion(
                DeleteKind::Note,
                self.file.path.clone(),
                strip_md_extension(&self.file.name).to_string(),
            );
            return self.render(ctx, api, state, platform);
        }

        if let Some(dest_tok) = id.strip_prefix("dropDir/") {
            let Some(dest_dir) = self.tokens.resolve(dest_tok) else {
                return Ok(());
            };
            let source_key = args.first().and_then(|v| v.as_str()).unwrap_or("");
            let Some(src_tok) = source_key.strip_prefix("open/") else {
                return Ok(());
            };
            let Some(src_path) = self.tokens.resolve(src_tok) else {
                return Ok(());
            };
            let Some(src_file) = self.find_file(state, &src_path) else {
                return Ok(());
            };
            let dest_vault = self.vault_for_path(state, &dest_dir);
            if src_file.vault_path != dest_vault {
                return Ok(());
            }
            if !ensure_vault_write_permission(ctx, api, state, &dest_vault)? {
                api.show_toast_msg(
                    ctx,
                    ShowToastMsgOption::new(self.label("write_permission_denied")),
                );
                return Ok(());
            }
            let dst_path = join_path(&dest_dir, &src_file.name);
            if dst_path != src_path {
                let moved = move_or_rename_note(ctx, api, state, &src_path, &dst_path)?;
                self.nav_history_rename(&src_path, &moved.path);
                if src_path == self.file.path {
                    self.file = moved.clone();
                    self.editor_key = format!("ed/{}", self.tokens.token_for(&moved.path));
                }
                self.expanded.insert(dest_dir, true);
                self.save_expanded(ctx, api);
                self.render(ctx, api, state, platform)?;
                refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
            }
            return Ok(());
        }

        if id == "openObsidian" {
            let url = format!(
                "obsidian://open?vault={}&file={}",
                percent_encode(&self.file.vault),
                percent_encode(&self.file.rel_path)
            );
            let res = api.open_url(ctx, OpenUrlOption::new(url));
            if !res.success && !res.err_msg.is_empty() {
                api.show_toast_msg(ctx, ShowToastMsgOption::new(res.err_msg));
            }
            return Ok(());
        }

        if let Some(target_tok) = id.strip_prefix("openOb/") {
            if let Some(target_path) = self.tokens.resolve(target_tok) {
                if let Some(f) = self.find_file(state, &target_path) {
                    let url = format!(
                        "obsidian://open?vault={}&file={}",
                        percent_encode(&f.vault),
                        percent_encode(&f.rel_path)
                    );
                    let _ = api.open_url(ctx, OpenUrlOption::new(url));
                }
            }
            return Ok(());
        }

        if id == "openFolder" {
            let res = api.open_folder(ctx, OpenFolderOption::new(&self.file.parent_dir));
            if !res.success && !res.err_msg.is_empty() {
                api.show_toast_msg(ctx, ShowToastMsgOption::new(res.err_msg));
            }
            return Ok(());
        }

        if let Some(dir_tok) = id.strip_prefix("openDir/") {
            if let Some(dir_path) = self.tokens.resolve(dir_tok) {
                let _ = api.open_folder(ctx, OpenFolderOption::new(&dir_path));
            }
            return Ok(());
        }

        if id == "copyPath" {
            api.copy(ctx, CopyParams::text(&self.file.path));
            return Ok(());
        }

        if let Some(target_tok) = id.strip_prefix("copyPathOf/") {
            if let Some(target_path) = self.tokens.resolve(target_tok) {
                api.copy(ctx, CopyParams::text(&target_path));
            }
            return Ok(());
        }

        if id == "copyObsidianLink" {
            let url = format!(
                "obsidian://open?vault={}&file={}",
                percent_encode(&self.file.vault),
                percent_encode(&self.file.rel_path)
            );
            api.copy(ctx, CopyParams::text(url));
            return Ok(());
        }

        if let Some(fmt_str) = id.strip_prefix("export/") {
            if let Some(fmt) = ExportFormat::parse(fmt_str) {
                self.export_file(ctx, api, fmt)?;
            }
            return Ok(());
        }

        if id == "navBack" {
            return self.navigate_history(ctx, api, state, platform, windows, false);
        }

        if id == "navForward" {
            return self.navigate_history(ctx, api, state, platform, windows, true);
        }

        if id == "format" {
            self.format_visible = !self.format_visible;
        } else if id == "source" {
            self.source_mode = !self.source_mode;
            self.clear_completion_state();
            self.revision += 1;
        } else if id == "topmost" {
            let value = !self.pinned;
            let res = api.window_set_options(
                ctx,
                &self.window_id,
                WindowSetOptionsOption {
                    topmost: Some(value),
                    ..Default::default()
                },
            );
            if !res.success {
                return Err(res.err_msg);
            }
            self.pinned = value;
            let _ = api.set_settings(
                ctx,
                SetSettingsOption::new(vec![SetSettingEdit::upsert(
                    "windowPinned",
                    if value { "1" } else { "0" },
                )
                .is_local(true)]),
            );
        } else if id == "browse" {
            self.panel = if self.panel == Panel::Browse {
                Panel::None
            } else {
                Panel::Browse
            };
            self.sidebar_open = self.panel == Panel::Browse;
            let _ = api.set_settings(
                ctx,
                SetSettingsOption::new(vec![SetSettingEdit::upsert(
                    "sidebar.open",
                    if self.sidebar_open { "1" } else { "0" },
                )
                .is_local(true)]),
            );
            self.inline_input = None;
            self.shown = 80;
        } else if id == "findNote" {
            self.panel = Panel::Browse;
            self.search_navigating = true;
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "search");
            return Ok(());
        } else if id == "search" {
            self.search = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            self.search_index = 0;
            self.search_navigating = true;
            self.shown = 80;
        } else if id == "more" {
            self.shown += 80;
        } else if id == "toggleAll" {
            let all_dirs: Vec<String> = {
                let guard = state.lock().unwrap();
                guard.dirs.iter().map(|d| d.path.clone()).collect()
            };
            let any_open = all_dirs
                .iter()
                .any(|p| self.expanded.get(p).copied().unwrap_or(false));
            let target_open = !any_open;
            for p in all_dirs {
                self.expanded.insert(p, target_open);
            }
            self.save_expanded(ctx, api);
        } else if let Some(dir_tok) = id.strip_prefix("hover/") {
            let Some(dir_path) = self.tokens.resolve(dir_tok) else {
                return Ok(());
            };
            if self.panel != Panel::Browse
                || !self.search.is_empty()
                || self.expanded.get(&dir_path).copied().unwrap_or(false)
            {
                return Ok(());
            }
            self.expanded.insert(dir_path, true);
            self.save_expanded(ctx, api);
        } else if let Some(dir_tok) = id.strip_prefix("expand/") {
            let Some(dir_path) = self.tokens.resolve(dir_tok) else {
                return Ok(());
            };
            self.search_navigating = false;
            self.selected_dir = dir_path.clone();
            let next = !self.expanded.get(&dir_path).copied().unwrap_or(false);
            self.expanded.insert(dir_path, next);
            self.save_expanded(ctx, api);
        } else if id == "link" {
            let url = args.first().and_then(|v| v.as_str()).unwrap_or("").trim();
            let lower = url.to_ascii_lowercase();
            if lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("mailto:")
                || lower.starts_with("obsidian://")
            {
                let res = api.open_url(ctx, OpenUrlOption::new(url));
                if !res.success {
                    api.log(ctx, LogLevel::Warning, "Could not open link");
                }
                return Ok(());
            }
            let Some(encoded) = url.strip_prefix("obsidian-wiki:") else {
                return Ok(());
            };
            let target = percent_decode(encoded);
            let resolved = {
                let guard = state.lock().unwrap();
                resolve_wikilink(
                    &target,
                    &self.file.vault_path,
                    &self.file.parent_dir,
                    &guard.files,
                )
                .cloned()
            };
            if let Some(next_file) = resolved {
                return self.switch_to_file(ctx, api, state, platform, next_file, windows);
            }
            let clean_target = target.split('#').next().unwrap_or(&target).trim();
            if !clean_target.is_empty() {
                let vault_path = self.file.vault_path.clone();
                if ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                    let created = create_markdown_file(
                        ctx,
                        api,
                        state,
                        &vault_path,
                        &vault_path,
                        clean_target,
                        &format!("# {}\n\n", strip_md_extension(clean_target)),
                    )?;
                    self.sync_writable_from_state(state);
                    self.switch_to_file(ctx, api, state, platform, created, windows)?;
                    refresh_all_open_windows(windows, state, ctx, api, Some(&self.window_id));
                }
            }
            return Ok(());
        }

        self.render(ctx, api, state, platform)
    }

    const MAX_NAV_HISTORY: usize = 64;

    fn push_history_entry(stack: &mut Vec<String>, path: String) {
        if path.is_empty() || stack.last().map(String::as_str) == Some(path.as_str()) {
            return;
        }
        if stack.len() >= Self::MAX_NAV_HISTORY {
            stack.remove(0);
        }
        stack.push(path);
    }

    fn nav_history_push(&mut self, from_path: String) {
        if from_path.is_empty() {
            return;
        }
        Self::push_history_entry(&mut self.nav_back, from_path);
        self.nav_forward.clear();
    }

    fn nav_history_rename(&mut self, old_path: &str, new_path: &str) {
        for entry in &mut self.nav_back {
            if entry == old_path {
                *entry = new_path.to_string();
            }
        }
        for entry in &mut self.nav_forward {
            if entry == old_path {
                *entry = new_path.to_string();
            }
        }
    }

    fn nav_history_remove(&mut self, removed_path: &str) {
        self.nav_back.retain(|p| p != removed_path);
        self.nav_forward.retain(|p| p != removed_path);
    }

    fn navigate_history(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        windows: &Arc<Mutex<ObsidianWindows>>,
        forward: bool,
    ) -> Result<(), String> {
        let mut target: Option<VaultFile> = None;
        loop {
            let next_path = if forward {
                self.nav_forward.pop()
            } else {
                self.nav_back.pop()
            };
            let Some(candidate) = next_path else {
                break;
            };
            if candidate == self.file.path {
                continue;
            }
            if let Some(f) = self.find_file(state, &candidate) {
                target = Some(f);
                break;
            }
        }
        if let Some(target_file) = target {
            let current_path = self.file.path.clone();
            if forward {
                Self::push_history_entry(&mut self.nav_back, current_path);
            } else {
                Self::push_history_entry(&mut self.nav_forward, current_path);
            }
            return self.switch_to_file_with_history(
                ctx,
                api,
                state,
                platform,
                target_file,
                windows,
                false,
            );
        }
        self.render(ctx, api, state, platform)
    }

    fn switch_to_file(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        next: VaultFile,
        windows: &Arc<Mutex<ObsidianWindows>>,
    ) -> Result<(), String> {
        self.switch_to_file_with_history(ctx, api, state, platform, next, windows, true)
    }

    fn switch_to_file_with_history(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        next: VaultFile,
        windows: &Arc<Mutex<ObsidianWindows>>,
        record_history: bool,
    ) -> Result<(), String> {
        if next.path == self.file.path {
            return Ok(());
        }
        if focus_existing_window(windows, ctx, api, &next.path)? {
            return Ok(());
        }
        if record_history {
            self.nav_history_push(self.file.path.clone());
        }
        if self.dirty && self.can_edit() {
            self.save_current(ctx, api, false)?;
        }
        let loaded = read_markdown_file(ctx, api, &next.path)?;
        let (fm, body) = split_front_matter(&loaded.content);
        self.file = next.clone();
        self.editor_key = format!("ed/{}", self.tokens.token_for(&next.path));
        self.frontmatter = fm.to_string();
        self.content = body.to_string();
        self.saved_content = body.to_string();
        self.version = loaded.version;
        self.truncated = loaded.truncated;
        self.dirty = false;
        self.conflict_message = None;
        self.clear_completion_state();
        self.revision += 1;
        self.selected_dir.clear();
        self.expand_ancestors(&next);
        self.sync_writable_from_state(state);
        self.refresh_backlinks(ctx, api, state);
        self.render(ctx, api, state, platform)?;
        let _ = api.set_settings(
            ctx,
            SetSettingsOption::new(vec![SetSettingEdit::upsert(
                "lastOpenedPath",
                &self.file.path,
            )
            .is_local(true)]),
        );
        Ok(())
    }

    fn focus_key(&self, ctx: &Context, api: &WoxApi, key: &str) {
        let _ = api.window_content_command(
            ctx,
            &self.window_id,
            WindowContentCommandOption {
                command: "focus".to_string(),
                key: key.to_string(),
                ..Default::default()
            },
        );
    }

    fn save_expanded(&self, ctx: &Context, api: &WoxApi) {
        if let Ok(val) = serde_json::to_string(&self.expanded) {
            let _ = api.set_settings(
                ctx,
                SetSettingsOption::new(vec![
                    SetSettingEdit::upsert("sidebar.expanded", val).is_local(true)
                ]),
            );
        }
    }

    fn find_file(&self, state: &Arc<Mutex<ObsidianState>>, path: &str) -> Option<VaultFile> {
        state
            .lock()
            .unwrap()
            .files
            .iter()
            .find(|f| f.path == path)
            .cloned()
    }

    fn vault_for_path(&self, state: &Arc<Mutex<ObsidianState>>, path: &str) -> String {
        let guard = state.lock().unwrap();
        guard
            .vaults
            .iter()
            .find(|v| is_path_within_dir(&v.path, path))
            .map(|v| v.path.clone())
            .unwrap_or_else(|| self.file.vault_path.clone())
    }

    fn build_wikilink_completions(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        query: &str,
    ) -> Vec<Value> {
        let all_files = state.lock().unwrap().files.clone();
        let mut md_files: Vec<&VaultFile> = all_files
            .iter()
            .filter(|f| is_markdown_path(&f.path) && f.vault_path == self.file.vault_path)
            .collect();

        // Count basename occurrences so unique notes can use [[Title]] and duplicates use [[folder/Title]].
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for f in &md_files {
            let stem = strip_md_extension(&f.name).to_ascii_lowercase();
            *name_counts.entry(stem).or_insert(0) += 1;
        }

        let ranked: Vec<&VaultFile> = if query.is_empty() {
            md_files.sort_by(|a, b| {
                b.mod_time_unix
                    .cmp(&a.mod_time_unix)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            });
            md_files.into_iter().take(12).collect()
        } else {
            let candidates: Vec<String> = md_files
                .iter()
                .map(|f| format!("{} {}", strip_md_extension(&f.name), f.rel_path))
                .collect();
            let mut opt = MatchStringsOption::default();
            opt.query = query.to_string();
            opt.candidates = candidates;
            let match_res = api.match_strings(ctx, opt);
            let mut scored: Vec<(i64, &VaultFile)> = md_files
                .into_iter()
                .zip(match_res.matches.into_iter())
                .filter(|(_, m)| m.matched)
                .map(|(f, m)| (m.score, f))
                .collect();
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.mod_time_unix.cmp(&a.1.mod_time_unix))
            });
            scored.truncate(12);
            scored.into_iter().map(|(_, f)| f).collect()
        };

        let mut items = Vec::new();
        let mut exact_match = false;
        for f in ranked {
            let title = strip_md_extension(&f.name).to_string();
            if title.eq_ignore_ascii_case(query) {
                exact_match = true;
            }
            let count = name_counts
                .get(&title.to_ascii_lowercase())
                .copied()
                .unwrap_or(1);
            let link_target = if count > 1 {
                strip_md_extension(&f.rel_path).to_string()
            } else {
                title.clone()
            };
            let subtitle = if !f.parent_name.is_empty() && f.parent_name != f.vault {
                f.parent_name.clone()
            } else {
                String::new()
            };
            let tok = self.tokens.token_for(&f.path);
            let mut obj = json!({
                "id": tok,
                "label": title,
                "insertText": format!("[[{link_target}]]"),
                "insertLink": {
                    "text": title,
                    "url": format!("obsidian-wiki:{}", percent_encode(&link_target)),
                },
            });
            if !subtitle.is_empty() {
                obj["subtitle"] = json!(subtitle);
            }
            items.push(obj);
        }

        if !query.is_empty() && !exact_match && self.writable {
            let label = self
                .label("editor_create_linked_note")
                .replace("%s", query);
            items.push(json!({
                "id": "create",
                "label": label,
                "insertText": format!("[[{query}]]"),
                "insertLink": {
                    "text": query,
                    "url": format!("obsidian-wiki:{}", percent_encode(query)),
                },
            }));
        }

        items
    }
}

fn banner_node(key: &str, message: &str, actions: Vec<Node>) -> Node {
    let mut children = vec![Node {
        node_type: "text",
        key: None,
        props: Some(json!({
            "text": message,
            "style": { "fontSize": 12, "flex": 1 },
        })),
        children: None,
    }];
    children.extend(actions);
    Node {
        node_type: "row",
        key: Some(key.to_string()),
        props: Some(json!({
            "style": {
                "margin": { "left": 16, "right": 16, "top": 8 },
                "padding": { "left": 12, "right": 12, "top": 8, "bottom": 8 },
                "gap": 8,
                "alignItems": "center",
                "borderRadius": 8,
                "borderWidth": 1,
                "backgroundColor": { "light": "#00000008", "dark": "#ffffff0a" },
                "borderColor": { "light": "#00000018", "dark": "#ffffff18" },
            },
        })),
        children: Some(children),
    }
}

fn parse_zoom(value: &str) -> f64 {
    value
        .parse::<f64>()
        .ok()
        .filter(|z| z.is_finite() && *z > 0.0)
        .map(|z| z.clamp(0.75, 2.0))
        .unwrap_or(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{VaultDir, VaultInfo};
    use std::collections::HashSet;

    fn sample_state(writable: bool) -> (Arc<Mutex<ObsidianState>>, VaultFile) {
        let file = VaultFile {
            path: "/Vault/Notes/Hello.md".into(),
            rel_path: "Notes/Hello.md".into(),
            name: "Hello.md".into(),
            vault: "Vault".into(),
            vault_path: "/Vault".into(),
            parent_dir: "/Vault/Notes".into(),
            parent_name: "Notes".into(),
            mod_time_unix: 100,
        };
        let state = Arc::new(Mutex::new(ObsidianState {
            platform: "darwin".into(),
            vaults: vec![VaultInfo {
                name: "Vault".into(),
                path: "/Vault".into(),
                writable,
            }],
            dirs: vec![VaultDir {
                path: "/Vault/Notes".into(),
                rel_path: "Notes".into(),
                name: "Notes".into(),
                vault: "Vault".into(),
                vault_path: "/Vault".into(),
                parent_dir: "/Vault".into(),
            }],
            files: vec![file.clone()],
            favorites: HashSet::new(),
        }));
        (state, file)
    }

    #[test]
    fn build_content_includes_value_only_on_mount_or_revision_and_never_sets_document() {
        let ctx = Context::default();
        let api = WoxApi;
        let (state, file) = sample_state(true);
        let mut win = EditorWindow::new(file);
        win.content = "# Hello".into();
        win.saved_content = "# Hello".into();
        win.writable = true;

        let initial = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let initial_val: Value = serde_json::from_str(&initial).unwrap();
        let editor_props = &initial_val["root"]["children"][0]["children"][1]["children"][0]["children"][0]["props"];
        assert_eq!(editor_props["value"], "# Hello");
        assert!(editor_props.get("document").is_none());
        assert_eq!(editor_props["readOnly"], false);
        assert_eq!(editor_props["sourceMode"], false);

        win.frontmatter = "---\ntags: demo\n---\n".into();
        win.content = "# Updated".into();
        assert_eq!(win.full_markdown(), "---\ntags: demo\n---\n# Updated");

        let update = win.build_content(&ctx, &api, &state, "darwin", false).unwrap();
        let update_val: Value = serde_json::from_str(&update).unwrap();
        let update_props = &update_val["root"]["children"][0]["children"][1]["children"][0]["children"][0]["props"];
        assert!(update_props.get("value").is_none());
        assert!(update_props.get("document").is_none());
    }

    #[test]
    fn build_content_shows_readonly_banner_when_not_writable() {
        let ctx = Context::default();
        let api = WoxApi;
        let (state, file) = sample_state(false);
        let mut win = EditorWindow::new(file);
        win.content = "# Read Only".into();
        win.writable = false;

        let json_str = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let v: Value = serde_json::from_str(&json_str).unwrap();
        let pane_children = v["root"]["children"][0]["children"][1]["children"][0]["children"]
            .as_array()
            .unwrap();
        assert_eq!(pane_children[0]["key"], "readonly-banner");
        assert_eq!(pane_children[1]["props"]["readOnly"], true);
    }

    fn assert_schema_lengths(val: &Value) {
        match val {
            Value::Object(map) => {
                if let Some(Value::String(h)) = map.get("$handler") {
                    assert!(
                        !h.is_empty() && h.len() <= 128,
                        "$handler exceeds 1-128 bytes ({} bytes): {h}",
                        h.len()
                    );
                }
                if let Some(Value::String(k)) = map.get("key") {
                    assert!(
                        k.len() <= 256,
                        "key exceeds 256 bytes ({} bytes): {k}",
                        k.len()
                    );
                }
                for child in map.values() {
                    assert_schema_lengths(child);
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    assert_schema_lengths(item);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn long_utf8_paths_keep_all_woxview_handlers_and_keys_within_limits() {
        let ctx = Context::default();
        let api = WoxApi;
        let vault_path = "/Users/demo/Library/Mobile Documents/iCloud~md~obsidian/Documents/MyVeryLongVaultName";
        let dir_path = format!("{vault_path}/工作项目/2026年第四季度/架构设计与评审记录");
        let file_path = format!("{dir_path}/这是一个非常长的中文Markdown笔记文件名用来测试字节长度限制.md");
        assert!(file_path.len() > 160);

        let file = VaultFile {
            path: file_path.clone(),
            rel_path: "工作项目/2026年第四季度/架构设计与评审记录/这是一个非常长的中文Markdown笔记文件名用来测试字节长度限制.md".into(),
            name: "这是一个非常长的中文Markdown笔记文件名用来测试字节长度限制.md".into(),
            vault: "MyVeryLongVaultName".into(),
            vault_path: vault_path.into(),
            parent_dir: dir_path.clone(),
            parent_name: "架构设计与评审记录".into(),
            mod_time_unix: 100,
        };
        let mut favorites = HashSet::new();
        favorites.insert(file_path.clone());
        let state = Arc::new(Mutex::new(ObsidianState {
            platform: "darwin".into(),
            vaults: vec![VaultInfo {
                name: "MyVeryLongVaultName".into(),
                path: vault_path.into(),
                writable: true,
            }],
            dirs: vec![VaultDir {
                path: dir_path.clone(),
                rel_path: "工作项目/2026年第四季度/架构设计与评审记录".into(),
                name: "架构设计与评审记录".into(),
                vault: "MyVeryLongVaultName".into(),
                vault_path: vault_path.into(),
                parent_dir: vault_path.into(),
            }],
            files: vec![file.clone()],
            favorites,
        }));

        let mut win = EditorWindow::new(file);
        win.panel = Panel::Browse;
        win.selected_dir.clear();
        win.writable = true;
        win.expanded.insert(dir_path, true);
        let json_str = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let tree: Value = serde_json::from_str(&json_str).unwrap();
        assert_schema_lengths(&tree);
    }

    #[test]
    fn titlebar_renders_nav_buttons_and_history_stack_behaves_correctly() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = VaultFile {
            path: "/vault/A.md".into(),
            rel_path: "A.md".into(),
            name: "A.md".into(),
            vault: "Demo".into(),
            vault_path: "/vault".into(),
            parent_dir: "/vault".into(),
            parent_name: "Demo".into(),
            mod_time_unix: 10,
        };
        let state = Arc::new(Mutex::new(ObsidianState {
            platform: "darwin".into(),
            vaults: vec![VaultInfo {
                name: "Demo".into(),
                path: "/vault".into(),
                writable: true,
            }],
            dirs: vec![],
            files: vec![file.clone()],
            favorites: HashSet::new(),
        }));

        let mut win = EditorWindow::new(file);
        let tree: Value =
            serde_json::from_str(&win.build_content(&ctx, &api, &state, "darwin", true).unwrap())
                .unwrap();
        let leading = &tree["root"]["children"][0]["children"][0]["children"][0];
        assert_eq!(leading["key"], json!("leading"));
        assert_eq!(leading["children"][1]["key"], json!("navBack"));
        assert_eq!(leading["children"][1]["props"]["disabled"], json!(true));
        assert_eq!(leading["children"][2]["key"], json!("navForward"));
        assert_eq!(leading["children"][2]["props"]["disabled"], json!(true));

        // History stack push deduplicates consecutive entries, clears forward, and caps at 64.
        win.nav_history_push("/vault/A.md".into());
        win.nav_history_push("/vault/A.md".into());
        assert_eq!(win.nav_back, vec!["/vault/A.md"]);

        win.nav_forward.push("/vault/C.md".into());
        win.nav_history_push("/vault/B.md".into());
        assert!(win.nav_forward.is_empty());
        assert_eq!(win.nav_back, vec!["/vault/A.md", "/vault/B.md"]);

        let tree2: Value =
            serde_json::from_str(&win.build_content(&ctx, &api, &state, "darwin", true).unwrap())
                .unwrap();
        let leading2 = &tree2["root"]["children"][0]["children"][0]["children"][0];
        assert_eq!(leading2["children"][1]["props"]["disabled"], json!(false));

        win.nav_history_rename("/vault/B.md", "/vault/B2.md");
        assert_eq!(win.nav_back, vec!["/vault/A.md", "/vault/B2.md"]);
        win.nav_history_remove("/vault/A.md");
        assert_eq!(win.nav_back, vec!["/vault/B2.md"]);

        for i in 0..80 {
            win.nav_history_push(format!("/vault/{i}.md"));
        }
        assert_eq!(win.nav_back.len(), EditorWindow::MAX_NAV_HISTORY);
    }

    #[test]
    fn sidebar_selected_row_uses_theme_accent_and_move_menu_is_removed() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = VaultFile {
            path: "/vault/A.md".into(),
            rel_path: "A.md".into(),
            name: "A.md".into(),
            vault: "Demo".into(),
            vault_path: "/vault".into(),
            parent_dir: "/vault".into(),
            parent_name: "Demo".into(),
            mod_time_unix: 10,
        };
        let state = Arc::new(Mutex::new(ObsidianState {
            platform: "darwin".into(),
            vaults: vec![VaultInfo {
                name: "Demo".into(),
                path: "/vault".into(),
                writable: true,
            }],
            dirs: vec![],
            files: vec![file.clone()],
            favorites: HashSet::new(),
        }));

        let mut win = EditorWindow::new(file);
        win.panel = Panel::Browse;
        win.selected_dir.clear();
        let json_str = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        assert!(!json_str.contains("\"move\""));
        assert!(!json_str.contains("moveNote/"));

        let tree: Value = serde_json::from_str(&json_str).unwrap();
        let sidebar_choices = &tree["root"]["children"][0]["children"][1]["children"][0]["children"][2]["children"][0]["children"];
        let selected_row = sidebar_choices
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["key"].as_str().unwrap_or("").starts_with("open/"))
            .unwrap();
        assert_eq!(selected_row["props"]["style"]["backgroundColor"], json!("$accent"));
        assert!(selected_row["props"].get("hoverStyle").is_none());
        assert_eq!(
            selected_row["children"][0]["children"][0]["props"]["style"]["color"],
            json!("$accentText")
        );
    }
}
