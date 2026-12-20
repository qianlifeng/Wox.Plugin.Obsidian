use std::collections::HashMap;
use wox_plugin::{Context, CopyFileToDataOption, ReadFileOption, WoxApi};

use crate::vault::{
    is_absolute_path, is_image_ext, is_markdown_path, join_path, path_extension_lower,
    percent_encode, resolve_embed_path, resolve_wikilink, rewrite_markdown_image_links,
    rewrite_obsidian_embeds, split_front_matter, strip_md_extension, VaultFile,
};

const MAX_BACKLINK_SCAN_BYTES: usize = 512 * 1024;
const WIKI_SCHEME: &str = "obsidian-wiki:";
const TAG_SCHEME: &str = "obsidian-tag:";
const MARK_SCHEME: &str = "obsidian-mark:";
const COMMENT_SCHEME: &str = "obsidian-comment:";
const FOOTNOTE_SCHEME: &str = "obsidian-footnote:";
const CALLOUT_SLOT_PREFIX: &str = "obsidian-callout-";
const EMBED_SLOT_PREFIX: &str = "obsidian-embed-";
const COMMENT_SLOT_PREFIX: &str = "obsidian-comment-";
const WOX_BLOCK_FENCE_PREFIX: &str = "wox-block:";
const MAX_CALLOUT_DEPTH: usize = 4;
const MAX_EMBED_READ_BYTES: usize = 64 * 1024;
const MAX_EMBED_DISPLAY_CHARS: usize = 2000;
const MAX_EMBED_DISPLAY_LINES: usize = 30;
const IMAGE_COLUMN_WIDTH_PX: u32 = 680;

pub type EmbedMap = HashMap<String, String>;
pub type BlockMap = HashMap<String, String>;
pub type FootnoteMap = HashMap<String, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CalloutSegment {
    Markdown(String),
    Callout(CalloutBlock),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalloutBlock {
    pub slot_key: String,
    pub callout_type: String,
    pub title: String,
    pub fold: Option<bool>,
    pub segments: Vec<CalloutSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteEmbedBlock {
    pub slot_key: String,
    pub wiki_target: String,
    pub title: String,
    pub body_display_md: String,
    pub found: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentBlock {
    pub slot_key: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomBlock {
    Callout(CalloutBlock),
    NoteEmbed(NoteEmbedBlock),
    Comment(CommentBlock),
}

pub fn find_callout_in_blocks<'a>(
    blocks: &'a [CustomBlock],
    slot_key: &str,
) -> Option<&'a CalloutBlock> {
    fn search_callout<'a>(callout: &'a CalloutBlock, slot_key: &str) -> Option<&'a CalloutBlock> {
        if callout.slot_key == slot_key {
            return Some(callout);
        }
        for seg in &callout.segments {
            if let CalloutSegment::Callout(child) = seg {
                if let Some(found) = search_callout(child, slot_key) {
                    return Some(found);
                }
            }
        }
        None
    }
    for block in blocks {
        if let CustomBlock::Callout(callout) = block {
            if let Some(found) = search_callout(callout, slot_key) {
                return Some(found);
            }
        }
    }
    None
}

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

fn split_line_ending(segment: &str) -> (&str, &str) {
    if let Some(s) = segment.strip_suffix("\r\n") {
        (s, "\r\n")
    } else if let Some(s) = segment.strip_suffix('\n') {
        (s, "\n")
    } else {
        (segment, "")
    }
}

fn parse_fence_open(line: &str) -> Option<(char, usize, &str)> {
    let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let first = rest.as_bytes().first().copied()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = rest.bytes().take_while(|b| *b == first).count();
    if len < 3 {
        return None;
    }
    let info = &rest[len..];
    if first == b'`' && info.contains('`') {
        return None;
    }
    Some((first as char, len, info))
}

fn is_fence_close(line: &str, ch: char, min_len: usize) -> bool {
    let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    let rest = &line[leading_spaces..];
    let len = rest.bytes().take_while(|b| *b == ch as u8).count();
    len >= min_len && rest[len..].trim().is_empty()
}

fn max_consecutive_backticks(text: &str) -> usize {
    let mut best = 0usize;
    let mut current = 0usize;
    for b in text.bytes() {
        if b == b'`' {
            current += 1;
            if current > best {
                best = current;
            }
        } else {
            current = 0;
        }
    }
    best
}

fn strip_quote_prefix(line: &str) -> Option<&str> {
    let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = line[leading_spaces..].strip_prefix('>')?;
    if let Some(after) = rest.strip_prefix(' ') {
        Some(after)
    } else if let Some(after) = rest.strip_prefix('\t') {
        Some(after)
    } else {
        Some(rest)
    }
}

fn title_case_ascii(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(s.len());
            out.push(first.to_ascii_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

fn parse_callout_header(line: &str) -> Option<(String, String, Option<bool>)> {
    let after_quote = strip_quote_prefix(line)?.trim_start_matches([' ', '\t']);
    let after_open = after_quote.strip_prefix("[!")?;
    let close_idx = after_open.find(']')?;
    let raw_type = &after_open[..close_idx];
    if raw_type.is_empty()
        || !raw_type
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let mut rest = &after_open[close_idx + 1..];
    let fold = if let Some(after_plus) = rest.strip_prefix('+') {
        rest = after_plus;
        Some(true)
    } else if let Some(after_minus) = rest.strip_prefix('-') {
        rest = after_minus;
        Some(false)
    } else {
        None
    };

    let callout_type = raw_type.to_ascii_lowercase();
    let title = if rest.is_empty() {
        title_case_ascii(&callout_type)
    } else if rest.starts_with(' ') || rest.starts_with('\t') {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            title_case_ascii(&callout_type)
        } else {
            trimmed.to_string()
        }
    } else {
        // Require whitespace before a custom title so `[!tip]foo` stays a plain blockquote.
        return None;
    };
    Some((callout_type, title, fold))
}

fn is_list_item_line(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") || trimmed.starts_with("+ ") {
        return true;
    }
    let digit_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_len > 0 {
        let rest = &trimmed[digit_len..];
        return rest.starts_with(". ") || rest.starts_with(") ");
    }
    false
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    if bytes.len() < 3 {
        return false;
    }
    let ch = bytes[0];
    if !matches!(ch, b'-' | b'*' | b'_') {
        return false;
    }
    bytes.iter().all(|b| *b == ch || *b == b' ')
        && bytes.iter().filter(|b| **b == ch).count() >= 3
}

