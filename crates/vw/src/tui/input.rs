// SPDX-License-Identifier: GPL-3.0-or-later
//! TUI 的单行 / 多行文本输入框。
//!
//! 只做最少的编辑操作（插入、退格、左右移动、Home/End、多行回车），
//! 不依赖额外的输入组件；渲染时给出带光标高亮的 `Span` 序列。

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

/// 输入框按键处理结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputOutcome {
    /// 按键被输入框消费（需要重绘）。
    Handled,
    /// 与输入无关的按键（调用方用于导航 / 快捷键）。
    Ignored,
}

/// 文本输入框。
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    value: String,
    /// 光标位置，按字符（不是字节）计。
    cursor: usize,
    multiline: bool,
}

impl TextInput {
    /// 单行输入框。
    pub fn new(value: impl Into<String>) -> Self {
        let mut input = Self::default();
        input.set_value(value);
        input
    }

    /// 多行输入框（回车插入换行）。
    pub fn multiline(value: impl Into<String>) -> Self {
        let mut input = Self::new(value);
        input.multiline = true;
        input
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    /// 直接编辑字符串（GUI 绑定 egui TextEdit 用；光标状态不参与）。
    pub fn value_mut(&mut self) -> &mut String {
        &mut self.value
    }

    pub fn set_value(&mut self, value: impl Into<String>) {
        self.value = value.into();
        self.cursor = self.char_count();
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.cursor = 0;
    }

    /// 插入一段文本（粘贴用）；单行框把换行折成空格。
    pub fn insert_str(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = if self.multiline {
            normalized
        } else {
            normalized.replace('\n', " ")
        };
        if text.is_empty() {
            return;
        }
        let index = self.byte_index(self.cursor);
        self.value.insert_str(index, &text);
        self.cursor += text.chars().count();
    }

    /// 光标所在的行、列（按字符计）。
    fn cursor_line_col(&self) -> (usize, usize) {
        let mut line = 0;
        let mut col = 0;
        for ch in self.value.chars().take(self.cursor) {
            if ch == '\n' {
                line += 1;
                col = 0;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn line_len(&self, line: usize) -> usize {
        self.value
            .split('\n')
            .nth(line)
            .map(|text| text.chars().count())
            .unwrap_or(0)
    }

    /// 多行输入框里上下移动光标；单行框或已到边界时返回 false（交给上层导航）。
    fn move_vertical(&mut self, delta: isize) -> bool {
        if !self.multiline {
            return false;
        }
        let (line, col) = self.cursor_line_col();
        let target = line as isize + delta;
        if target < 0 {
            return false;
        }
        let target = target as usize;
        if target >= self.line_count() {
            return false;
        }
        let target_col = col.min(self.line_len(target));
        let start: usize = self
            .value
            .split('\n')
            .take(target)
            .map(|text| text.chars().count() + 1)
            .sum();
        self.cursor = start + target_col;
        true
    }

    #[allow(dead_code)] // 测试会检查光标位置
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn char_count(&self) -> usize {
        self.value.chars().count()
    }

    pub fn line_count(&self) -> usize {
        self.value.split('\n').count()
    }

    /// 处理一个按键；返回是否被输入框消费。
    pub fn handle_key(&mut self, key: KeyEvent) -> InputOutcome {
        match key.code {
            KeyCode::Char(ch)
                if key.modifiers.difference(KeyModifiers::SHIFT).is_empty()
                    && ch != '\n'
                    && ch != '\r' =>
            {
                self.insert_char(ch);
                InputOutcome::Handled
            }
            KeyCode::Enter => {
                if self.multiline {
                    self.insert_char('\n');
                    InputOutcome::Handled
                } else {
                    // 单行框吞掉回车，避免把焦点导航键泄漏给上层。
                    InputOutcome::Handled
                }
            }
            KeyCode::Backspace => {
                self.backspace();
                InputOutcome::Handled
            }
            KeyCode::Delete => {
                self.delete();
                InputOutcome::Handled
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                InputOutcome::Handled
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.char_count());
                InputOutcome::Handled
            }
            KeyCode::Up => {
                if self.move_vertical(-1) {
                    InputOutcome::Handled
                } else {
                    InputOutcome::Ignored
                }
            }
            KeyCode::Down => {
                if self.move_vertical(1) {
                    InputOutcome::Handled
                } else {
                    InputOutcome::Ignored
                }
            }
            KeyCode::Home => {
                if self.multiline {
                    let (_, col) = self.cursor_line_col();
                    self.cursor -= col;
                } else {
                    self.cursor = 0;
                }
                InputOutcome::Handled
            }
            KeyCode::End => {
                if self.multiline {
                    let (line, col) = self.cursor_line_col();
                    self.cursor += self.line_len(line) - col;
                } else {
                    self.cursor = self.char_count();
                }
                InputOutcome::Handled
            }
            _ => InputOutcome::Ignored,
        }
    }

    fn insert_char(&mut self, ch: char) {
        let index = self.byte_index(self.cursor);
        self.value.insert(index, ch);
        self.cursor += 1;
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = self.byte_index(self.cursor - 1);
        let end = self.byte_index(self.cursor);
        self.value.replace_range(start..end, "");
        self.cursor -= 1;
    }

    fn delete(&mut self) {
        if self.cursor >= self.char_count() {
            return;
        }
        let start = self.byte_index(self.cursor);
        let end = self.byte_index(self.cursor + 1);
        self.value.replace_range(start..end, "");
    }

    fn byte_index(&self, char_index: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_index)
            .map(|(index, _)| index)
            .unwrap_or(self.value.len())
    }

    /// 生成一行显示内容（超宽时围绕光标截断），`focused` 时画出光标块。
    pub fn display_spans(&self, width: usize, focused: bool) -> Vec<Span<'static>> {
        let first_line = self.value.split('\n').next().unwrap_or("");
        let mut chars: Vec<char> = first_line.chars().collect();
        if self.line_count() > 1 {
            chars.push('…');
        }
        let cursor = if focused {
            Some(self.cursor.min(chars.len()))
        } else {
            None
        };
        window_spans(chars, cursor, width, focused)
    }

    /// 多行输入框逐行显示（最多 `rows` 行，围绕光标纵向滚动）。
    ///
    /// 单行框退化为一行；未聚焦时从第一行开始显示。
    pub fn display_lines(
        &self,
        width: usize,
        focused: bool,
        rows: usize,
    ) -> Vec<Vec<Span<'static>>> {
        if !self.multiline {
            return vec![self.display_spans(width, focused)];
        }
        let rows = rows.max(1);
        let lines: Vec<&str> = self.value.split('\n').collect();
        let (cursor_line, cursor_col) = self.cursor_line_col();
        let first = if focused && cursor_line >= rows {
            cursor_line + 1 - rows
        } else {
            0
        };
        let last = (first + rows).min(lines.len());
        let mut out = Vec::new();
        for (index, line) in lines.iter().enumerate().take(last).skip(first) {
            let cells: Vec<char> = line.chars().collect();
            if focused && index == cursor_line {
                out.push(window_spans(
                    cells,
                    Some(cursor_col.min(line.chars().count())),
                    width,
                    true,
                ));
            } else {
                out.push(window_spans(cells, None, width, false));
            }
        }
        if out.is_empty() {
            out.push(Vec::new());
        }
        out
    }
}

