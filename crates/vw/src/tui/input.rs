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
            KeyCode::Home => {
                self.cursor = 0;
                InputOutcome::Handled
            }
            KeyCode::End => {
                self.cursor = self.char_count();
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
    ///
    /// 多行输入只显示第一行（后面用 `…` 标记），完整内容在 JSON 预览里可见。
    pub fn display_spans(&self, width: usize, focused: bool) -> Vec<Span<'static>> {
        let width = width.max(1);
        let first_line = self.value.split('\n').next().unwrap_or("");
        let mut chars: Vec<char> = first_line.chars().collect();
        if self.line_count() > 1 {
            chars.push('…');
        }

        // 光标落在末尾时补一个空格槽位，保证光标可见。
        let cursor = self.cursor.min(chars.len());
        let mut cells = chars;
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

        let mut spans = Vec::new();
        let plain: String = cells[start..cursor.min(end)].iter().collect();
        if !plain.is_empty() {
            spans.push(Span::styled(plain, Style::default()));
        }
        if focused && cursor < end {
            spans.push(Span::styled(
                cells[cursor].to_string(),
                Style::default().add_modifier(Modifier::REVERSED),
            ));
            let after: String = cells[(cursor + 1).min(end)..end].iter().collect();
            if !after.is_empty() {
                spans.push(Span::styled(after, Style::default()));
            }
        } else {
            let after: String = cells[cursor.min(end)..end].iter().collect();
            if !after.is_empty() {
                spans.push(Span::styled(after, Style::default()));
            }
        }
        spans
    }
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