fn is_block_boundary_line(trimmed: &str) -> bool {
    trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with('>')
        || trimmed.starts_with("```")
        || trimmed.starts_with("~~~")
        || trimmed.starts_with('|')
        || is_horizontal_rule(trimmed)
}

fn is_top_level_list_item_line(line: &str) -> bool {
    if line.starts_with('\t') {
        return false;
    }
    let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return false;
    }
    is_list_item_line(&line[leading_spaces..])
}

// Convert Obsidian's single-newline breaks to CommonMark hard breaks / list separators for read-only display.
fn preserve_obsidian_line_breaks(md: &str) -> String {
    let lines: Vec<&str> = md.split('\n').collect();
    let mut out = String::with_capacity(md.len() + 32);
    let mut in_fence: Option<(char, usize)> = None;

    for (idx, line) in lines.iter().enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if let Some((ch, min_len)) = in_fence {
            out.push_str(line);
            if idx + 1 < lines.len() {
                out.push('\n');
            }
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            continue;
        }
        if let Some((ch, len, _)) = parse_fence_open(line) {
            in_fence = Some((ch, len));
            out.push_str(line);
            if idx + 1 < lines.len() {
                out.push('\n');
            }
            continue;
        }

        out.push_str(line);
        if idx + 1 < lines.len() {
            let next_line = lines[idx + 1]
                .strip_suffix('\r')
                .unwrap_or(lines[idx + 1]);
            let curr_trim = line.trim_start();
            let next_trim = next_line.trim_start();
            if !curr_trim.is_empty() && !next_trim.is_empty() {
                let next_is_top_list = is_top_level_list_item_line(next_line);
                if !is_block_boundary_line(curr_trim)
                    && !is_top_level_list_item_line(line)
                    && next_is_top_list
                {
                    out.push_str("\n\n");
                    continue;
                }
                if !is_block_boundary_line(curr_trim)
                    && !is_block_boundary_line(next_trim)
                    && !next_is_top_list
                    && !line.ends_with("  ")
                    && !line.ends_with('\\')
                {
                    out.push_str("  \n");
                    continue;
                }
            }
            out.push('\n');
        }
    }
    out
}

