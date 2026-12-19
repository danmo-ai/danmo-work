//! Static guard for host action rules (danmo-ui design-system §4.2.1):
//! button labels must go through the i18n layer instead of embedding raw
//! Chinese copy, buttons must not use literal "‹" glyphs, compact icon
//! actions use the canonical row helpers, bottom bars use 28px actions and
//! every used translation key has an English entry in i18n.rs.

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read native/src") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn has_cjk(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

fn split_args(args: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in args.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&args[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(&args[start..]);
    parts
}

fn raw_cjk_literals(expr: &str) -> Vec<String> {
    let mut bad = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel) = expr[cursor..].find('"') {
        let open = cursor + rel;
        let mut end = open + 1;
        let mut escaped = false;
        while end < expr.len() {
            let ch = expr[end..].chars().next().unwrap();
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break;
            }
            end += ch.len_utf8();
        }
        let literal = &expr[open + 1..end];
        let prefix = expr[..open].trim_end();
        let wrapped = prefix.ends_with("t!(") || prefix.ends_with("tr(");
        if has_cjk(literal) && !wrapped {
            bad.push(literal.to_owned());
        }
        cursor = end + 1;
    }
    bad
}

fn closing_paren(source: &str, open: usize) -> usize {
    let bytes = source.as_bytes();
    let mut depth = 1usize;
    let mut index = open;
    let mut in_string = false;
    let mut escaped = false;
    while index < bytes.len() && depth > 0 {
        let ch = bytes[index] as char;
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else {
            match ch {
                '"' => in_string = true,
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
        }
        index += 1;
    }
    index
}

fn raw_cjk_labels(source: &str) -> Vec<String> {
    const CALLS: &[&str] = &[
        "Button::new(",
        "Button::primary(",
        "Button::ghost(",
        "Button::danger(",
        "IconButton::new(",
        "MenuButton::new(",
    ];
    let mut bad = Vec::new();
    for call in CALLS {
        let mut from = 0;
        while let Some(offset) = source[from..].find(call) {
            let start = from + offset;
            let open = start + call.len();
            let index = closing_paren(source, open);
            let args = &source[open..index.saturating_sub(1)];
            let parts = split_args(args);
            let label = if call.starts_with("IconButton") {
                parts.get(1).copied().unwrap_or("")
            } else {
                parts.first().copied().unwrap_or("")
            };
            bad.extend(raw_cjk_literals(label));
            from = index;
        }
    }
    bad
}

fn collect_sources() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&root, &mut files);
    files
        .into_iter()
        .filter_map(|file| {
            let source = fs::read_to_string(&file).ok()?;
            Some((file, source))
        })
        .collect()
}

#[test]
fn button_labels_use_i18n() {
    let mut offenses = Vec::new();
    for (file, source) in collect_sources() {
        if file.file_name().and_then(|n| n.to_str()) == Some("i18n.rs") {
            continue;
        }
        for label in raw_cjk_labels(&source) {
            offenses.push(format!("{}: {label}", file.display()));
        }
    }
    assert!(
        offenses.is_empty(),
        "button labels must go through t!/tr; raw CJK literals found:\n{}",
        offenses.join("\n")
    );
}

#[test]
fn button_labels_do_not_use_chevron_glyphs() {
    for (file, source) in collect_sources() {
        assert!(
            !source.contains("\"‹"),
            "{}: use Icon::ChevronLeft instead of the ‹ glyph",
            file.display()
        );
    }
}

#[test]
fn compact_icon_buttons_use_canonical_helpers() {
    let mut offenses = Vec::new();
    for (file, source) in collect_sources() {
        if file.file_name().and_then(|n| n.to_str()) == Some("actions.rs") {
            continue;
        }
        let mut from = 0;
        while let Some(offset) = source[from..].find("IconButton::new(") {
            let open = from + offset + "IconButton::new".len() + 1;
            let end = closing_paren(&source, open);
            let tail_end = (end + 260).min(source.len());
            let tail = &source[end..tail_end];
            let chain = tail.split(".show(").next().unwrap_or("");
            if chain.contains(".size(ControlSize::Small)") {
                let line = source[..from + offset].matches('\n').count() + 1;
                offenses.push(format!("{}:{line}", file.display()));
            }
            from = end;
        }
    }
    assert!(
        offenses.is_empty(),
        "compact icon actions should use row_action/row_danger from widgets/actions.rs:\n{}",
        offenses.join("\n")
    );
}

#[test]
fn bottom_bars_do_not_mix_small_buttons() {
    let mut offenses = Vec::new();
    for (file, source) in collect_sources() {
        let mut from = 0;
        while let Some(offset) = source[from..].find("bottom_bar(") {
            let start = from + offset;
            let line_start = source[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
            let prefix = &source[line_start..start];
            let open = start + "bottom_bar".len() + 1;
            let end = closing_paren(&source, open);
            if !prefix.contains("fn ") {
                let block = &source[open..end];
                if block.contains(".size(ControlSize::Small)") {
                    let line = source[..start].matches('\n').count() + 1;
                    offenses.push(format!("{}:{line}", file.display()));
                }
            }
            from = end;
        }
    }
    assert!(
        offenses.is_empty(),
        "bottom bar actions must stay 28px (no ControlSize::Small):\n{}",
        offenses.join("\n")
    );
}

#[test]
fn translation_keys_have_english_entries() {
    let i18n_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("i18n.rs");
    let i18n = fs::read_to_string(&i18n_path).expect("read i18n.rs");
    let mut missing = Vec::new();
    for (file, source) in collect_sources() {
        if file.file_name().and_then(|n| n.to_str()) == Some("i18n.rs") {
            continue;
        }
        let mut from = 0;
        while let Some(offset) = source[from..].find("\"") {
            let open = from + offset + 1;
            let Some(close_rel) = source[open..].find('"') else {
                break;
            };
            let key = &source[open..open + close_rel];
            let prefix = source[..from + offset].trim_end();
            let translated = (prefix.ends_with("t!(") && !prefix.ends_with("format!("))
                || prefix.ends_with("tr(");
            if has_cjk(key) && translated {
                let needle = format!("\"{key}\"");
                if !i18n.contains(&needle) {
                    let line = source[..from + offset].matches('\n').count() + 1;
                    missing.push(format!("{}:{line}: {key}", file.display()));
                }
            }
            from = open + close_rel + 1;
        }
    }
    assert!(
        missing.is_empty(),
        "translation keys used by the UI have no EN entry in i18n.rs:\n{}",
        missing.join("\n")
    );
}
