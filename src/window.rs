use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use wox_plugin::{
    callback::WindowEventHandler, Context, CopyParams, CreateWindowOption, LogLevel,
    MatchStringsOption, OpenFolderOption, OpenUrlOption, SetSettingEdit, SetSettingsOption,
    ShowToastMsgOption, WindowAnchor, WindowCloseOption, WindowContent, WindowContentCommandOption,
    WindowContentUpdateOption, WindowEvent, WindowEventType, WindowHideOption, WindowOptions,
    WindowPresentation, WindowSaveFileOption, WindowSetOptionsOption, WindowShowOption, WoxApi,
};

use crate::bridge::{
    bridge_to_rich_markdown, find_backlinks, find_callout_in_blocks, percent_decode,
    unbridge_from_editor, BlockMap, CalloutBlock, CalloutSegment, CommentBlock, CustomBlock,
    EmbedMap, FootnoteMap, NoteEmbedBlock,
};
use crate::frontmatter::{
    extract_wikilink, is_tag_key, FrontmatterDoc, PropertyKind, PropertyValue,
};
use crate::sidebar::build_sidebar_rows;
use crate::vault::{
    create_folder, create_markdown_file, delete_entry, ensure_md_filename,
    ensure_vault_write_permission, is_markdown_path, is_path_within_dir, join_path,
    move_or_rename_note, path_basename, path_dirname, percent_encode, read_markdown_file,
    refresh_vault_write_flags, resolve_wikilink, sanitize_filename_stem, save_markdown_file,
    split_front_matter, strip_md_extension, toggle_favorite, update_file_metadata, ObsidianState,
    SaveOutcome, VaultFile,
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
}

