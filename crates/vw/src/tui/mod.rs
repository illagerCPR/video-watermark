// SPDX-License-Identifier: GPL-3.0-or-later
//! TUI（M6）：终端界面。
//!
//! 结构：`form` 存表单数据与校验，`app` 是不可见的应用状态机（按键 → 状态 →
//! 渲染），`preview` 负责把预览帧转成终端半块像素，本模块只负责真正的终端
//! 循环（crossterm 事件 + ratatui 绘制）。
//!
//! 状态机与渲染不依赖真实终端，测试用 ratatui 的 `TestBackend` 驱动同一套
//! `TuiApp::handle_key` / `TuiApp::render`（见 `tests` 子模块）。

pub mod app;
pub mod form;
pub mod input;
pub mod preview;

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use ratatui::backend::CrosstermBackend;
use ratatui::crossterm::cursor::{Hide, Show};
use ratatui::crossterm::event::{
    self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    Event,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::style::ResetColor;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::crossterm::tty::IsTty;
use ratatui::{DefaultTerminal, Terminal};

use app::TuiApp;

/// 启动 TUI，返回进程退出码。
pub fn run(config_path: Option<PathBuf>) -> i32 {
    if let Err(message) = check_terminal() {
        eprintln!("{message}");
        return 1;
    }
    let mut terminal = match init_terminal() {
        Ok(terminal) => terminal,
        Err(err) => {
            eprintln!("TUI 无法初始化终端：{err}");
            return 1;
        }
    };
    let mut app = TuiApp::new(config_path);
    let result = run_loop(&mut terminal, &mut app);
    restore_terminal(&mut terminal);
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("TUI 错误：{err}");
            1
        }
    }
}

/// TUI 需要可交互终端（重定向/管道下直接给出明确提示，而不是卡住）。
fn check_terminal() -> Result<(), String> {
    if !io::stdin().is_tty() || !io::stdout().is_tty() {
        return Err("TUI 需要在交互式终端里运行（当前标准输入/输出不是终端）".to_string());
    }
    Ok(())
}

/// 进入备用屏 + 原始模式；安装 panic 钩子，崩溃时也尽量恢复终端。
fn init_terminal() -> io::Result<DefaultTerminal> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    // 鼠标滚轮 + 括号粘贴：粘贴整段路径时由终端一次性送达，避免逐字符丢键。
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        Hide
    )?;

    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = disable_raw_mode();
        let _ = execute!(
            io::stdout(),
            DisableMouseCapture,
            DisableBracketedPaste,
            LeaveAlternateScreen,
            Show
        );
        hook(info);
    }));

    Terminal::new(CrosstermBackend::new(stdout))
}

fn restore_terminal(terminal: &mut DefaultTerminal) {
    let _ = disable_raw_mode();
    // 不要移动光标：备用屏退出时终端会恢复到进入前的位置，shell 的
    // PSReadLine / bash 也按那个位置继续输入。以前 MoveTo(0, 0) 会把光标
    // 挪到左上角，退出后输入就"漂"到别处。
    let _ = execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen,
        Show,
        ResetColor
    );
    let _ = terminal.show_cursor();
}

fn run_loop(terminal: &mut DefaultTerminal, app: &mut TuiApp) -> io::Result<()> {
    let mut last_draw: Option<Instant> = None;
    loop {
        app.pump();
        if app.quit {
            return Ok(());
        }
        // 先把已到达的事件全部消费掉再绘制：粘贴/按键密集时不会因为
        // 一次只读一个事件而让输入队列堆积、丢字符。
        while event::poll(Duration::ZERO)? {
            match event::read()? {
                Event::Key(key) => app.handle_key(key),
                Event::Paste(text) => app.handle_paste(&text),
                Event::Mouse(mouse) => app.handle_mouse(mouse),
                Event::Resize(_, _) => {}
                _ => {}
            }
            if app.quit {
                return Ok(());
            }
            app.pump();
        }
        let due = last_draw.is_none_or(|at| at.elapsed() >= Duration::from_millis(50));
        if due {
            terminal.draw(|frame| app.render(frame))?;
            last_draw = Some(Instant::now());
        }
        // 最多等 20ms 新输入；有输入会立刻唤醒。
        let _ = event::poll(Duration::from_millis(20))?;
    }
}

#[cfg(test)]
mod tests;
