//! Single-line text editing model for the app window's fields (address, pairing code, port and
//! desk mode fields).
//!
//! The model is independent of GDI so it can be unit tested: it stores characters, a caret,
//! an optional selection anchor and per-field input filters. Mouse and keyboard handling in
//! `app_ui` maps window messages to these methods.

/// The editable fields in the app window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldId {
    /// Host address on the Connect page (`192.168.1.20:4252`).
    Address,
    /// Pairing code on the Connect page.
    Code,
    /// TCP port on the Settings page.
    Port,
    /// Address of the sharing PC on the Use input page (`192.168.1.20` or `HOST:4260`).
    DeskAddress,
    /// Pairing code on the Use input page.
    DeskCode,
}

impl FieldId {
    /// All fields, indexed by [`FieldId::index`].
    pub const ALL: [FieldId; 5] = [
        FieldId::Address,
        FieldId::Code,
        FieldId::Port,
        FieldId::DeskAddress,
        FieldId::DeskCode,
    ];

    /// Zero-based index for array storage.
    pub fn index(self) -> usize {
        match self {
            FieldId::Address => 0,
            FieldId::Code => 1,
            FieldId::Port => 2,
            FieldId::DeskAddress => 3,
            FieldId::DeskCode => 4,
        }
    }
}

/// Editable state of one text field.
#[derive(Clone, Debug, Default)]
pub struct TextField {
    chars: Vec<char>,
    caret: usize,
    anchor: Option<usize>,
    /// Horizontal scroll in physical pixels, updated by the UI when the caret moves.
    pub scroll: i32,
}

impl TextField {
    /// Current text.
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// Caret position as a character index.
    pub fn caret(&self) -> usize {
        self.caret
    }

    /// True when the field has no characters.
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Number of characters in the field.
    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// Selection anchor, if any.
    pub fn anchor(&self) -> Option<usize> {
        self.anchor
    }

    /// Replaces the text and places the caret at the end.
    pub fn set_text(&mut self, text: &str) {
        self.chars = text.chars().collect();
        self.caret = self.chars.len();
        self.anchor = None;
        self.scroll = 0;
    }

    /// Replaces the text and leaves the caret at `caret` (clamped).
    #[cfg(test)]
    pub fn set_text_with_caret(&mut self, text: &str, caret: usize) {
        self.chars = text.chars().collect();
        self.caret = caret.min(self.chars.len());
        self.anchor = None;
        self.scroll = 0;
    }

    /// The characters before `index` as a string (for width measurement).
    pub fn prefix(&self, index: usize) -> String {
        self.chars[..index.min(self.chars.len())].iter().collect()
    }

