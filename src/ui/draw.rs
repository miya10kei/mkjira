//! 色、文字幅、行単位の描画。

use ratatui::{
    buffer::Buffer,
    style::{Color, Modifier, Style},
};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::{
    adf::{self, LineKind},
    config::Border,
    jira::{IssueType, Priority, Status, User},
};

pub const BASE: Color = Color::Rgb(0x1b, 0x1e, 0x2b);
pub const PANEL: Color = Color::Rgb(0x23, 0x27, 0x38);
pub const BAR: Color = Color::Rgb(0x2b, 0x30, 0x45);
pub const SELECT: Color = Color::Rgb(0x36, 0x40, 0x64);
/// 枠線
pub const EDGE: Color = Color::Rgb(0x6b, 0x73, 0x94);
/// 親子のまとまりの間の線。枠線より目立たせない
pub const RULE: Color = Color::Rgb(0x3a, 0x41, 0x58);
pub const TEXT: Color = Color::Rgb(0xdd, 0xe1, 0xee);
pub const SOFT: Color = Color::Rgb(0xc3, 0xc8, 0xd8);
pub const DIM: Color = Color::Rgb(0x9a, 0xa1, 0xba);
pub const BLUE: Color = Color::Rgb(0x8f, 0xb8, 0xff);
pub const GREEN: Color = Color::Rgb(0x7f, 0xd1, 0xa8);
pub const ORANGE: Color = Color::Rgb(0xff, 0xb3, 0x66);

pub fn on(bg: Color) -> Style {
    Style::new().bg(bg).fg(TEXT)
}

pub fn bold(style: Style) -> Style {
    style.add_modifier(Modifier::BOLD)
}

/// 青い太字。キー名や選択の印に使う
pub fn accent(bg: Color) -> Style {
    bold(on(bg).fg(BLUE))
}

pub fn width(text: &str) -> usize {
    text.width()
}

/// Jiraの文字列が端末を操作できないよう、制御文字を取り除く
pub fn clean(text: &str) -> String {
    text.chars()
        .filter_map(|c| match c {
            '\t' | '\n' => Some(' '),
            _ => (!c.is_control()).then_some(c),
        })
        .collect()
}

/// `max`桁に収める。切った場合は末尾を`~`にする
pub fn fit(text: &str, max: usize) -> String {
    let text = clean(text);
    if max == 0 {
        return String::new();
    }
    if width(&text) <= max {
        return text;
    }
    format!("{}~", head(&text, max - 1))
}

/// 先頭から`max`桁まで
pub fn head(text: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, grapheme) in text.grapheme_indices(true) {
        used += width(grapheme);
        if used > max {
            return &text[..i];
        }
    }
    text
}

pub fn pad(text: &str, columns: usize) -> String {
    let text = fit(text, columns);
    let blank = " ".repeat(columns.saturating_sub(width(&text)));
    text + &blank
}

pub fn pad_left(text: &str, columns: usize) -> String {
    let text = fit(text, columns);
    " ".repeat(columns.saturating_sub(width(&text))) + &text
}

/// Unicodeの改行規則に従って折り返す。句読点は行頭に来ない
pub fn wrap(text: &str, max: usize) -> Vec<String> {
    let text = clean(text);
    if max < 2 || width(&text) <= max {
        return vec![text];
    }
    let mut out = Vec::new();
    let mut line = String::new();
    let mut from = 0;
    for (to, _) in unicode_linebreak::linebreaks(&text) {
        let part = &text[from..to];
        from = to;
        if !line.is_empty() && width(&line) + width(part.trim_end_matches(' ')) > max {
            out.push(line.trim_end_matches(' ').to_owned());
            line.clear();
        }
        line += part;
        // URLのような、1行に収まらない単語
        while width(line.trim_end_matches(' ')) > max {
            let first = head(&line, max).to_owned();
            if first.is_empty() {
                break;
            }
            line.drain(..first.len());
            out.push(first);
        }
    }
    out.push(line.trim_end_matches(' ').to_owned());
    out
}

#[derive(Clone, Debug)]
pub struct Seg {
    pub style: Style,
    pub text: String,
}

