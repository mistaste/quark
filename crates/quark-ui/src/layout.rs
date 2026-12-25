/// Preview layout uses logical pixels; the platform handles physical scaling.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum PreviewPreference {
    #[default]
    Auto,
    Shown,
    #[cfg(test)]
    Hidden,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PreviewPlacement {
    Hidden,
    Side { width: f32 },
    Below { height: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BrowserLayout {
    pub(crate) preview: PreviewPlacement,
    pub(crate) list_width: f32,
}

impl BrowserLayout {
    pub(crate) fn new(width: f32, height: f32, preference: PreviewPreference) -> Self {
        let preview = match (preference, width >= 900.) {
            #[cfg(test)]
            (PreviewPreference::Hidden, _) => PreviewPlacement::Hidden,
            (PreviewPreference::Auto, false) => PreviewPlacement::Hidden,
            (_, true) => PreviewPlacement::Side {
                width: (width * 0.32).clamp(320., 460.),
            },
            (PreviewPreference::Shown, false) => PreviewPlacement::Below {
                height: (height * 0.32).clamp(140., 240.),
            },
        };
        let list_width = match preview {
            PreviewPlacement::Side {
                width: preview_width,
            } => width - preview_width,
            _ => width,
        };
        Self {
            preview,
            list_width,
        }
    }

    #[cfg(test)]
    pub(crate) fn toggle(self) -> PreviewPreference {
        if self.preview == PreviewPlacement::Hidden {
            PreviewPreference::Shown
        } else {
            PreviewPreference::Hidden
        }
    }

    #[cfg(test)]
    pub(crate) fn show_method_column(self) -> bool {
        self.list_width >= 650.
    }
}

/// Keep text hard-wrapped at a predictable, bounded column count. Hex rows
/// are naturally shorter than this and are never split at the old 52 columns.
/// Horizontal scrolling preserves the entire row, including wide Unicode.
pub(crate) fn preview_lines(text: &str) -> Vec<String> {
    const MAX_COLUMNS: usize = 96;
    let mut lines = Vec::new();
    for line in text.split('\n') {
        let mut chars = line.chars().peekable();
        if chars.peek().is_none() {
            lines.push(String::new());
            continue;
        }
        while chars.peek().is_some() {
            lines.push(chars.by_ref().take(MAX_COLUMNS).collect());
        }
    }
    lines
}

pub(crate) fn preview_width(lines: &[String], panel_width: f32) -> f32 {
    // A conservative 14 logical pixels per scalar (font size 12) accommodates
    // wide characters and the fixed-width hex columns.
    let max_width = lines
        .iter()
        .map(|line| {
            line.chars()
                .map(|ch| if ch.is_ascii() { 8 } else { 14 })
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0);
    panel_width.max(max_width as f32 + 24.)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BrowserNavigation {
    Move(usize),
    PreviousPage,
    NextPage,
}

/// Keyboard page changes use the same page requests as footer buttons. Home
/// and End only move the cursor within the current page without selecting.
pub(crate) fn browser_navigation(
    key: &str,
    cursor: usize,
    rows: usize,
) -> Option<BrowserNavigation> {
    if rows == 0 {
        return None;
    }
    let cursor = cursor.min(rows - 1);
    Some(match key {
        "up" => BrowserNavigation::Move(cursor.saturating_sub(1)),
        "down" => BrowserNavigation::Move(cursor.saturating_add(1).min(rows - 1)),
        "home" => BrowserNavigation::Move(0),
        "end" => BrowserNavigation::Move(rows - 1),
        "pageup" => BrowserNavigation::PreviousPage,
        "pagedown" => BrowserNavigation::NextPage,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_widths_prioritize_list_and_offer_preview() {
        let narrow = BrowserLayout::new(720., 500., PreviewPreference::Auto);
        assert_eq!(narrow.preview, PreviewPlacement::Hidden);
        assert_eq!(narrow.list_width, 720.);
        assert_eq!(narrow.toggle(), PreviewPreference::Shown);
        let shown = BrowserLayout::new(720., 500., narrow.toggle());
        assert!(matches!(shown.preview, PreviewPlacement::Below { height } if height == 160.));
        assert_eq!(shown.list_width, 720.);
        assert_eq!(shown.toggle(), PreviewPreference::Hidden);
        for width in [1080., 1440.] {
            let layout = BrowserLayout::new(width, 720., PreviewPreference::Auto);
            assert!(
                matches!(layout.preview, PreviewPlacement::Side { width } if (320. ..=460.).contains(&width))
            );
            assert!(layout.list_width >= 650.);
            assert!(layout.show_method_column());
        }
        assert!(!BrowserLayout::new(900., 700., PreviewPreference::Auto).show_method_column());
        assert_eq!(
            BrowserLayout::new(1440., 900., PreviewPreference::Hidden).list_width,
            1440.
        );
    }

    #[test]
    fn text_and_hex_wrapping_preserve_complete_rows_and_unicode() {
        let hex = "00000000  00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f  |................|";
        assert_eq!(preview_lines(hex), vec![hex]);
        let unicode = "🙂Ж".repeat(100);
        let wrapped = preview_lines(&unicode);
        assert!(wrapped.iter().all(|line| line.chars().count() <= 96));
        assert_eq!(wrapped.concat(), unicode);
        assert_eq!(preview_lines("a\n\nb\n"), vec!["a", "", "b", ""]);
        assert!(preview_width(&wrapped, 320.) > 320.);
        assert_eq!(preview_width(&[], 460.), 460.);
    }

    #[test]
    fn browser_navigation_moves_without_changing_page_or_selection() {
        assert_eq!(
            browser_navigation("home", 25, 32),
            Some(BrowserNavigation::Move(0))
        );
        assert_eq!(
            browser_navigation("end", 1, 32),
            Some(BrowserNavigation::Move(31))
        );
        assert_eq!(
            browser_navigation("down", 31, 32),
            Some(BrowserNavigation::Move(31))
        );
        assert_eq!(
            browser_navigation("up", 0, 32),
            Some(BrowserNavigation::Move(0))
        );
        assert_eq!(
            browser_navigation("pageup", 2, 32),
            Some(BrowserNavigation::PreviousPage)
        );
        assert_eq!(
            browser_navigation("pagedown", 2, 32),
            Some(BrowserNavigation::NextPage)
        );
        assert_eq!(browser_navigation("end", 0, 0), None);
    }
}
