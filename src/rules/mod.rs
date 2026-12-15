use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{DateTime, Datelike, Duration, Local};

use crate::config::{CategoryRule, SortKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopItem {
    pub name: String,
    pub display_name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_shortcut: bool,
    pub is_virtual: bool,
    pub size: u64,
    pub modified: Option<DateTime<Local>>,
    pub item_type: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TimeGroup {
    Today,
    Yesterday,
    ThisWeek,
    Earlier,
}

impl TimeGroup {
    pub fn label(self) -> &'static str {
        match self {
            TimeGroup::Today => "今天",
            TimeGroup::Yesterday => "昨天",
            TimeGroup::ThisWeek => "最近一周",
            TimeGroup::Earlier => "一周前",
        }
    }

    pub fn from_timestamp(ts: Option<DateTime<Local>>, now: DateTime<Local>) -> Self {
        let Some(t) = ts else {
            return TimeGroup::Earlier;
        };
        let today = now.date_naive();
        let d = t.date_naive();
        if d == today {
            TimeGroup::Today
        } else if d == today - Duration::days(1) {
            TimeGroup::Yesterday
        } else if d >= today - Duration::days(7) {
            TimeGroup::ThisWeek
        } else {
            TimeGroup::Earlier
        }
    }
}

/// Checks whether `item` matches a single `CategoryRule`.
pub fn matches_rule(item: &DesktopItem, rule: &CategoryRule) -> bool {
    if !rule.enabled {
        return false;
    }
    if !wildcard_match_ci(&rule.keywords, &item.name) {
        return false;
    }

    let exts_spec = rule.exts.trim();
    if exts_spec.is_empty() || exts_spec == "*" {
        return true;
    }

    for token in exts_spec
        .split(';')
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        if token == "\\" {
            if item.is_dir {
                return true;
            }
            continue;
        }
        if token == "*" {
            return true;
        }
        if item.is_dir {
            continue;
        }
        let item_ext = item
            .path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{}", e.to_ascii_lowercase()));
        let expected = if token.starts_with('.') {
            token.to_ascii_lowercase()
        } else {
            format!(".{}", token.to_ascii_lowercase())
        };
        if item_ext.as_deref() == Some(expected.as_str()) {
            return true;
        }
    }
    false
}

/// Returns the matching rule tag for a desktop item according to ordered rules.
pub fn classify_item<'a>(
    item: &DesktopItem,
    rules: &'a [CategoryRule],
    organize_hidden: bool,
) -> Option<&'a CategoryRule> {
    classify_item_with_options(item, rules, organize_hidden, false)
}

/// Returns the matching rule tag with optional folder-shortcut-as-folder treatment.
pub fn classify_item_with_options<'a>(
    item: &DesktopItem,
    rules: &'a [CategoryRule],
    organize_hidden: bool,
    treat_folder_link_as_folder: bool,
) -> Option<&'a CategoryRule> {
    if item.is_hidden && !organize_hidden {
        return None;
    }
    if treat_folder_link_as_folder
        && !item.is_dir
        && item.is_shortcut
        && crate::desktop::shell::resolve_lnk_is_dir(&item.path)
    {
        let mut as_dir = item.clone();
        as_dir.is_dir = true;
        as_dir.is_shortcut = false;
        return rules.iter().find(|rule| matches_rule(&as_dir, rule));
    }
    rules.iter().find(|rule| matches_rule(item, rule))
}

/// Case-insensitive glob matcher supporting `*` and `?`.
pub fn wildcard_match_ci(pattern: &str, text: &str) -> bool {
    let pat = pattern.trim();
    if pat.is_empty() || pat == "*" {
        return true;
    }
    // Support semicolon-separated keyword patterns as well
    if pat.contains(';') {
        return pat
            .split(';')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .any(|p| glob_single_ci(p, text));
    }
    glob_single_ci(pat, text)
}

fn glob_single_ci(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().flat_map(|c| c.to_lowercase()).collect();
    let t: Vec<char> = text.chars().flat_map(|c| c.to_lowercase()).collect();

    // If pattern has no wildcards, perform substring match (user-friendly keyword search)
    if !p.contains(&'*') && !p.contains(&'?') {
        if p.is_empty() {
            return true;
        }
        return t.windows(p.len()).any(|w| w == p.as_slice());
    }

    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut star_ti) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Windows Explorer-like natural string comparison (numbers compared numerically).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();

    while let (Some(&ca), Some(&cb)) = (ia.peek(), ib.peek()) {
        if ca.is_ascii_digit() && cb.is_ascii_digit() {
            let mut na = String::new();
            while let Some(&c) = ia.peek() {
                if c.is_ascii_digit() {
                    na.push(c);
                    ia.next();
                } else {
                    break;
                }
            }
            let mut nb = String::new();
            while let Some(&c) = ib.peek() {
                if c.is_ascii_digit() {
                    nb.push(c);
                    ib.next();
                } else {
                    break;
                }
            }
            let va: u128 = na.parse().unwrap_or(0);
            let vb: u128 = nb.parse().unwrap_or(0);
            match va.cmp(&vb) {
                Ordering::Equal => match na.len().cmp(&nb.len()) {
                    Ordering::Equal => continue,
                    other => return other,
                },
                other => return other,
            }
        } else {
            ia.next();
            ib.next();
            let la: Vec<char> = ca.to_lowercase().collect();
            let lb: Vec<char> = cb.to_lowercase().collect();
            match la.cmp(&lb) {
                Ordering::Equal => continue,
                other => return other,
            }
        }
    }
    ia.peek().is_some().cmp(&ib.peek().is_some())
}