pub fn seg(style: Style, text: impl Into<String>) -> Seg {
    Seg {
        style,
        text: text.into(),
    }
}

/// 1行。`right`は右端にそろえる
#[derive(Clone, Debug)]
pub struct Line {
    pub bg: Color,
    pub left: Vec<Seg>,
    pub right: Vec<Seg>,
    is_section: bool,
}

impl Line {
    pub fn new(bg: Color, left: Vec<Seg>) -> Self {
        Self {
            bg,
            left,
            right: Vec::new(),
            is_section: false,
        }
    }

    /// まとまりの見出し。枠があれば、枠につながる横線で区切る
    pub fn section(style: Style, title: impl Into<String>) -> Self {
        let mut line = Self::text(bold(style), title);
        line.is_section = true;
        line
    }

    pub fn blank(bg: Color) -> Self {
        Self::new(bg, Vec::new())
    }

    pub fn text(style: Style, text: impl Into<String>) -> Self {
        Self::new(style.bg.unwrap_or(BASE), vec![seg(style, text)])
    }

    pub fn right(mut self, right: Vec<Seg>) -> Self {
        self.right = right;
        self
    }
}

/// 折り返した文章
pub fn paragraph(style: Style, text: &str, max: usize) -> Vec<Line> {
    let lines = wrap(text, max).into_iter();
    lines.map(|text| Line::text(style, text)).collect()
}

pub struct Canvas<'a> {
    pub buffer: &'a mut Buffer,
    pub cursor: Option<(u16, u16)>,
    pub border: Border,
    /// 描く範囲の左右に空ける桁数。枠の中では1
    inset: usize,
}

impl<'a> Canvas<'a> {
    pub fn new(buffer: &'a mut Buffer) -> Self {
        Self {
            buffer,
            cursor: None,
            border: Border::None,
            inset: 0,
        }
    }

    pub fn width(&self) -> usize {
        usize::from(self.buffer.area.width) - self.inset * 2
    }

    /// 枠の上下の線に使う行数。画面が小さければ、枠を付けない
    pub fn frame_rows(&self) -> usize {
        let is_small = self.buffer.area.width < 30 || self.height() < 20;
        if self.border == Border::None || is_small {
            0
        } else {
            2
        }
    }

    /// `top`から`bottom`の手前までを枠で囲み、`draw`に中の範囲を渡す
    pub fn frame(
        &mut self,
        (top, bottom): (usize, usize),
        bg: Color,
        draw: impl FnOnce(&mut Self, usize, usize),
    ) {
        if self.frame_rows() == 0 || bottom - top < 3 {
            return draw(self, top, bottom);
        }
        let [across, down, corners @ ..] = match self.border {
            Border::Ascii => ["-", "|", "+", "+", "+", "+"],
            _ => ["─", "│", "┌", "┐", "└", "┘"],
        };
        let (right, style) = (self.width() - 1, on(bg).fg(EDGE));
        for (y, left, end) in [
            (top, corners[0], corners[1]),
            (bottom - 1, corners[2], corners[3]),
        ] {
            let text = format!("{left}{}{end}", across.repeat(right - 1));
            self.line(y, &Line::blank(bg));
            self.put(0, y, right + 1, style, &text);
        }
        for y in top + 1..bottom - 1 {
            self.put(0, y, 1, style, down);
            self.put(right, y, 1, style, down);
        }
        self.inset = 1;
        draw(self, top + 1, bottom - 1);
        self.inset = 0;
    }

    pub fn height(&self) -> usize {
        self.buffer.area.height.into()
    }

    /// 書いた桁数を返す
    pub fn put(&mut self, x: usize, y: usize, max: usize, style: Style, text: &str) -> usize {
        let max = max.min(self.width().saturating_sub(x));
        if y >= self.height() || max == 0 {
            return 0;
        }
        let text = fit(text, max);
        let (end, _) = self
            .buffer
            .set_stringn((x + self.inset) as u16, y as u16, text, max, style);
        usize::from(end) - self.inset - x
    }

