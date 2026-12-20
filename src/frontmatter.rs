use wox_plugin::WoxPreviewTag;

use crate::vault::civil_ymd_from_unix;

const MAX_PREVIEW_LABEL_CHARS: usize = 42;
const MAX_ALIASES_IN_PREVIEW: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropertyKind {
    Text,
    List,
    Bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyValue {
    Text(String),
    Number(String),
    Bool(bool),
    List(Vec<String>),
    Empty,
    Raw(String),
}

impl PropertyValue {
    pub fn display_scalar(&self) -> String {
        match self {
            Self::Text(s) | Self::Number(s) => s.clone(),
            Self::Bool(b) => b.to_string(),
            Self::List(items) => items.join(", "),
            Self::Empty => String::new(),
            Self::Raw(r) => r.trim().to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterProperty {
    pub key: String,
    pub value: PropertyValue,
    pub raw_block: Option<String>,
    pub dirty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmatterDoc {
    pub leading_raw: String,
    pub properties: Vec<FrontmatterProperty>,
    pub trailing_raw: String,
    pub eol: String,
    pub has_bom: bool,
    pub original_raw: String,
    pub modified: bool,
}

impl Default for FrontmatterDoc {
    fn default() -> Self {
        Self {
            leading_raw: String::new(),
            properties: Vec::new(),
            trailing_raw: String::new(),
            eol: "\n".to_string(),
            has_bom: false,
            original_raw: String::new(),
            modified: false,
        }
    }
}

pub fn split_front_matter(raw: &str) -> (&str, &str) {
    let bom_len = if raw.starts_with('\u{FEFF}') {
        '\u{FEFF}'.len_utf8()
    } else {
        0
    };
    let after_bom = &raw[bom_len..];
    let Some(rest) = after_bom.strip_prefix("---") else {
        return ("", raw);
    };
    let open_len = if rest.starts_with("\r\n") {
        3 + 2
    } else if rest.starts_with('\n') {
        3 + 1
    } else {
        let trimmed = rest.trim_start_matches([' ', '\t']);
        let ws_len = rest.len() - trimmed.len();
        if trimmed.starts_with("\r\n") {
            3 + ws_len + 2
        } else if trimmed.starts_with('\n') {
            3 + ws_len + 1
        } else {
            return ("", raw);
        }
    };

    let after_open = &after_bom[open_len..];
    let mut offset = 0usize;
    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            let split_at = bom_len + open_len + offset + line.len();
            return (&raw[..split_at], &raw[split_at..]);
        }
        offset += line.len();
    }
    ("", raw)
}

fn strip_line_ending(line: &str) -> (&str, &str) {
    if let Some(s) = line.strip_suffix("\r\n") {
        (s, "\r\n")
    } else if let Some(s) = line.strip_suffix('\n') {
        (s, "\n")
    } else {
        (line, "")
    }
}

fn strip_inline_comment(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut wiki_depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if b == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            wiki_depth += 1;
            i += 2;
            continue;
        }
        if wiki_depth > 0 && b == b']' && i + 1 < bytes.len() && bytes[i + 1] == b']' {
            wiki_depth -= 1;
            i += 2;
            continue;
        }
        if wiki_depth == 0 {
            if b == b'"' {
                in_double = true;
                i += 1;
                continue;
            }
            if b == b'\'' {
                in_single = true;
                i += 1;
                continue;
            }
            if b == b'#' && i > 0 && (bytes[i - 1] == b' ' || bytes[i - 1] == b'\t') {
                return s[..i].trim_end();
            }
        }
        i += 1;
    }
    s
}

fn split_key_value_line(line: &str) -> Option<(String, &str)> {
    if line.is_empty() {
        return None;
    }
    let first = line.as_bytes()[0];
    if first == b' ' || first == b'\t' || first == b'#' {
        return None;
    }
    if line == "-" || line.starts_with("- ") || line.starts_with("-\t") {
        return None;
    }

    if first == b'"' {
        let mut i = 1usize;
        let bytes = line.as_bytes();
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                let raw_key = &line[..=i];
                let after = &line[i + 1..];
                let rest = after.strip_prefix(':')?;
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                    return Some((unquote_yaml_scalar(raw_key), rest.trim_start_matches([' ', '\t'])));
                }
                return None;
            }
            i += 1;
        }
        return None;
    }

    if first == b'\'' {
        let mut i = 1usize;
        let bytes = line.as_bytes();
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                let raw_key = &line[..=i];
                let after = &line[i + 1..];
                let rest = after.strip_prefix(':')?;
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                    return Some((unquote_yaml_scalar(raw_key), rest.trim_start_matches([' ', '\t'])));
                }
                return None;
            }
            i += 1;
        }
        return None;
    }

    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b':' {
            let next_is_ws_or_end =
                i + 1 == bytes.len() || bytes[i + 1] == b' ' || bytes[i + 1] == b'\t';
            if next_is_ws_or_end {
                let key = line[..i].trim();
                if key.is_empty() {
                    return None;
                }
                let rest = if i + 1 < bytes.len() {
                    line[i + 1..].trim_start_matches([' ', '\t'])
                } else {
                    ""
                };
                return Some((key.to_string(), rest));
            }
        }
    }
    None
}