/// 把一行字符按宽度裁剪（聚焦时围绕光标），返回带光标高亮的片段。
fn window_spans(
    mut cells: Vec<char>,
    cursor: Option<usize>,
    width: usize,
    focused: bool,
) -> Vec<Span<'static>> {
    let width = width.max(1);
    let cursor = cursor.unwrap_or(cells.len()).min(cells.len());
    if focused && cursor == cells.len() {
        cells.push(' ');
    }
    let (start, end) = if focused {
        let start = if cells.len() <= width {
            0
        } else {
            cursor.saturating_sub(width / 2).min(cells.len() - width)
        };
        (start, (start + width).min(cells.len()))
    } else {
        (0, width.min(cells.len()))
    };
    if start >= end {
        return Vec::new();
    }
    let mut spans = Vec::new();
    if cursor >= start && cursor < end {
        let before: String = cells[start..cursor].iter().collect();
        if !before.is_empty() {
            spans.push(Span::styled(before, Style::default()));
        }
        spans.push(Span::styled(
            cells[cursor].to_string(),
            Style::default().add_modifier(Modifier::REVERSED),
        ));
        let after: String = cells[(cursor + 1).min(end)..end].iter().collect();
        if !after.is_empty() {
            spans.push(Span::styled(after, Style::default()));
        }
    } else {
        let text: String = cells[start..end].iter().collect();
        if !text.is_empty() {
            spans.push(Span::styled(text, Style::default()));
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn inserts_and_deletes_at_cursor() {
        let mut input = TextInput::new("ab");
        assert_eq!(input.cursor(), 2);
        input.handle_key(key(KeyCode::Home));
        input.handle_key(key(KeyCode::Char('X')));
        assert_eq!(input.value(), "Xab");
        input.handle_key(key(KeyCode::Delete));
        assert_eq!(input.value(), "Xb");
        input.handle_key(key(KeyCode::End));
        input.handle_key(key(KeyCode::Backspace));
        assert_eq!(input.value(), "X");
    }

    #[test]
    fn multiline_enter_inserts_newline_single_line_swallows_it() {
        let mut single = TextInput::new("a");
        assert_eq!(
            single.handle_key(key(KeyCode::Enter)),
            InputOutcome::Handled
        );
        assert_eq!(single.value(), "a");

        let mut multi = TextInput::multiline("a");
        multi.handle_key(key(KeyCode::Enter));
        multi.handle_key(key(KeyCode::Char('b')));
        assert_eq!(multi.value(), "a\nb");
        assert_eq!(multi.line_count(), 2);
    }

    #[test]
    fn display_truncates_around_cursor() {
        let input = TextInput::new("0123456789");
        let spans = input.display_spans(4, true);
        let text: String = spans.iter().map(|span| span.content.as_ref()).collect();
        assert!(text.chars().count() == 4, "显示宽度应为 4：{text:?}");
        assert!(text.contains('9'), "光标在末尾时应显示尾部：{text:?}");
    }

    #[test]
    fn non_editing_keys_are_ignored() {
        let mut input = TextInput::new("x");
        assert_eq!(input.handle_key(key(KeyCode::Tab)), InputOutcome::Ignored);
        assert_eq!(input.handle_key(key(KeyCode::F(5))), InputOutcome::Ignored);
        assert_eq!(input.value(), "x");
    }
}

#[cfg(test)]
mod multiline_tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn multiline_vertical_navigation_keeps_column() {
        let mut input = TextInput::multiline("ab\ncd");
        // 光标在末尾（第 2 行第 2 列）。
        assert!(matches!(
            input.handle_key(key(KeyCode::Up)),
            InputOutcome::Handled
        ));
        input.handle_key(key(KeyCode::Char('X')));
        assert_eq!(input.value(), "abX\ncd");
        // 第一行再向上应交给上层（Ignored），用于切换字段。
        assert!(matches!(
            input.handle_key(key(KeyCode::Up)),
            InputOutcome::Ignored
        ));
    }

    #[test]
    fn multiline_home_end_are_line_local() {
        let mut input = TextInput::multiline("ab\ncd");
        input.handle_key(key(KeyCode::Home));
        input.handle_key(key(KeyCode::Char('1')));
        assert_eq!(input.value(), "ab\n1cd");
        input.handle_key(key(KeyCode::End));
        input.handle_key(key(KeyCode::Char('2')));
        assert_eq!(input.value(), "ab\n1cd2");
    }

    #[test]
    fn paste_normalizes_newlines() {
        let mut multi = TextInput::multiline("");
        multi.insert_str("a\r\nb\rc");
        assert_eq!(multi.value(), "a\nb\nc");

        let mut single = TextInput::new("");
        single.insert_str("a\r\nb");
        assert_eq!(single.value(), "a b");
    }

    #[test]
    fn display_lines_scrolls_to_cursor_line() {
        let mut input = TextInput::multiline("aa\nbb\ncc\ndd");
        // 光标在最后一行末列，显示 2 行时应展示 cc/dd。
        let rows = input.display_lines(10, true, 2);
        let text = |row: &Vec<Span<'static>>| {
            row.iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        };
        assert_eq!(rows.len(), 2);
        assert_eq!(text(&rows[0]), "cc");
        assert_eq!(text(&rows[1]), "dd ");

        // 未聚焦时从第一行开始。
        let rows = input.display_lines(10, false, 2);
        assert_eq!(text(&rows[0]), "aa");
        assert_eq!(text(&rows[1]), "bb");
        let _ = input.handle_key(key(KeyCode::Char('x')));
        assert!(input.char_count() > 0);
    }
}