pub fn sort_items(items: &mut [DesktopItem], kind: SortKind, asc: bool) {
    let empty = HashMap::new();
    sort_items_with_counts(items, kind, asc, &empty);
}

pub fn sort_items_with_counts(
    items: &mut [DesktopItem],
    kind: SortKind,
    asc: bool,
    open_counts: &HashMap<String, u32>,
) {
    items.sort_by(|a, b| {
        // Keep ".." (return to parent) always first
        if a.name == ".." {
            return Ordering::Less;
        }
        if b.name == ".." {
            return Ordering::Greater;
        }
        // Folders before files for Name/Type
        let ord = match kind {
            SortKind::Name => b
                .is_dir
                .cmp(&a.is_dir)
                .then_with(|| natural_cmp(&a.display_name, &b.display_name)),
            SortKind::Size => b
                .is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.size.cmp(&b.size))
                .then_with(|| natural_cmp(&a.display_name, &b.display_name)),
            SortKind::ItemType => b
                .is_dir
                .cmp(&a.is_dir)
                .then_with(|| natural_cmp(&a.item_type, &b.item_type))
                .then_with(|| natural_cmp(&a.display_name, &b.display_name)),
            SortKind::ModifiedTime => a
                .modified
                .cmp(&b.modified)
                .then_with(|| natural_cmp(&a.display_name, &b.display_name)),
            SortKind::OpenCount => {
                let ca = open_counts
                    .get(&a.name.to_ascii_lowercase())
                    .copied()
                    .unwrap_or(0);
                let cb = open_counts
                    .get(&b.name.to_ascii_lowercase())
                    .copied()
                    .unwrap_or(0);
                ca.cmp(&cb)
                    .then_with(|| natural_cmp(&a.display_name, &b.display_name))
            }
        };
        if asc {
            ord
        } else {
            ord.reverse()
        }
    });
}

pub fn is_same_year_day(a: DateTime<Local>, b: DateTime<Local>) -> bool {
    a.year() == b.year() && a.ordinal() == b.ordinal()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_item(name: &str, is_dir: bool, is_hidden: bool) -> DesktopItem {
        DesktopItem {
            name: name.to_string(),
            display_name: name.to_string(),
            path: PathBuf::from(format!("C:\\Desktop\\{name}")),
            is_dir,
            is_hidden,
            is_shortcut: name.to_ascii_lowercase().ends_with(".lnk"),
            is_virtual: false,
            size: 128,
            modified: None,
            item_type: if is_dir { "文件夹" } else { "文件" }.to_string(),
        }
    }

    #[test]
    fn rule_classification_matches_coodesker_order() {
        let rules = CategoryRule::defaults();
        let lnk = fake_item("Chrome.lnk", false, false);
        let dir = fake_item("Projects", true, false);
        let doc = fake_item("Report.PDF", false, false);
        let img = fake_item("logo.png", false, false);
        let zip = fake_item("archive.7z", false, false);
        let exe = fake_item("tool.exe", false, false);
        let hidden = fake_item("desktop.ini", false, true);

        assert_eq!(
            classify_item(&lnk, &rules, false).unwrap().tag,
            "__catg_shortcut_"
        );
        assert_eq!(
            classify_item(&dir, &rules, false).unwrap().tag,
            "__catg_directory_"
        );
        assert_eq!(
            classify_item(&doc, &rules, false).unwrap().tag,
            "__catg_document_"
        );
        assert_eq!(
            classify_item(&img, &rules, false).unwrap().tag,
            "__catg_pic_"
        );
        assert_eq!(
            classify_item(&zip, &rules, false).unwrap().tag,
            "__catg_zip_"
        );
        assert_eq!(
            classify_item(&exe, &rules, false).unwrap().tag,
            "__catg_other_"
        );
        assert!(classify_item(&hidden, &rules, false).is_none());
        assert_eq!(
            classify_item(&hidden, &rules, true).unwrap().tag,
            "__catg_other_"
        );
    }

    #[test]
    fn keyword_matching_and_natural_sort() {
        assert!(wildcard_match_ci("报告", "2026年度报告.docx"));
        assert!(wildcard_match_ci("proj*;temp*", "ProjectA.txt"));
        assert!(!wildcard_match_ci("proj*", "readme.txt"));

        let mut names = ["file10.txt", "file2.txt", "file1.txt", "Alpha.txt"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["Alpha.txt", "file1.txt", "file2.txt", "file10.txt"]);
    }
}