fn unquote_yaml_scalar(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('"') && trimmed.ends_with('"') {
        let inner = &trimmed[1..trimmed.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    if trimmed.len() >= 2 && trimmed.starts_with('\'') && trimmed.ends_with('\'') {
        let inner = &trimmed[1..trimmed.len() - 1];
        return inner.replace("''", "'");
    }
    trimmed.to_string()
}

fn is_yaml_bool(s: &str) -> Option<bool> {
    if s.eq_ignore_ascii_case("true") {
        Some(true)
    } else if s.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

fn is_yaml_null(s: &str) -> bool {
    s.is_empty() || s.eq_ignore_ascii_case("null") || s == "~"
}

fn is_yaml_number(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let rest = s.strip_prefix('-').unwrap_or(s);
    if rest.is_empty() {
        return false;
    }
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (rest, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    if int_part.len() > 1 && int_part.starts_with('0') {
        return false;
    }
    if let Some(frac) = frac_part {
        if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    true
}

fn is_block_scalar_indicator(s: &str) -> bool {
    matches!(s, "|" | "|-" | "|+" | ">" | ">-" | ">+")
}

fn parse_flow_list(inner: &str) -> Vec<String> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut items = Vec::new();
    let bytes = trimmed.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut wiki_depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        if b == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            wiki_depth += 1;
            i += 2;
            continue;
        }
        if wiki_depth > 0 && b == b']' && i + 1 < bytes.len() && bytes[i + 1] == b']' {
            wiki_depth -= 1;
            i += 2;
            continue;
        }
        if wiki_depth == 0 {
            if b == b'"' {
                in_double = true;
                i += 1;
                continue;
            }
            if b == b'\'' {
                in_single = true;
                i += 1;
                continue;
            }
            if b == b',' {
                let item = unquote_yaml_scalar(&trimmed[start..i]);
                if !item.is_empty() {
                    items.push(item);
                }
                start = i + 1;
            }
        }
        i += 1;
    }
    let last = unquote_yaml_scalar(&trimmed[start..]);
    if !last.is_empty() {
        items.push(last);
    }
    items
}

fn parse_scalar_value(raw_val: &str) -> PropertyValue {
    let trimmed = strip_inline_comment(raw_val).trim();
    if is_yaml_null(trimmed) {
        return PropertyValue::Empty;
    }
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        return PropertyValue::Text(unquote_yaml_scalar(trimmed));
    }
    if let Some(b) = is_yaml_bool(trimmed) {
        return PropertyValue::Bool(b);
    }
    if is_yaml_number(trimmed) {
        return PropertyValue::Number(trimmed.to_string());
    }
    PropertyValue::Text(trimmed.to_string())
}

fn parse_list_item_line(line: &str) -> Option<String> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed == "-" {
        return Some(String::new());
    }
    if let Some(rest) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("-\t")) {
        let cleaned = strip_inline_comment(rest).trim();
        return Some(unquote_yaml_scalar(cleaned));
    }
    None
}

