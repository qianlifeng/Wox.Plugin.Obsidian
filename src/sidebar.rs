use std::collections::HashMap;

use crate::vault::{
    is_markdown_path, normalize_path_key, strip_md_extension, VaultDir, VaultFile, VaultInfo,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SidebarRow {
    pub is_dir: bool,
    pub is_vault: bool,
    pub path: String,
    pub vault_path: String,
    pub parent_dir: String,
    pub label: String,
    pub subtitle: String,
    pub depth: usize,
    pub expanded: bool,
}

fn cmp_ci(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_ascii_lowercase()
        .cmp(&b.to_ascii_lowercase())
        .then_with(|| a.cmp(b))
}

pub fn build_sidebar_rows(
    vaults: &[VaultInfo],
    dirs: &[VaultDir],
    files: &[VaultFile],
    expanded: &HashMap<String, bool>,
    search: &str,
    scores: Option<&HashMap<String, i64>>,
) -> Vec<SidebarRow> {
    let md_files: Vec<&VaultFile> = files
        .iter()
        .filter(|f| is_markdown_path(&f.path))
        .collect();
    let trimmed = search.trim();
    if !trimmed.is_empty() {
        let q = trimmed.to_ascii_lowercase();
        let multiple_vaults = vaults.len() > 1;
        let mut matched: Vec<&VaultFile> = md_files
            .into_iter()
            .filter(|f| {
                if let Some(s) = scores {
                    s.contains_key(&f.path)
                } else {
                    let hay = format!("{} {} {}", f.name, f.rel_path, f.vault).to_ascii_lowercase();
                    hay.contains(&q)
                }
            })
            .collect();
        matched.sort_by(|a, b| {
            if let Some(s) = scores {
                let sa = s.get(&a.path).copied().unwrap_or(0);
                let sb = s.get(&b.path).copied().unwrap_or(0);
                sb.cmp(&sa)
                    .then_with(|| b.mod_time_unix.cmp(&a.mod_time_unix))
                    .then_with(|| cmp_ci(&a.name, &b.name))
            } else {
                b.mod_time_unix
                    .cmp(&a.mod_time_unix)
                    .then_with(|| cmp_ci(&a.name, &b.name))
            }
        });
        return matched
            .into_iter()
            .map(|f| {
                let subtitle = if !f.parent_name.is_empty() && f.parent_name != f.vault {
                    if multiple_vaults && !f.vault.is_empty() {
                        format!("{} · {}", f.vault, f.parent_name)
                    } else {
                        f.parent_name.clone()
                    }
                } else if multiple_vaults {
                    f.vault.clone()
                } else {
                    String::new()
                };
                SidebarRow {
                    is_dir: false,
                    is_vault: false,
                    path: f.path.clone(),
                    vault_path: f.vault_path.clone(),
                    parent_dir: f.parent_dir.clone(),
                    label: strip_md_extension(&f.name).to_string(),
                    subtitle,
                    depth: 0,
                    expanded: false,
                }
            })
            .collect();
    }

    let mut dirs_by_parent: HashMap<String, Vec<&VaultDir>> = HashMap::new();
    for d in dirs {
        dirs_by_parent
            .entry(normalize_path_key(&d.parent_dir))
            .or_default()
            .push(d);
    }
    for list in dirs_by_parent.values_mut() {
        list.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.path.cmp(&b.path)));
    }

    let mut files_by_parent: HashMap<String, Vec<&VaultFile>> = HashMap::new();
    for f in md_files {
        files_by_parent
            .entry(normalize_path_key(&f.parent_dir))
            .or_default()
            .push(f);
    }
    for list in files_by_parent.values_mut() {
        list.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.path.cmp(&b.path)));
    }

    fn visit_dir(
        dir_path: &str,
        vault_path: &str,
        depth: usize,
        dirs_by_parent: &HashMap<String, Vec<&VaultDir>>,
        files_by_parent: &HashMap<String, Vec<&VaultFile>>,
        expanded: &HashMap<String, bool>,
        out: &mut Vec<SidebarRow>,
    ) {
        let key = normalize_path_key(dir_path);
        if let Some(child_dirs) = dirs_by_parent.get(&key) {
            for d in child_dirs {
                let is_exp = expanded.get(&d.path).copied().unwrap_or(false);
                out.push(SidebarRow {
                    is_dir: true,
                    is_vault: false,
                    path: d.path.clone(),
                    vault_path: vault_path.to_string(),
                    parent_dir: d.parent_dir.clone(),
                    label: d.name.clone(),
                    subtitle: String::new(),
                    depth,
                    expanded: is_exp,
                });
                if is_exp {
                    visit_dir(
                        &d.path,
                        vault_path,
                        depth + 1,
                        dirs_by_parent,
                        files_by_parent,
                        expanded,
                        out,
                    );
                }
            }
        }
        if let Some(child_files) = files_by_parent.get(&key) {
            for f in child_files {
                out.push(SidebarRow {
                    is_dir: false,
                    is_vault: false,
                    path: f.path.clone(),
                    vault_path: vault_path.to_string(),
                    parent_dir: f.parent_dir.clone(),
                    label: strip_md_extension(&f.name).to_string(),
                    subtitle: String::new(),
                    depth,
                    expanded: false,
                });
            }
        }
    }

    let mut out = Vec::new();
    if vaults.len() > 1 {
        let mut sorted_vaults: Vec<&VaultInfo> = vaults.iter().collect();
        sorted_vaults.sort_by(|a, b| cmp_ci(&a.name, &b.name).then_with(|| a.path.cmp(&b.path)));
        for v in sorted_vaults {
            let is_exp = expanded.get(&v.path).copied().unwrap_or(true);
            out.push(SidebarRow {
                is_dir: true,
                is_vault: true,
                path: v.path.clone(),
                vault_path: v.path.clone(),
                parent_dir: String::new(),
                label: v.name.clone(),
                subtitle: String::new(),
                depth: 0,
                expanded: is_exp,
            });
            if is_exp {
                visit_dir(
                    &v.path,
                    &v.path,
                    1,
                    &dirs_by_parent,
                    &files_by_parent,
                    expanded,
                    &mut out,
                );
            }
        }
    } else if let Some(v) = vaults.first() {
        visit_dir(
            &v.path,
            &v.path,
            0,
            &dirs_by_parent,
            &files_by_parent,
            expanded,
            &mut out,
        );
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault(name: &str) -> VaultInfo {
        VaultInfo {
            name: name.into(),
            path: format!("/{name}"),
            writable: true,
        }
    }

    fn dir(vault_name: &str, rel: &str, parent_rel: &str) -> VaultDir {
        let vault_path = format!("/{vault_name}");
        let path = format!("{vault_path}/{rel}");
        let parent_dir = if parent_rel.is_empty() {
            vault_path.clone()
        } else {
            format!("{vault_path}/{parent_rel}")
        };
        VaultDir {
            path,
            rel_path: rel.into(),
            name: rel.rsplit('/').next().unwrap_or(rel).into(),
            vault: vault_name.into(),
            vault_path,
            parent_dir,
        }
    }

    fn file(vault_name: &str, rel: &str, mtime: i64) -> VaultFile {
        let vault_path = format!("/{vault_name}");
        let path = format!("{vault_path}/{rel}");
        let parent_dir = match path.rfind('/') {
            Some(idx) => path[..idx].to_string(),
            None => vault_path.clone(),
        };
        let parent_name = parent_dir.rsplit('/').next().unwrap_or("").to_string();
        VaultFile {
            path,
            rel_path: rel.into(),
            name: rel.rsplit('/').next().unwrap_or(rel).into(),
            vault: vault_name.into(),
            vault_path,
            parent_dir,
            parent_name,
            mod_time_unix: mtime,
        }
    }

    #[test]
    fn single_vault_starts_at_depth_zero_and_keeps_empty_folders() {
        let vaults = vec![vault("Notes")];
        let dirs = vec![
            dir("Notes", "EmptyFolder", ""),
            dir("Notes", "Projects", ""),
            dir("Notes", "Projects/Sub", "Projects"),
        ];
        let files = vec![
            file("Notes", "Projects/Plan.md", 200),
            file("Notes", "Projects/Sub/Spec.md", 300),
            file("Notes", "Inbox.md", 100),
            file("Notes", "Image.png", 400),
        ];

        let mut expanded = HashMap::new();
        expanded.insert("/Notes/Projects".into(), true);

        let rows = build_sidebar_rows(&vaults, &dirs, &files, &expanded, "", None);
        let summary: Vec<(&str, bool, usize)> = rows
            .iter()
            .map(|r| (r.label.as_str(), r.is_dir, r.depth))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("EmptyFolder", true, 0),
                ("Projects", true, 0),
                ("Sub", true, 1),
                ("Plan", false, 1),
                ("Inbox", false, 0),
            ]
        );
    }

    #[test]
    fn multi_vault_nests_under_vault_nodes_and_search_flattens() {
        let vaults = vec![vault("Work"), vault("Personal")];
        let dirs = vec![dir("Work", "Daily", "")];
        let files = vec![
            file("Work", "Daily/Standup.md", 200),
            file("Personal", "Journal.md", 300),
        ];
        let mut expanded = HashMap::new();
        expanded.insert("/Work/Daily".into(), true);

        let tree = build_sidebar_rows(&vaults, &dirs, &files, &expanded, "", None);
        assert!(tree[0].is_vault && tree[0].label == "Personal");
        assert!(!tree[1].is_dir && tree[1].label == "Journal" && tree[1].depth == 1);
        assert!(tree[2].is_vault && tree[2].label == "Work");
        assert!(tree[3].is_dir && tree[3].label == "Daily" && tree[3].depth == 1);
        assert!(!tree[4].is_dir && tree[4].label == "Standup" && tree[4].depth == 2);

        let searched = build_sidebar_rows(&vaults, &dirs, &files, &expanded, "stand", None);
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].label, "Standup");
        assert_eq!(searched[0].depth, 0);
        assert_eq!(searched[0].subtitle, "Work · Daily");
    }
}