    /// 両端を1桁ずつ空けた横線
    pub fn rule(&mut self, y: usize) {
        let across = if self.border == Border::Ascii {
            "-"
        } else {
            "─"
        };
        let w = self.width().saturating_sub(2);
        self.put(1, y, w, on(BASE).fg(RULE), &across.repeat(w));
    }

    fn section(&mut self, y: usize, line: &Line) {
        let mut line = line.clone();
        line.is_section = false;
        if self.border == Border::None {
            line.bg = BAR;
            for part in line.left.iter_mut().chain(&mut line.right) {
                part.style = part.style.bg(BAR);
            }
            return self.line(y, &line);
        }
        let [left, across, right] = match self.border {
            Border::Ascii => ["+", "-", "+"],
            _ => ["├", "─", "┤"],
        };
        let (w, style) = (self.width(), on(line.bg).fg(EDGE));
        for parts in [&mut line.left, &mut line.right] {
            if !parts.is_empty() {
                parts.insert(0, seg(style, " "));
                parts.push(seg(style, " "));
            }
        }
        self.line(y, &line);
        // 文字のないところを、線で埋める
        let used: usize = line.left.iter().map(|s| width(&clean(&s.text))).sum();
        let right_used: usize = line.right.iter().map(|s| width(&clean(&s.text))).sum();
        let has_right = right_used > 0 && right_used + 2 < w;
        let end = w - 1 - if has_right { right_used } else { 0 };
        self.put(0, y, 1, style, across);
        self.put(w - 1, y, 1, style, across);
        let from = (1 + used).min(end);
        self.put(from, y, end - from, style, &across.repeat(end - from));
        if self.inset > 0 {
            let y = y as u16;
            self.buffer.set_string(0, y, left, style);
            self.buffer.set_string((w + 1) as u16, y, right, style);
        }
    }

    pub fn line(&mut self, y: usize, line: &Line) {
        let w = self.width();
        if y >= self.height() {
            return;
        }
        if line.is_section {
            return self.section(y, line);
        }
        for x in 0..w {
            let cell = &mut self.buffer[((x + self.inset) as u16, y as u16)];
            cell.reset();
            cell.set_style(on(line.bg));
        }
        let right: usize = line.right.iter().map(|s| width(&clean(&s.text))).sum();
        let mut edge = w - 1;
        if right > 0 && right + 2 < w {
            let mut x = w - 1 - right;
            edge = x - 1;
            for part in &line.right {
                x += self.put(x, y, w - x, part.style, &part.text);
            }
        }
        let mut x = 1;
        for part in &line.left {
            if x >= edge {
                break;
            }
            x += self.put(x, y, edge - x, part.style, &part.text);
        }
    }

    /// `top`から`bottom`の手前までを埋める。余った行は背景色だけにする
    pub fn lines(&mut self, top: usize, bottom: usize, lines: &[Line], bg: Color) {
        for y in top..bottom {
            match lines.get(y - top) {
                Some(line) => self.line(y, line),
                None => self.line(y, &Line::blank(bg)),
            }
        }
    }

    pub fn place_cursor(&mut self, x: usize, y: usize) {
        let x = x.min(self.width().saturating_sub(1)) + self.inset;
        self.cursor = Some((x as u16, y as u16));
    }

    /// キー操作の案内。最後の項目（ヘルプ）は、必ず表示する
    pub fn hints(&mut self, y: usize, rows: usize, hints: &[&str]) {
        let w = self.width();
        let last = hints.len() - 1;
        let show = |line: &mut Line, hint: &str| {
            if !line.left.is_empty() {
                line.left.push(seg(on(BAR), "  "));
            }
            let (key, action) = hint.split_once(' ').unwrap_or((hint, ""));
            line.left.push(seg(accent(BAR), key));
            line.left.push(seg(on(BAR), format!(" {action}")));
        };
        let mut i = 0;
        for row in 0..rows {
            let mut line = Line::blank(BAR);
            let mut x = 1;
            let is_last_row = row + 1 == rows;
            while i <= last {
                let n = width(hints[i]) + 2;
                let reserved = if is_last_row && i < last {
                    width(hints[last])
                } else {
                    0
                };
                if x + n + reserved > w {
                    if is_last_row {
                        show(&mut line, hints[last]);
                        i = last + 1;
                    }
                    break;
                }
                show(&mut line, hints[i]);
                x += n;
                i += 1;
            }
            self.line(y + row, &line);
        }
    }
}