impl FrontmatterDoc {
    pub fn parse(raw_fm: &str) -> Self {
        if raw_fm.is_empty() {
            return Self::default();
        }
        let has_bom = raw_fm.starts_with('\u{FEFF}');
        let after_bom = if has_bom {
            &raw_fm['\u{FEFF}'.len_utf8()..]
        } else {
            raw_fm
        };
        let eol = if raw_fm.contains("\r\n") {
            "\r\n".to_string()
        } else {
            "\n".to_string()
        };

        let mut lines: Vec<&str> = after_bom.split_inclusive('\n').collect();
        if lines.len() < 2 {
            return Self {
                eol,
                has_bom,
                original_raw: raw_fm.to_string(),
                ..Default::default()
            };
        }
        // First line is opening `---`, last line is closing `---` / `...`.
        let open_line = strip_line_ending(lines[0]).0.trim();
        let close_line = strip_line_ending(*lines.last().unwrap()).0.trim();
        if open_line != "---" || (close_line != "---" && close_line != "...") {
            return Self {
                eol,
                has_bom,
                original_raw: raw_fm.to_string(),
                ..Default::default()
            };
        }
        lines.pop();
        let body_lines = &lines[1..];

        let mut leading_raw = String::new();
        let mut properties = Vec::new();
        let mut trailing_raw = String::new();

        let mut i = 0usize;
        // Collect leading blank/comment lines before first top-level key.
        while i < body_lines.len() {
            let (content, _) = strip_line_ending(body_lines[i]);
            if content.trim().is_empty() || content.trim_start().starts_with('#') {
                leading_raw.push_str(body_lines[i]);
                i += 1;
            } else {
                break;
            }
        }

        while i < body_lines.len() {
            let seg = body_lines[i];
            let (line, _) = strip_line_ending(seg);
            if line.trim().is_empty() || line.trim_start().starts_with('#') {
                trailing_raw.push_str(seg);
                i += 1;
                continue;
            }

            let Some((key, raw_rest)) = split_key_value_line(line) else {
                // Unknown top-level line; keep as trailing raw so we never lose data.
                trailing_raw.push_str(seg);
                i += 1;
                continue;
            };

            let mut raw_block = String::from(seg);
            i += 1;
            let val_no_comment = strip_inline_comment(raw_rest).trim();

            let value = if val_no_comment.is_empty() {
                // Consume indented lines or column-0 list items belonging to this key.
                let mut child_lines: Vec<&str> = Vec::new();
                while i < body_lines.len() {
                    let next_seg = body_lines[i];
                    let (next_line, _) = strip_line_ending(next_seg);
                    if next_line.trim().is_empty() {
                        child_lines.push(next_seg);
                        i += 1;
                        continue;
                    }
                    let is_indented = next_line.starts_with(' ') || next_line.starts_with('\t');
                    let is_col0_list = next_line == "-"
                        || next_line.starts_with("- ")
                        || next_line.starts_with("-\t");
                    if is_indented || is_col0_list {
                        child_lines.push(next_seg);
                        i += 1;
                    } else {
                        break;
                    }
                }
                // Trim trailing blank lines from child_lines so spacing between properties isn't swallowed awkwardly
                // unless they are genuinely between list items; keep them attached to raw_block for verbatim fidelity.
                for ch in &child_lines {
                    raw_block.push_str(ch);
                }

                let meaningful: Vec<&str> = child_lines
                    .iter()
                    .map(|s| strip_line_ending(s).0)
                    .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
                    .collect();

                if meaningful.is_empty() {
                    PropertyValue::Empty
                } else {
                    let mut list_items = Vec::with_capacity(meaningful.len());
                    let mut all_list = true;
                    for m in &meaningful {
                        if let Some(item) = parse_list_item_line(m) {
                            if !item.is_empty() {
                                list_items.push(item);
                            }
                        } else {
                            all_list = false;
                            break;
                        }
                    }
                    if all_list {
                        PropertyValue::List(list_items)
                    } else {
                        PropertyValue::Raw(raw_block.clone())
                    }
                }
            } else if is_block_scalar_indicator(val_no_comment) {
                while i < body_lines.len() {
                    let next_seg = body_lines[i];
                    let (next_line, _) = strip_line_ending(next_seg);
                    if next_line.trim().is_empty()
                        || next_line.starts_with(' ')
                        || next_line.starts_with('\t')
                    {
                        raw_block.push_str(next_seg);
                        i += 1;
                    } else {
                        break;
                    }
                }
                PropertyValue::Raw(raw_block.clone())
            } else if val_no_comment.starts_with('[') && val_no_comment.ends_with(']') {
                let inner = &val_no_comment[1..val_no_comment.len() - 1];
                PropertyValue::List(parse_flow_list(inner))
            } else if val_no_comment.starts_with('{') && val_no_comment.ends_with('}') {
                PropertyValue::Raw(raw_block.clone())
            } else {
                parse_scalar_value(raw_rest)
            };

            properties.push(FrontmatterProperty {
                key,
                value,
                raw_block: Some(raw_block),
                dirty: false,
            });
        }

        Self {
            leading_raw,
            properties,
            trailing_raw,
            eol,
            has_bom,
            original_raw: raw_fm.to_string(),
            modified: false,
        }
    }