#[derive(Debug, Clone)]
struct RenamePrompt {
    file_path: String,
    token: u64,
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

const READING_WINDOW_WIDTH: f64 = 660.0;
const BROWSE_WINDOW_WIDTH: f64 = 900.0;
const MIN_WINDOW_HEIGHT: f64 = 320.0;
const MIN_INITIAL_WINDOW_HEIGHT: f64 = 360.0;
const MAX_INITIAL_WINDOW_HEIGHT: f64 = 780.0;
const BASE_WINDOW_CHROME_HEIGHT: f64 = 140.0;
const BANNER_EXTRA_HEIGHT: f64 = 48.0;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClosedEventData {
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

fn obsidian_custom_link_schemes() -> Value {
    json!([
        "obsidian-wiki",
        "obsidian-tag",
        "obsidian-mark",
        "obsidian-comment",
        "obsidian-footnote",
    ])
}

fn obsidian_link_styles() -> Value {
    json!([
        {
            "scheme": "obsidian-wiki",
            "style": {
                "color": "$accent",
                "underline": false,
            }
        },
        {
            "scheme": "obsidian-tag",
            "style": {
                "color": "$accent",
                "backgroundColor": { "light": "#3b82f61f", "dark": "#60a5fa2e" },
                "borderColor": { "light": "#3b82f633", "dark": "#60a5fa44" },
                "borderWidth": 1,
                "borderRadius": "$radiusSm",
                "underline": false,
            }
        },
        {
            "scheme": "obsidian-mark",
            "interactive": false,
            "style": {
                "color": "$text",
                "backgroundColor": { "light": "#facc1555", "dark": "#eab30840" },
                "borderRadius": 3,
                "underline": false,
            }
        },
        {
            "scheme": "obsidian-comment",
            "interactive": false,
            "style": {
                "color": "$textSecondary",
                "italic": true,
                "underline": false,
            }
        },
        {
            "scheme": "obsidian-footnote",
            "style": {
                "color": "$accent",
                "backgroundColor": { "light": "#3b82f614", "dark": "#60a5fa22" },
                "borderRadius": 3,
                "underline": false,
            }
        }
    ])
}

struct CalloutPalette {
    icon: &'static str,
    accent: Value,
    background: Value,
    border: Value,
}

fn callout_palette(callout_type: &str) -> CalloutPalette {
    let (icon, light_accent, dark_accent, light_bg, dark_bg, light_border, dark_border) =
        match callout_type {
            "tip" | "hint" | "important" => (
                "control.lightbulb",
                "#0d9488",
                "#2dd4bf",
                "#0d948814",
                "#2dd4bf1c",
                "#0d948838",
                "#2dd4bf40",
            ),
            "warning" | "attention" | "caution" => (
                "control.warning",
                "#d97706",
                "#fb923c",
                "#d9770614",
                "#fb923c1c",
                "#d9770638",
                "#fb923c40",
            ),
            "success" | "check" | "done" => (
                "control.check-circle",
                "#16a34a",
                "#4ade80",
                "#16a34a14",
                "#4ade801c",
                "#16a34a38",
                "#4ade8040",
            ),
            "failure" | "fail" | "missing" | "error" | "bug" => (
                "control.error",
                "#dc2626",
                "#f87171",
                "#dc262614",
                "#f871711c",
                "#dc262638",
                "#f8717140",
            ),
            "danger" => (
                "control.bolt",
                "#dc2626",
                "#f87171",
                "#dc262614",
                "#f871711c",
                "#dc262638",
                "#f8717140",
            ),
            "question" | "help" | "faq" => (
                "action.tooltip",
                "#ca8a04",
                "#facc15",
                "#ca8a0414",
                "#facc151c",
                "#ca8a0438",
                "#facc1540",
            ),
            "abstract" | "summary" | "tldr" => (
                "control.list",
                "#0891b2",
                "#22d3ee",
                "#0891b214",
                "#22d3ee1c",
                "#0891b238",
                "#22d3ee40",
            ),
            "example" => (
                "control.code",
                "#7c3aed",
                "#a78bfa",
                "#7c3aed14",
                "#a78bfa1c",
                "#7c3aed38",
                "#a78bfa40",
            ),
            "quote" | "cite" => (
                "control.format-quote",
                "#64748b",
                "#94a3b8",
                "#64748b14",
                "#94a3b81c",
                "#64748b38",
                "#94a3b840",
            ),
            "info" => (
                "action.tooltip",
                "#0284c7",
                "#38bdf8",
                "#0284c714",
                "#38bdf81c",
                "#0284c738",
                "#38bdf840",
            ),
            "todo" => (
                "control.check-circle",
                "#0284c7",
                "#38bdf8",
                "#0284c714",
                "#38bdf81c",
                "#0284c738",
                "#38bdf840",
            ),
            _ => (
                "control.document",
                "#0284c7",
                "#38bdf8",
                "#0284c714",
                "#38bdf81c",
                "#0284c738",
                "#38bdf840",
            ),
        };
    CalloutPalette {
        icon,
        accent: json!({ "light": light_accent, "dark": dark_accent }),
        background: json!({ "light": light_bg, "dark": dark_bg }),
        border: json!({ "light": light_border, "dark": dark_border }),
    }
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

fn sidebar_section_header(title: &str, top_padding: u32) -> Node {
    Node {
        node_type: "row",
        key: None,
        props: Some(json!({
            "style": {
                "padding": { "left": 8, "right": 6, "top": top_padding, "bottom": 4 },
                "alignItems": "center",
            },
        })),
        children: Some(vec![Node {
            node_type: "text",
            key: None,
            props: Some(json!({
                "text": title,
                "style": {
                    "fontSize": 11,
                    "fontWeight": "semibold",
                    "color": "$textSecondary",
                    "maxLines": 1,
                },
            })),
            children: None,
        }]),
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
    frontmatter_doc: FrontmatterDoc,
    content: String,
    saved_full: String,
    version: String,
    truncated: bool,
    dirty: bool,
    conflict_message: Option<String>,
    props_expanded: bool,
    prop_edit_index: Option<usize>,
    prop_edit_text: String,
    prop_list_add_index: Option<usize>,
    prop_list_add_text: String,
    prop_adding: bool,
    prop_add_key: String,
    prop_add_val: String,
    prop_add_type: PropertyKind,
    panel: Panel,
    inline_input: Option<InlineInputMode>,
    inline_text: String,
    rename_dialog: Option<RenamePrompt>,
    rename_text: String,
    rename_sequence: u64,
    deletion: Option<DeletionPrompt>,
    deletion_sequence: u64,
    sequence: u64,
    minimum_width: f64,
    pinned: bool,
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
    block_map: BlockMap,
    custom_blocks: Vec<CustomBlock>,
    collapsed_blocks: HashMap<String, bool>,
    footnotes: FootnoteMap,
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
            frontmatter_doc: FrontmatterDoc::default(),
            content: String::new(),
            saved_full: String::new(),
            version: String::new(),
            truncated: false,
            dirty: false,
            conflict_message: None,
            props_expanded: false,
            prop_edit_index: None,
            prop_edit_text: String::new(),
            prop_list_add_index: None,
            prop_list_add_text: String::new(),
            prop_adding: false,
            prop_add_key: String::new(),
            prop_add_val: String::new(),
            prop_add_type: PropertyKind::Text,
            panel: Panel::None,
            inline_input: None,
            inline_text: String::new(),
            rename_dialog: None,
            rename_text: String::new(),
            rename_sequence: 0,
            deletion: None,
            deletion_sequence: 0,
            sequence: 0,
            minimum_width: 0.0,
            pinned: true,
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
            block_map: HashMap::new(),
            custom_blocks: Vec::new(),
            collapsed_blocks: HashMap::new(),
            footnotes: HashMap::new(),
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

    fn clear_prop_edit_state(&mut self) {
        self.prop_edit_index = None;
        self.prop_edit_text.clear();
        self.prop_list_add_index = None;
        self.prop_list_add_text.clear();
        self.prop_adding = false;
        self.prop_add_key.clear();
        self.prop_add_val.clear();
        self.prop_add_type = PropertyKind::Text;
    }

    fn load_from_disk(&mut self, ctx: &Context, api: &WoxApi) -> Result<(), String> {
        let loaded = read_markdown_file(ctx, api, &self.file.path)?;
        let (fm, body) = split_front_matter(&loaded.content);
        self.frontmatter = fm.to_string();
        self.frontmatter_doc = FrontmatterDoc::parse(fm);
        self.content = body.to_string();
        self.saved_full = loaded.content;
        self.version = loaded.version;
        self.truncated = loaded.truncated;
        self.dirty = false;
        self.conflict_message = None;
        self.clear_prop_edit_state();
        self.file.mod_time_unix = loaded.mod_time_unix;
        Ok(())
    }

    fn full_markdown(&self) -> String {
        format!("{}{}", self.frontmatter, self.content)
    }

    fn commit_frontmatter_change(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
    ) -> Result<(), String> {
        self.frontmatter = self.frontmatter_doc.serialize();
        self.dirty = true;
        if let Err(err) = self.save_current(ctx, api, state, false) {
            api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
        }
        self.render(ctx, api, state, platform)
    }

    fn open_or_create_wikilink(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        platform: &str,
        windows: &Arc<Mutex<ObsidianWindows>>,
        target: &str,
    ) -> Result<(), String> {
        let resolved = {
            let guard = state.lock().unwrap();
            resolve_wikilink(
                target,
                &self.file.vault_path,
                &self.file.parent_dir,
                &guard.files,
            )
            .cloned()
        };
        if let Some(next_file) = resolved {
            return self.switch_to_file(ctx, api, state, platform, next_file, windows);
        }
        let clean_target = target.split('#').next().unwrap_or(target).trim();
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
        Ok(())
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

    fn is_callout_collapsed(&self, callout: &CalloutBlock) -> bool {
        match callout.fold {
            Some(initially_expanded) => self
                .collapsed_blocks
                .get(&callout.slot_key)
                .copied()
                .unwrap_or(!initially_expanded),
            None => false,
        }
    }

    fn is_comment_collapsed(&self, slot_key: &str) -> bool {
        self.collapsed_blocks.get(slot_key).copied().unwrap_or(true)
    }

    fn build_callout_card(
        &self,
        callout: &CalloutBlock,
        schemes: &Value,
        link_styles: &Value,
    ) -> Node {
        let palette = callout_palette(&callout.callout_type);
        let collapsed = self.is_callout_collapsed(callout);

        let mut header_children = vec![
            Node {
                node_type: "image",
                key: None,
                props: Some(json!({
                    "icon": palette.icon,
                    "iconColorMode": "tint",
                    "style": {
                        "width": 15,
                        "height": 15,
                        "color": palette.accent,
                    },
                })),
                children: None,
            },
            Node {
                node_type: "text",
                key: None,
                props: Some(json!({
                    "text": callout.title,
                    "style": {
                        "flex": 1,
                        "fontSize": 14,
                        "fontWeight": "semibold",
                        "color": palette.accent,
                    },
                })),
                children: None,
            },
        ];

        let mut header_props = json!({
            "style": {
                "gap": 8,
                "alignItems": "center",
            },
        });
        if callout.fold.is_some() {
            header_props["label"] = json!(callout.title);
            header_props["onPress"] = handler_ref(&format!("toggleBlock/{}", callout.slot_key));
            let chevron = if collapsed {
                "control.chevron-right"
            } else {
                "control.chevron-down"
            };
            header_children.push(Node {
                node_type: "image",
                key: None,
                props: Some(json!({
                    "icon": chevron,
                    "iconColorMode": "tint",
                    "style": {
                        "width": 14,
                        "height": 14,
                        "color": palette.accent,
                    },
                })),
                children: None,
            });
        }

        let mut card_children = vec![Node {
            node_type: "row",
            key: Some(format!("{}/header", callout.slot_key)),
            props: Some(header_props),
            children: Some(header_children),
        }];

        if !collapsed {
            for (idx, seg) in callout.segments.iter().enumerate() {
                match seg {
                    CalloutSegment::Markdown(md) if !md.trim().is_empty() => {
                        card_children.push(Node {
                            node_type: "markdown",
                            key: Some(format!("{}/md/{idx}", callout.slot_key)),
                            props: Some(json!({
                                "content": md,
                                "customLinkSchemes": schemes,
                                "linkStyles": link_styles,
                                "onLinkPress": handler_ref("link"),
                            })),
                            children: None,
                        });
                    }
                    CalloutSegment::Callout(nested) => {
                        card_children.push(self.build_callout_card(nested, schemes, link_styles));
                    }
                    _ => {}
                }
            }
        }

        Node {
            node_type: "column",
            key: Some(callout.slot_key.clone()),
            props: Some(json!({
                "style": {
                    "backgroundColor": palette.background,
                    "borderColor": palette.border,
                    "borderWidth": 1,
                    "borderRadius": "$radiusMd",
                    "padding": { "left": 14, "right": 14, "top": 10, "bottom": 10 },
                    "gap": 6,
                    "alignItems": "stretch",
                },
            })),
            children: Some(card_children),
        }
    }

    fn build_note_embed_card(
        &self,
        embed: &NoteEmbedBlock,
        schemes: &Value,
        link_styles: &Value,
    ) -> Node {
        let mut card_children = vec![Node {
            node_type: "row",
            key: Some(format!("{}/header", embed.slot_key)),
            props: Some(json!({
                "label": embed.title,
                "onPress": handler_ref(&format!("openEmbed/{}", embed.slot_key)),
                "style": {
                    "gap": 8,
                    "alignItems": "center",
                },
            })),
            children: Some(vec![
                glyph_node("control.document", 14),
                Node {
                    node_type: "text",
                    key: None,
                    props: Some(json!({
                        "text": embed.title,
                        "style": {
                            "flex": 1,
                            "fontSize": 13,
                            "fontWeight": "semibold",
                            "color": "$text",
                        },
                    })),
                    children: None,
                },
                glyph_node("control.arrow-right", 13),
            ]),
        }];

        if embed.found && !embed.body_display_md.trim().is_empty() {
            card_children.push(Node {
                node_type: "markdown",
                key: Some(format!("{}/body", embed.slot_key)),
                props: Some(json!({
                    "content": embed.body_display_md,
                    "customLinkSchemes": schemes,
                    "linkStyles": link_styles,
                    "onLinkPress": handler_ref("link"),
                })),
                children: None,
            });
        } else if !embed.found {
            card_children.push(Node {
                node_type: "text",
                key: None,
                props: Some(json!({
                    "text": format!("[[{}]]", embed.wiki_target),
                    "style": {
                        "fontSize": 12,
                        "color": "$textSecondary",
                    },
                })),
                children: None,
            });
        }

        Node {
            node_type: "column",
            key: Some(embed.slot_key.clone()),
            props: Some(json!({
                "style": {
                    "backgroundColor": { "light": "#00000008", "dark": "#ffffff0a" },
                    "borderColor": "$border",
                    "borderWidth": 1,
                    "borderRadius": "$radiusMd",
                    "padding": { "left": 14, "right": 14, "top": 10, "bottom": 10 },
                    "gap": 8,
                    "alignItems": "stretch",
                },
            })),
            children: Some(card_children),
        }
    }

    fn build_comment_card(&self, comment: &CommentBlock) -> Node {
        let collapsed = self.is_comment_collapsed(&comment.slot_key);
        let chevron = if collapsed {
            "control.chevron-right"
        } else {
            "control.chevron-down"
        };
        let mut card_children = vec![Node {
            node_type: "row",
            key: Some(format!("{}/header", comment.slot_key)),
            props: Some(json!({
                "label": "Comment",
                "onPress": handler_ref(&format!("toggleBlock/{}", comment.slot_key)),
                "style": {
                    "gap": 6,
                    "alignItems": "center",
                },
            })),
            children: Some(vec![
                Node {
                    node_type: "text",
                    key: None,
                    props: Some(json!({
                        "text": "%% Comment",
                        "style": {
                            "flex": 1,
                            "fontSize": 12,
                            "color": "$textSecondary",
                        },
                    })),
                    children: None,
                },
                glyph_node(chevron, 13),
            ]),
        }];

        if !collapsed && !comment.text.trim().is_empty() {
            card_children.push(Node {
                node_type: "text",
                key: None,
                props: Some(json!({
                    "text": comment.text,
                    "style": {
                        "fontSize": 12,
                        "color": "$textSecondary",
                    },
                })),
                children: None,
            });
        }

        Node {
            node_type: "column",
            key: Some(comment.slot_key.clone()),
            props: Some(json!({
                "style": {
                    "backgroundColor": { "light": "#64748b0d", "dark": "#94a3b814" },
                    "borderColor": { "light": "#64748b26", "dark": "#94a3b82e" },
                    "borderWidth": 1,
                    "borderRadius": "$radiusSm",
                    "padding": { "left": 10, "right": 10, "top": 6, "bottom": 6 },
                    "gap": 4,
                    "alignItems": "stretch",
                },
            })),
            children: Some(card_children),
        }
    }

    fn build_custom_block_children(&self) -> Vec<Node> {
        let schemes = obsidian_custom_link_schemes();
        let link_styles = obsidian_link_styles();
        self.custom_blocks
            .iter()
            .map(|block| match block {
                CustomBlock::Callout(callout) => {
                    self.build_callout_card(callout, &schemes, &link_styles)
                }
                CustomBlock::NoteEmbed(embed) => {
                    self.build_note_embed_card(embed, &schemes, &link_styles)
                }
                CustomBlock::Comment(comment) => self.build_comment_card(comment),
            })
            .collect()
    }

    fn editor_display_value(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
    ) -> String {
        self.embed_map.clear();
        self.block_map.clear();
        self.custom_blocks.clear();
        self.footnotes.clear();
        if self.source_mode {
            return self.full_markdown();
        }
        let all_files = state.lock().unwrap().files.clone();
        bridge_to_rich_markdown(
            ctx,
            api,
            &self.content,
            &self.file,
            &all_files,
            &mut self.embed_map,
            &mut self.block_map,
            &mut self.custom_blocks,
            &mut self.footnotes,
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
            "editor_rename_confirm",
            "editor_toggle_groups",
            "group_favorites",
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
            "editor_properties",
            "editor_add_property",
            "editor_delete_property",
            "editor_edit_property",
            "editor_prop_key_placeholder",
            "editor_prop_val_placeholder",
            "editor_prop_list_placeholder",
            "editor_prop_add_confirm",
            "editor_prop_save",
            "editor_prop_empty",
            "editor_prop_complex",
            "editor_prop_source_btn",
            "editor_prop_type_text",
            "editor_prop_type_list",
            "editor_prop_type_bool",
            "editor_prop_duplicate_key",
            "editor_toggle_properties",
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
        let exp_raw = api.get_setting(ctx, "sidebar.expanded");
        if !exp_raw.is_empty() {
            if let Ok(map) = serde_json::from_str::<HashMap<String, bool>>(&exp_raw) {
                self.expanded = map;
            }
        }
        self.expand_ancestors(&self.file.clone());

        self.zoom = parse_zoom(&api.get_setting(ctx, "editor.zoom"));
        self.props_expanded = false;
        self.pinned = true;
        let view_mode = api.get_setting(ctx, "defaultViewMode");
        self.source_mode = view_mode == "source";

        let minimum_width = if self.panel.is_some() { 716.0 } else { 460.0 };
        self.minimum_width = minimum_width;
        let initial_width = if self.panel.is_some() {
            BROWSE_WINDOW_WIDTH
        } else {
            READING_WINDOW_WIDTH
        }
        .max(minimum_width);
        let editor_pane_width = if self.panel.is_some() {
            initial_width - 256.0
        } else {
            initial_width
        };
        let has_banner = self.conflict_message.is_some() || self.truncated || !self.writable;
        let props_extra = self.estimate_properties_panel_height();
        let initial_height = estimate_reading_window_height(
            &self.content,
            editor_pane_width,
            self.zoom,
            has_banner,
            props_extra,
        );

        let content_json = self.build_content(ctx, api, state, platform, true)?;
        let win_title = self.window_title();
        let created = api.create_window(
            ctx,
            CreateWindowOption {
                content: WindowContent::wox_view(content_json),
                window: WindowOptions {
                    maximized: false,
                    bounds: None,
                    title: win_title,
                    min_width: Some(minimum_width),
                    min_height: Some(MIN_WINDOW_HEIGHT),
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
        if !self.source_mode && self.can_edit() {
            menu_items.push(menu_action(
                self.label("editor_add_property"),
                "propAddStart",
                "control.add",
                None,
            ));
        }
        if !self.source_mode && !self.frontmatter_doc.properties.is_empty() {
            menu_items.push(menu_action(
                self.label("editor_toggle_properties"),
                "toggleProps",
                "control.document",
                None,
            ));
        }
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
                    let metadata_snap = state.lock().unwrap().metadata.clone();
                    let candidates: Vec<String> = md_files
                        .iter()
                        .map(|f| {
                            let mut parts = vec![
                                strip_md_extension(&f.name).to_string(),
                                f.rel_path.clone(),
                            ];
                            if let Some(meta) = metadata_snap.get(&f.path) {
                                for alias in &meta.aliases {
                                    parts.push(alias.clone());
                                }
                                for tag in &meta.tags {
                                    parts.push(format!("#{tag}"));
                                }
                            }
                            parts.join(" ")
                        })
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
                        choices.push(sidebar_section_header(self.label("group_favorites"), 4));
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
                                node_type: "column",
                                key: Some(fkey),
                                props: Some(json!({
                                    "label": lbl,
                                    "tooltip": lbl,
                                    "tooltipOnlyWhenTruncated": true,
                                    "shortcuts": tree_shortcuts,
                                    "contextMenu": note_menu(&f.path, &tok),
                                    "onPress": handler_ref(&format!("open/{tok}")),
                                    "style": { "height": 34, "width": 224, "padding": { "left": 8, "right": 6 }, "justifyContent": "center", "borderRadius": 5 },
                                    "hoverStyle": { "backgroundColor": "$hover" },
                                    "focusStyle": { "borderColor": "$focus", "borderWidth": 1 },
                                })),
                                children: Some(vec![Node {
                                    node_type: "row",
                                    key: None,
                                    props: Some(json!({ "style": { "gap": 6, "alignItems": "center" } })),
                                    children: Some(vec![glyph_node_colored("action.star", 14, "#F5A623"), text_node(&lbl)]),
                                }]),
                            });
                        }
                        choices.push(sidebar_section_header(self.label("editor_all_notes"), 10));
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
                    choices.push(sidebar_section_header(self.label("editor_backlinks"), 10));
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
                            node_type: "column",
                            key: Some(bkey),
                            props: Some(json!({
                                "label": lbl,
                                "tooltip": bf.rel_path,
                                "tooltipOnlyWhenTruncated": true,
                                "shortcuts": tree_shortcuts,
                                "contextMenu": note_menu(&bf.path, &tok),
                                "onPress": handler_ref(&format!("open/{tok}")),
                                "style": { "height": 34, "width": 224, "padding": { "left": 8, "right": 6 }, "justifyContent": "center", "borderRadius": 5 },
                                "hoverStyle": { "backgroundColor": "$hover" },
                                "focusStyle": { "borderColor": "$focus", "borderWidth": 1 },
                            })),
                            children: Some(vec![Node {
                                node_type: "row",
                                key: None,
                                props: Some(json!({ "style": { "gap": 6, "alignItems": "center" } })),
                                children: Some(vec![glyph_node("control.link", 14), text_node(&lbl)]),
                            }]),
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

        if !self.source_mode && (!self.frontmatter_doc.properties.is_empty() || self.prop_adding) {
            editor_column_children.push(self.build_properties_panel());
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
            "customLinkSchemes": obsidian_custom_link_schemes(),
            "linkStyles": obsidian_link_styles(),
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
        let editor_children = if !self.source_mode && !self.custom_blocks.is_empty() {
            Some(self.build_custom_block_children())
        } else {
            None
        };
        editor_column_children.push(Node {
            node_type: "markdown-editor",
            key: Some(self.editor_key.clone()),
            props: Some(editor_props),
            children: editor_children,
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

        if let Some(prompt) = &self.rename_dialog {
            let input_key = format!("renameInput-{}", prompt.token);
            layers.push(Node {
                node_type: "column",
                key: Some(format!("rename-dialog-{}", prompt.token)),
                props: Some(json!({
                    "shortcuts": [{ "key": "escape", "onPress": handler_ref("renameCancel") }],
                    "style": {
                        "left": 0,
                        "top": 0,
                        "right": 0,
                        "bottom": 0,
                        "backgroundColor": "#00000064",
                            // Stretch the overlay's content area first. A centered column
                            // shrink-wraps to the dialog card, so the card would otherwise
                            // stay at the overlay's leading padding instead of the window
                            // center.
                            "alignItems": "stretch",
                        "justifyContent": "center",
                        "padding": 16,
                    },
                })),
                children: Some(vec![Node {
                    node_type: "column",
                    key: None,
                    props: Some(json!({
                        "style": {
                            "width": 380,
                            "alignSelf": "center",
                            "padding": 20,
                            "gap": 14,
                            "alignItems": "stretch",
                            "borderRadius": 14,
                            "borderWidth": 1,
                            "backgroundColor": "$background",
                            "borderColor": "$border",
                            "shadow": "lg",
                        },
                    })),
                    children: Some(vec![
                        Node {
                            node_type: "text",
                            key: None,
                            props: Some(json!({
                                "text": self.label("editor_rename_note"),
                                "style": {
                                    "fontSize": 16,
                                    "fontWeight": "semibold",
                                    "color": "$text",
                                },
                            })),
                            children: None,
                        },
                        Node {
                            node_type: "text-field",
                            key: Some(input_key),
                            props: Some(json!({
                                "value": self.rename_text,
                                "placeholder": self.label("editor_rename_placeholder"),
                                "autofocus": true,
                                "onChange": handler_ref("renameChange"),
                                "onSubmit": handler_ref("renameSubmit"),
                                "shortcuts": [{ "key": "escape", "onPress": handler_ref("renameCancel") }],
                                "style": { "height": 34 },
                            })),
                            children: None,
                        },
                        Node {
                            node_type: "row",
                            key: None,
                            props: Some(json!({
                                "style": { "justifyContent": "end", "gap": 8 },
                            })),
                            children: Some(vec![
                                Node {
                                    node_type: "button",
                                    key: Some("renameCancelBtn".to_string()),
                                    props: Some(json!({
                                        "label": self.label("confirm_cancel"),
                                        "variant": "secondary",
                                        "onPress": handler_ref("renameCancel"),
                                    })),
                                    children: None,
                                },
                                Node {
                                    node_type: "button",
                                    key: Some("renameSubmitBtn".to_string()),
                                    props: Some(json!({
                                        "label": self.label("editor_rename_confirm"),
                                        "variant": "primary",
                                        "onPress": handler_ref("renameSubmit"),
                                    })),
                                    children: None,
                                },
                            ]),
                        },
                    ]),
                }]),
            });
        }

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

    fn save_current(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        force: bool,
    ) -> Result<(), String> {
        if !self.can_edit() {
            return Ok(());
        }
        let full = self.full_markdown();
        if !force && !self.dirty && full == self.saved_full {
            return Ok(());
        }
        let expected = if force { None } else { Some(self.version.as_str()) };
        match save_markdown_file(ctx, api, &self.file.path, &full, expected) {
            SaveOutcome::Saved {
                version,
                mod_time_unix,
            } => {
                self.version = version;
                self.saved_full = full;
                self.file.mod_time_unix = mod_time_unix;
                self.dirty = false;
                self.conflict_message = None;
                update_file_metadata(
                    ctx,
                    api,
                    state,
                    &self.file.path,
                    mod_time_unix,
                    &self.frontmatter_doc,
                );
                Ok(())
            }
            SaveOutcome::Conflict { err_msg, .. } => {
                self.conflict_message = Some(err_msg);
                Ok(())
            }
            SaveOutcome::Error { err_msg, .. } => Err(err_msg),
        }
    }

    fn export_file(
        &mut self,
        ctx: &Context,
        api: &WoxApi,
        state: &Arc<Mutex<ObsidianState>>,
        format: ExportFormat,
    ) -> Result<(), String> {
        let _ = self.save_current(ctx, api, state, false);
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
                    if self.source_mode {
                        if last_md != self.saved_full {
                            let (fm, body) = split_front_matter(&last_md);
                            self.frontmatter = fm.to_string();
                            self.frontmatter_doc = FrontmatterDoc::parse(fm);
                            self.content = body.to_string();
                            self.dirty = true;
                        }
                    } else {
                        let native_md =
                            unbridge_from_editor(&last_md, &self.embed_map, &self.block_map);
                        if format!("{}{}", self.frontmatter, native_md) != self.saved_full {
                            self.content = native_md;
                            self.dirty = true;
                        }
                    }
                }
                if self.dirty && self.can_edit() {
                    self.save_current(ctx, api, state, false)?;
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
                let changed = if self.source_mode {
                    if md != self.saved_full {
                        let (fm, body) = split_front_matter(md);
                        self.frontmatter = fm.to_string();
                        self.frontmatter_doc = FrontmatterDoc::parse(fm);
                        self.content = body.to_string();
                        true
                    } else {
                        false
                    }
                } else {
                    let native_md = unbridge_from_editor(md, &self.embed_map, &self.block_map);
                    if format!("{}{}", self.frontmatter, native_md) != self.saved_full {
                        self.content = native_md;
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    self.dirty = true;
                    let had_conflict = self.conflict_message.is_some();
                    if let Err(err) = self.save_current(ctx, api, state, false) {
                        api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                    } else if had_conflict != self.conflict_message.is_some() {
                        self.render(ctx, api, state, platform)?;
                    }
                }
            }
            return Ok(());
        }

        // Properties panel inline text-field onChange handlers (must NOT call render()).
        if id == "propEditChange" {
            self.prop_edit_text = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        }
        if id == "propListChange" {
            self.prop_list_add_text = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        }
        if id == "propAddKeyChange" {
            self.prop_add_key = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        }
        if id == "propAddValChange" {
            self.prop_add_val = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        }

        if id == "toggleProps" {
            self.props_expanded = !self.props_expanded;
            return self.render(ctx, api, state, platform);
        }

        if let Some(slot_key) = id.strip_prefix("toggleBlock/") {
            if let Some(callout) = find_callout_in_blocks(&self.custom_blocks, slot_key).cloned() {
                if callout.fold.is_some() {
                    let next_collapsed = !self.is_callout_collapsed(&callout);
                    self.collapsed_blocks.insert(callout.slot_key, next_collapsed);
                    return self.render(ctx, api, state, platform);
                }
                return Ok(());
            }
            if self
                .custom_blocks
                .iter()
                .any(|b| matches!(b, CustomBlock::Comment(c) if c.slot_key == slot_key))
            {
                let next_collapsed = !self.is_comment_collapsed(slot_key);
                self.collapsed_blocks
                    .insert(slot_key.to_string(), next_collapsed);
                return self.render(ctx, api, state, platform);
            }
            return Ok(());
        }

        if id == "propEditCancel" {
            self.prop_edit_index = None;
            self.prop_edit_text.clear();
            return self.render(ctx, api, state, platform);
        }
        if id == "propListCancel" {
            self.prop_list_add_index = None;
            self.prop_list_add_text.clear();
            return self.render(ctx, api, state, platform);
        }
        if id == "propAddCancel" {
            self.prop_adding = false;
            self.prop_add_key.clear();
            self.prop_add_val.clear();
            self.prop_add_type = PropertyKind::Text;
            return self.render(ctx, api, state, platform);
        }

        if id == "propAddStart" && self.can_edit() {
            self.prop_edit_index = None;
            self.prop_list_add_index = None;
            self.prop_adding = true;
            self.props_expanded = true;
            self.prop_add_key.clear();
            self.prop_add_val.clear();
            self.prop_add_type = PropertyKind::Text;
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, "propAddKey");
            return Ok(());
        }
        if let Some(kind_str) = id.strip_prefix("propAddType/") {
            if self.can_edit() {
                let target = match kind_str {
                    "text" => Some(PropertyKind::Text),
                    "list" => Some(PropertyKind::List),
                    "bool" => Some(PropertyKind::Bool),
                    _ => None,
                };
                if let Some(kind) = target {
                    self.prop_add_type = kind;
                    return self.render(ctx, api, state, platform);
                }
            }
            return Ok(());
        }
        if id == "propAddSubmit" && self.can_edit() {
            let key = self.prop_add_key.trim().to_string();
            if key.is_empty() {
                self.prop_adding = false;
                return self.render(ctx, api, state, platform);
            }
            let val_str = self.prop_add_val.trim();
            let prop_val = match self.prop_add_type {
                PropertyKind::Bool => PropertyValue::Bool(
                    val_str.eq_ignore_ascii_case("true") || val_str == "1",
                ),
                PropertyKind::List => {
                    let items: Vec<String> = val_str
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .collect();
                    PropertyValue::List(items)
                }
                PropertyKind::Text => {
                    if val_str.is_empty() {
                        PropertyValue::Empty
                    } else {
                        PropertyValue::Text(val_str.to_string())
                    }
                }
            };
            if self.frontmatter_doc.add_property(key.clone(), prop_val).is_err() {
                let msg = self
                    .label("editor_prop_duplicate_key")
                    .replace("%s", &key);
                api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
                return Ok(());
            }
            self.prop_adding = false;
            self.prop_add_key.clear();
            self.prop_add_val.clear();
            self.prop_add_type = PropertyKind::Text;
            return self.commit_frontmatter_change(ctx, api, state, platform);
        }

        if let Some(idx_str) = id.strip_prefix("propEditStart/") {
            if self.can_edit() {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    if let Some(prop) = self.frontmatter_doc.properties.get(idx) {
                        if !matches!(prop.value, PropertyValue::Raw(_)) {
                            self.prop_edit_index = Some(idx);
                            self.prop_edit_text = prop.value.display_scalar();
                            self.prop_list_add_index = None;
                            self.prop_adding = false;
                            self.render(ctx, api, state, platform)?;
                            self.focus_key(ctx, api, &format!("propEditInput-{idx}"));
                            return Ok(());
                        }
                    }
                }
            }
            return Ok(());
        }
        if id == "propEditSubmit" && self.can_edit() {
            if let Some(idx) = self.prop_edit_index.take() {
                let arg_val = args.first().and_then(|v| v.as_str()).map(str::to_string);
                let raw = arg_val.unwrap_or_else(|| self.prop_edit_text.clone());
                self.prop_edit_text.clear();
                let trimmed = raw.trim();
                let next = if trimmed.is_empty() {
                    PropertyValue::Empty
                } else {
                    PropertyValue::Text(trimmed.to_string())
                };
                self.frontmatter_doc.set_property_value(idx, next);
                return self.commit_frontmatter_change(ctx, api, state, platform);
            }
            return Ok(());
        }

        if let Some(idx_str) = id.strip_prefix("propToggle/") {
            if self.can_edit() {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    if let Some(PropertyValue::Bool(b)) =
                        self.frontmatter_doc.properties.get(idx).map(|p| &p.value)
                    {
                        self.frontmatter_doc
                            .set_property_value(idx, PropertyValue::Bool(!*b));
                        return self.commit_frontmatter_change(ctx, api, state, platform);
                    }
                }
            }
            return Ok(());
        }

        if let Some(idx_str) = id.strip_prefix("propDel/") {
            if self.can_edit() {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    self.frontmatter_doc.remove_property(idx);
                    if self.prop_edit_index == Some(idx) {
                        self.prop_edit_index = None;
                        self.prop_edit_text.clear();
                    }
                    if self.prop_list_add_index == Some(idx) {
                        self.prop_list_add_index = None;
                        self.prop_list_add_text.clear();
                    }
                    return self.commit_frontmatter_change(ctx, api, state, platform);
                }
            }
            return Ok(());
        }

        if let Some(rest) = id.strip_prefix("propType/") {
            if self.can_edit() {
                if let Some((idx_str, kind_str)) = rest.split_once('/') {
                    if let Ok(idx) = idx_str.parse::<usize>() {
                        let target = match kind_str {
                            "text" => Some(PropertyKind::Text),
                            "list" => Some(PropertyKind::List),
                            "bool" => Some(PropertyKind::Bool),
                            _ => None,
                        };
                        if let Some(kind) = target {
                            self.frontmatter_doc.change_property_type(idx, kind);
                            self.prop_edit_index = None;
                            return self.commit_frontmatter_change(ctx, api, state, platform);
                        }
                    }
                }
            }
            return Ok(());
        }

        if let Some(idx_str) = id.strip_prefix("propListStart/") {
            if self.can_edit() {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    self.prop_list_add_index = Some(idx);
                    self.prop_list_add_text.clear();
                    self.prop_edit_index = None;
                    self.prop_adding = false;
                    self.render(ctx, api, state, platform)?;
                    self.focus_key(ctx, api, &format!("propListInput-{idx}"));
                    return Ok(());
                }
            }
            return Ok(());
        }
        if id == "propListSubmit" && self.can_edit() {
            if let Some(idx) = self.prop_list_add_index.take() {
                let arg_val = args.first().and_then(|v| v.as_str()).map(str::to_string);
                let raw = arg_val.unwrap_or_else(|| self.prop_list_add_text.clone());
                self.prop_list_add_text.clear();
                if !raw.trim().is_empty() {
                    self.frontmatter_doc.add_list_item(idx, raw);
                    return self.commit_frontmatter_change(ctx, api, state, platform);
                }
                return self.render(ctx, api, state, platform);
            }
            return Ok(());
        }

        if let Some(rest) = id.strip_prefix("propListDel/") {
            if self.can_edit() {
                if let Some((idx_str, item_str)) = rest.split_once('/') {
                    if let (Ok(idx), Ok(item_idx)) =
                        (idx_str.parse::<usize>(), item_str.parse::<usize>())
                    {
                        self.frontmatter_doc.remove_list_item(idx, item_idx);
                        return self.commit_frontmatter_change(ctx, api, state, platform);
                    }
                }
            }
            return Ok(());
        }

        if let Some(idx_str) = id.strip_prefix("propLink/") {
            if let Ok(idx) = idx_str.parse::<usize>() {
                let target = self
                    .frontmatter_doc
                    .properties
                    .get(idx)
                    .and_then(|p| match &p.value {
                        PropertyValue::Text(s) => extract_wikilink(s).map(|(t, _)| t),
                        _ => None,
                    });
                if let Some(t) = target {
                    return self.open_or_create_wikilink(ctx, api, state, platform, windows, &t);
                }
            }
            return Ok(());
        }

        if let Some(rest) = id.strip_prefix("propListLink/") {
            if let Some((idx_str, item_str)) = rest.split_once('/') {
                if let (Ok(idx), Ok(item_idx)) =
                    (idx_str.parse::<usize>(), item_str.parse::<usize>())
                {
                    let target = self
                        .frontmatter_doc
                        .properties
                        .get(idx)
                        .and_then(|p| match &p.value {
                            PropertyValue::List(items) => {
                                items.get(item_idx).and_then(|s| extract_wikilink(s)).map(|(t, _)| t)
                            }
                            _ => None,
                        });
                    if let Some(t) = target {
                        return self.open_or_create_wikilink(ctx, api, state, platform, windows, &t);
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
            self.collapsed_blocks.clear();
            self.revision += 1;
            return self.render(ctx, api, state, platform);
        }

        if id == "conflictForceSave" {
            self.save_current(ctx, api, state, true)?;
            return self.render(ctx, api, state, platform);
        }

        // Flush pending edits before navigating or mutating files.
        if self.dirty && self.can_edit() {
            let _ = self.save_current(ctx, api, state, false);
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

        if id == "renameChange" {
            self.rename_text = args
                .first()
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Ok(());
        }
        if id == "renameCancel" {
            self.rename_dialog = None;
            self.rename_text.clear();
            return self.render(ctx, api, state, platform);
        }
        if id == "renameSubmit" {
            let Some(prompt) = self.rename_dialog.clone() else {
                return Ok(());
            };
            let arg_name = args.first().and_then(|v| v.as_str()).map(str::trim);
            let raw_name = match arg_name {
                Some(s) if !s.is_empty() => s.to_string(),
                _ => self.rename_text.trim().to_string(),
            };
            if raw_name.is_empty() {
                self.rename_dialog = None;
                self.rename_text.clear();
                return self.render(ctx, api, state, platform);
            }
            let new_name = match ensure_md_filename(&raw_name) {
                Ok(n) => n,
                Err(err) => {
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                    return Ok(());
                }
            };
            if new_name == path_basename(&prompt.file_path) {
                self.rename_dialog = None;
                self.rename_text.clear();
                return self.render(ctx, api, state, platform);
            }
            let vault_path = self.vault_for_path(state, &prompt.file_path);
            if !ensure_vault_write_permission(ctx, api, state, &vault_path)? {
                api.show_toast_msg(
                    ctx,
                    ShowToastMsgOption::new(self.label("write_permission_denied")),
                );
                return Ok(());
            }
            let dst_path = join_path(&path_dirname(&prompt.file_path), &new_name);
            match move_or_rename_note(ctx, api, state, &prompt.file_path, &dst_path) {
                Ok(moved) => {
                    self.nav_history_rename(&prompt.file_path, &moved.path);
                    self.rename_dialog = None;
                    self.rename_text.clear();
                    if prompt.file_path == self.file.path {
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
                }
                Err(err) => {
                    api.show_toast_msg(ctx, ShowToastMsgOption::new(err));
                }
            }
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
            self.inline_input = None;
            self.rename_sequence += 1;
            let token = self.rename_sequence;
            self.rename_dialog = Some(RenamePrompt { file_path, token });
            self.rename_text = stem;
            self.render(ctx, api, state, platform)?;
            self.focus_key(ctx, api, &format!("renameInput-{token}"));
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
                self.export_file(ctx, api, state, fmt)?;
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
            self.clear_prop_edit_state();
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
        } else if id == "browse" {
            self.panel = if self.panel == Panel::Browse {
                Panel::None
            } else {
                Panel::Browse
            };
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
        }

        if let Some(slot_key) = id.strip_prefix("openEmbed/") {
            let target = self.custom_blocks.iter().find_map(|b| match b {
                CustomBlock::NoteEmbed(embed) if embed.slot_key == slot_key => {
                    Some(embed.wiki_target.clone())
                }
                _ => None,
            });
            if let Some(wiki_target) = target {
                return self.open_or_create_wikilink(
                    ctx,
                    api,
                    state,
                    platform,
                    windows,
                    &wiki_target,
                );
            }
            return Ok(());
        }

        if id == "link" {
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
            if let Some(encoded) = url.strip_prefix("obsidian-tag:") {
                let tag = percent_decode(encoded);
                self.panel = Panel::Browse;
                self.search = format!("#{tag}");
                self.search_index = 0;
                self.search_navigating = true;
                self.shown = 80;
                return self.render(ctx, api, state, platform);
            }
            if let Some(encoded) = url.strip_prefix("obsidian-footnote:") {
                let foot_id = percent_decode(encoded);
                let msg = match self.footnotes.get(&foot_id) {
                    Some(def) if !def.is_empty() => format!("[^{foot_id}]: {def}"),
                    _ => format!("[^{foot_id}]"),
                };
                api.show_toast_msg(ctx, ShowToastMsgOption::new(msg));
                return Ok(());
            }
            let Some(encoded) = url.strip_prefix("obsidian-wiki:") else {
                return Ok(());
            };
            let target = percent_decode(encoded);
            return self.open_or_create_wikilink(ctx, api, state, platform, windows, &target);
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
            self.save_current(ctx, api, state, false)?;
        }
        let loaded = read_markdown_file(ctx, api, &next.path)?;
        let (fm, body) = split_front_matter(&loaded.content);
        self.file = next.clone();
        self.editor_key = format!("ed/{}", self.tokens.token_for(&next.path));
        self.frontmatter = fm.to_string();
        self.frontmatter_doc = FrontmatterDoc::parse(fm);
        self.content = body.to_string();
        self.saved_full = loaded.content;
        self.version = loaded.version;
        self.truncated = loaded.truncated;
        self.dirty = false;
        self.conflict_message = None;
        self.clear_prop_edit_state();
        self.clear_completion_state();
        self.collapsed_blocks.clear();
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
            let metadata_snap = state.lock().unwrap().metadata.clone();
            let candidates: Vec<String> = md_files
                .iter()
                .map(|f| {
                    let mut parts = vec![
                        strip_md_extension(&f.name).to_string(),
                        f.rel_path.clone(),
                    ];
                    if let Some(meta) = metadata_snap.get(&f.path) {
                        for alias in &meta.aliases {
                            parts.push(alias.clone());
                        }
                    }
                    parts.join(" ")
                })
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
    fn estimate_properties_panel_height(&self) -> f64 {
        if self.source_mode || (self.frontmatter_doc.properties.is_empty() && !self.prop_adding) {
            return 0.0;
        }
        let header = 28.0;
        if !self.props_expanded && !self.prop_adding {
            return header + 6.0;
        }
        let rows_h = (self.frontmatter_doc.properties.len() as f64 * 28.0).min(184.0);
        let footer_h = if self.can_edit() {
            if self.prop_adding { 32.0 } else { 28.0 }
        } else {
            0.0
        };
        header + rows_h + footer_h + 12.0
    }

    fn prop_type_icon(kind: PropertyKind) -> &'static str {
        match kind {
            PropertyKind::Text => "control.article",
            PropertyKind::List => "control.menu",
            PropertyKind::Bool => "control.edit",
        }
    }

    fn prop_type_menu_button(
        key: &str,
        tooltip: &str,
        icon: &str,
        menu_items: Vec<Value>,
    ) -> Node {
        let mut node = icon_button(tooltip, icon, key, 22);
        if let Some(props) = node.props.as_mut().and_then(|v| v.as_object_mut()) {
            props.remove("onPress");
            props.insert("menuOnPress".to_string(), json!(true));
            props.insert("contextMenu".to_string(), json!(menu_items));
        }
        node
    }

    fn prop_type_label(&self, kind: PropertyKind) -> &str {
        match kind {
            PropertyKind::Text => self.label("editor_prop_type_text"),
            PropertyKind::List => self.label("editor_prop_type_list"),
            PropertyKind::Bool => self.label("editor_prop_type_bool"),
        }
    }

    fn build_properties_panel(&self) -> Node {
        let count = self.frontmatter_doc.properties.len();
        let expanded = self.props_expanded || self.prop_adding;
        let can_edit = self.can_edit();

        let mut header_left = vec![
            glyph_node(
                if expanded {
                    "control.chevron-down"
                } else {
                    "control.chevron-right"
                },
                11,
            ),
            Node {
                node_type: "text",
                key: None,
                props: Some(json!({
                    "text": self.label("editor_properties"),
                    "style": {
                        "fontSize": 12,
                        "color": "$textSecondary",
                        "maxLines": 1,
                    },
                })),
                children: None,
            },
        ];
        if !expanded {
            let summary = self.frontmatter_doc.summary_line(2);
            if !summary.is_empty() {
                header_left.push(Node {
                    node_type: "text",
                    key: None,
                    props: Some(json!({
                        "text": summary,
                        "style": {
                            "fontSize": 12,
                            "color": "$textSecondary",
                            "maxLines": 1,
                            "flex": 1,
                        },
                    })),
                    children: None,
                });
            }
        }

        let header_row = Node {
            node_type: "column",
            key: Some("props-header".to_string()),
            props: Some(json!({
                "onPress": handler_ref("toggleProps"),
                "hoverStyle": { "backgroundColor": "$hover" },
                "style": {
                    "height": 28,
                    "justifyContent": "center",
                    "padding": { "left": 4, "right": 6 },
                    "borderRadius": 5,
                },
            })),
            children: Some(vec![Node {
                node_type: "row",
                key: None,
                props: Some(json!({
                    "style": {
                        "gap": 6,
                        "alignItems": "center",
                    },
                })),
                children: Some(header_left),
            }]),
        };

        let mut panel_children = vec![header_row];

        if expanded {
            let mut rows: Vec<Node> = Vec::with_capacity(count);
            for (idx, prop) in self.frontmatter_doc.properties.iter().enumerate() {
                let is_editing = self.prop_edit_index == Some(idx);
                let is_raw = matches!(prop.value, PropertyValue::Raw(_));
                let is_tags = is_tag_key(&prop.key);

                let current_kind = match &prop.value {
                    PropertyValue::List(_) => Some(PropertyKind::List),
                    PropertyValue::Bool(_) => Some(PropertyKind::Bool),
                    PropertyValue::Raw(_) => None,
                    _ => Some(PropertyKind::Text),
                };
                let prop_icon = match &prop.value {
                    PropertyValue::List(_) => "control.menu",
                    PropertyValue::Bool(_) => "control.edit",
                    PropertyValue::Raw(_) => "control.code",
                    PropertyValue::Text(s) if extract_wikilink(s).is_some() => "control.link",
                    _ => "control.article",
                };

                let type_prefix = |kind: PropertyKind| {
                    if current_kind == Some(kind) {
                        format!("✓ {}", self.prop_type_label(kind))
                    } else {
                        self.prop_type_label(kind).to_string()
                    }
                };
                let leading_icon = if can_edit && !is_raw {
                    let tooltip = current_kind
                        .map(|k| self.prop_type_label(k))
                        .unwrap_or(self.label("editor_prop_type_text"));
                    let items = vec![
                        menu_action(
                            &type_prefix(PropertyKind::Text),
                            &format!("propType/{idx}/text"),
                            Self::prop_type_icon(PropertyKind::Text),
                            None,
                        ),
                        menu_action(
                            &type_prefix(PropertyKind::List),
                            &format!("propType/{idx}/list"),
                            Self::prop_type_icon(PropertyKind::List),
                            None,
                        ),
                        menu_action(
                            &type_prefix(PropertyKind::Bool),
                            &format!("propType/{idx}/bool"),
                            Self::prop_type_icon(PropertyKind::Bool),
                            None,
                        ),
                        menu_action(
                            self.label("editor_delete_property"),
                            &format!("propDel/{idx}"),
                            "control.delete",
                            Some("$error"),
                        ),
                    ];
                    Self::prop_type_menu_button(
                        &format!("propTypeMenu/{idx}"),
                        tooltip,
                        prop_icon,
                        items,
                    )
                } else {
                    glyph_node(prop_icon, 12)
                };

                let key_node = Node {
                    node_type: "row",
                    key: None,
                    props: Some(json!({
                        "tooltip": prop.key,
                        "tooltipOnlyWhenTruncated": true,
                        "style": {
                            "width": 128,
                            "gap": 4,
                            "alignItems": "center",
                        },
                    })),
                    children: Some(vec![
                        leading_icon,
                        Node {
                            node_type: "text",
                            key: None,
                            props: Some(json!({
                                "text": prop.key,
                                "style": {
                                    "fontSize": 12,
                                    "color": "$textSecondary",
                                    "maxLines": 1,
                                },
                            })),
                            children: None,
                        },
                    ]),
                };

                let val_node = if is_editing {
                    let mut input = field_node(
                        "propEditChange",
                        self.label("editor_prop_val_placeholder"),
                        "propEditSubmit",
                        &self.prop_edit_text,
                    );
                    input.key = Some(format!("propEditInput-{idx}"));
                    if let Some(p) = input.props.as_mut().and_then(|v| v.as_object_mut()) {
                        p.insert("autofocus".to_string(), json!(true));
                        p.insert(
                            "shortcuts".to_string(),
                            json!([{ "key": "escape", "onPress": handler_ref("propEditCancel") }]),
                        );
                        p.insert(
                            "style".to_string(),
                            json!({
                                "flex": 1,
                                "height": 32,
                                "borderRadius": 8,
                                "borderColor": "#00000000",
                                "backgroundColor": { "light": "#0000000d", "dark": "#ffffff0f" },
                            }),
                        );
                    }
                    Node {
                        node_type: "row",
                        key: None,
                        props: Some(json!({ "style": { "flex": 1, "alignItems": "center" } })),
                        children: Some(vec![input]),
                    }
                } else {
                    match &prop.value {
                        PropertyValue::Bool(b) => {
                            let mut box_style = json!({
                                "width": 15,
                                "height": 15,
                                "borderRadius": 4,
                                "borderWidth": 1,
                                "alignItems": "center",
                                "justifyContent": "center",
                            });
                            if *b {
                                box_style["backgroundColor"] = json!("$accent");
                                box_style["borderColor"] = json!("$accent");
                            } else {
                                box_style["borderColor"] = json!("$border");
                            }
                            let mut row_props = json!({
                                "style": {
                                    "flex": 1,
                                    "height": 28,
                                    "justifyContent": "center",
                                    "padding": { "left": 6, "right": 6 },
                                    "borderRadius": 5,
                                },
                            });
                            if can_edit {
                                row_props["onPress"] = handler_ref(&format!("propToggle/{idx}"));
                                row_props["hoverStyle"] = json!({ "backgroundColor": "$hover" });
                            }
                            Node {
                                node_type: "column",
                                key: Some(format!("prop-bool-{idx}")),
                                props: Some(row_props),
                                children: Some(vec![Node {
                                    node_type: "row",
                                    key: None,
                                    props: Some(json!({
                                        "style": { "gap": 6, "alignItems": "center" },
                                    })),
                                    children: Some(vec![
                                        Node {
                                            node_type: "row",
                                            key: None,
                                            props: Some(json!({ "style": box_style })),
                                            children: Some(vec![Node {
                                                node_type: "text",
                                                key: None,
                                                props: Some(json!({
                                                    "text": if *b { "✓" } else { "" },
                                                    "style": { "fontSize": 10, "color": "$accentText" },
                                                })),
                                                children: None,
                                            }]),
                                        },
                                        Node {
                                            node_type: "text",
                                            key: None,
                                            props: Some(json!({
                                                "text": if *b { "true" } else { "false" },
                                                "style": { "fontSize": 12, "color": "$text" },
                                            })),
                                            children: None,
                                        },
                                    ]),
                                }]),
                            }
                        }
                        PropertyValue::List(items) => {
                            let mut chips: Vec<Node> = Vec::with_capacity(items.len() + 1);
                            for (item_idx, item) in items.iter().enumerate() {
                                let link = extract_wikilink(item);
                                let display = match (&link, is_tags) {
                                    (Some((_, disp)), _) => disp.clone(),
                                    (None, true) => {
                                        let clean = item.trim_start_matches('#');
                                        format!("#{clean}")
                                    }
                                    (None, false) => item.clone(),
                                };
                                let mut chip_children = Vec::new();
                                if link.is_some() {
                                    chip_children.push(Node {
                                        node_type: "row",
                                        key: None,
                                        props: Some(json!({
                                            "onPress": handler_ref(&format!("propListLink/{idx}/{item_idx}")),
                                            "style": {
                                                "gap": 4,
                                                "alignItems": "center",
                                            },
                                        })),
                                        children: Some(vec![
                                            glyph_node("control.link", 11),
                                            Node {
                                                node_type: "text",
                                                key: None,
                                                props: Some(json!({
                                                    "text": display,
                                                    "style": {
                                                        "fontSize": 11,
                                                        "maxLines": 1,
                                                        "color": "$accent",
                                                    },
                                                })),
                                                children: None,
                                            },
                                        ]),
                                    });
                                } else {
                                    chip_children.push(Node {
                                        node_type: "text",
                                        key: None,
                                        props: Some(json!({
                                            "text": display,
                                            "style": {
                                                "fontSize": 11,
                                                "maxLines": 1,
                                                "color": "$text",
                                            },
                                        })),
                                        children: None,
                                    });
                                }
                                if can_edit {
                                    chip_children.push(Node {
                                        node_type: "row",
                                        key: Some(format!("propListDel/{idx}/{item_idx}")),
                                        props: Some(json!({
                                            "onPress": handler_ref(&format!("propListDel/{idx}/{item_idx}")),
                                            "style": {
                                                "padding": { "left": 3, "right": 1 },
                                                "alignItems": "center",
                                            },
                                        })),
                                        children: Some(vec![Node {
                                            node_type: "text",
                                            key: None,
                                            props: Some(json!({
                                                "text": "×",
                                                "style": {
                                                    "fontSize": 12,
                                                    "color": "$textSecondary",
                                                },
                                            })),
                                            children: None,
                                        }]),
                                    });
                                }
                                chips.push(Node {
                                    node_type: "row",
                                    key: Some(format!("prop-chip-{idx}-{item_idx}")),
                                    props: Some(json!({
                                        "style": {
                                            "gap": 4,
                                            "alignItems": "center",
                                            "padding": { "left": 7, "right": 6, "top": 2, "bottom": 2 },
                                            "borderRadius": 6,
                                            "backgroundColor": { "light": "#0000000a", "dark": "#ffffff10" },
                                        },
                                    })),
                                    children: Some(chip_children),
                                });
                            }

                            if can_edit {
                                if self.prop_list_add_index == Some(idx) {
                                    let mut add_input = field_node(
                                        "propListChange",
                                        self.label("editor_prop_list_placeholder"),
                                        "propListSubmit",
                                        &self.prop_list_add_text,
                                    );
                                    add_input.key = Some(format!("propListInput-{idx}"));
                                    if let Some(p) =
                                        add_input.props.as_mut().and_then(|v| v.as_object_mut())
                                    {
                                        p.insert("autofocus".to_string(), json!(true));
                                        p.insert(
                                            "shortcuts".to_string(),
                                            json!([{ "key": "escape", "onPress": handler_ref("propListCancel") }]),
                                        );
                                        p.insert(
                                            "style".to_string(),
                                            json!({
                                                "width": 132,
                                                "height": 32,
                                                "borderRadius": 8,
                                                "borderColor": "#00000000",
                                                "backgroundColor": { "light": "#0000000d", "dark": "#ffffff0f" },
                                            }),
                                        );
                                    }
                                    chips.push(add_input);
                                } else {
                                    chips.push(icon_button(
                                        self.label("editor_prop_list_placeholder"),
                                        "control.add",
                                        &format!("propListStart/{idx}"),
                                        20,
                                    ));
                                }
                            }

                            let mut line_rows: Vec<Node> = Vec::new();
                            for chunk in chips.chunks(4) {
                                line_rows.push(Node {
                                    node_type: "row",
                                    key: None,
                                    props: Some(json!({ "style": { "gap": 4, "alignItems": "center" } })),
                                    children: Some(chunk.to_vec()),
                                });
                            }
                            Node {
                                node_type: "column",
                                key: None,
                                props: Some(json!({
                                    "style": {
                                        "flex": 1,
                                        "gap": 4,
                                        "padding": { "left": 6 },
                                        "alignItems": "stretch",
                                    },
                                })),
                                children: Some(line_rows),
                            }
                        }
                        PropertyValue::Raw(_) => Node {
                            node_type: "row",
                            key: None,
                            props: Some(json!({
                                "style": {
                                    "flex": 1,
                                    "gap": 8,
                                    "padding": { "left": 6 },
                                    "alignItems": "center",
                                },
                            })),
                            children: Some(vec![
                                Node {
                                    node_type: "text",
                                    key: None,
                                    props: Some(json!({
                                        "text": self.label("editor_prop_complex"),
                                        "style": { "fontSize": 12, "color": "$textSecondary" },
                                    })),
                                    children: None,
                                },
                                btn_node(self.label("editor_prop_source_btn"), "source"),
                            ]),
                        },
                        PropertyValue::Text(s) => {
                            if let Some((_, disp)) = extract_wikilink(s) {
                                Node {
                                    node_type: "row",
                                    key: None,
                                    props: Some(json!({ "style": { "flex": 1, "alignItems": "center" } })),
                                    children: Some(vec![Node {
                                        node_type: "column",
                                        key: Some(format!("prop-link-{idx}")),
                                        props: Some(json!({
                                            "onPress": handler_ref(&format!("propLink/{idx}")),
                                            "hoverStyle": { "backgroundColor": "$hover" },
                                            "style": {
                                                "height": 28,
                                                "justifyContent": "center",
                                                "padding": { "left": 6, "right": 6 },
                                                "borderRadius": 5,
                                            },
                                        })),
                                        children: Some(vec![Node {
                                            node_type: "row",
                                            key: None,
                                            props: Some(json!({
                                                "style": {
                                                    "gap": 4,
                                                    "alignItems": "center",
                                                },
                                            })),
                                            children: Some(vec![
                                                glyph_node_colored("control.link", 12, "$accent"),
                                                Node {
                                                    node_type: "text",
                                                    key: None,
                                                    props: Some(json!({
                                                        "text": disp,
                                                        "style": {
                                                            "fontSize": 12,
                                                            "color": "$accent",
                                                            "maxLines": 1,
                                                        },
                                                    })),
                                                    children: None,
                                                },
                                            ]),
                                        }]),
                                    }]),
                                }
                            } else {
                                let mut row_props = json!({
                                    "style": {
                                        "flex": 1,
                                        "height": 28,
                                        "justifyContent": "center",
                                        "padding": { "left": 6, "right": 6 },
                                        "borderRadius": 5,
                                    },
                                });
                                if can_edit {
                                    row_props["onPress"] =
                                        handler_ref(&format!("propEditStart/{idx}"));
                                    row_props["hoverStyle"] =
                                        json!({ "backgroundColor": "$hover" });
                                }
                                Node {
                                    node_type: "column",
                                    key: Some(format!("prop-val-{idx}")),
                                    props: Some(row_props),
                                    children: Some(vec![Node {
                                        node_type: "row",
                                        key: None,
                                        props: Some(json!({ "style": { "alignItems": "center" } })),
                                        children: Some(vec![Node {
                                            node_type: "text",
                                            key: None,
                                            props: Some(json!({
                                                "text": if s.is_empty() { self.label("editor_prop_empty") } else { s },
                                                "style": {
                                                    "fontSize": 12,
                                                    "maxLines": 1,
                                                    "color": if s.is_empty() { "$textSecondary" } else { "$text" },
                                                },
                                            })),
                                            children: None,
                                        }]),
                                    }]),
                                }
                            }
                        }
                        PropertyValue::Number(n) => {
                            let mut row_props = json!({
                                "style": {
                                    "flex": 1,
                                    "height": 28,
                                    "justifyContent": "center",
                                    "padding": { "left": 6, "right": 6 },
                                    "borderRadius": 5,
                                },
                            });
                            if can_edit {
                                row_props["onPress"] =
                                    handler_ref(&format!("propEditStart/{idx}"));
                                row_props["hoverStyle"] =
                                    json!({ "backgroundColor": "$hover" });
                            }
                            Node {
                                node_type: "column",
                                key: Some(format!("prop-val-{idx}")),
                                props: Some(row_props),
                                children: Some(vec![Node {
                                    node_type: "row",
                                    key: None,
                                    props: Some(json!({ "style": { "alignItems": "center" } })),
                                    children: Some(vec![Node {
                                        node_type: "text",
                                        key: None,
                                        props: Some(json!({
                                            "text": n,
                                            "style": {
                                                "fontSize": 12,
                                                "color": "$text",
                                                "maxLines": 1,
                                            },
                                        })),
                                        children: None,
                                    }]),
                                }]),
                            }
                        }
                        PropertyValue::Empty => {
                            let mut row_props = json!({
                                "style": {
                                    "flex": 1,
                                    "height": 28,
                                    "justifyContent": "center",
                                    "padding": { "left": 6, "right": 6 },
                                    "borderRadius": 5,
                                },
                            });
                            if can_edit {
                                row_props["onPress"] =
                                    handler_ref(&format!("propEditStart/{idx}"));
                                row_props["hoverStyle"] =
                                    json!({ "backgroundColor": "$hover" });
                            }
                            Node {
                                node_type: "column",
                                key: Some(format!("prop-val-{idx}")),
                                props: Some(row_props),
                                children: Some(vec![Node {
                                    node_type: "row",
                                    key: None,
                                    props: Some(json!({ "style": { "alignItems": "center" } })),
                                    children: Some(vec![Node {
                                        node_type: "text",
                                        key: None,
                                        props: Some(json!({
                                            "text": self.label("editor_prop_empty"),
                                            "style": {
                                                "fontSize": 12,
                                                "color": "$textSecondary",
                                                "maxLines": 1,
                                            },
                                        })),
                                        children: None,
                                    }]),
                                }]),
                            }
                        }
                    }
                };

                let mut row_props = json!({
                    "style": {
                        "gap": 8,
                        "alignItems": "center",
                        "padding": { "left": 4, "right": 2, "top": 2, "bottom": 2 },
                        "borderRadius": 5,
                    },
                });
                if can_edit {
                    let mut ctx_menu = Vec::new();
                    if !is_raw && !matches!(prop.value, PropertyValue::List(_) | PropertyValue::Bool(_))
                    {
                        ctx_menu.push(menu_action(
                            self.label("editor_edit_property"),
                            &format!("propEditStart/{idx}"),
                            "control.edit",
                            None,
                        ));
                    }
                    if !is_raw {
                        ctx_menu.push(menu_action(
                            self.label("editor_prop_type_text"),
                            &format!("propType/{idx}/text"),
                            "control.document",
                            None,
                        ));
                        ctx_menu.push(menu_action(
                            self.label("editor_prop_type_list"),
                            &format!("propType/{idx}/list"),
                            "control.menu",
                            None,
                        ));
                        ctx_menu.push(menu_action(
                            self.label("editor_prop_type_bool"),
                            &format!("propType/{idx}/bool"),
                            "control.edit",
                            None,
                        ));
                    }
                    ctx_menu.push(menu_action(
                        self.label("editor_delete_property"),
                        &format!("propDel/{idx}"),
                        "control.delete",
                        Some("$error"),
                    ));
                    row_props["contextMenu"] = json!(ctx_menu);
                }

                rows.push(Node {
                    node_type: "row",
                    key: Some(format!("prop-row-{idx}")),
                    props: Some(row_props),
                    children: Some(vec![key_node, val_node]),
                });
            }

            if !rows.is_empty() {
                if rows.len() > 6 {
                    panel_children.push(Node {
                        node_type: "scroll",
                        key: Some("props-scroll".to_string()),
                        props: Some(json!({ "style": { "height": 184 } })),
                        children: Some(vec![Node {
                            node_type: "column",
                            key: None,
                            props: Some(json!({ "style": { "gap": 1, "alignItems": "stretch" } })),
                            children: Some(rows),
                        }]),
                    });
                } else {
                    panel_children.push(Node {
                        node_type: "column",
                        key: Some("props-list".to_string()),
                        props: Some(json!({ "style": { "gap": 1, "alignItems": "stretch" } })),
                        children: Some(rows),
                    });
                }
            }

            if can_edit {
                if self.prop_adding {
                    let add_type_prefix = |kind: PropertyKind| {
                        if self.prop_add_type == kind {
                            format!("✓ {}", self.prop_type_label(kind))
                        } else {
                            self.prop_type_label(kind).to_string()
                        }
                    };
                    let add_type_items = vec![
                        menu_action(
                            &add_type_prefix(PropertyKind::Text),
                            "propAddType/text",
                            Self::prop_type_icon(PropertyKind::Text),
                            None,
                        ),
                        menu_action(
                            &add_type_prefix(PropertyKind::List),
                            "propAddType/list",
                            Self::prop_type_icon(PropertyKind::List),
                            None,
                        ),
                        menu_action(
                            &add_type_prefix(PropertyKind::Bool),
                            "propAddType/bool",
                            Self::prop_type_icon(PropertyKind::Bool),
                            None,
                        ),
                    ];
                    let add_type_menu = Self::prop_type_menu_button(
                        "propAddTypeMenu",
                        self.prop_type_label(self.prop_add_type),
                        Self::prop_type_icon(self.prop_add_type),
                        add_type_items,
                    );

                    let mut key_input = field_node(
                        "propAddKeyChange",
                        self.label("editor_prop_key_placeholder"),
                        "propAddSubmit",
                        &self.prop_add_key,
                    );
                    key_input.key = Some("propAddKey".to_string());
                    if let Some(p) = key_input.props.as_mut().and_then(|v| v.as_object_mut()) {
                        p.insert("autofocus".to_string(), json!(true));
                        p.insert(
                            "shortcuts".to_string(),
                            json!([{ "key": "escape", "onPress": handler_ref("propAddCancel") }]),
                        );
                        p.insert(
                            "style".to_string(),
                            json!({
                                "width": 124,
                                "height": 32,
                                "borderRadius": 8,
                                "borderColor": "#00000000",
                                "backgroundColor": { "light": "#0000000d", "dark": "#ffffff0f" },
                            }),
                        );
                    }
                    let mut add_children = vec![add_type_menu, key_input];
                    if self.prop_add_type != PropertyKind::Bool {
                        let placeholder = if self.prop_add_type == PropertyKind::List {
                            self.label("editor_prop_list_placeholder")
                        } else {
                            self.label("editor_prop_val_placeholder")
                        };
                        let mut val_input = field_node(
                            "propAddValChange",
                            placeholder,
                            "propAddSubmit",
                            &self.prop_add_val,
                        );
                        val_input.key = Some("propAddVal".to_string());
                        if let Some(p) = val_input.props.as_mut().and_then(|v| v.as_object_mut()) {
                            p.insert(
                                "shortcuts".to_string(),
                                json!([{ "key": "escape", "onPress": handler_ref("propAddCancel") }]),
                            );
                            p.insert(
                                "style".to_string(),
                                json!({
                                    "flex": 1,
                                    "height": 32,
                                    "borderRadius": 8,
                                    "borderColor": "#00000000",
                                    "backgroundColor": { "light": "#0000000d", "dark": "#ffffff0f" },
                                }),
                            );
                        }
                        add_children.push(val_input);
                    }
                    add_children.push(icon_button(
                        self.label("editor_prop_add_confirm"),
                        "control.add",
                        "propAddSubmit",
                        22,
                    ));
                    panel_children.push(Node {
                        node_type: "row",
                        key: Some("props-add-bar".to_string()),
                        props: Some(json!({
                            "style": {
                                "gap": 6,
                                "alignItems": "center",
                                "padding": { "top": 2 },
                            },
                        })),
                        children: Some(add_children),
                    });
                } else {
                    panel_children.push(Node {
                        node_type: "column",
                        key: Some("prop-add-trigger".to_string()),
                        props: Some(json!({
                            "onPress": handler_ref("propAddStart"),
                            "hoverStyle": { "backgroundColor": "$hover" },
                            "style": {
                                "height": 28,
                                "justifyContent": "center",
                                "padding": { "left": 4, "right": 8 },
                                "margin": { "top": 2 },
                                "borderRadius": 5,
                            },
                        })),
                        children: Some(vec![Node {
                            node_type: "row",
                            key: None,
                            props: Some(json!({
                                "style": {
                                    "gap": 6,
                                    "alignItems": "center",
                                },
                            })),
                            children: Some(vec![
                                glyph_node("control.add", 12),
                                Node {
                                    node_type: "text",
                                    key: None,
                                    props: Some(json!({
                                        "text": self.label("editor_add_property"),
                                        "style": {
                                            "fontSize": 12,
                                            "color": "$textSecondary",
                                            "maxLines": 1,
                                        },
                                    })),
                                    children: None,
                                },
                            ]),
                        }]),
                    });
                }
            }

            panel_children.push(Node {
                node_type: "row",
                key: Some("props-divider".to_string()),
                props: Some(json!({
                    "style": {
                        "height": 1,
                        "margin": { "top": 6 },
                        "backgroundColor": { "light": "#00000010", "dark": "#ffffff10" },
                    },
                })),
                children: None,
            });
        }

        Node {
            node_type: "column",
            key: Some("properties-panel".to_string()),
            props: Some(json!({
                "style": {
                    "margin": { "left": 40, "right": 40, "top": 10 },
                    "gap": 2,
                    "alignItems": "stretch",
                },
            })),
            children: Some(panel_children),
        }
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

fn visual_units(s: &str) -> f64 {
    s.chars()
        .map(|c| if c.is_ascii() { 1.0 } else { 1.85 })
        .sum()
}

fn is_ordered_list_item(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    digits > 0
        && trimmed
            .as_bytes()
            .get(digits)
            .is_some_and(|b| *b == b'.' || *b == b')')
        && trimmed
            .as_bytes()
            .get(digits + 1)
            .is_some_and(|b| *b == b' ')
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.chars().next().unwrap();
    matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
}

fn estimate_reading_window_height(
    content: &str,
    window_width: f64,
    zoom: f64,
    has_banner: bool,
    extra_chrome_height: f64,
) -> f64 {
    let zoom = zoom.clamp(0.75, 2.0);
    let inner_width = (window_width - 80.0).max(240.0);
    let chars_per_line = (inner_width / (8.5 * zoom)).max(20.0);
    let code_chars_per_line = (inner_width / (9.0 * zoom)).max(20.0);

    let mut body_height = 0.0;
    let mut in_code_fence = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_code_fence = !in_code_fence;
            body_height += 14.0 * zoom;
            continue;
        }
        if in_code_fence {
            let wrapped = (visual_units(line) / code_chars_per_line).ceil().max(1.0);
            body_height += 22.0 * zoom * wrapped;
            continue;
        }
        if trimmed.is_empty() {
            body_height += 14.0 * zoom;
            continue;
        }
        if trimmed.starts_with("![[") || (trimmed.starts_with("![") && trimmed.contains("](")) {
            body_height += 220.0 * zoom;
            continue;
        }
        if is_horizontal_rule(trimmed) {
            body_height += 24.0 * zoom;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            let wrapped = (visual_units(rest) / (chars_per_line * 0.65))
                .ceil()
                .max(1.0);
            body_height += (40.0 * wrapped + 14.0) * zoom;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("## ") {
            let wrapped = (visual_units(rest) / (chars_per_line * 0.78))
                .ceil()
                .max(1.0);
            body_height += (34.0 * wrapped + 12.0) * zoom;
            continue;
        }
        if trimmed.starts_with("### ")
            || trimmed.starts_with("#### ")
            || trimmed.starts_with("##### ")
            || trimmed.starts_with("###### ")
        {
            let rest = trimmed.trim_start_matches('#').trim_start();
            let wrapped = (visual_units(rest) / (chars_per_line * 0.9))
                .ceil()
                .max(1.0);
            body_height += (28.0 * wrapped + 10.0) * zoom;
            continue;
        }
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let is_sep = trimmed
                .chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'));
            body_height += if is_sep { 8.0 } else { 32.0 } * zoom;
            continue;
        }
        if trimmed.starts_with("- ")
            || trimmed.starts_with("* ")
            || trimmed.starts_with("+ ")
            || is_ordered_list_item(trimmed)
        {
            let wrapped = (visual_units(trimmed) / (chars_per_line - 3.0).max(16.0))
                .ceil()
                .max(1.0);
            body_height += (26.0 * wrapped + 4.0) * zoom;
            continue;
        }
        let wrapped = (visual_units(trimmed) / chars_per_line).ceil().max(1.0);
        body_height += (26.0 * wrapped + 6.0) * zoom;
    }

    let total = BASE_WINDOW_CHROME_HEIGHT
        + if has_banner { BANNER_EXTRA_HEIGHT } else { 0.0 }
        + extra_chrome_height
        + body_height;
    total
        .round()
        .clamp(MIN_INITIAL_WINDOW_HEIGHT, MAX_INITIAL_WINDOW_HEIGHT)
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
            metadata: HashMap::new(),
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
        win.saved_full = "# Hello".into();
        win.writable = true;

        let initial = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let initial_val: Value = serde_json::from_str(&initial).unwrap();
        let editor_props = &initial_val["root"]["children"][0]["children"][1]["children"][0]["children"][0]["props"];
        assert_eq!(editor_props["value"], "# Hello");
        assert!(editor_props.get("document").is_none());
        assert_eq!(editor_props["readOnly"], false);
        assert_eq!(editor_props["sourceMode"], false);

        win.frontmatter = "---\ntags: demo\n---\n".into();
        win.frontmatter_doc = FrontmatterDoc::parse(&win.frontmatter);
        win.content = "# Updated".into();
        assert_eq!(win.full_markdown(), "---\ntags: demo\n---\n# Updated");

        let update = win.build_content(&ctx, &api, &state, "darwin", false).unwrap();
        let update_val: Value = serde_json::from_str(&update).unwrap();
        let pane_children = update_val["root"]["children"][0]["children"][1]["children"][0]["children"]
            .as_array()
            .unwrap();
        // Rich mode shows properties panel before markdown-editor when properties exist.
        assert_eq!(pane_children[0]["key"], "properties-panel");
        let update_props = &pane_children[1]["props"];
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
            metadata: HashMap::new(),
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
            metadata: HashMap::new(),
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
            metadata: HashMap::new(),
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

    #[test]
    fn reading_window_height_scales_with_content_and_respects_bounds() {
        let empty = estimate_reading_window_height("", READING_WINDOW_WIDTH, 1.0, false, 0.0);
        assert_eq!(empty, MIN_INITIAL_WINDOW_HEIGHT);

        let one_line =
            estimate_reading_window_height("Hello world", READING_WINDOW_WIDTH, 1.0, false, 0.0);
        assert_eq!(one_line, MIN_INITIAL_WINDOW_HEIGHT);

        let medium = [
            "# Title",
            "",
            "## Section",
            "- First item",
            "- Second item",
            "- Third item",
            "",
            "A short paragraph explaining something useful.",
            "- Fourth item",
            "- Fifth item",
            "- Sixth item",
            "- Seventh item",
        ]
        .join("\n");
        let med_h = estimate_reading_window_height(&medium, READING_WINDOW_WIDTH, 1.0, false, 0.0);
        assert!(med_h > MIN_INITIAL_WINDOW_HEIGHT);
        assert!(med_h < MAX_INITIAL_WINDOW_HEIGHT);

        let with_banner =
            estimate_reading_window_height(&medium, READING_WINDOW_WIDTH, 1.0, true, 0.0);
        assert!(with_banner > med_h);

        let with_props =
            estimate_reading_window_height(&medium, READING_WINDOW_WIDTH, 1.0, false, 80.0);
        assert!(with_props > med_h);

        let zoomed = estimate_reading_window_height(&medium, READING_WINDOW_WIDTH, 1.25, false, 0.0);
        assert!(zoomed > med_h);

        let with_image = estimate_reading_window_height(
            "# Note\n\n![[cover.png]]\n\nCaption",
            READING_WINDOW_WIDTH,
            1.0,
            false,
            0.0,
        );
        assert!(with_image > MIN_INITIAL_WINDOW_HEIGHT);

        let long = (0..60)
            .map(|i| format!("- Line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_h = estimate_reading_window_height(&long, READING_WINDOW_WIDTH, 1.0, false, 0.0);
        assert_eq!(long_h, MAX_INITIAL_WINDOW_HEIGHT);
    }

    #[test]
    fn sidebar_favorites_header_and_rename_dialog_render_correctly() {
        let ctx = Context::new("s", "q");
        let api = WoxApi::default();
        let (state, file) = sample_state(true);
        state.lock().unwrap().favorites.insert(file.path.clone());

        let mut win = EditorWindow::new(file.clone());
        win.labels.insert("group_favorites".into(), "Favorites".into());
        win.labels.insert("editor_all_notes".into(), "All notes".into());
        win.labels.insert("editor_rename_note".into(), "Rename note".into());
        win.labels.insert("editor_rename_confirm".into(), "Rename".into());
        win.labels.insert("confirm_cancel".into(), "Cancel".into());
        win.labels
            .insert("editor_rename_placeholder".into(), "New note name".into());
        win.panel = Panel::Browse;

        let sidebar_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let tree: Value = serde_json::from_str(&sidebar_json).unwrap();
        assert_schema_lengths(&tree);
        assert!(sidebar_json.contains("\"text\":\"Favorites\""));
        assert!(sidebar_json.contains("\"icon\":\"action.star\""));
        assert!(sidebar_json.contains("\"#F5A623\""));
        assert!(sidebar_json.contains("\"fontSize\":11"));

        win.panel = Panel::None;
        win.rename_sequence = 1;
        win.rename_dialog = Some(RenamePrompt {
            file_path: file.path.clone(),
            token: 1,
        });
        win.rename_text = "Hello".into();
        let dialog_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let dialog_tree: Value = serde_json::from_str(&dialog_json).unwrap();
        assert_schema_lengths(&dialog_tree);
        let layers = dialog_tree["root"]["children"].as_array().unwrap();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[1]["key"], "rename-dialog-1");
        assert_eq!(layers[1]["props"]["style"]["alignItems"], "stretch");
        let card_children = layers[1]["children"][0]["children"].as_array().unwrap();
        assert_eq!(
            layers[1]["children"][0]["props"]["style"]["alignSelf"],
            "center"
        );
        assert_eq!(card_children[1]["type"], "text-field");
        assert_eq!(card_children[1]["key"], "renameInput-1");
        assert_eq!(card_children[1]["props"]["value"], "Hello");
        let buttons = card_children[2]["children"].as_array().unwrap();
        assert_eq!(buttons[0]["key"], "renameCancelBtn");
        assert_eq!(buttons[1]["key"], "renameSubmitBtn");
    }

    fn assert_woxview_node_schema(node: &Value) {
        if let Some(node_type) = node.get("type").and_then(Value::as_str) {
            if let Some(props) = node.get("props").and_then(Value::as_object) {
                if node_type == "text" {
                    for k in props.keys() {
                        assert!(
                            matches!(k.as_str(), "text" | "style"),
                            "text node has disallowed prop '{k}': {props:?}"
                        );
                    }
                    if let Some(style) = props.get("style").and_then(Value::as_object) {
                        for k in style.keys() {
                            assert!(
                                matches!(
                                    k.as_str(),
                                    "fontSize" | "fontWeight" | "color" | "maxLines" | "flex"
                                ),
                                "text node has disallowed style '{k}': {style:?}"
                            );
                        }
                    }
                }
                if let Some(style) = props.get("style").and_then(Value::as_object) {
                    assert!(
                        !style.contains_key("minHeight"),
                        "node type '{node_type}' has unsupported style 'minHeight': {style:?}"
                    );
                    if node_type == "column"
                        && style.get("justifyContent").and_then(Value::as_str) == Some("center")
                    {
                        let bounded = style.contains_key("height")
                            || style.contains_key("flex")
                            || (style.contains_key("top") && style.contains_key("bottom"));
                        assert!(
                            bounded,
                            "column with justifyContent:center must have height, flex, or top+bottom: {style:?}"
                        );
                    }
                }
            }
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                assert_woxview_node_schema(child);
            }
        }
    }

    #[test]
    fn source_mode_shows_and_splits_full_frontmatter_and_rich_mode_renders_properties_panel() {
        let ctx = Context::default();
        let api = WoxApi;
        let (state, file) = sample_state(true);
        let mut win = EditorWindow::new(file);
        win.writable = true;
        win.frontmatter = concat!(
            "---\n",
            "创建时间: 2023-05-31 17:05:16\n",
            "related: \"[[架构设计|设计]]\"\n",
            "count: 42\n",
            "draft: false\n",
            "tags:\n",
            "  - rust\n",
            "  - \"[[Wox]]\"\n",
            "empty:\n",
            "nested:\n",
            "  child: value\n",
            "---\n",
        )
        .into();
        win.frontmatter_doc = FrontmatterDoc::parse(&win.frontmatter);
        win.content = "# Body\n".into();
        win.saved_full = win.full_markdown();
        win.labels.insert("editor_properties".into(), "Properties".into());
        win.labels.insert("editor_add_property".into(), "Add property".into());
        win.labels.insert("editor_delete_property".into(), "Delete property".into());
        win.labels.insert("editor_edit_property".into(), "Edit property".into());
        win.labels.insert("editor_prop_empty".into(), "Empty".into());
        win.labels.insert("editor_prop_complex".into(), "Complex".into());
        win.labels.insert("editor_prop_source_btn".into(), "Source".into());
        win.labels.insert("editor_prop_save".into(), "Save".into());
        win.labels.insert("editor_prop_add_confirm".into(), "Add".into());
        win.labels.insert("confirm_cancel".into(), "Cancel".into());
        win.labels.insert("editor_prop_key_placeholder".into(), "Name".into());
        win.labels.insert("editor_prop_val_placeholder".into(), "Value".into());
        win.labels.insert("editor_prop_list_placeholder".into(), "Add item".into());
        win.labels.insert("editor_prop_type_text".into(), "Text".into());
        win.labels.insert("editor_prop_type_list".into(), "List".into());
        win.labels.insert("editor_prop_type_bool".into(), "Checkbox".into());

        // Default rich mode is collapsed with slim borderless header.
        assert!(!win.props_expanded);
        let collapsed_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let collapsed_tree: Value = serde_json::from_str(&collapsed_json).unwrap();
        assert_schema_lengths(&collapsed_tree);
        assert_woxview_node_schema(&collapsed_tree["root"]);
        let collapsed_children =
            collapsed_tree["root"]["children"][0]["children"][1]["children"][0]["children"]
                .as_array()
                .unwrap();
        assert_eq!(collapsed_children[0]["key"], "properties-panel");
        assert_eq!(collapsed_children[1]["props"]["value"], "# Body\n");
        assert!(collapsed_json.contains("2023-05-31 17:05:16"));
        assert!(!collapsed_json.contains("props-list"));
        assert!(!collapsed_json.contains("props-scroll"));

        // Expanded rich mode: renders borderless properties list, + Add property, and divider.
        win.props_expanded = true;
        let rich_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let rich_tree: Value = serde_json::from_str(&rich_json).unwrap();
        assert_schema_lengths(&rich_tree);
        assert_woxview_node_schema(&rich_tree["root"]);
        assert!(rich_json.contains("2023-05-31 17:05:16"));
        assert!(rich_json.contains("#rust"));
        assert!(rich_json.contains("prop-add-trigger"));
        assert!(rich_json.contains("props-divider"));
        assert!(rich_json.contains("propTypeMenu/0"));
        assert!(!rich_json.contains("Properties ("));

        // Inline scalar edit state.
        win.props_expanded = true;
        win.prop_edit_index = Some(0);
        win.prop_edit_text = "2023-05-31 17:05:16".into();
        let edit_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let edit_tree: Value = serde_json::from_str(&edit_json).unwrap();
        assert_woxview_node_schema(&edit_tree["root"]);
        win.prop_edit_index = None;

        // Inline list add state.
        win.prop_list_add_index = Some(4);
        win.prop_list_add_text = "new-tag".into();
        let list_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let list_tree: Value = serde_json::from_str(&list_json).unwrap();
        assert_woxview_node_schema(&list_tree["root"]);
        win.prop_list_add_index = None;

        // Inline property add bar state.
        win.prop_adding = true;
        let add_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let add_tree: Value = serde_json::from_str(&add_json).unwrap();
        assert_woxview_node_schema(&add_tree["root"]);
        assert!(add_json.contains("propAddTypeMenu"));
        assert!(add_json.contains("\"menuOnPress\":true"));
        win.prop_adding = false;

        // Source mode: hides properties-panel and passes full markdown (frontmatter + body) to editor.
        win.source_mode = true;
        let src_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let src_tree: Value = serde_json::from_str(&src_json).unwrap();
        assert_woxview_node_schema(&src_tree["root"]);
        let src_children = src_tree["root"]["children"][0]["children"][1]["children"][0]["children"]
            .as_array()
            .unwrap();
        assert_eq!(src_children.len(), 1);
        assert_eq!(src_children[0]["props"]["value"], win.full_markdown());

        // Editing in source mode splits frontmatter back cleanly without duplicating `---`.
        let edited = "---\n创建时间: 2026-12-20 16:00:00\n---\n# Updated Body\n";
        let (fm, body) = split_front_matter(edited);
        win.frontmatter = fm.to_string();
        win.frontmatter_doc = FrontmatterDoc::parse(fm);
        win.content = body.to_string();
        assert_eq!(win.full_markdown(), edited);
        assert_eq!(win.frontmatter_doc.properties.len(), 1);

        // Mutating properties updates full_markdown without bumping revision.
        win.source_mode = false;
        let rev_before = win.revision;
        win.frontmatter_doc
            .add_property("draft".into(), PropertyValue::Bool(true))
            .unwrap();
        win.frontmatter = win.frontmatter_doc.serialize();
        assert_eq!(win.revision, rev_before);
        assert!(win.full_markdown().contains("draft: true\n"));
        assert!(win.full_markdown().ends_with("# Updated Body\n"));
    }

    #[test]
    fn callout_cards_link_styles_and_tag_click_render_and_toggle_without_bumping_revision() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = VaultFile {
            path: "/Vault/Notes/Callouts.md".into(),
            rel_path: "Notes/Callouts.md".into(),
            name: "Callouts.md".into(),
            vault: "Vault".into(),
            vault_path: "/Vault".into(),
            parent_dir: "/Vault/Notes".into(),
            parent_name: "Notes".into(),
            mod_time_unix: 100,
        };
        let state = Arc::new(Mutex::new(ObsidianState::default()));
        let windows = Arc::new(Mutex::new(ObsidianWindows::default()));
        let mut win = EditorWindow::new(file);
        win.writable = true;
        win.content = "\
> [!tip]+ 日系
> 皮肤应该偏黄色
> 1. 柔和色调
> 2. #摄影 ==关键== [[LUT]]
> > [!note]- 嵌套
> > 内部内容

![[MissingEmbed#Intro]]

%%
隐藏注释
%%

> [!attention] 青橙色
> 注意高光过渡
"
        .into();
        win.saved_full = win.content.clone();

        let raw_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let tree: Value = serde_json::from_str(&raw_json).unwrap();
        assert_schema_lengths(&tree);
        assert_woxview_node_schema(&tree["root"]);

        let editor = &tree["root"]["children"][0]["children"][1]["children"][0]["children"][0];
        assert_eq!(editor["type"], "markdown-editor");
        assert_eq!(
            editor["props"]["customLinkSchemes"],
            json!([
                "obsidian-wiki",
                "obsidian-tag",
                "obsidian-mark",
                "obsidian-comment",
                "obsidian-footnote",
            ])
        );
        let styles = editor["props"]["linkStyles"].as_array().unwrap();
        assert_eq!(styles.len(), 5);
        assert_eq!(styles[2]["scheme"], "obsidian-mark");
        assert_eq!(styles[2]["interactive"], false);
        assert_eq!(styles[2]["style"]["color"], "$text");
        assert_eq!(styles[3]["scheme"], "obsidian-comment");
        assert_eq!(styles[3]["interactive"], false);

        let val = editor["props"]["value"].as_str().unwrap();
        assert!(val.contains("```wox-block:obsidian-callout-0\n"));
        assert!(val.contains("```wox-block:obsidian-embed-0\n"));
        assert!(val.contains("```wox-block:obsidian-comment-0\n"));
        assert!(val.contains("```wox-block:obsidian-callout-1\n"));

        let children = editor["children"].as_array().unwrap();
        assert_eq!(children.len(), 4);
        assert_eq!(children[0]["key"], "obsidian-callout-0");
        // Header + markdown segment + nested callout segment
        assert_eq!(children[0]["children"].as_array().unwrap().len(), 3);
        assert_eq!(children[0]["children"][1]["type"], "markdown");
        assert_eq!(children[0]["children"][2]["key"], "obsidian-callout-0-0");
        assert_eq!(children[1]["key"], "obsidian-embed-0");
        assert_eq!(children[2]["key"], "obsidian-comment-0");
        // Comments default to collapsed (header only)
        assert_eq!(children[2]["children"].as_array().unwrap().len(), 1);
        assert_eq!(children[3]["key"], "obsidian-callout-1");

        // Toggling nested callout and comment block updates children without bumping revision.
        let rev_before = win.revision;
        win.handle_woxview_action(
            &ctx,
            &api,
            &windows,
            &state,
            "darwin",
            "toggleBlock/obsidian-callout-0-0",
            &[],
            None,
        )
        .unwrap();
        win.handle_woxview_action(
            &ctx,
            &api,
            &windows,
            &state,
            "darwin",
            "toggleBlock/obsidian-comment-0",
            &[],
            None,
        )
        .unwrap();
        assert_eq!(win.revision, rev_before);

        let toggled_json = win
            .build_content(&ctx, &api, &state, "darwin", false)
            .unwrap();
        let toggled_tree: Value = serde_json::from_str(&toggled_json).unwrap();
        let toggled_editor =
            &toggled_tree["root"]["children"][0]["children"][1]["children"][0]["children"][0];
        assert!(toggled_editor["props"].get("value").is_none());
        let toggled_children = toggled_editor["children"].as_array().unwrap();
        // Nested callout expanded: header + markdown body
        assert_eq!(
            toggled_children[0]["children"][2]["children"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // Comment expanded: header + body text
        assert_eq!(toggled_children[2]["children"].as_array().unwrap().len(), 2);

        // Clicking an inline tag link opens Browse panel filtered by #tag.
        win.handle_woxview_action(
            &ctx,
            &api,
            &windows,
            &state,
            "darwin",
            "link",
            &[json!("obsidian-tag:rust")],
            None,
        )
        .unwrap();
        assert_eq!(win.panel, Panel::Browse);
        assert_eq!(win.search, "#rust");

        // Source mode drops custom children and exposes raw Obsidian callout markdown.
        win.panel = Panel::None;
        win.source_mode = true;
        let src_json = win.build_content(&ctx, &api, &state, "darwin", true).unwrap();
        let src_tree: Value = serde_json::from_str(&src_json).unwrap();
        let src_editor =
            &src_tree["root"]["children"][0]["children"][1]["children"][0]["children"][0];
        assert!(src_editor.get("children").is_none());
        assert!(src_editor["props"]["value"]
            .as_str()
            .unwrap()
            .contains("> [!tip]+ 日系"));
    }
}
