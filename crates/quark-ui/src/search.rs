use crate::QUERY_LIMIT;
use std::ops::Range;

#[derive(Default)]
pub(crate) struct SearchEditor {
    text: String,
    anchor: usize,
    caret: usize,
    marked: Option<Range<usize>>,
}

impl SearchEditor {
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.anchor = 0;
        self.caret = 0;
        self.marked = None;
    }

    pub(crate) fn set(&mut self, value: &str) {
        self.clear();
        self.insert(value);
    }

    pub(crate) fn selection(&self) -> Range<usize> {
        self.anchor.min(self.caret)..self.anchor.max(self.caret)
    }

    pub(crate) fn caret(&self) -> usize {
        self.caret
    }

    fn previous(&self, offset: usize) -> usize {
        self.text[..offset]
            .char_indices()
            .next_back()
            .map_or(0, |(index, _)| index)
    }

    fn next(&self, offset: usize) -> usize {
        self.text[offset..]
            .chars()
            .next()
            .map_or(offset, |ch| offset + ch.len_utf8())
    }

    fn move_to(&mut self, offset: usize, extend: bool) {
        self.caret = offset;
        self.marked = None;
        if !extend {
            self.anchor = offset;
        }
    }

    pub(crate) fn left(&mut self, extend: bool) {
        let range = self.selection();
        let offset = if !extend && !range.is_empty() {
            range.start
        } else {
            self.previous(self.caret)
        };
        self.move_to(offset, extend);
    }

    pub(crate) fn right(&mut self, extend: bool) {
        let range = self.selection();
        let offset = if !extend && !range.is_empty() {
            range.end
        } else {
            self.next(self.caret)
        };
        self.move_to(offset, extend);
    }

    pub(crate) fn home(&mut self, extend: bool) {
        self.move_to(0, extend);
    }

    pub(crate) fn end(&mut self, extend: bool) {
        self.move_to(self.text.len(), extend);
    }

    pub(crate) fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
        self.marked = None;
    }

    pub(crate) fn selected_text(&self) -> &str {
        &self.text[self.selection()]
    }

    pub(crate) fn insert(&mut self, value: &str) {
        self.replace(None, value, None, false);
    }

    pub(crate) fn mark(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub(crate) fn unmark(&mut self) {
        self.marked = None;
    }

    pub(crate) fn byte_to_utf16(&self, offset: usize) -> usize {
        let offset = floor_boundary(&self.text, offset);
        self.text[..offset].encode_utf16().count()
    }

    pub(crate) fn range_to_utf16(&self, range: Range<usize>) -> Range<usize> {
        self.byte_to_utf16(range.start)..self.byte_to_utf16(range.end)
    }

    pub(crate) fn range_from_utf16(&self, range: Range<usize>) -> Range<usize> {
        utf16_range(&self.text, range)
    }

    pub(crate) fn place_caret(&mut self, offset: usize, extend: bool) {
        self.move_to(floor_boundary(&self.text, offset), extend);
    }

    /// Platform text events replace an explicit UTF-16 range, the current
    /// composition, or selection, in that order. Composition updates do not
    /// append a second copy of the same pending input.
    pub(crate) fn replace(
        &mut self,
        range_utf16: Option<Range<usize>>,
        value: &str,
        selected_utf16: Option<Range<usize>>,
        mark: bool,
    ) {
        let range = range_utf16
            .map(|range| self.range_from_utf16(range))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection());
        let remaining = QUERY_LIMIT - (self.text.len() - range.len());
        let mut replacement = String::new();
        for ch in value.chars().filter(|ch| !ch.is_control()) {
            if replacement.len() + ch.len_utf8() > remaining {
                break;
            }
            replacement.push(ch);
        }
        let caret = range.start + replacement.len();
        let start = range.start;
        self.text.replace_range(range, &replacement);
        let selected = selected_utf16
            .filter(|_| mark)
            .map(|range| utf16_range(&replacement, range));
        self.anchor = selected.as_ref().map_or(caret, |r| start + r.start);
        self.caret = selected.as_ref().map_or(caret, |r| start + r.end);
        self.marked = (mark && start != caret).then_some(start..caret);
    }

    pub(crate) fn backspace(&mut self) {
        if self.selection().is_empty() {
            self.anchor = self.previous(self.caret);
        }
        self.insert("");
    }

    pub(crate) fn delete(&mut self) {
        if self.selection().is_empty() {
            self.anchor = self.next(self.caret);
        }
        self.insert("");
    }
}