    pub fn serialize(&self) -> String {
        if !self.modified {
            return self.original_raw.clone();
        }
        if self.properties.is_empty()
            && self.leading_raw.trim().is_empty()
            && self.trailing_raw.trim().is_empty()
        {
            return String::new();
        }

        let eol = if self.eol.is_empty() { "\n" } else { &self.eol };
        let mut out = String::new();
        if self.has_bom {
            out.push('\u{FEFF}');
        }
        out.push_str("---");
        out.push_str(eol);
        out.push_str(&self.leading_raw);

        for prop in &self.properties {
            if !prop.dirty {
                if let Some(raw) = &prop.raw_block {
                    out.push_str(raw);
                    if !raw.ends_with('\n') {
                        out.push_str(eol);
                    }
                    continue;
                }
            }
            let key_str = yaml_quote_key(&prop.key);
            match &prop.value {
                PropertyValue::Empty => {
                    out.push_str(&key_str);
                    out.push(':');
                    out.push_str(eol);
                }
                PropertyValue::Bool(b) => {
                    out.push_str(&key_str);
                    out.push_str(": ");
                    out.push_str(if *b { "true" } else { "false" });
                    out.push_str(eol);
                }
                PropertyValue::Number(n) => {
                    out.push_str(&key_str);
                    out.push_str(": ");
                    out.push_str(n);
                    out.push_str(eol);
                }
                PropertyValue::Text(s) => {
                    out.push_str(&key_str);
                    out.push_str(": ");
                    out.push_str(&yaml_quote_scalar(s, true));
                    out.push_str(eol);
                }
                PropertyValue::List(items) => {
                    out.push_str(&key_str);
                    if items.is_empty() {
                        out.push_str(": []");
                        out.push_str(eol);
                    } else {
                        out.push(':');
                        out.push_str(eol);
                        for item in items {
                            out.push_str("  - ");
                            out.push_str(&yaml_quote_scalar(item, true));
                            out.push_str(eol);
                        }
                    }
                }
                PropertyValue::Raw(raw) => {
                    out.push_str(raw);
                    if !raw.ends_with('\n') {
                        out.push_str(eol);
                    }
                }
            }
        }

        out.push_str(&self.trailing_raw);
        out.push_str("---");
        out.push_str(eol);
        out
    }

    pub fn set_property_value(&mut self, index: usize, value: PropertyValue) {
        if let Some(prop) = self.properties.get_mut(index) {
            prop.value = value;
            prop.dirty = true;
            self.modified = true;
        }
    }

    pub fn add_property(&mut self, key: String, value: PropertyValue) -> Result<(), String> {
        let trimmed_key = key.trim().to_string();
        if trimmed_key.is_empty() {
            return Err("Property name cannot be empty".to_string());
        }
        if self
            .properties
            .iter()
            .any(|p| p.key.eq_ignore_ascii_case(&trimmed_key))
        {
            return Err(format!("Property \"{trimmed_key}\" already exists"));
        }
        self.properties.push(FrontmatterProperty {
            key: trimmed_key,
            value,
            raw_block: None,
            dirty: true,
        });
        self.modified = true;
        Ok(())
    }

    pub fn remove_property(&mut self, index: usize) {
        if index < self.properties.len() {
            self.properties.remove(index);
            self.modified = true;
        }
    }

    pub fn add_list_item(&mut self, index: usize, item: String) {
        let trimmed = item.trim().to_string();
        if trimmed.is_empty() {
            return;
        }
        if let Some(prop) = self.properties.get_mut(index) {
            match &mut prop.value {
                PropertyValue::List(items) => {
                    items.push(trimmed);
                }
                PropertyValue::Empty => {
                    prop.value = PropertyValue::List(vec![trimmed]);
                }
                PropertyValue::Text(s) if !s.trim().is_empty() => {
                    let prev = s.trim().to_string();
                    prop.value = PropertyValue::List(vec![prev, trimmed]);
                }
                PropertyValue::Text(_) | PropertyValue::Number(_) => {
                    let prev = prop.value.display_scalar();
                    let mut next = Vec::new();
                    if !prev.trim().is_empty() {
                        next.push(prev.trim().to_string());
                    }
                    next.push(trimmed);
                    prop.value = PropertyValue::List(next);
                }
                _ => return,
            }
            prop.dirty = true;
            self.modified = true;
        }
    }

    pub fn remove_list_item(&mut self, index: usize, item_index: usize) {
        if let Some(prop) = self.properties.get_mut(index) {
            if let PropertyValue::List(items) = &mut prop.value {
                if item_index < items.len() {
                    items.remove(item_index);
                    prop.dirty = true;
                    self.modified = true;
                }
            }
        }
    }

