use std::collections::HashMap;
use wox_plugin::{Context, CopyFileToDataOption, ReadFileOption, WoxApi};

use crate::vault::{
    is_absolute_path, is_image_ext, is_markdown_path, join_path, path_extension_lower,
    percent_encode, resolve_embed_path, resolve_wikilink, VaultFile,
};

const MAX_BACKLINK_SCAN_BYTES: usize = 512 * 1024;
const WIKI_SCHEME: &str = "obsidian-wiki:";

pub type EmbedMap = HashMap<String, String>;

fn fnv1a64_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in input.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn cache_local_image(
    ctx: &Context,
    api: &WoxApi,
    abs_path: &str,
    original_token: &str,
    embed_map: &mut EmbedMap,
) -> Option<String> {
    let ext = path_extension_lower(abs_path);
    if !is_image_ext(&ext) {
        return None;
    }
    let cache_id = format!("ob-{}{}", fnv1a64_hex(abs_path), ext);
    let dest = format!("attachments/{cache_id}");
    let res = api.copy_file_to_data(ctx, CopyFileToDataOption::new(abs_path, dest));
    if !res.success {
        return None;
    }
    embed_map.insert(cache_id.clone(), original_token.to_string());
    Some(cache_id)
}

fn transform_outside_code<F>(input: &str, mut transform_line: F) -> String
where
    F: FnMut(&str) -> String,
{
    let mut out = String::with_capacity(input.len());
    let mut in_fence: Option<char> = None;

    for segment in input.split_inclusive('\n') {
        let (line, nl) = if let Some(s) = segment.strip_suffix("\r\n") {
            (s, "\r\n")
        } else if let Some(s) = segment.strip_suffix('\n') {
            (s, "\n")
        } else {
            (segment, "")
        };

        let trimmed = line.trim_start();
        if let Some(ch) = in_fence {
            out.push_str(line);
            out.push_str(nl);
            let close_fence = if ch == '`' { "```" } else { "~~~" };
            if trimmed.starts_with(close_fence) {
                in_fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            in_fence = Some('`');
            out.push_str(line);
            out.push_str(nl);
            continue;
        }
        if trimmed.starts_with("~~~") {
            in_fence = Some('~');
            out.push_str(line);
            out.push_str(nl);
            continue;
        }

        // Preserve inline code spans `...` verbatim.
        let mut cursor = 0usize;
        while cursor < line.len() {
            if let Some(rel_tick) = line[cursor..].find('`') {
                let tick_start = cursor + rel_tick;
                if tick_start > cursor {
                    out.push_str(&transform_line(&line[cursor..tick_start]));
                }
                if let Some(rel_end) = line[tick_start + 1..].find('`') {
                    let tick_end = tick_start + 1 + rel_end + 1;
                    out.push_str(&line[tick_start..tick_end]);
                    cursor = tick_end;
                } else {
                    out.push_str(&line[tick_start..]);
                    cursor = line.len();
                }
            } else {
                out.push_str(&transform_line(&line[cursor..]));
                cursor = line.len();
            }
        }
        out.push_str(nl);
    }
    out
}

pub fn bridge_to_rich_markdown(
    ctx: &Context,
    api: &WoxApi,
    body: &str,
    file: &VaultFile,
    all_files: &[VaultFile],
    embed_map: &mut EmbedMap,
) -> String {
    let base_dir = &file.parent_dir;
    transform_outside_code(body, |chunk| {
        let mut out = String::with_capacity(chunk.len());
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // 1. Obsidian embed: ![[target]] or ![[target|alt]]
            if chunk[i..].starts_with("![[") {
                if let Some(rel_end) = chunk[i + 3..].find("]]") {
                    let inner = &chunk[i + 3..i + 3 + rel_end];
                    if !inner.contains('\n') {
                        let raw_token = &chunk[i..i + 3 + rel_end + 2];
                        let (target, alt) = match inner.split_once('|') {
                            Some((t, a)) => (t.trim(), a.trim()),
                            None => (inner.trim(), inner.trim()),
                        };
                        let abs = resolve_embed_path(target, base_dir, all_files);
                        if let Some(cache_id) =
                            cache_local_image(ctx, api, &abs, raw_token, embed_map)
                        {
                            out.push_str(&format!("![{alt}](notes-image:{cache_id})"));
                            i += 3 + rel_end + 2;
                            continue;
                        }
                    }
                }
            }

            // 2. Local Markdown image: ![alt](rel/path.png)
            if chunk[i..].starts_with("![") && !chunk[i..].starts_with("![[") {
                if let Some(close_br) = chunk[i + 2..].find(']') {
                    let br_end = i + 2 + close_br;
                    if bytes.get(br_end + 1) == Some(&b'(') {
                        if let Some(close_par) = chunk[br_end + 2..].find(')') {
                            let inside = chunk[br_end + 2..br_end + 2 + close_par].trim();
                            if !inside.contains('\n')
                                && !inside.starts_with("http://")
                                && !inside.starts_with("https://")
                                && !inside.starts_with("notes-image:")
                            {
                                let link = inside.split_whitespace().next().unwrap_or("");
                                let abs = if is_absolute_path(link) {
                                    link.to_string()
                                } else {
                                    join_path(base_dir, link)
                                };
                                let raw_token = &chunk[i..br_end + 2 + close_par + 1];
                                let alt = &chunk[i + 2..br_end];
                                if let Some(cache_id) =
                                    cache_local_image(ctx, api, &abs, raw_token, embed_map)
                                {
                                    out.push_str(&format!("![{alt}](notes-image:{cache_id})"));
                                    i = br_end + 2 + close_par + 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }

            // 3. Wikilink: [[target]] or [[target|alias]]
            if chunk[i..].starts_with("[[") {
                if let Some(rel_end) = chunk[i + 2..].find("]]") {
                    let inner = &chunk[i + 2..i + 2 + rel_end];
                    if !inner.contains('\n') && !inner.is_empty() {
                        let (target, display) = match inner.split_once('|') {
                            Some((t, a)) => (t.trim(), a.trim()),
                            None => (inner.trim(), inner.trim()),
                        };
                        let label = if display.is_empty() { target } else { display };
                        let safe_label = label.replace('[', "\\[").replace(']', "\\]");
                        out.push_str(&format!(
                            "[{safe_label}]({WIKI_SCHEME}{})",
                            percent_encode(target)
                        ));
                        i += 2 + rel_end + 2;
                        continue;
                    }
                }
            }

            let ch_len = chunk[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            out.push_str(&chunk[i..i + ch_len]);
            i += ch_len;
        }
        out
    })
}

pub fn unbridge_from_editor(md: &str, embed_map: &EmbedMap) -> String {
    transform_outside_code(md, |chunk| {
        let mut out = String::with_capacity(chunk.len());
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // 1. Restore ![...](notes-image:<id>[?query]) -> original embed token
            if chunk[i..].starts_with("![") {
                if let Some(close_br) = chunk[i + 2..].find(']') {
                    let br_end = i + 2 + close_br;
                    if bytes.get(br_end + 1) == Some(&b'(') {
                        if let Some(close_par) = chunk[br_end + 2..].find(')') {
                            let href = chunk[br_end + 2..br_end + 2 + close_par].trim();
                            if let Some(rest) = href.strip_prefix("notes-image:") {
                                let id = rest.split('?').next().unwrap_or(rest).trim();
                                if let Some(original) = embed_map.get(id) {
                                    out.push_str(original);
                                    i = br_end + 2 + close_par + 1;
                                    continue;
                                }
                            }
                        }
                    }
                }
            }

            // 2. Restore [label](obsidian-wiki:<encoded>) -> [[target]] or [[target|label]]
            if bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!') {
                if let Some(close_br) = chunk[i + 1..].find("](") {
                    let br_end = i + 1 + close_br;
                    let href_start = br_end + 2;
                    if let Some(close_par) = chunk[href_start..].find(')') {
                        let href = chunk[href_start..href_start + close_par].trim();
                        if let Some(encoded) = href.strip_prefix(WIKI_SCHEME) {
                            let target = percent_decode(encoded);
                            let raw_label = &chunk[i + 1..br_end];
                            let label = raw_label.replace("\\[", "[").replace("\\]", "]");
                            if label == target || label.is_empty() {
                                out.push_str(&format!("[[{target}]]"));
                            } else {
                                out.push_str(&format!("[[{target}|{label}]]"));
                            }
                            i = href_start + close_par + 1;
                            continue;
                        }
                    }
                }
            }

            let ch_len = chunk[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            out.push_str(&chunk[i..i + ch_len]);
            i += ch_len;
        }
        out
    })
}

pub fn extract_wikilink_targets(raw_md: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let _ = transform_outside_code(raw_md, |chunk| {
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if chunk[i..].starts_with("![[") {
                i += 3;
                continue;
            }
            if chunk[i..].starts_with("[[") {
                if let Some(rel_end) = chunk[i + 2..].find("]]") {
                    let inner = &chunk[i + 2..i + 2 + rel_end];
                    if !inner.contains('\n') && !inner.is_empty() {
                        let target = inner.split('|').next().unwrap_or(inner).trim();
                        if !target.is_empty() {
                            targets.push(target.to_string());
                        }
                        i += 2 + rel_end + 2;
                        continue;
                    }
                }
            }
            let ch_len = chunk[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            i += ch_len;
        }
        String::new()
    });
    targets
}

pub fn find_backlinks(
    ctx: &Context,
    api: &WoxApi,
    current_file: &VaultFile,
    all_files: &[VaultFile],
) -> Vec<VaultFile> {
    let mut out = Vec::new();
    for f in all_files {
        if f.path == current_file.path
            || f.vault_path != current_file.vault_path
            || !is_markdown_path(&f.path)
        {
            continue;
        }
        let read = api.read_file(
            ctx,
            ReadFileOption::new(&f.path).with_max_bytes(MAX_BACKLINK_SCAN_BYTES),
        );
        if !read.success || read.truncated {
            continue;
        }
        let linked = extract_wikilink_targets(&read.data)
            .into_iter()
            .any(|target| {
                resolve_wikilink(&target, &f.vault_path, &f.parent_dir, all_files)
                    .is_some_and(|resolved| resolved.path == current_file.path)
            });
        if linked {
            out.push(f.clone());
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_decode_roundtrips_utf8() {
        let original = "Projects/架构设计 2026#目标";
        assert_eq!(percent_decode(&percent_encode(original)), original);
    }

    #[test]
    fn wikilink_bridge_and_unbridge_roundtrips_and_skips_code() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = VaultFile {
            path: "/Vault/Notes/A.md".into(),
            rel_path: "Notes/A.md".into(),
            name: "A.md".into(),
            vault: "Vault".into(),
            vault_path: "/Vault".into(),
            parent_dir: "/Vault/Notes".into(),
            parent_name: "Notes".into(),
            mod_time_unix: 100,
        };
        let mut embed_map = EmbedMap::new();
        let src = "See [[架构设计]] and [[Projects/Alpha|阿尔法]] and `[[Ignored]]`.\n\n```md\n[[CodeBlock]]\n```\n";
        let bridged = bridge_to_rich_markdown(&ctx, &api, src, &file, &[], &mut embed_map);
        assert!(bridged.contains("[架构设计](obsidian-wiki:%E6%9E%B6%E6%9E%84%E8%AE%BE%E8%AE%A1)"));
        assert!(bridged.contains("[阿尔法](obsidian-wiki:Projects%2FAlpha)"));
        assert!(bridged.contains("`[[Ignored]]`"));
        assert!(bridged.contains("[[CodeBlock]]"));

        let restored = unbridge_from_editor(&bridged, &embed_map);
        assert_eq!(restored, src);
    }

    #[test]
    fn unbridge_restores_notes_image_with_scale_query_back_to_obsidian_embed() {
        let mut embed_map = EmbedMap::new();
        embed_map.insert(
            "ob-0123456789abcdef.png".into(),
            "![[Pasted image 20251012140324.png]]".into(),
        );
        let editor_md = "中文:\n\n![Pasted image](notes-image:ob-0123456789abcdef.png?scale=80)\n";
        let restored = unbridge_from_editor(editor_md, &embed_map);
        assert_eq!(
            restored,
            "中文:\n\n![[Pasted image 20251012140324.png]]\n"
        );
    }

    #[test]
    fn extract_wikilink_targets_ignores_embeds_and_code() {
        let md = "![[pic.png]] [[Note One]] `[[CodeLink]]`\n```\n[[Fenced]]\n```\n[[Sub/Note Two|Alias]]";
        assert_eq!(
            extract_wikilink_targets(md),
            vec!["Note One".to_string(), "Sub/Note Two".to_string()]
        );
    }
}
