use crate::vault::{
    auto_detect_and_index, current_unix_secs, format_relative_mod_time, is_markdown_path,
    percent_encode, reindex_vaults, strip_md_extension, ObsidianState, RelativeTimeLabels,
    VaultFile,
};
use crate::window::{open_note_window, ObsidianWindows, OpenAction};
use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use wox_plugin::{
    Context, GetWidgetSnapshotsOption, GetWidgetSnapshotsResult, OpenUrlOption, PluginResult,
    RunWidgetActionOption, RunWidgetActionResult, WidgetAction, WidgetEmptyState, WidgetItem,
    WidgetReason, WidgetSnapshot, WoxApi,
};

pub const RECENT_NOTES_WIDGET_ID: &str = "recent-notes";
pub const FAVORITE_NOTES_WIDGET_ID: &str = "favorite-notes";
const ACTION_DETECT: &str = "detect";
const MAX_ITEMS: usize = 12;
const WIDE_CARD_MIN_COLUMNS: i32 = 5;

fn build_notes_card(
    files: &[VaultFile],
    vault_count: usize,
    vault_filter: &str,
    favorites_filter: Option<&HashSet<String>>,
    open_label: &str,
    width: i32,
    now_unix: i64,
    time_labels: &RelativeTimeLabels,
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
        .filter(|f| match favorites_filter {
            Some(favs) => favs.contains(&f.path),
            None => true,
        })
        .collect();
    md_files.sort_by(|a, b| {
        b.mod_time_unix
            .cmp(&a.mod_time_unix)
            .then_with(|| a.name.cmp(&b.name))
    });

    let show_time = width >= WIDE_CARD_MIN_COLUMNS;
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
        let accessory = if show_time && file.mod_time_unix > 0 {
            let label = format_relative_mod_time(file.mod_time_unix, now_unix, time_labels);
            (!label.is_empty()).then_some(label)
        } else {
            None
        };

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

    let (empty_title, empty_subtitle) = if favorites_filter.is_some() {
        (
            "i18n:widget_empty_no_favorites",
            "i18n:widget_empty_no_favorites_subtitle",
        )
    } else {
        (
            "i18n:widget_empty_no_notes",
            "i18n:widget_empty_no_notes_subtitle",
        )
    };

    WidgetSnapshot {
        items: Some(items),
        actions: Some(actions),
        card_action_ids: Some(vec![]),
        empty_state: Some(WidgetEmptyState {
            title: empty_title.into(),
            subtitle: Some(empty_subtitle.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn is_supported_widget_id(widget_id: &str) -> bool {
    matches!(widget_id, RECENT_NOTES_WIDGET_ID | FAVORITE_NOTES_WIDGET_ID)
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
        .filter(|r| is_supported_widget_id(&r.widget_id))
        .collect();
    if requests.is_empty() {
        return Ok(GetWidgetSnapshotsResult::default());
    }

    let should_reindex = manual || state.lock().unwrap().vaults.is_empty();
    if should_reindex {
        reindex_vaults(ctx, api, state);
    }

    let (files, vault_count, favorites) = {
        let guard = state.lock().unwrap();
        (
            guard.files.clone(),
            guard.vaults.len(),
            guard.favorites.clone(),
        )
    };
    let open_label = {
        let val = api.get_translation(ctx, "widget_open_note");
        if val.is_empty() || val == "widget_open_note" {
            "Open {title}".to_string()
        } else {
            val
        }
    };

    let now_unix = current_unix_secs();
    let time_labels = RelativeTimeLabels::load(ctx, api);

    let snapshots = requests
        .into_iter()
        .map(|req| {
            let filter = req.settings.get("vault").map(String::as_str).unwrap_or("");
            let fav_filter = (req.widget_id == FAVORITE_NOTES_WIDGET_ID).then_some(&favorites);
            let mut card = build_notes_card(
                &files,
                vault_count,
                filter,
                fav_filter,
                &open_label,
                req.width,
                now_unix,
                &time_labels,
            );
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
    if !is_supported_widget_id(&option.widget_id) {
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

    fn sample_labels() -> RelativeTimeLabels {
        RelativeTimeLabels {
            just_now: "Just now".into(),
            minutes_ago: "%dm ago".into(),
            hours_ago: "%dh ago".into(),
            days_ago: "%dd ago".into(),
        }
    }

    #[test]
    fn filters_markdown_sorts_by_mtime_and_supports_vault_filter() {
        let now = 1_700_200_000;
        let labels = sample_labels();
        let files = vec![
            sample_file("Work", "old.md", now - 10 * 86_400),
            sample_file("Personal", "new.md", now - 2 * 86_400),
            sample_file("Work", "pic.png", now),
        ];

        let all = build_notes_card(&files, 2, "", None, "Open {title}", 6, now, &labels);
        let titles: Vec<&str> = all
            .items
            .as_ref()
            .unwrap()
            .iter()
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(titles, vec!["new", "old"]);

        let work_only = build_notes_card(&files, 2, "work", None, "Open {title}", 6, now, &labels);
        let work_items = work_only.items.unwrap();
        assert_eq!(work_items.len(), 1);
        assert_eq!(work_items[0].title, "old");
    }

    #[test]
    fn favorite_notes_card_filters_by_favorites_and_uses_empty_state() {
        let now = 1_700_200_000;
        let labels = sample_labels();
        let files = vec![
            sample_file("Work", "a.md", now - 5 * 86_400),
            sample_file("Personal", "b.md", now - 1 * 86_400),
            sample_file("Work", "c.md", now - 2 * 86_400),
        ];
        let favs = HashSet::from(["/Work/a.md".to_string(), "/Work/c.md".to_string()]);

        let card = build_notes_card(&files, 2, "", Some(&favs), "Open {title}", 6, now, &labels);
        let titles: Vec<&str> = card
            .items
            .as_ref()
            .unwrap()
            .iter()
            .map(|i| i.title.as_str())
            .collect();
        assert_eq!(titles, vec!["c", "a"]);

        let empty_favs = HashSet::new();
        let empty = build_notes_card(
            &files,
            2,
            "",
            Some(&empty_favs),
            "Open {title}",
            4,
            now,
            &labels,
        );
        assert!(empty.items.unwrap().is_empty());
        assert_eq!(
            empty.empty_state.unwrap().title,
            "i18n:widget_empty_no_favorites"
        );
    }

    #[test]
    fn hides_time_accessory_on_narrow_cards_and_shows_relative_time_when_wide() {
        let now = 1_797_746_400; // 2026-12-20 06:00:00 UTC
        let labels = sample_labels();
        let files = vec![
            sample_file("Notes", "recent.md", now - 2 * 86_400),
            sample_file("Notes", "older.md", now - 10 * 86_400),
        ];

        for narrow_width in [0, 3, 4] {
            let card = build_notes_card(
                &files,
                1,
                "",
                None,
                "Open {title}",
                narrow_width,
                now,
                &labels,
            );
            let items = card.items.unwrap();
            assert!(items.iter().all(|i| i.accessory.is_none()));
        }

        let wide = build_notes_card(&files, 1, "", None, "Open {title}", 6, now, &labels);
        let wide_items = wide.items.unwrap();
        assert_eq!(wide_items[0].accessory.as_deref(), Some("2d ago"));
        assert_eq!(wide_items[1].accessory.as_deref(), Some("12-10"));
    }

    #[test]
    fn empty_vaults_offers_detect_card_action() {
        let card = build_notes_card(&[], 0, "", None, "Open {title}", 4, 0, &sample_labels());
        assert!(card.items.unwrap().is_empty());
        assert_eq!(
            card.card_action_ids.as_deref(),
            Some(&[ACTION_DETECT.to_string()][..])
        );
        assert_eq!(card.actions.unwrap()[0].id, ACTION_DETECT);
    }
}