    pub fn change_property_type(&mut self, index: usize, target: PropertyKind) {
        let Some(prop) = self.properties.get_mut(index) else {
            return;
        };
        if matches!(prop.value, PropertyValue::Raw(_)) {
            return;
        }
        let next = match target {
            PropertyKind::Text => {
                let s = prop.value.display_scalar();
                if s.is_empty() {
                    PropertyValue::Empty
                } else {
                    PropertyValue::Text(s)
                }
            }
            PropertyKind::List => match &prop.value {
                PropertyValue::List(items) => PropertyValue::List(items.clone()),
                PropertyValue::Empty => PropertyValue::List(Vec::new()),
                other => {
                    let s = other.display_scalar();
                    if s.trim().is_empty() {
                        PropertyValue::List(Vec::new())
                    } else {
                        let items: Vec<String> = s
                            .split(',')
                            .map(str::trim)
                            .filter(|p| !p.is_empty())
                            .map(String::from)
                            .collect();
                        PropertyValue::List(items)
                    }
                }
            },
            PropertyKind::Bool => match &prop.value {
                PropertyValue::Bool(b) => PropertyValue::Bool(*b),
                other => {
                    let s = other.display_scalar();
                    PropertyValue::Bool(s.eq_ignore_ascii_case("true") || s == "1")
                }
            },
        };
        prop.value = next;
        prop.dirty = true;
        self.modified = true;
    }

    pub fn tags(&self) -> Vec<String> {
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for prop in &self.properties {
            if !is_tag_key(&prop.key) {
                continue;
            }
            let candidates: Vec<&str> = match &prop.value {
                PropertyValue::List(items) => items.iter().map(String::as_str).collect(),
                PropertyValue::Text(s) => s
                    .split([',', ' ', '\t'])
                    .filter(|p| !p.trim().is_empty())
                    .collect(),
                _ => continue,
            };
            for raw in candidates {
                let clean = raw.trim().trim_start_matches('#').trim();
                if clean.is_empty() {
                    continue;
                }
                let lower = clean.to_ascii_lowercase();
                if !seen.contains(&lower) {
                    seen.push(lower);
                    out.push(clean.to_string());
                }
            }
        }
        out
    }

    pub fn aliases(&self) -> Vec<String> {
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for prop in &self.properties {
            if !is_alias_key(&prop.key) {
                continue;
            }
            let candidates: Vec<&str> = match &prop.value {
                PropertyValue::List(items) => items.iter().map(String::as_str).collect(),
                PropertyValue::Text(s) => vec![s.as_str()],
                _ => continue,
            };
            for raw in candidates {
                let clean = raw.trim();
                if clean.is_empty() {
                    continue;
                }
                let lower = clean.to_ascii_lowercase();
                if !seen.contains(&lower) {
                    seen.push(lower);
                    out.push(clean.to_string());
                }
            }
        }
        out
    }

