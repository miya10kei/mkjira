//! 1行の入力欄。Ctrl-bはherdrのプレフィックスなので使わない。

use ratatui::style::Style;
use unicode_segmentation::UnicodeSegmentation;

use super::{
    Key,
    draw::{Canvas, clean, head, width},
};

#[derive(Clone, Debug, Default)]
pub struct Edit {
    text: String,
    /// カーソルの位置（バイト）
    position: usize,
}

impl Edit {
    pub fn new(text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            position: text.len(),
            text,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// 前後の空白を除いた値
    pub fn value(&self) -> &str {
        self.text.trim()
    }

    /// カーソルより前
    pub fn before(&self) -> &str {
        &self.text[..self.position]
    }

    pub fn insert(&mut self, text: &str) {
        self.text.insert_str(self.position, text);
        self.position += text.len();
    }

    /// カーソルの手前の`length`バイトを消す
    pub fn erase(&mut self, length: usize) {
        self.cut(self.position - length, self.position);
    }

    fn cut(&mut self, from: usize, to: usize) {
        self.text.drain(from..to);
        self.position = from;
    }

    fn previous(&self) -> usize {
        let last = self.before().graphemes(true).next_back();
        self.position - last.map_or(0, str::len)
    }

    fn next(&self) -> usize {
        let next = self.text[self.position..].graphemes(true).next();
        self.position + next.map_or(0, str::len)
    }

    /// 文字が変わったら`true`
    pub fn key(&mut self, key: &Key) -> bool {
        match key {
            Key::Char(character) => self.insert(character.encode_utf8(&mut [0; 4])),
            Key::Paste(text) => self.insert(clean(text).trim()),
            Key::Backspace => self.cut(self.previous(), self.position),
            Key::Delete | Key::Ctrl('d') => self.cut(self.position, self.next()),
            Key::Ctrl('u') => self.cut(0, self.position),
            Key::Ctrl('k') => self.cut(self.position, self.text.len()),
            Key::Ctrl('w') => {
                let word = self.before().trim_end_matches(' ');
                let from = word.rfind(' ').map_or(0, |at| at + 1);
                self.cut(from, self.position);
            }
            Key::Left => {
                self.position = self.previous();
                return false;
            }
            Key::Right | Key::Ctrl('f') => {
                self.position = self.next();
                return false;
            }
            Key::Home | Key::Ctrl('a') => {
                self.position = 0;
                return false;
            }
            Key::End | Key::Ctrl('e') => {
                self.position = self.text.len();
                return false;
            }
            _ => return false,
        }
        true
    }

    /// `max`桁の入力欄を描く。`is_focused`なら、カーソルを置く
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        (x, y): (usize, usize),
        max: usize,
        style: Style,
        is_focused: bool,
    ) {
        let mut before = self.before();
        while width(before) >= max.max(1)
            && let Some(first) = before.graphemes(true).next()
        {
            before = &before[first.len()..];
        }
        let from = self.position - before.len();
        canvas.put(x, y, max, style, head(&clean(&self.text[from..]), max));
        if is_focused {
            canvas.place_cursor(x + width(before), y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_by_grapheme() {
        let mut edit = Edit::new("日本 か\u{3099}");
        edit.key(&Key::Backspace);
        assert_eq!(edit.text(), "日本 ");
        edit.key(&Key::Ctrl('w'));
        edit.key(&Key::Paste("a\nb\n".into()));
        assert_eq!(edit.text(), "a b");
        edit.key(&Key::Left);
        edit.key(&Key::Char('x'));
        assert_eq!((edit.text(), edit.before()), ("a xb", "a x"));
        edit.key(&Key::Ctrl('u'));
        assert_eq!(edit.text(), "b");
    }
}
