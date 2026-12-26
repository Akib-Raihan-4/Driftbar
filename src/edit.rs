//! The text in a field: a caret, a selection, whole words and undo.
//!
//! Positions are byte offsets into the text. `stops` are the places the caret
//! can stand, which come from the font: letters that are drawn as one shape
//! (accents, Bengali vowel signs, emoji) have no stop inside them.

#[derive(Default)]
pub struct Edit {
    text: String,
    caret: usize,
    anchor: usize,
    /// How far the text is scrolled to the left, when it is longer than the field.
    pub scroll: f32,
    undo: Vec<(String, usize)>,
    typing: bool,
}

impl std::ops::Deref for Edit {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

impl From<&str> for Edit {
    fn from(s: &str) -> Edit {
        Edit { text: s.to_string(), caret: s.len(), anchor: s.len(), ..Default::default() }
    }
}

impl Edit {
    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The selected range; both ends are the caret when nothing is selected.
    pub fn range(&self) -> (usize, usize) {
        (self.caret.min(self.anchor), self.caret.max(self.anchor))
    }

    pub fn selected(&self) -> Option<&str> {
        let (a, b) = self.range();
        if a < b {
            Some(&self.text[a..b])
        } else {
            None
        }
    }

    fn remember(&mut self) {
        self.undo.push((self.text.clone(), self.caret));
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        self.typing = false;
    }

    fn cut(&mut self, a: usize, b: usize) {
        self.text.replace_range(a..b, "");
        self.caret = a;
        self.anchor = a;
    }

    /// Puts `s` at the caret, in place of the selection.
    pub fn insert(&mut self, s: &str) {
        // A run of typing is undone a word at a time.
        let run = self.typing && self.selected().is_none() && s.chars().count() == 1 && s != " ";
        if !run {
            self.remember();
        }
        let (a, b) = self.range();
        self.text.replace_range(a..b, s);
        self.caret = a + s.len();
        self.anchor = self.caret;
        self.typing = s.chars().count() == 1;
    }

    pub fn clear(&mut self) {
        if !self.text.is_empty() {
            self.remember();
            self.cut(0, self.text.len());
        }
    }

    pub fn undo(&mut self) {
        if let Some((t, c)) = self.undo.pop() {
            self.text = t;
            self.caret = c;
            self.anchor = c;
            self.typing = false;
        }
    }

    /// Removes the selection. False if there is none.
    pub fn delete_selection(&mut self) -> bool {
        let (a, b) = self.range();
        if a == b {
            return false;
        }
        self.remember();
        self.cut(a, b);
        true
    }

    pub fn backspace(&mut self, word: bool) {
        if self.delete_selection() || self.caret == 0 {
            return;
        }
        let a = if word { self.word_left(self.caret) } else { self.text[..self.caret].char_indices().next_back().map(|(i, _)| i).unwrap_or(0) };
        self.remember();
        self.cut(a, self.caret);
    }

    pub fn delete(&mut self, word: bool, stops: &[usize]) {
        if self.delete_selection() || self.caret == self.text.len() {
            return;
        }
        let b = if word { self.word_right(self.caret) } else { self.next(self.caret, stops) };
        self.remember();
        self.cut(self.caret, b);
    }

    fn word_left(&self, from: usize) -> usize {
        let t = self.text[..from].trim_end();
        t.char_indices().rev().find(|(_, c)| c.is_whitespace()).map(|(i, c)| i + c.len_utf8()).unwrap_or(0)
    }

    fn word_right(&self, from: usize) -> usize {
        let rest = &self.text[from..];
        let gap = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let word = rest[gap..].find(|c: char| !c.is_whitespace()).unwrap_or(rest.len() - gap);
        from + gap + word
    }

    fn next(&self, from: usize, stops: &[usize]) -> usize {
        stops.iter().copied().find(|&s| s > from).unwrap_or(self.text.len())
    }

    fn prev(&self, from: usize, stops: &[usize]) -> usize {
        stops.iter().rev().copied().find(|&s| s < from).unwrap_or(0)
    }

    /// Moves the caret; `extend` (Shift) keeps the other end of the selection where it is.
    pub fn go(&mut self, to: usize, extend: bool) {
        self.caret = to.min(self.text.len());
        if !extend {
            self.anchor = self.caret;
        }
        self.typing = false;
    }

    pub fn left(&mut self, word: bool, extend: bool, stops: &[usize]) {
        let (a, b) = self.range();
        let to = if a < b && !extend && !word {
            a // the caret goes to the start of what was selected
        } else if word {
            self.word_left(self.caret)
        } else {
            self.prev(self.caret, stops)
        };
        self.go(to, extend);
    }

    pub fn right(&mut self, word: bool, extend: bool, stops: &[usize]) {
        let (a, b) = self.range();
        let to = if a < b && !extend && !word {
            b
        } else if word {
            self.word_right(self.caret)
        } else {
            self.next(self.caret, stops)
        };
        self.go(to, extend);
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.text.len();
        self.typing = false;
    }

    /// Selects the word at `at`, as a double click does.
    pub fn select_word(&mut self, at: usize) {
        let at = at.min(self.text.len());
        let a = self.text[..at].char_indices().rev().find(|(_, c)| c.is_whitespace()).map(|(i, c)| i + c.len_utf8()).unwrap_or(0);
        let b = self.text[at..].find(char::is_whitespace).map(|i| at + i).unwrap_or(self.text.len());
        self.anchor = a;
        self.caret = b;
        self.typing = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(e: &Edit) -> Vec<usize> {
        e.char_indices().map(|(i, _)| i).chain(std::iter::once(e.len())).collect()
    }

    #[test]
    fn fixing_a_typo() {
        let mut e: Edit = "momentim physics".into();
        let s = stops(&e);
        e.left(true, false, &s); // before "physics"
        assert_eq!(e.caret(), 9);
        e.left(false, false, &s);
        e.left(false, false, &s); // before the last "m"
        e.backspace(false);
        e.insert("u");
        assert_eq!(&*e, "momentum physics");
        assert_eq!(e.caret(), 7);
    }

    #[test]
    fn selecting_and_replacing() {
        let mut e: Edit = "one two three".into();
        e.select_word(5);
        assert_eq!(e.selected(), Some("two"));
        e.insert("2");
        assert_eq!(&*e, "one 2 three");
        e.undo();
        assert_eq!(&*e, "one two three");
        e.select_all();
        e.backspace(false);
        assert!(e.is_empty());
        e.undo();
        let s = stops(&e);
        e.go(4, false);
        e.right(true, true, &s);
        assert_eq!(e.selected(), Some("two "));
        e.left(false, false, &s);
        assert_eq!((e.caret(), e.selected()), (4, None));
        e.delete(true, &s);
        assert_eq!(&*e, "one three");
    }

    #[test]
    fn typing_is_undone_by_word() {
        let mut e = Edit::default();
        for c in "big cat".chars() {
            e.insert(&c.to_string());
        }
        e.undo();
        assert_eq!(&*e, "big");
        e.undo();
        assert_eq!(&*e, "");
        e.undo(); // nothing left; no harm
    }

    #[test]
    fn other_scripts() {
        let mut e: Edit = "é বাংলা 😀".into();
        for _ in 0..12 {
            e.backspace(false); // whole characters, never half of one
        }
        assert!(e.is_empty());
        let mut e: Edit = "ab".into();
        e.go(0, false);
        e.delete(false, &[0, 2]); // drawn as one shape: goes as one
        assert!(e.is_empty());
        e.left(false, false, &[]);
        e.right(true, false, &[]);
        e.select_word(3);
    }
}