    pub fn build_preview_tags(&self, max_tags: usize) -> Vec<WoxPreviewTag> {
        if max_tags == 0 {
            return Vec::new();
        }
        let mut out = Vec::new();

        // Priority 1: tags expanded as `#tag`.
        for tag in self.tags() {
            if out.len() >= max_tags {
                return out;
            }
            out.push(WoxPreviewTag {
                label: format!("#{tag}"),
                tooltip: "tags".to_string(),
            });
        }

        // Priority 2: remaining non-ignored properties in document order.
        for prop in &self.properties {
            if out.len() >= max_tags {
                break;
            }
            if is_tag_key(&prop.key) || is_ignored_preview_key(&prop.key) {
                continue;
            }
            if is_alias_key(&prop.key) {
                let aliases: Vec<&str> = match &prop.value {
                    PropertyValue::List(items) => items.iter().map(String::as_str).collect(),
                    PropertyValue::Text(s) if !s.trim().is_empty() => vec![s.trim()],
                    _ => continue,
                };
                for alias in aliases.into_iter().take(MAX_ALIASES_IN_PREVIEW) {
                    if out.len() >= max_tags {
                        break;
                    }
                    let clean = alias.trim();
                    if clean.is_empty() {
                        continue;
                    }
                    out.push(WoxPreviewTag {
                        label: truncate_chars(clean, MAX_PREVIEW_LABEL_CHARS),
                        tooltip: format!("{}: {clean}", prop.key),
                    });
                }
                continue;
            }

            match &prop.value {
                PropertyValue::List(items) if !items.is_empty() => {
                    let display_items: Vec<String> = items
                        .iter()
                        .map(|it| match extract_wikilink(it) {
                            Some((_, display)) => display,
                            None => it.clone(),
                        })
                        .collect();
                    let full_joined = display_items.join(", ");
                    let label = format!("{}: {full_joined}", prop.key);
                    out.push(WoxPreviewTag {
                        label: truncate_chars(&label, MAX_PREVIEW_LABEL_CHARS),
                        tooltip: label,
                    });
                }
                PropertyValue::Text(s) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let display_val = match extract_wikilink(trimmed) {
                        Some((_, display)) => display,
                        None => trimmed.to_string(),
                    };
                    let full = format!("{}: {display_val}", prop.key);
                    out.push(WoxPreviewTag {
                        label: truncate_chars(&full, MAX_PREVIEW_LABEL_CHARS),
                        tooltip: format!("{}: {trimmed}", prop.key),
                    });
                }
                PropertyValue::Number(n) => {
                    let full = format!("{}: {n}", prop.key);
                    out.push(WoxPreviewTag {
                        label: truncate_chars(&full, MAX_PREVIEW_LABEL_CHARS),
                        tooltip: full,
                    });
                }
                PropertyValue::Bool(b) => {
                    let full = format!("{}: {b}", prop.key);
                    out.push(WoxPreviewTag {
                        label: full.clone(),
                        tooltip: full,
                    });
                }
                PropertyValue::Empty | PropertyValue::List(_) | PropertyValue::Raw(_) => {}
            }
        }
        out
    }

    pub fn summary_line(&self, max_items: usize) -> String {
        if max_items == 0 || self.properties.is_empty() {
            return String::new();
        }
        let mut parts = Vec::new();
        for prop in &self.properties {
            if parts.len() >= max_items {
                break;
            }
            if is_tag_key(&prop.key) {
                let tags = self.tags();
                if !tags.is_empty() {
                    let shown: Vec<String> = tags.into_iter().take(2).map(|t| format!("#{t}")).collect();
                    parts.push(shown.join(" "));
                }
                continue;
            }
            match &prop.value {
                PropertyValue::Text(s) if !s.trim().is_empty() => {
                    let disp = match extract_wikilink(s) {
                        Some((_, d)) => d,
                        None => s.trim().to_string(),
                    };
                    parts.push(truncate_chars(&format!("{}: {disp}", prop.key), 28));
                }
                PropertyValue::Number(n) => parts.push(format!("{}: {n}", prop.key)),
                PropertyValue::Bool(b) => parts.push(format!("{}: {b}", prop.key)),
                PropertyValue::List(items) if !items.is_empty() => {
                    parts.push(truncate_chars(
                        &format!("{}: {}", prop.key, items.join(", ")),
                        28,
                    ));
                }
                _ => {}
            }
        }
        parts.join(" · ")
    }
}

pub fn is_tag_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("tags") || key.eq_ignore_ascii_case("tag")
}

pub fn is_alias_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("aliases") || key.eq_ignore_ascii_case("alias")
}

pub fn is_ignored_preview_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("title")
        || key.eq_ignore_ascii_case("cssclasses")
        || key.eq_ignore_ascii_case("cssclass")
}

pub fn extract_wikilink(val: &str) -> Option<(String, String)> {
    let trimmed = val.trim();
    let inner = trimmed.strip_prefix("[[")?.strip_suffix("]]")?;
    if inner.is_empty() || inner.contains('\n') || inner.contains("]]") {
        return None;
    }
    let (target, display) = match inner.split_once('|') {
        Some((t, a)) => (t.trim(), a.trim()),
        None => (inner.trim(), inner.trim()),
    };
    if target.is_empty() {
        return None;
    }
    let label = if display.is_empty() { target } else { display };
    Some((target.to_string(), label.to_string()))
}

pub fn yaml_quote_key(k: &str) -> String {
    let needs_quote = k.is_empty()
        || k.starts_with(char::is_whitespace)
        || k.ends_with(char::is_whitespace)
        || k.contains(':')
        || k.contains('\n')
        || k.contains('\r')
        || k.contains('#')
        || starts_with_yaml_special(k);
    if !needs_quote {
        return k.to_string();
    }
    escape_double_quoted(k)
}

pub fn yaml_quote_scalar(s: &str, force_text: bool) -> String {
    let needs_quote = s.is_empty()
        || s.starts_with(char::is_whitespace)
        || s.ends_with(char::is_whitespace)
        || s.contains('\n')
        || s.contains('\r')
        || s.contains(": ")
        || s.contains(" #")
        || s.ends_with(':')
        || starts_with_yaml_special(s)
        || (force_text
            && (is_yaml_bool(s).is_some() || is_yaml_null(s) || is_yaml_number(s)));
    if !needs_quote {
        return s.to_string();
    }
    escape_double_quoted(s)
}