/// 本文やコメント
pub fn doc_lines(doc: &Value, max: usize, bg: Color) -> Vec<Line> {
    let mut out = Vec::new();
    for line in adf::render(doc) {
        let style = match line.kind {
            LineKind::Text => on(bg),
            LineKind::Heading => bold(on(bg)),
            LineKind::Code => on(BAR).fg(SOFT),
            LineKind::Quote => on(bg).fg(DIM),
        };
        let indent = width(&line.prefix);
        let mut prefix = line.prefix;
        for text in wrap(&line.text, max.saturating_sub(indent).max(4)) {
            let mark = std::mem::replace(&mut prefix, " ".repeat(indent));
            out.push(Line::new(
                bg,
                vec![seg(on(bg).fg(DIM), mark), seg(style, text)],
            ));
        }
    }
    out
}

pub fn status_color(status: &Status) -> Color {
    match status.category.key.as_str() {
        "done" => GREEN,
        "indeterminate" => BLUE,
        _ => SOFT,
    }
}

/// 優先度の印。普通の優先度では空になる
pub fn priority_seg(priority: Option<&Priority>, bg: Color) -> Seg {
    let mark = match priority.map_or("", |p| &p.name) {
        "Highest" | "最高" | "Critical" | "Blocker" => "!!",
        "High" | "高" => "!",
        "Low" | "Lowest" | "低" | "最低" => "-",
        _ => "",
    };
    let color = if mark == "-" { DIM } else { ORANGE };
    seg(bold(on(bg).fg(color)), mark)
}

/// 作業タイプの名前の先頭4桁。独自のタイプもあるので、記号ではなく名前で示す
pub fn kind_seg(kind: &IssueType, bg: Color) -> Seg {
    let name = kind.name.to_lowercase();
    let color = if kind.hierarchy_level > 0 {
        BLUE
    } else if kind.subtask {
        DIM
    } else if name.contains("バグ") || name.contains("bug") {
        ORANGE
    } else {
        GREEN
    };
    seg(on(bg).fg(color), head(&clean(&kind.name), 4))
}

/// `佐藤 健`を`佐藤`にする
pub fn short_name(user: Option<&User>) -> &str {
    let Some(user) = user else { return "--" };
    let name = user.display_name.as_str();
    match name.split_once([' ', '　']) {
        Some((first, _)) if !first.is_empty() => first,
        _ => name,
    }
}

/// `current`が見えるように、先頭の行を決める
pub fn scroll(top: usize, current: usize, count: usize, height: usize) -> usize {
    let top = top.min(current).max((current + 1).saturating_sub(height));
    top.min(count.saturating_sub(height))
}

/// 24ビット色に対応していない端末のために、256色の近い色へ置き換える
pub fn reduce_colors(buffer: &mut Buffer) {
    for cell in &mut buffer.content {
        cell.fg = nearest(cell.fg);
        cell.bg = nearest(cell.bg);
    }
}

fn nearest(color: Color) -> Color {
    let Color::Rgb(r, g, b) = color else {
        return color;
    };
    const LEVELS: [i32; 6] = [0, 95, 135, 175, 215, 255];
    let target = [r, g, b].map(i32::from);
    let distance =
        |color: [i32; 3]| -> i32 { color.iter().zip(target).map(|(a, b)| (a - b).pow(2)).sum() };
    let cube = target.map(|v| (0..6).min_by_key(|i| (LEVELS[*i] - v).abs()).unwrap_or(0));
    let gray = (0..24)
        .min_by_key(|i| distance([8 + 10 * i; 3]))
        .unwrap_or(0);
    if distance([8 + 10 * gray; 3]) < distance(cube.map(|i| LEVELS[i])) {
        Color::Indexed(232 + gray as u8)
    } else {
        Color::Indexed((16 + 36 * cube[0] + 6 * cube[1] + cube[2]) as u8)
    }
}