// Strip Obsidian %%...%% comments in read-only display Markdown while preserving code blocks and spans.
fn strip_obsidian_comments(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut in_fence: Option<(char, usize)> = None;
    let mut in_comment = false;

    for segment in md.split_inclusive('\n') {
        let (line, nl) = split_line_ending(segment);
        if let Some((ch, min_len)) = in_fence {
            out.push_str(line);
            out.push_str(nl);
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            continue;
        }
        if !in_comment {
            if let Some((ch, len, _)) = parse_fence_open(line) {
                in_fence = Some((ch, len));
                out.push_str(line);
                out.push_str(nl);
                continue;
            }
        }

        let mut cursor = 0usize;
        let mut line_out = String::with_capacity(line.len());
        let mut had_visible = false;
        while cursor < line.len() {
            if in_comment {
                if let Some(rel_end) = line[cursor..].find("%%") {
                    cursor += rel_end + 2;
                    in_comment = false;
                } else {
                    cursor = line.len();
                }
                continue;
            }
            if line[cursor..].starts_with('`') {
                if let Some(rel_end) = line[cursor + 1..].find('`') {
                    let tick_end = cursor + 1 + rel_end + 1;
                    line_out.push_str(&line[cursor..tick_end]);
                    had_visible = true;
                    cursor = tick_end;
                } else {
                    line_out.push_str(&line[cursor..]);
                    had_visible = true;
                    cursor = line.len();
                }
                continue;
            }
            if line[cursor..].starts_with("%%") {
                in_comment = true;
                cursor += 2;
                continue;
            }
            let ch_len = line[cursor..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            line_out.push_str(&line[cursor..cursor + ch_len]);
            had_visible = true;
            cursor += ch_len;
        }
        if had_visible || (!in_comment && line.trim().is_empty()) {
            out.push_str(&line_out);
            out.push_str(nl);
        }
    }
    out
}

fn prepare_readonly_markdown(
    md: &str,
    ctx: &Context,
    api: &WoxApi,
    base_dir: &str,
    all_files: &[VaultFile],
    embed_map: &mut EmbedMap,
) -> String {
    let without_comments = strip_obsidian_comments(md);
    let with_breaks = preserve_obsidian_line_breaks(&without_comments);
    let with_embeds = rewrite_obsidian_embeds(&with_breaks, base_dir, all_files);
    let with_images = rewrite_markdown_image_links(&with_embeds, base_dir);
    bridge_inline_outside_code(
        &with_images,
        ctx,
        api,
        base_dir,
        all_files,
        embed_map,
        false,
        false,
    )
}

fn build_callout_segments(
    body_md: &str,
    parent_slot_key: &str,
    depth: usize,
    ctx: &Context,
    api: &WoxApi,
    base_dir: &str,
    all_files: &[VaultFile],
    embed_map: &mut EmbedMap,
) -> Vec<CalloutSegment> {
    let lines: Vec<&str> = body_md.split('\n').collect();
    let mut segments = Vec::new();
    let mut md_lines: Vec<&str> = Vec::new();
    let mut nested_idx = 0usize;
    let mut i = 0usize;
    let mut in_fence: Option<(char, usize)> = None;

    let flush_md = |buf: &mut Vec<&str>,
                    out: &mut Vec<CalloutSegment>,
                    embed_map: &mut EmbedMap| {
        if buf.is_empty() {
            return;
        }
        let chunk = buf.join("\n");
        buf.clear();
        if !chunk.trim().is_empty() {
            let display =
                prepare_readonly_markdown(&chunk, ctx, api, base_dir, all_files, embed_map);
            if !display.trim().is_empty() {
                out.push(CalloutSegment::Markdown(display));
            }
        }
    };

    while i < lines.len() {
        let line = lines[i].strip_suffix('\r').unwrap_or(lines[i]);
        if let Some((ch, min_len)) = in_fence {
            md_lines.push(line);
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            i += 1;
            continue;
        }
        if let Some((ch, len, _)) = parse_fence_open(line) {
            in_fence = Some((ch, len));
            md_lines.push(line);
            i += 1;
            continue;
        }

        if depth < MAX_CALLOUT_DEPTH {
            if let Some((callout_type, title, fold)) = parse_callout_header(line) {
                flush_md(&mut md_lines, &mut segments, embed_map);
                let mut end = i + 1;
                while end < lines.len() {
                    let next_line = lines[end].strip_suffix('\r').unwrap_or(lines[end]);
                    if strip_quote_prefix(next_line).is_some() {
                        end += 1;
                    } else {
                        break;
                    }
                }
                let nested_body: Vec<&str> = lines[i + 1..end]
                    .iter()
                    .map(|l| strip_quote_prefix(l.strip_suffix('\r').unwrap_or(l)).unwrap_or(""))
                    .collect();
                let child_slot_key = format!("{parent_slot_key}-{nested_idx}");
                nested_idx += 1;
                let child_segments = build_callout_segments(
                    &nested_body.join("\n"),
                    &child_slot_key,
                    depth + 1,
                    ctx,
                    api,
                    base_dir,
                    all_files,
                    embed_map,
                );
                segments.push(CalloutSegment::Callout(CalloutBlock {
                    slot_key: child_slot_key,
                    callout_type,
                    title,
                    fold,
                    segments: child_segments,
                }));
                i = end;
                continue;
            }
        }

        md_lines.push(line);
        i += 1;
    }

    flush_md(&mut md_lines, &mut segments, embed_map);
    segments
}

fn parse_standalone_note_embed(line: &str) -> Option<&str> {
    let trimmed = line.trim();
    let inner = trimmed.strip_prefix("![[")?.strip_suffix("]]")?;
    if inner.is_empty() || inner.contains('\n') || inner.contains("]]") {
        return None;
    }
    let raw_target = inner.split('|').next().unwrap_or(inner).trim();
    let note_part = raw_target.split('#').next().unwrap_or(raw_target).trim();
    if !note_part.is_empty() && is_image_ext(&path_extension_lower(note_part)) {
        return None;
    }
    Some(inner)
}

fn parse_atx_heading(line: &str) -> Option<(usize, &str)> {
    let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 3 {
        return None;
    }
    let rest = &line[leading_spaces..];
    let level = rest.bytes().take_while(|b| *b == b'#').count();
    if level == 0 || level > 6 {
        return None;
    }
    let after_hashes = &rest[level..];
    if !after_hashes.starts_with(' ') && !after_hashes.starts_with('\t') {
        return None;
    }
    let title = after_hashes.trim().trim_end_matches('#').trim();
    Some((level, title))
}

fn extract_heading_section(md: &str, heading: &str) -> Option<String> {
    let needle = heading.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let lines: Vec<&str> = md.split('\n').collect();
    let mut in_fence: Option<(char, usize)> = None;
    let mut matched_level: Option<usize> = None;
    let mut out = Vec::new();

    for raw in lines {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some((ch, min_len)) = in_fence {
            if matched_level.is_some() {
                out.push(line);
            }
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            continue;
        }
        if let Some((ch, len, _)) = parse_fence_open(line) {
            in_fence = Some((ch, len));
            if matched_level.is_some() {
                out.push(line);
            }
            continue;
        }
        if let Some((level, title)) = parse_atx_heading(line) {
            if let Some(start_level) = matched_level {
                if level <= start_level {
                    break;
                }
            } else if title.to_ascii_lowercase() == needle {
                matched_level = Some(level);
                continue;
            }
        }
        if matched_level.is_some() {
            out.push(line);
        }
    }

    matched_level.map(|_| out.join("\n").trim().to_string())
}

fn truncate_embed_excerpt(text: &str) -> String {
    let mut lines = Vec::new();
    let mut chars_used = 0usize;
    let mut truncated = false;
    for (idx, line) in text.split('\n').enumerate() {
        if idx >= MAX_EMBED_DISPLAY_LINES {
            truncated = true;
            break;
        }
        let line_chars = line.chars().count();
        if chars_used + line_chars > MAX_EMBED_DISPLAY_CHARS {
            let remaining = MAX_EMBED_DISPLAY_CHARS.saturating_sub(chars_used);
            if remaining > 0 {
                let clipped: String = line.chars().take(remaining).collect();
                lines.push(clipped);
            }
            truncated = true;
            break;
        }
        lines.push(line.to_string());
        chars_used += line_chars + 1;
    }
    let mut out = lines.join("\n");
    if truncated {
        out.push_str("\n…");
    }
    out
}

fn parse_obsidian_image_dimensions(spec: &str) -> Option<u32> {
    let s = spec.trim();
    if s.is_empty() {
        return None;
    }
    let width_str = match s.split_once('x').or_else(|| s.split_once('X')) {
        Some((w, h)) => {
            if !h.is_empty() && h.bytes().all(|b| b.is_ascii_digit()) {
                w
            } else {
                return None;
            }
        }
        None => s,
    };
    if width_str.is_empty() || !width_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    width_str.parse::<u32>().ok().filter(|w| *w > 0)
}

fn split_image_alt_and_scale(raw_alt: &str, default_alt: &str) -> (String, Option<u32>) {
    let trimmed = raw_alt.trim();
    let (clean_alt, width_px) = if let Some(w) = parse_obsidian_image_dimensions(trimmed) {
        (default_alt.to_string(), Some(w))
    } else if let Some((prefix, suffix)) = trimmed.rsplit_once('|') {
        if let Some(w) = parse_obsidian_image_dimensions(suffix) {
            let alt = prefix.trim();
            let alt = if alt.is_empty() { default_alt } else { alt };
            (alt.to_string(), Some(w))
        } else {
            (trimmed.to_string(), None)
        }
    } else if trimmed.is_empty() {
        (default_alt.to_string(), None)
    } else {
        (trimmed.to_string(), None)
    };
    let scale = width_px.and_then(|w| {
        let pct = ((w.saturating_mul(100)) + IMAGE_COLUMN_WIDTH_PX / 2) / IMAGE_COLUMN_WIDTH_PX;
        let clamped = pct.clamp(20, 100);
        if clamped < 100 {
            Some(clamped)
        } else {
            None
        }
    });
    (clean_alt, scale)
}

fn collect_footnote_definitions(body: &str, footnotes: &mut FootnoteMap) {
    let mut in_fence: Option<(char, usize)> = None;
    for segment in body.split_inclusive('\n') {
        let (line, _) = split_line_ending(segment);
        if let Some((ch, min_len)) = in_fence {
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            continue;
        }
        if let Some((ch, len, _)) = parse_fence_open(line) {
            in_fence = Some((ch, len));
            continue;
        }
        let leading_spaces = line.bytes().take_while(|b| *b == b' ').count();
        if leading_spaces > 3 {
            continue;
        }
        if let Some(after) = line[leading_spaces..].strip_prefix("[^") {
            if let Some(close_br) = after.find("]:") {
                let id = &after[..close_br];
                if !id.is_empty()
                    && !id
                        .chars()
                        .any(|c| c.is_whitespace() || c == '[' || c == ']')
                {
                    let def = after[close_br + 2..].trim();
                    footnotes.insert(id.to_string(), def.to_string());
                }
            }
        }
    }
}

fn emit_wox_block_fence(out: &mut String, slot_key: &str, fallback_text: &str, last_nl: &str) {
    let fence_len = max_consecutive_backticks(fallback_text)
        .saturating_add(1)
        .max(3);
    let fence = "`".repeat(fence_len);
    out.push_str(&format!("{fence}{WOX_BLOCK_FENCE_PREFIX}{slot_key}\n"));
    out.push_str(fallback_text);
    out.push_str(&format!("\n{fence}{last_nl}"));
}

fn bridge_custom_blocks(
    body: &str,
    ctx: &Context,
    api: &WoxApi,
    file: &VaultFile,
    all_files: &[VaultFile],
    embed_map: &mut EmbedMap,
    block_map: &mut BlockMap,
    custom_blocks: &mut Vec<CustomBlock>,
) -> String {
    let base_dir = &file.parent_dir;
    let segments: Vec<&str> = body.split_inclusive('\n').collect();
    let mut out = String::with_capacity(body.len());
    let mut i = 0usize;
    let mut in_fence: Option<(char, usize)> = None;
    let mut callout_count = 0usize;
    let mut embed_count = 0usize;
    let mut comment_count = 0usize;

    while i < segments.len() {
        let (line, nl) = split_line_ending(segments[i]);
        if let Some((ch, min_len)) = in_fence {
            out.push_str(line);
            out.push_str(nl);
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            i += 1;
            continue;
        }
        if let Some((ch, len, _)) = parse_fence_open(line) {
            in_fence = Some((ch, len));
            out.push_str(line);
            out.push_str(nl);
            i += 1;
            continue;
        }

        // A. Callouts (with recursive nested callout parsing)
        if let Some((callout_type, title, fold)) = parse_callout_header(line) {
            let mut end = i + 1;
            while end < segments.len() {
                let (next_line, _) = split_line_ending(segments[end]);
                if strip_quote_prefix(next_line).is_some() {
                    end += 1;
                } else {
                    break;
                }
            }

            let mut raw_md = String::new();
            let mut body_lines = Vec::with_capacity(end - i - 1);
            for (idx, seg) in segments[i..end].iter().enumerate() {
                let (seg_line, seg_nl) = split_line_ending(seg);
                if idx > 0 {
                    body_lines.push(strip_quote_prefix(seg_line).unwrap_or(""));
                }
                raw_md.push_str(seg_line);
                if idx + 1 < end - i {
                    raw_md.push_str(seg_nl);
                }
            }
            let (_, last_nl) = split_line_ending(segments[end - 1]);

            let body_md = body_lines.join("\n");
            let slot_key = format!("{CALLOUT_SLOT_PREFIX}{callout_count}");
            callout_count += 1;
            let fallback_text = if body_md.trim().is_empty() {
                title.clone()
            } else {
                format!("{title}\n{body_md}")
            };
            emit_wox_block_fence(&mut out, &slot_key, &fallback_text, last_nl);

            let callout_segments = build_callout_segments(
                &body_md,
                &slot_key,
                1,
                ctx,
                api,
                base_dir,
                all_files,
                embed_map,
            );
            block_map.insert(slot_key.clone(), raw_md);
            custom_blocks.push(CustomBlock::Callout(CalloutBlock {
                slot_key,
                callout_type,
                title,
                fold,
                segments: callout_segments,
            }));

            i = end;
            continue;
        }

        // B. Multi-line Obsidian comment blocks (%%\n...\n%%)
        if line.trim() == "%%" {
            let mut end = None;
            for j in i + 1..segments.len() {
                let (next_line, _) = split_line_ending(segments[j]);
                if next_line.trim() == "%%" {
                    end = Some(j + 1);
                    break;
                }
            }
            if let Some(end) = end {
                let mut raw_md = String::new();
                let mut inner_lines = Vec::new();
                for (idx, seg) in segments[i..end].iter().enumerate() {
                    let (seg_line, seg_nl) = split_line_ending(seg);
                    if idx > 0 && idx + 1 < end - i {
                        inner_lines.push(seg_line);
                    }
                    raw_md.push_str(seg_line);
                    if idx + 1 < end - i {
                        raw_md.push_str(seg_nl);
                    }
                }
                let (_, last_nl) = split_line_ending(segments[end - 1]);
                let text = inner_lines.join("\n");
                let slot_key = format!("{COMMENT_SLOT_PREFIX}{comment_count}");
                comment_count += 1;
                let fallback_text = if text.trim().is_empty() { "%%" } else { &text };
                emit_wox_block_fence(&mut out, &slot_key, fallback_text, last_nl);
                block_map.insert(slot_key.clone(), raw_md);
                custom_blocks.push(CustomBlock::Comment(CommentBlock { slot_key, text }));
                i = end;
                continue;
            }
        }

        // C. Standalone Obsidian note embeds (![[Note]] or ![[Note#Heading]])
        if let Some(inner) = parse_standalone_note_embed(line) {
            let (raw_target, alias) = match inner.split_once('|') {
                Some((t, a)) => (t.trim(), a.trim()),
                None => (inner.trim(), ""),
            };
            let (note_part, heading_part) = match raw_target.split_once('#') {
                Some((n, h)) => (n.trim(), Some(h.trim())),
                None => (raw_target, None),
            };
            let target_file = if note_part.is_empty() && heading_part.is_some() {
                Some(file)
            } else {
                resolve_wikilink(note_part, &file.vault_path, base_dir, all_files)
            };

            let title = if !alias.is_empty() {
                alias.to_string()
            } else if let Some(target) = target_file {
                let base_title = strip_md_extension(&target.name).to_string();
                if let Some(h) = heading_part.filter(|h| !h.is_empty()) {
                    format!("{base_title} › {h}")
                } else {
                    base_title
                }
            } else {
                raw_target.to_string()
            };

            let mut found = false;
            let mut raw_excerpt = String::new();
            let mut body_display_md = String::new();
            if let Some(target) = target_file.filter(|f| is_markdown_path(&f.path)) {
                let raw_note = if target.path == file.path {
                    Some(body.to_string())
                } else {
                    let read = api.read_file(
                        ctx,
                        ReadFileOption::new(&target.path).with_max_bytes(MAX_EMBED_READ_BYTES),
                    );
                    if read.success {
                        Some(read.data)
                    } else {
                        None
                    }
                };
                if let Some(note_content) = raw_note {
                    found = true;
                    let (_, note_body) = split_front_matter(&note_content);
                    let section = if let Some(h) = heading_part.filter(|h| !h.is_empty()) {
                        extract_heading_section(note_body, h).unwrap_or_default()
                    } else {
                        note_body.trim().to_string()
                    };
                    raw_excerpt = truncate_embed_excerpt(&section);
                    if !raw_excerpt.trim().is_empty() {
                        body_display_md = prepare_readonly_markdown(
                            &raw_excerpt,
                            ctx,
                            api,
                            &target.parent_dir,
                            all_files,
                            embed_map,
                        );
                    }
                }
            }

            let slot_key = format!("{EMBED_SLOT_PREFIX}{embed_count}");
            embed_count += 1;
            let fallback_text = if raw_excerpt.trim().is_empty() {
                title.clone()
            } else {
                format!("{title}\n{raw_excerpt}")
            };
            emit_wox_block_fence(&mut out, &slot_key, &fallback_text, nl);
            block_map.insert(slot_key.clone(), line.to_string());
            custom_blocks.push(CustomBlock::NoteEmbed(NoteEmbedBlock {
                slot_key,
                wiki_target: raw_target.to_string(),
                title,
                body_display_md,
                found,
            }));

            i += 1;
            continue;
        }

        out.push_str(line);
        out.push_str(nl);
        i += 1;
    }

    out
}

fn unbridge_callout_blocks(md: &str, block_map: &BlockMap) -> String {
    if block_map.is_empty() {
        return md.to_string();
    }
    let segments: Vec<&str> = md.split_inclusive('\n').collect();
    let mut out = String::with_capacity(md.len());
    let mut i = 0usize;
    let mut in_fence: Option<(char, usize)> = None;

    while i < segments.len() {
        let (line, nl) = split_line_ending(segments[i]);
        if let Some((ch, min_len)) = in_fence {
            out.push_str(line);
            out.push_str(nl);
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            i += 1;
            continue;
        }
        if let Some((ch, len, info)) = parse_fence_open(line) {
            if ch == '`' {
                if let Some(slot_key) = info.trim().strip_prefix(WOX_BLOCK_FENCE_PREFIX) {
                    if let Some(raw_md) = block_map.get(slot_key) {
                        let mut end = i + 1;
                        let mut closed = false;
                        while end < segments.len() {
                            let (next_line, _) = split_line_ending(segments[end]);
                            if is_fence_close(next_line, ch, len) {
                                closed = true;
                                end += 1;
                                break;
                            }
                            end += 1;
                        }
                        if closed {
                            let (_, last_nl) = split_line_ending(segments[end - 1]);
                            out.push_str(raw_md);
                            out.push_str(last_nl);
                            i = end;
                            continue;
                        }
                    }
                }
            }
            in_fence = Some((ch, len));
            out.push_str(line);
            out.push_str(nl);
            i += 1;
            continue;
        }

        out.push_str(line);
        out.push_str(nl);
        i += 1;
    }

    out
}

fn transform_outside_code<F>(input: &str, mut transform_line: F) -> String
where
    F: FnMut(&str) -> String,
{
    let mut out = String::with_capacity(input.len());
    let mut in_fence: Option<(char, usize)> = None;

    for segment in input.split_inclusive('\n') {
        let (line, nl) = split_line_ending(segment);

        if let Some((ch, min_len)) = in_fence {
            out.push_str(line);
            out.push_str(nl);
            if is_fence_close(line, ch, min_len) {
                in_fence = None;
            }
            continue;
        }
        if let Some((ch, len, _)) = parse_fence_open(line) {
            in_fence = Some((ch, len));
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

fn find_markdown_link_end(chunk: &str, start: usize) -> Option<usize> {
    let bytes = chunk.as_bytes();
    let is_image = bytes.get(start) == Some(&b'!') && bytes.get(start + 1) == Some(&b'[');
    let open_br = if is_image {
        start + 1
    } else if bytes.get(start) == Some(&b'[') {
        start
    } else {
        return None;
    };
    let close_br = open_br + 1 + chunk[open_br + 1..].find("](")?;
    if chunk[open_br + 1..close_br].contains('\n') {
        return None;
    }
    let href_start = close_br + 2;
    let close_par = href_start + chunk[href_start..].find(')')?;
    if chunk[href_start..close_par].contains('\n') {
        return None;
    }
    Some(close_par + 1)
}

fn is_tag_char(c: char) -> bool {
    c.is_alphabetic() || c.is_numeric() || matches!(c, '_' | '-' | '/')
}

fn bridge_inline_outside_code(
    body: &str,
    ctx: &Context,
    api: &WoxApi,
    base_dir: &str,
    all_files: &[VaultFile],
    embed_map: &mut EmbedMap,
    bridge_images: bool,
    bridge_comments: bool,
) -> String {
    transform_outside_code(body, |chunk| {
        let mut out = String::with_capacity(chunk.len());
        let bytes = chunk.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            // 1. Obsidian embed: ![[target]], ![[target|300]], ![[target|alt|300x200]]
            if bridge_images && chunk[i..].starts_with("![[") {
                if let Some(rel_end) = chunk[i + 3..].find("]]") {
                    let inner = &chunk[i + 3..i + 3 + rel_end];
                    if !inner.contains('\n') {
                        let raw_token = &chunk[i..i + 3 + rel_end + 2];
                        let (target, raw_alt) = match inner.split_once('|') {
                            Some((t, a)) => (t.trim(), a.trim()),
                            None => (inner.trim(), ""),
                        };
                        let (alt, scale) = split_image_alt_and_scale(raw_alt, target);
                        let abs = resolve_embed_path(target, base_dir, all_files);
                        if let Some(cache_id) =
                            cache_local_image(ctx, api, &abs, raw_token, embed_map)
                        {
                            if let Some(s) = scale {
                                out.push_str(&format!("![{alt}](notes-image:{cache_id}?scale={s})"));
                            } else {
                                out.push_str(&format!("![{alt}](notes-image:{cache_id})"));
                            }
                            i += 3 + rel_end + 2;
                            continue;
                        }
                    }
                }
            }

            // 2. Local Markdown image: ![alt](rel/path.png) or ![alt|300](rel/path.png)
            if bridge_images && chunk[i..].starts_with("![") && !chunk[i..].starts_with("![[") {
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
                                let raw_alt = &chunk[i + 2..br_end];
                                let (alt, scale) = split_image_alt_and_scale(raw_alt, raw_alt);
                                if let Some(cache_id) =
                                    cache_local_image(ctx, api, &abs, raw_token, embed_map)
                                {
                                    if let Some(s) = scale {
                                        out.push_str(&format!(
                                            "![{alt}](notes-image:{cache_id}?scale={s})"
                                        ));
                                    } else {
                                        out.push_str(&format!("![{alt}](notes-image:{cache_id})"));
                                    }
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

            // Skip standard Markdown links/images verbatim so URLs and #anchors stay untouched.
            if (bytes[i] == b'[' || (bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[')))
                && find_markdown_link_end(chunk, i).is_some()
            {
                let end = find_markdown_link_end(chunk, i).unwrap();
                out.push_str(&chunk[i..end]);
                i = end;
                continue;
            }

            // 4. Inline Obsidian comment: %%text%% -> [text](obsidian-comment:1)
            if bridge_comments && chunk[i..].starts_with("%%") {
                if let Some(rel_end) = chunk[i + 2..].find("%%") {
                    let inner_end = i + 2 + rel_end;
                    let inner = &chunk[i + 2..inner_end];
                    if !inner.is_empty()
                        && !inner.contains('\n')
                        && !inner.contains('[')
                        && !inner.contains(']')
                    {
                        out.push_str(&format!("[{inner}]({COMMENT_SCHEME}1)"));
                        i = inner_end + 2;
                        continue;
                    }
                }
            }

            // 5. Footnote ref/def marker: [^id] -> [^id](obsidian-footnote:<encoded>)
            if chunk[i..].starts_with("[^") && (i == 0 || bytes[i - 1] != b'!') {
                if let Some(rel_end) = chunk[i + 2..].find(']') {
                    let close_br = i + 2 + rel_end;
                    let id = &chunk[i + 2..close_br];
                    let followed_by_paren = bytes.get(close_br + 1) == Some(&b'(');
                    if !id.is_empty()
                        && !followed_by_paren
                        && !id
                            .chars()
                            .any(|c| c.is_whitespace() || c == '[' || c == ']')
                    {
                        out.push_str(&format!(
                            "[^{id}]({FOOTNOTE_SCHEME}{})",
                            percent_encode(id)
                        ));
                        i = close_br + 1;
                        continue;
                    }
                }
            }

            // 6. Obsidian highlight: ==text== -> [text](obsidian-mark:1)
            if chunk[i..].starts_with("==")
                && (i == 0 || bytes[i - 1] != b'=')
                && bytes.get(i + 2) != Some(&b'=')
            {
                if let Some(rel_end) = chunk[i + 2..].find("==") {
                    let inner_end = i + 2 + rel_end;
                    let inner = &chunk[i + 2..inner_end];
                    if !inner.is_empty()
                        && bytes.get(inner_end + 2) != Some(&b'=')
                        && !inner.contains('\n')
                        && !inner.contains('[')
                        && !inner.contains(']')
                    {
                        out.push_str(&format!("[{inner}]({MARK_SCHEME}1)"));
                        i = inner_end + 2;
                        continue;
                    }
                }
            }

            // 7. Obsidian inline tag: #tag or #nested/tag -> [#tag](obsidian-tag:<encoded>)
            if bytes[i] == b'#' {
                let prev_ok = i == 0 || matches!(bytes[i - 1], b' ' | b'\t' | b'\n' | b'\r');
                if prev_ok {
                    let after_hash = &chunk[i + 1..];
                    if let Some(first_ch) = after_hash.chars().next() {
                        if first_ch != '#' && !first_ch.is_whitespace() && is_tag_char(first_ch) {
                            let mut tag_len = 0usize;
                            for ch in after_hash.chars() {
                                if is_tag_char(ch) {
                                    tag_len += ch.len_utf8();
                                } else {
                                    break;
                                }
                            }
                            let raw_tag = &after_hash[..tag_len];
                            let tag = raw_tag.trim_end_matches('/');
                            if !tag.is_empty() && tag.chars().any(|c| !c.is_ascii_digit()) {
                                out.push_str(&format!(
                                    "[#{tag}]({TAG_SCHEME}{})",
                                    percent_encode(tag)
                                ));
                                i += 1 + tag.len();
                                continue;
                            }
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

pub fn bridge_to_rich_markdown(
    ctx: &Context,
    api: &WoxApi,
    body: &str,
    file: &VaultFile,
    all_files: &[VaultFile],
    embed_map: &mut EmbedMap,
    block_map: &mut BlockMap,
    custom_blocks: &mut Vec<CustomBlock>,
    footnotes: &mut FootnoteMap,
) -> String {
    collect_footnote_definitions(body, footnotes);
    let with_blocks = bridge_custom_blocks(
        body,
        ctx,
        api,
        file,
        all_files,
        embed_map,
        block_map,
        custom_blocks,
    );
    bridge_inline_outside_code(
        &with_blocks,
        ctx,
        api,
        &file.parent_dir,
        all_files,
        embed_map,
        true,
        true,
    )
}

pub fn unbridge_from_editor(md: &str, embed_map: &EmbedMap, block_map: &BlockMap) -> String {
    let restored_blocks = unbridge_callout_blocks(md, block_map);
    transform_outside_code(&restored_blocks, |chunk| {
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

            // 2. Restore Obsidian synthetic links (wikilink, tag, highlight)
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
                        if let Some(encoded) = href.strip_prefix(TAG_SCHEME) {
                            let raw_label = &chunk[i + 1..br_end];
                            if raw_label.starts_with('#') {
                                out.push_str(raw_label);
                            } else {
                                out.push('#');
                                out.push_str(&percent_decode(encoded));
                            }
                            i = href_start + close_par + 1;
                            continue;
                        }
                        if href.starts_with(MARK_SCHEME) {
                            let raw_label = &chunk[i + 1..br_end];
                            out.push_str(&format!("=={raw_label}=="));
                            i = href_start + close_par + 1;
                            continue;
                        }
                        if href.starts_with(COMMENT_SCHEME) {
                            let raw_label = &chunk[i + 1..br_end];
                            out.push_str(&format!("%%{raw_label}%%"));
                            i = href_start + close_par + 1;
                            continue;
                        }
                        if let Some(encoded) = href.strip_prefix(FOOTNOTE_SCHEME) {
                            let raw_label = &chunk[i + 1..br_end];
                            if raw_label.starts_with('^') {
                                out.push_str(&format!("[{raw_label}]"));
                            } else {
                                out.push_str(&format!("[^{}]", percent_decode(encoded)));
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

    fn sample_file() -> VaultFile {
        VaultFile {
            path: "/Vault/Notes/A.md".into(),
            rel_path: "Notes/A.md".into(),
            name: "A.md".into(),
            vault: "Vault".into(),
            vault_path: "/Vault".into(),
            parent_dir: "/Vault/Notes".into(),
            parent_name: "Notes".into(),
            mod_time_unix: 100,
        }
    }

    #[test]
    fn wikilink_bridge_and_unbridge_roundtrips_and_skips_code() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = sample_file();
        let mut embed_map = EmbedMap::new();
        let mut block_map = BlockMap::new();
        let mut custom_blocks = Vec::new();
        let mut footnotes = FootnoteMap::new();
        let src = "See [[架构设计]] and [[Projects/Alpha|阿尔法]] and `[[Ignored]]`.\n\n```md\n[[CodeBlock]]\n```\n";
        let bridged = bridge_to_rich_markdown(
            &ctx,
            &api,
            src,
            &file,
            &[],
            &mut embed_map,
            &mut block_map,
            &mut custom_blocks,
            &mut footnotes,
        );
        assert!(bridged.contains("[架构设计](obsidian-wiki:%E6%9E%B6%E6%9E%84%E8%AE%BE%E8%AE%A1)"));
        assert!(bridged.contains("[阿尔法](obsidian-wiki:Projects%2FAlpha)"));
        assert!(bridged.contains("`[[Ignored]]`"));
        assert!(bridged.contains("[[CodeBlock]]"));

        let restored = unbridge_from_editor(&bridged, &embed_map, &block_map);
        assert_eq!(restored, src);
    }

    #[test]
    fn unbridge_restores_notes_image_with_scale_query_back_to_obsidian_embed() {
        let mut embed_map = EmbedMap::new();
        let block_map = BlockMap::new();
        embed_map.insert(
            "ob-0123456789abcdef.png".into(),
            "![[Pasted image 20251012140324.png]]".into(),
        );
        let editor_md = "中文:\n\n![Pasted image](notes-image:ob-0123456789abcdef.png?scale=80)\n";
        let restored = unbridge_from_editor(editor_md, &embed_map, &block_map);
        assert_eq!(
            restored,
            "中文:\n\n![[Pasted image 20251012140324.png]]\n"
        );
    }

    #[test]
    fn callout_bridge_and_unbridge_preserves_exact_markdown() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = sample_file();
        let mut embed_map = EmbedMap::new();
        let mut block_map = BlockMap::new();
        let mut custom_blocks = Vec::new();
        let mut footnotes = FootnoteMap::new();
        let src = "\
Intro

> [!tip]+ 日系
> 1. 柔和色调
> 2. 低饱和 #摄影 ==关键== [[LUT]]
>
> 空行后内容

> [!note]- 默认折叠
> 隐藏内容

> [!attention] 青橙色
> ```js
> console.log('hi')
> ```

> [!warning]

```md
> [!danger] 代码块里不要转换
```
";
        let bridged = bridge_to_rich_markdown(
            &ctx,
            &api,
            src,
            &file,
            &[],
            &mut embed_map,
            &mut block_map,
            &mut custom_blocks,
            &mut footnotes,
        );
        assert_eq!(custom_blocks.len(), 4);

        let CustomBlock::Callout(c0) = &custom_blocks[0] else {
            panic!("expected callout 0");
        };
        assert_eq!(c0.slot_key, "obsidian-callout-0");
        assert_eq!(c0.callout_type, "tip");
        assert_eq!(c0.title, "日系");
        assert_eq!(c0.fold, Some(true));
        let CalloutSegment::Markdown(md0) = &c0.segments[0] else {
            panic!("expected markdown segment");
        };
        assert!(md0.contains("[#摄影](obsidian-tag:%E6%91%84%E5%BD%B1)"));
        assert!(md0.contains("[关键](obsidian-mark:1)"));
        assert!(md0.contains("[LUT](obsidian-wiki:LUT)"));

        let CustomBlock::Callout(c1) = &custom_blocks[1] else {
            panic!("expected callout 1");
        };
        assert_eq!(c1.slot_key, "obsidian-callout-1");
        assert_eq!(c1.callout_type, "note");
        assert_eq!(c1.fold, Some(false));

        let CustomBlock::Callout(c2) = &custom_blocks[2] else {
            panic!("expected callout 2");
        };
        assert_eq!(c2.slot_key, "obsidian-callout-2");
        assert_eq!(c2.callout_type, "attention");
        assert_eq!(c2.fold, None);
        assert!(bridged.contains("````wox-block:obsidian-callout-2\n"));

        let CustomBlock::Callout(c3) = &custom_blocks[3] else {
            panic!("expected callout 3");
        };
        assert_eq!(c3.slot_key, "obsidian-callout-3");
        assert_eq!(c3.callout_type, "warning");
        assert_eq!(c3.title, "Warning");

        assert!(bridged.contains("> [!danger] 代码块里不要转换"));

        let restored = unbridge_from_editor(&bridged, &embed_map, &block_map);
        assert_eq!(restored, src);
    }

    #[test]
    fn callout_preserves_single_line_breaks_and_nested_callouts() {
        let broken = preserve_obsidian_line_breaks("第一行\n第二行\n皮肤应该偏黄色\n1. 红原色\n2. 绿原色");
        assert_eq!(
            broken,
            "第一行  \n第二行  \n皮肤应该偏黄色\n\n1. 红原色\n2. 绿原色"
        );
        // Indented items (4+ spaces or tab) must not get a blank line, or CommonMark parses them as a code block.
        assert_eq!(
            preserve_obsidian_line_breaks("皮肤应该偏黄色\n    1. 红原色\n    2. 绿原色"),
            "皮肤应该偏黄色  \n    1. 红原色  \n    2. 绿原色"
        );
        assert_eq!(
            preserve_obsidian_line_breaks("皮肤应该偏黄色\n\t1. 红原色"),
            "皮肤应该偏黄色  \n\t1. 红原色"
        );

        let ctx = Context::default();
        let api = WoxApi;
        let file = sample_file();
        let mut embed_map = EmbedMap::new();
        let mut block_map = BlockMap::new();
        let mut custom_blocks = Vec::new();
        let mut footnotes = FootnoteMap::new();
        let src = "\
> [!tip]+ 外层
> 皮肤应该偏黄色
> 1. 红原色
> %%隐藏备注%%
> > [!note]- 内层
> > 内部细节
";
        let bridged = bridge_to_rich_markdown(
            &ctx,
            &api,
            src,
            &file,
            &[],
            &mut embed_map,
            &mut block_map,
            &mut custom_blocks,
            &mut footnotes,
        );
        let CustomBlock::Callout(outer) = &custom_blocks[0] else {
            panic!("expected outer callout");
        };
        assert_eq!(outer.segments.len(), 2);
        let CalloutSegment::Markdown(md) = &outer.segments[0] else {
            panic!("expected leading markdown");
        };
        assert!(md.contains("皮肤应该偏黄色\n\n1. 红原色"));
        assert!(!md.contains("隐藏备注"));
        let CalloutSegment::Callout(inner) = &outer.segments[1] else {
            panic!("expected nested callout");
        };
        assert_eq!(inner.slot_key, "obsidian-callout-0-0");
        assert_eq!(inner.callout_type, "note");
        assert_eq!(inner.fold, Some(false));
        assert!(find_callout_in_blocks(&custom_blocks, "obsidian-callout-0-0").is_some());

        let restored = unbridge_from_editor(&bridged, &embed_map, &block_map);
        assert_eq!(restored, src);
    }

    #[test]
    fn note_embeds_comments_footnotes_and_image_dimensions_roundtrip() {
        let (alt, scale) = split_image_alt_and_scale("300", "pic.png");
        assert_eq!(alt, "pic.png");
        assert_eq!(scale, Some(44));
        let (alt2, scale2) = split_image_alt_and_scale("Caption|340x200", "pic.png");
        assert_eq!(alt2, "Caption");
        assert_eq!(scale2, Some(50));

        let ctx = Context::default();
        let api = WoxApi;
        let file = sample_file();
        let mut embed_map = EmbedMap::new();
        let mut block_map = BlockMap::new();
        let mut custom_blocks = Vec::new();
        let mut footnotes = FootnoteMap::new();
        let src = "\
正文 %%行内注释%% 和脚注[^1]。

![[MissingNote#Section]]

%%
多行注释内容
第二行
%%

[^1]: 这是脚注说明
";
        let bridged = bridge_to_rich_markdown(
            &ctx,
            &api,
            src,
            &file,
            &[],
            &mut embed_map,
            &mut block_map,
            &mut custom_blocks,
            &mut footnotes,
        );
        assert!(bridged.contains("[行内注释](obsidian-comment:1)"));
        assert!(bridged.contains("[^1](obsidian-footnote:1)"));
        assert_eq!(
            footnotes.get("1").map(String::as_str),
            Some("这是脚注说明")
        );
        assert_eq!(custom_blocks.len(), 2);
        let CustomBlock::NoteEmbed(embed) = &custom_blocks[0] else {
            panic!("expected note embed");
        };
        assert_eq!(embed.slot_key, "obsidian-embed-0");
        assert_eq!(embed.wiki_target, "MissingNote#Section");
        assert!(!embed.found);
        let CustomBlock::Comment(comment) = &custom_blocks[1] else {
            panic!("expected comment block");
        };
        assert_eq!(comment.slot_key, "obsidian-comment-0");
        assert_eq!(comment.text, "多行注释内容\n第二行");

        let restored = unbridge_from_editor(&bridged, &embed_map, &block_map);
        assert_eq!(restored, src);
    }

    #[test]
    fn tags_and_highlights_roundtrip_and_skip_invalid_contexts() {
        let ctx = Context::default();
        let api = WoxApi;
        let file = sample_file();
        let mut embed_map = EmbedMap::new();
        let mut block_map = BlockMap::new();
        let mut custom_blocks = Vec::new();
        let mut footnotes = FootnoteMap::new();
        let src = "\
# Heading
## Subheading

Tag #rust and #中文/标签 and #2024/q1 with ==important point==.
Ignore #123, color:#fff, https://example.com#anchor, [sec](#anchor), ===not===, `#code`, `==code==`.

```md
#codeblock ==block==
```
";
        let bridged = bridge_to_rich_markdown(
            &ctx,
            &api,
            src,
            &file,
            &[],
            &mut embed_map,
            &mut block_map,
            &mut custom_blocks,
            &mut footnotes,
        );
        assert!(bridged.contains("[#rust](obsidian-tag:rust)"));
        assert!(bridged.contains("[#中文/标签](obsidian-tag:%E4%B8%AD%E6%96%87%2F%E6%A0%87%E7%AD%BE)"));
        assert!(bridged.contains("[#2024/q1](obsidian-tag:2024%2Fq1)"));
        assert!(bridged.contains("[important point](obsidian-mark:1)"));

        assert!(bridged.contains("# Heading\n"));
        assert!(bridged.contains("## Subheading\n"));
        assert!(bridged.contains("Ignore #123,"));
        assert!(bridged.contains("color:#fff,"));
        assert!(bridged.contains("https://example.com#anchor,"));
        assert!(bridged.contains("[sec](#anchor),"));
        assert!(bridged.contains("===not===,"));
        assert!(bridged.contains("`#code`"));
        assert!(bridged.contains("`==code==`"));
        assert!(bridged.contains("#codeblock ==block=="));

        let restored = unbridge_from_editor(&bridged, &embed_map, &block_map);
        assert_eq!(restored, src);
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