    /// Ordered selection bounds when a non-empty range is selected.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        if anchor == self.caret {
            return None;
        }
        Some((anchor.min(self.caret), anchor.max(self.caret)))
    }

    /// The selected text, if any.
    pub fn selected_text(&self) -> Option<String> {
        let (start, end) = self.selection()?;
        Some(self.chars[start..end].iter().collect())
    }

    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection() else {
            return false;
        };
        self.chars.drain(start..end);
        self.caret = start;
        self.anchor = None;
        true
    }

    /// Selects everything.
    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.chars.len();
    }

    /// Removes and returns the selected text (Ctrl+X).
    pub fn cut(&mut self) -> Option<String> {
        let text = self.selected_text()?;
        self.delete_selection();
        Some(text)
    }

    /// Deletes the selection or the character before the caret (Backspace).
    pub fn backspace(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.caret == 0 {
            return false;
        }
        self.caret -= 1;
        self.chars.remove(self.caret);
        true
    }

    /// Deletes the selection or the character after the caret (Delete).
    pub fn delete_forward(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        if self.caret >= self.chars.len() {
            return false;
        }
        self.chars.remove(self.caret);
        true
    }

    fn begin_move(&mut self, shift: bool) {
        if shift {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
            }
        } else {
            self.anchor = None;
        }
    }

    /// Moves the caret one character left; with `shift` it extends the selection.
    pub fn move_left(&mut self, shift: bool) {
        self.begin_move(shift);
        self.caret = self.caret.saturating_sub(1);
    }

    /// Moves the caret one character right; with `shift` it extends the selection.
    pub fn move_right(&mut self, shift: bool) {
        self.begin_move(shift);
        self.caret = (self.caret + 1).min(self.chars.len());
    }

    /// Moves the caret to the start; with `shift` it extends the selection.
    pub fn home(&mut self, shift: bool) {
        self.begin_move(shift);
        self.caret = 0;
    }

    /// Moves the caret to the end; with `shift` it extends the selection.
    pub fn end(&mut self, shift: bool) {
        self.begin_move(shift);
        self.caret = self.chars.len();
    }

    /// Places the caret at `position` (clamped). With `extend` the existing selection anchor is
    /// kept (Shift+click); otherwise the selection is cleared.
    pub fn set_caret_from_click(&mut self, position: usize, extend: bool) {
        let position = position.min(self.chars.len());
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
            }
        } else {
            self.anchor = Some(position);
        }
        self.caret = position;
    }

    /// Starts a drag selection at `position`: the anchor stays at the press position.
    pub fn begin_drag_selection(&mut self, position: usize, extend: bool) {
        let position = position.min(self.chars.len());
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
            }
        } else {
            self.anchor = Some(position);
        }
        self.caret = position;
    }

    /// Updates the caret while dragging; the anchor is kept.
    pub fn drag_to(&mut self, position: usize) {
        self.caret = position.min(self.chars.len());
    }

    /// Clears an empty selection after a click or drag.
    pub fn collapse_selection(&mut self) {
        if self.anchor == Some(self.caret) {
            self.anchor = None;
        }
    }

    /// Inserts typed or pasted text at the caret, replacing any selection, and applies the
    /// field's filter. A complete pasted pairing code is shown in its grouped form.
    pub fn insert_text(&mut self, field: FieldId, raw: &str) {
        match field {
            FieldId::Address | FieldId::DeskAddress => {
                self.delete_selection();
                for ch in raw.chars().filter(|ch| ch.is_ascii_graphic()) {
                    if self.chars.len() < 64 {
                        self.chars.insert(self.caret, ch);
                        self.caret += 1;
                    }
                }
                self.anchor = None;
            }
            FieldId::Port => {
                self.delete_selection();
                for ch in raw.chars().filter(|ch| ch.is_ascii_digit()) {
                    if self.chars.len() < 5 {
                        self.chars.insert(self.caret, ch);
                        self.caret += 1;
                    }
                }
                self.anchor = None;
            }
            FieldId::Code | FieldId::DeskCode => {
                let letters: Vec<char> = raw
                    .chars()
                    .filter(|ch| ch.is_ascii_alphanumeric())
                    .map(|ch| ch.to_ascii_uppercase())
                    .collect();
                if raw.chars().count() > 1
                    && (letters.len() == 16 || letters.len() == 24)
                    && letters
                        .iter()
                        .all(|ch| ch.is_ascii_uppercase() || ('2'..='7').contains(ch))
                {
                    let grouped: String = letters
                        .chunks(4)
                        .map(|chunk| chunk.iter().collect::<String>())
                        .collect::<Vec<_>>()
                        .join("-");
                    self.chars = grouped.chars().collect();
                    self.caret = self.chars.len();
                    self.anchor = None;
                    self.scroll = 0;
                    return;
                }
                self.delete_selection();
                // 29 characters is the older form with dashes; a new pasted code is also
                // grouped in its 19-character form above. Typing a new 16-character code
                // stays below the limit.
                for ch in raw
                    .chars()
                    .map(|ch| ch.to_ascii_uppercase())
                    .filter(|ch| ch.is_ascii_uppercase() || ('2'..='7').contains(ch) || *ch == '-')
                {
                    if self.chars.len() < 29 {
                        self.chars.insert(self.caret, ch);
                        self.caret += 1;
                    }
                }
                self.anchor = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_and_editing_move_the_caret() {
        let mut field = TextField::default();
        field.insert_text(FieldId::Address, "192.168.1.20:4252");
        assert_eq!(field.text(), "192.168.1.20:4252");
        assert_eq!(field.caret(), 17);
        field.move_left(false);
        field.backspace();
        assert_eq!(field.text(), "192.168.1.20:422");
        field.end(false);
        field.insert_text(FieldId::Address, "9");
        assert_eq!(field.text(), "192.168.1.20:4229");
        field.home(false);
        field.delete_forward();
        assert_eq!(field.text(), "92.168.1.20:4229");
    }

    #[test]
    fn address_filter_rejects_spaces_and_control_characters() {
        let mut field = TextField::default();
        field.insert_text(FieldId::Address, " host name\t:4252\n");
        assert_eq!(field.text(), "hostname:4252");
    }

    #[test]
    fn port_accepts_only_five_digits() {
        let mut field = TextField::default();
        field.insert_text(FieldId::Port, "a4-2x52-12345");
        assert_eq!(field.text(), "42521");
        field.select_all();
        field.insert_text(FieldId::Port, "4300");
        assert_eq!(field.text(), "4300");
    }

    #[test]
    fn code_filter_uppercases_and_keeps_only_pairing_characters() {
        let mut field = TextField::default();
        field.insert_text(FieldId::Code, "ab-cd-ef");
        assert_eq!(field.text(), "AB-CD-EF");
        // 0, 1, 8 and 9 are not in the pairing alphabet (A-Z and 2-7).
        field.insert_text(FieldId::Code, "0189");
        assert_eq!(field.text(), "AB-CD-EF");
        field.insert_text(FieldId::Code, "ghij");
        assert_eq!(field.text(), "AB-CD-EFGHIJ");
    }

    #[test]
    fn pasting_a_complete_code_formats_it_in_groups() {
        let mut field = TextField::default();
        field.insert_text(FieldId::Code, "abcd efgh ijkl mnop");
        assert_eq!(field.text(), "ABCD-EFGH-IJKL-MNOP");
        assert_eq!(field.caret(), 19);
        // Older 24-character codes from hosts that already saved one are grouped too.
        let mut legacy = TextField::default();
        legacy.insert_text(FieldId::Code, "abcd efgh ijkl mnop qrst uvwx");
        assert_eq!(legacy.text(), "ABCD-EFGH-IJKL-MNOP-QRST-UVWX");
        assert_eq!(legacy.caret(), 29);
        // A code with an invalid character is filtered instead of formatted.
        let mut bad = TextField::default();
        bad.insert_text(FieldId::Code, "ABCDEFGHIJKLMNOPQRSTUVW0");
        assert_eq!(bad.text(), "ABCDEFGHIJKLMNOPQRSTUVW");
        let mut bad_new = TextField::default();
        bad_new.insert_text(FieldId::Code, "ABCDEFGHIJKLMNOP0");
        assert_eq!(bad_new.text(), "ABCDEFGHIJKLMNOP");
    }

    #[test]
    fn selection_cut_copy_and_replacement() {
        let mut field = TextField::default();
        field.set_text("ABCD-EFGH");
        field.set_text_with_caret("ABCD-EFGH", 4);
        field.move_left(true);
        field.move_left(true);
        field.move_left(true);
        field.move_left(true);
        assert_eq!(field.selection(), Some((0, 4)));
        assert_eq!(field.selected_text().as_deref(), Some("ABCD"));
        field.insert_text(FieldId::Code, "WXYZ");
        assert_eq!(field.text(), "WXYZ-EFGH");
        field.select_all();
        assert_eq!(field.cut().as_deref(), Some("WXYZ-EFGH"));
        assert_eq!(field.text(), "");
        assert_eq!(field.caret(), 0);
    }

    #[test]
    fn click_and_drag_selection_keep_anchor_and_collapse() {
        let mut field = TextField::default();
        field.set_text("ABCD-EFGH");
        field.begin_drag_selection(2, false);
        field.drag_to(6);
        assert_eq!(field.selection(), Some((2, 6)));
        field.drag_to(2);
        field.collapse_selection();
        assert_eq!(field.selection(), None);
        field.set_caret_from_click(5, false);
        assert_eq!(field.selection(), None);
        field.set_caret_from_click(8, true);
        assert_eq!(field.selection(), Some((5, 8)));
    }
}