/// Clamp arbitrary offsets to a UTF-8 scalar boundary.
fn floor_boundary(text: &str, offset: usize) -> usize {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn utf16_offset(text: &str, requested: usize, round_up: bool) -> usize {
    let mut units = 0;
    for (byte, ch) in text.char_indices() {
        if requested == units {
            return byte;
        }
        let next = units + ch.len_utf16();
        if requested < next {
            return if round_up { byte + ch.len_utf8() } else { byte };
        }
        units = next;
    }
    text.len()
}

fn utf16_range(text: &str, range: Range<usize>) -> Range<usize> {
    let start = utf16_offset(text, range.start, false);
    let end = if range.end <= range.start {
        start
    } else {
        utf16_offset(text, range.end, true)
    };
    start..end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_navigation_and_deletion_preserve_boundaries() {
        let mut editor = SearchEditor::default();
        editor.insert("aЖ🙂z");
        editor.left(false);
        editor.backspace();
        assert_eq!(editor.text(), "aЖz");
        editor.home(false);
        editor.right(false);
        editor.delete();
        assert_eq!(editor.text(), "az");
        editor.insert("é");
        assert_eq!(editor.text(), "aéz");
        assert_eq!(editor.caret(), "aé".len());
    }

    #[test]
    fn selection_can_reverse_collapse_and_replace() {
        let mut editor = SearchEditor::default();
        editor.set("abc🙂");
        editor.left(true);
        editor.left(true);
        assert_eq!(editor.selected_text(), "c🙂");
        editor.right(false);
        assert_eq!(editor.caret(), editor.text().len());
        editor.home(false);
        editor.right(true);
        assert_eq!(editor.selected_text(), "a");
        editor.insert("Я");
        assert_eq!(editor.text(), "Яbc🙂");
        editor.home(false);
        editor.end(true);
        assert_eq!(editor.selected_text(), "Яbc🙂");
        editor.select_all();
        editor.backspace();
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn replacement_respects_utf8_byte_budget_and_single_line() {
        let mut editor = SearchEditor::default();
        editor.insert(&"🙂".repeat(300));
        assert!(editor.text().len() <= QUERY_LIMIT);
        assert!(editor.text().is_char_boundary(editor.caret()));
        editor.select_all();
        editor.insert("A\nB\rC\tD");
        assert_eq!(editor.text(), "ABCD");
        editor.clear();
        assert_eq!(editor.selection(), 0..0);
    }

    #[test]
    fn utf16_ranges_never_split_surrogate_pairs_or_utf8() {
        let mut editor = SearchEditor::default();
        editor.set("a🙂Ж");
        assert_eq!(editor.range_from_utf16(1..3), 1..5);
        assert_eq!(editor.range_from_utf16(2..2), 1..1);
        assert_eq!(editor.range_from_utf16(2..3), 1..5);
        assert_eq!(editor.range_from_utf16(3..20), 5..7);
        assert_eq!(editor.range_to_utf16(1..5), 1..3);
        editor.place_caret(3, false);
        assert_eq!(editor.caret(), 1);
        assert_eq!(editor.byte_to_utf16(editor.caret()), 1);
    }

    #[test]
    fn marked_composition_replaces_pending_text_then_commits_once() {
        let mut editor = SearchEditor::default();
        editor.set("ab");
        editor.left(false);
        editor.replace(None, "n", Some(1..1), true);
        assert_eq!(editor.text(), "anb");
        assert_eq!(editor.mark(), Some(1..2));
        editor.replace(None, "ni", Some(1..2), true);
        assert_eq!(editor.text(), "anib");
        assert_eq!(editor.selected_text(), "i");
        editor.replace(None, "你", None, false);
        assert_eq!(editor.text(), "a你b");
        assert!(editor.mark().is_none());
        editor.replace(None, "🙂", Some(2..2), true);
        assert_eq!(editor.mark(), Some(4..8));
        editor.unmark();
        assert!(editor.mark().is_none());
        assert_eq!(editor.text(), "a你🙂b");
    }

    #[test]
    fn composition_respects_budget_and_explicit_replacement() {
        let mut editor = SearchEditor::default();
        editor.set("a🙂b");
        editor.replace(Some(1..3), "Ж", Some(1..1), true);
        assert_eq!(editor.text(), "aЖb");
        editor.replace(None, "", None, false);
        assert_eq!(editor.text(), "ab");
        editor.select_all();
        editor.replace(None, &"🙂".repeat(300), Some(600..600), true);
        assert!(editor.text().len() <= QUERY_LIMIT);
        assert_eq!(editor.caret(), editor.text().len());
    }
}