fn starts_with_yaml_special(s: &str) -> bool {
    let Some(first) = s.chars().next() else {
        return false;
    };
    matches!(
        first,
        '[' | ']' | '{' | '}' | ',' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`' | '#'
    ) || s == "-"
        || s.starts_with("- ")
        || s == "?"
        || s.starts_with("? ")
        || s == ":"
        || s.starts_with(": ")
}

fn escape_double_quoted(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let prefix: String = s.chars().take(keep).collect();
    format!("{prefix}…")
}

pub fn parse_utc_offset_secs(raw: &str) -> i64 {
    let mut s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    if s.len() >= 3 && s[..3].eq_ignore_ascii_case("utc") {
        s = s[3..].trim();
    }
    if s.is_empty() {
        return 0;
    }
    let (sign, rest) = if let Some(r) = s.strip_prefix('+') {
        (1i64, r)
    } else if let Some(r) = s.strip_prefix('-') {
        (-1i64, r)
    } else {
        (1i64, s)
    };
    let (h_str, m_str) = match rest.split_once(':') {
        Some((h, m)) => (h.trim(), m.trim()),
        None => (rest.trim(), "0"),
    };
    let Ok(hours) = h_str.parse::<i64>() else {
        return 0;
    };
    let Ok(mins) = m_str.parse::<i64>() else {
        return 0;
    };
    if !(0..=14).contains(&hours) || !(0..=59).contains(&mins) {
        return 0;
    }
    (sign * (hours * 3600 + mins * 60)).clamp(-12 * 3600, 14 * 3600)
}

pub fn format_unix_datetime(unix_secs: i64, utc_offset_secs: i64) -> (String, String, String) {
    let adjusted = unix_secs + utc_offset_secs;
    let (y, m, d) = civil_ymd_from_unix(adjusted);
    let secs_of_day = adjusted.rem_euclid(86_400);
    let hh = secs_of_day / 3600;
    let mm = (secs_of_day % 3600) / 60;
    let ss = secs_of_day % 60;
    let date = format!("{y:04}-{m:02}-{d:02}");
    let time = format!("{hh:02}:{mm:02}:{ss:02}");
    let datetime = format!("{date} {time}");
    (date, time, datetime)
}

pub fn render_frontmatter_template(
    template: &str,
    title: &str,
    now_unix: i64,
    utc_offset_secs: i64,
) -> String {
    if template.trim().is_empty() {
        return String::new();
    }
    let (date, time, datetime) = format_unix_datetime(now_unix, utc_offset_secs);
    let normalized = template.replace("\r\n", "\n").replace('\r', "\n");
    let rendered = normalized
        .replace("{{title}}", title)
        .replace("{{datetime}}", &datetime)
        .replace("{{date}}", &date)
        .replace("{{time}}", &time);
    let trimmed = rendered.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("---") {
        let candidate = format!("{trimmed}\n");
        let (fm, _) = split_front_matter(&candidate);
        if !fm.is_empty() {
            return format!("{fm}\n");
        }
    }
    format!("---\n{}\n---\n\n", rendered.trim_matches('\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_front_matter_handles_bom_crlf_dots_and_no_trailing_newline() {
        let bom_md = "\u{FEFF}---\r\n创建时间: 2023-05-31 17:05:16\r\n---\r\nBody";
        let (fm, body) = split_front_matter(bom_md);
        assert_eq!(fm, "\u{FEFF}---\r\n创建时间: 2023-05-31 17:05:16\r\n---\r\n");
        assert_eq!(body, "Body");

        let dots_md = "---\ntags: [a, b]\n...\nHello";
        let (fm2, body2) = split_front_matter(dots_md);
        assert_eq!(fm2, "---\ntags: [a, b]\n...\n");
        assert_eq!(body2, "Hello");

        let eof_md = "---\nkey: val\n---";
        let (fm3, body3) = split_front_matter(eof_md);
        assert_eq!(fm3, "---\nkey: val\n---");
        assert_eq!(body3, "");

        let plain = "# Not frontmatter\n---\n";
        let (fm4, body4) = split_front_matter(plain);
        assert_eq!(fm4, "");
        assert_eq!(body4, plain);
    }

    #[test]
    fn parses_obsidian_yaml_types_and_preserves_wikilink_anchors() {
        let raw = concat!(
            "---\n",
            "# leading comment\n",
            "创建时间: 2023-05-31 17:05:16\n",
            "draft: true\n",
            "count: 42\n",
            "code: \"007\"\n",
            "empty:\n",
            "related: \"[[架构设计#目标|设计]]\"\n",
            "tags:\n",
            "  - rust\n",
            "  - \"#wox\"\n",
            "aliases: [Obsidian 插件, OB]\n",
            "col0list:\n",
            "- first\n",
            "- second\n",
            "notes: |\n",
            "  line one\n",
            "  line two\n",
            "nested:\n",
            "  child: value\n",
            "inline_comment: hello # world\n",
            "---\n",
        );

        let doc = FrontmatterDoc::parse(raw);
        // Unmodified round-trip is byte-for-byte identical.
        assert_eq!(doc.serialize(), raw);

        let by_key = |k: &str| {
            doc.properties
                .iter()
                .find(|p| p.key == k)
                .map(|p| &p.value)
                .unwrap()
        };
        assert_eq!(
            by_key("创建时间"),
            &PropertyValue::Text("2023-05-31 17:05:16".into())
        );
        assert_eq!(by_key("draft"), &PropertyValue::Bool(true));
        assert_eq!(by_key("count"), &PropertyValue::Number("42".into()));
        assert_eq!(by_key("code"), &PropertyValue::Text("007".into()));
        assert_eq!(by_key("empty"), &PropertyValue::Empty);
        assert_eq!(
            by_key("related"),
            &PropertyValue::Text("[[架构设计#目标|设计]]".into())
        );
        assert_eq!(
            by_key("tags"),
            &PropertyValue::List(vec!["rust".into(), "#wox".into()])
        );
        assert_eq!(
            by_key("aliases"),
            &PropertyValue::List(vec!["Obsidian 插件".into(), "OB".into()])
        );
        assert_eq!(
            by_key("col0list"),
            &PropertyValue::List(vec!["first".into(), "second".into()])
        );
        assert!(matches!(by_key("notes"), PropertyValue::Raw(_)));
        assert!(matches!(by_key("nested"), PropertyValue::Raw(_)));
        assert_eq!(by_key("inline_comment"), &PropertyValue::Text("hello".into()));

        assert_eq!(doc.tags(), vec!["rust", "wox"]);
        assert_eq!(doc.aliases(), vec!["Obsidian 插件", "OB"]);
        assert_eq!(
            extract_wikilink("[[架构设计#目标|设计]]"),
            Some(("架构设计#目标".into(), "设计".into()))
        );
    }

    #[test]
    fn partial_edit_preserves_untouched_properties_and_removing_last_clears_block() {
        let raw = "---\n# keep me\n创建时间: 2023-05-31 17:05:16\ndraft: false\n---\n";
        let mut doc = FrontmatterDoc::parse(raw);
        doc.set_property_value(1, PropertyValue::Bool(true));
        let updated = doc.serialize();
        assert_eq!(
            updated,
            "---\n# keep me\n创建时间: 2023-05-31 17:05:16\ndraft: true\n---\n"
        );

        doc.add_property("tags".into(), PropertyValue::List(vec!["work".into()]))
            .unwrap();
        assert!(doc.add_property("TAGS".into(), PropertyValue::Empty).is_err());
        let with_tags = doc.serialize();
        assert!(with_tags.contains("tags:\n  - work\n"));

        let mut single = FrontmatterDoc::parse("---\ndraft: true\n---\n");
        single.remove_property(0);
        assert_eq!(single.serialize(), "");
    }

    #[test]
    fn builds_preview_tags_and_renders_frontmatter_templates() {
        let raw = "---\ntitle: Ignored\ncssclasses: [wide]\n创建时间: 2023-05-31 17:05:16\ntags:\n  - design\nstatus: draft\n---\n";
        let doc = FrontmatterDoc::parse(raw);
        let tags = doc.build_preview_tags(12);
        assert_eq!(tags[0].label, "#design");
        assert_eq!(tags[0].tooltip, "tags");
        assert_eq!(tags[1].label, "创建时间: 2023-05-31 17:05:16");
        assert_eq!(tags[2].label, "status: draft");
        assert!(!tags.iter().any(|t| t.label.contains("Ignored")));
        assert!(!tags.iter().any(|t| t.label.contains("wide")));

        assert_eq!(parse_utc_offset_secs(""), 0);
        assert_eq!(parse_utc_offset_secs("+8"), 8 * 3600);
        assert_eq!(parse_utc_offset_secs("UTC-05:30"), -(5 * 3600 + 30 * 60));

        let now = 1_685_523_916; // 2023-05-31 09:05:16 UTC
        let rendered = render_frontmatter_template(
            "创建时间: {{datetime}}\n标题: {{title}}",
            "周报",
            now,
            8 * 3600,
        );
        assert_eq!(
            rendered,
            "---\n创建时间: 2023-05-31 17:05:16\n标题: 周报\n---\n\n"
        );

        let fenced = render_frontmatter_template(
            "---\ndate: {{date}}\ntime: {{time}}\n---\n",
            "Note",
            now,
            8 * 3600,
        );
        assert_eq!(fenced, "---\ndate: 2023-05-31\ntime: 17:05:16\n---\n\n");
    }
}
