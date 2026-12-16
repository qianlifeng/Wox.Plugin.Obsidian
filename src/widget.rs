use crate::vault::{
    auto_detect_and_index, format_mod_time, is_markdown_path, percent_encode, reindex_vaults,
    strip_md_extension, ObsidianState, VaultFile,
};
use crate::window::{open_note_window, ObsidianWindows, OpenAction};
use std::sync::{Arc, Mutex};
use wox_plugin::{
    Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, OpenUrlOption, PluginResult,
    RunWidgetActionOption, RunWidgetActionResult, WidgetAction, WidgetEmptyState, WidgetItem,
    WidgetReason, WidgetSnapshot, WoxApi,
};

pub const RECENT_NOTES_WIDGET_ID: &str = "recent-notes";
const ACTION_DETECT: &str = "detect";
const MAX_ITEMS: usize = 12;

fn short_mod_date(mod_time_unix: i64) -> String {
    let full = format_mod_time(mod_time_unix);
    full.split_whitespace().next().unwrap_or(&full).to_string()
}

fn build_recent_notes_card(
    files: &[VaultFile],
    vault_count: usize,
    vault_filter: &str,
    open_label: &str,
) -> WidgetSnapshot {
    if vault_count == 0 {
        return WidgetSnapshot {
            items: Some(Vec::new()),
            empty_state: Some(WidgetEmptyState {
                title: "i18n:widget_empty_no_vaults".into(),
                subtitle: Some("i18n:widget_empty_no_vaults_subtitle".into()),
                ..Default::default()
            }),
            card_action_ids: Some(vec![ACTION_DETECT.into()]),
            actions: Some(vec![WidgetAction {
                id: ACTION_DETECT.into(),
                title: "i18n:setup_action".into(),
                ..Default::default()
            }]),
            ..Default::default()
        };
    }

    let filter = vault_filter.trim();
    let multiple_vaults = vault_count > 1 && filter.is_empty();
    let mut md_files: Vec<&VaultFile> = files
        .iter()
        .filter(|f| is_markdown_path(&f.path))
        .filter(|f| filter.is_empty() || f.vault.eq_ignore_ascii_case(filter))
        .collect();
    md_files.sort_by(|a, b| {
        b.mod_time_unix
            .cmp(&a.mod_time_unix)
            .then_with(|| a.name.cmp(&b.name))
    });

    let mut items = Vec::new();
    let mut actions = Vec::new();
    for file in md_files.into_iter().take(MAX_ITEMS) {
        let title = strip_md_extension(&file.name).to_string();
        let display_title = if title.is_empty() {
            file.name.clone()
        } else {
            title
        };
        let subtitle = if !file.parent_name.is_empty() && file.parent_name != file.vault {
            if multiple_vaults && !file.vault.is_empty() {
                Some(format!("{} · {}", file.vault, file.parent_name))
            } else {
                Some(file.parent_name.clone())
            }
        } else if !file.vault.is_empty() {
            Some(file.vault.clone())
        } else {
            None
        };
        let action_id = format!("open/{}", file.path);
        let accessory = (file.mod_time_unix > 0).then(|| short_mod_date(file.mod_time_unix));

        items.push(WidgetItem {
            id: file.path.clone(),
            title: display_title.clone(),
            subtitle,
            accessory,
            action_id: Some(action_id.clone()),
            ..Default::default()
        });
        actions.push(WidgetAction {
            id: action_id,
            title: open_label.replace("{title}", &display_title),
            toolbar_title: Some("i18n:open_in_editor".into()),
            search_aliases: Some(vec![format!("Open {display_title}")]),
        });
    }

    WidgetSnapshot {
        items: Some(items),
        actions: Some(actions),
        card_action_ids: Some(vec![]),
        empty_state: Some(WidgetEmptyState {
            title: "i18n:widget_empty_no_notes".into(),
            subtitle: Some("i18n:widget_empty_no_notes_subtitle".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

pub(crate) fn snapshots(
    state: &Arc<Mutex<ObsidianState>>,
    ctx: &Context,
    api: &WoxApi,
    option: GetWidgetSnapshotsOption,
) -> PluginResult<GetWidgetSnapshotsResult> {
    let manual = option.refresh_reason() == Some(WidgetReason::Manual);
    let requests: Vec<_> = option
        .instances
        .into_iter()
        .filter(|r| r.widget_id == RECENT_NOTES_WIDGET_ID)
        .collect();
    if requests.is_empty() {
        return Ok(GetWidgetSnapshotsResult::default());
    }

    let should_reindex = manual || state.lock().unwrap().vaults.is_empty();
    if should_reindex {
        reindex_vaults(ctx, api, state);
    }

    let (files, vault_count) = {
        let guard = state.lock().unwrap();
        (guard.files.clone(), guard.vaults.len())
    };
    let open_label = {
        let val = api.get_translation(ctx, "widget_open_note");
        if val.is_empty() || val == "widget_open_note" {
            "Open {title}".to_string()
        } else {
            val
        }
    };

    let snapshots = requests
        .into_iter()
        .map(|req| {
            let filter = req.settings.get("vault").map(String::as_str).unwrap_or("");
            let mut card = build_recent_notes_card(&files, vault_count, filter, &open_label);
            card.instance_id = req.instance_id;
            card
        })
        .collect();

    Ok(GetWidgetSnapshotsResult { snapshots })
}

pub(crate) fn widget_action(
    windows: &Arc<Mutex<ObsidianWindows>>,
    state: &Arc<Mutex<ObsidianState>>,
    ctx: &Context,
    api: &WoxApi,
    option: RunWidgetActionOption,
) -> PluginResult<RunWidgetActionResult> {
    if option.widget_id != RECENT_NOTES_WIDGET_ID {
        return Ok(RunWidgetActionResult { success: false });
    }
    if option.action_id == ACTION_DETECT {
        auto_detect_and_index(ctx, api, state);
        return Ok(RunWidgetActionResult { success: true });
    }
    let Some(path) = option.action_id.strip_prefix("open/") else {
        return Ok(RunWidgetActionResult { success: false });
    };

    let mut file = state
        .lock()
        .unwrap()
        .files
        .iter()
        .find(|f| f.path == path)
        .cloned();
    if file.is_none() {
        reindex_vaults(ctx, api, state);
        file = state
            .lock()
            .unwrap()
            .files
            .iter()
            .find(|f| f.path == path)
            .cloned();
    }
    let Some(file) = file else {
        return Ok(RunWidgetActionResult { success: false });
    };

    let open_mode = api.get_setting(ctx, "defaultOpenMode");
    if open_mode != "obsidian" && is_markdown_path(&file.path) {
        if open_note_window(windows, state, ctx, api, file.clone(), OpenAction::None).is_ok() {
            return Ok(RunWidgetActionResult { success: true });
        }
    }

    let url = format!(
        "obsidian://open?vault={}&file={}",
        percent_encode(&file.vault),
        percent_encode(&file.rel_path)
    );
    let res = api.open_url(ctx, OpenUrlOption::new(url));
    Ok(RunWidgetActionResult {
        success: res.success,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_file(vault: &str, name: &str, mod_time: i64) -> VaultFile {
        VaultFile {
            path: format!("/{vault}/{name}"),
            rel_path: name.into(),
            name: name.into(),
            vault: vault.into(),
            vault_path: format!("/{vault}"),
            parent_dir: format!("/{vault}"),
            parent_name: vault.into(),
            mod_time_unix: mod_time,
        }
    }

    #[test]
    fn filters_markdown_sorts_by_mtime_and_supports_vault_filter() {
        let files = vec![
            sample_file("Work", "old.md", 1_700_000_000),
            sample_file("Personal", "new.md", 1_700_100_000),
            sample_file("Work", "pic.png", 1_700_200_000),
        ];

        let all = build_recent_notes_card(&files, 2, "", "Open {title}");
        let titles: Vec<&str> = all
            .items
            .as_ref()
            .unwrap()
            .iter()
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(titles, vec!["new", "old"]);

        let work_only = build_recent_notes_card(&files, 2, "work", "Open {title}");
        let work_items = work_only.items.unwrap();
        assert_eq!(work_items.len(), 1);
        assert_eq!(work_items[0].title, "old");
    }

    #[test]
    fn empty_vaults_offers_detect_card_action() {
        let card = build_recent_notes_card(&[], 0, "", "Open {title}");
        assert!(card.items.unwrap().is_empty());
        assert_eq!(
            card.card_action_ids.as_deref(),
            Some(&[ACTION_DETECT.to_string()][..])
        );
        assert_eq!(card.actions.unwrap()[0].id, ACTION_DETECT);
    }
}
