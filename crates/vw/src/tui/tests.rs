// SPDX-License-Identifier: GPL-3.0-or-later
//! TUI 无终端测试：用 ratatui 的 `TestBackend` 驱动状态机与渲染。
//!
//! 覆盖 M6 验收的"TestBackend 全流程"：主表单渲染/导航、配置 JSON 与保存加载、
//! 非法值提示、预览（帧 + 轨迹）、导出（完成/取消）、批量（完成/取消）、
//! 硬件检测。需要内置 ffmpeg 与可用字体的用例会在缺失时跳过（CI 会先下载
//! 内置 ffmpeg）。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use vw_core::config::WatermarkConfig;
use vw_core::encoder;
use vw_core::ffbin;
use vw_core::probe;

use super::app::{Screen, TuiApp};
use super::form;
use super::form::Field;
use super::input::TextInput;

// ---------------------------------------------------------------------------
// 测试基础设施
// ---------------------------------------------------------------------------

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn ctrl(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::CONTROL)
}

/// 用 TestBackend 渲染一帧并拼成可断言的文本（宽字符的续列为空串）。
fn render_text(app: &TuiApp, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("创建 TestBackend");
    terminal
        .draw(|frame| app.render(frame))
        .expect("TUI 渲染失败");
    buffer_text(terminal.backend().buffer())
}

/// 去掉所有空白后比较：ratatui 的宽字符会把续列留成空格，直接 contains
/// 中文子串会失败。
fn contains_text(haystack: &str, needle: &str) -> bool {
    let compact =
        |text: &str| -> String { text.chars().filter(|ch| !ch.is_whitespace()).collect() };
    compact(haystack).contains(&compact(needle))
}

fn assert_contains(haystack: &str, needle: &str) {
    assert!(
        contains_text(haystack, needle),
        "文本中缺少「{needle}」：{}",
        haystack.chars().take(400).collect::<String>()
    );
}

fn buffer_text(buffer: &Buffer) -> String {
    let area = buffer.area();
    let mut text = String::new();
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            let symbol = cell.symbol();
            if !symbol.is_empty() {
                text.push_str(symbol);
            }
        }
        text.push('\n');
    }
    text
}

fn wait_until(
    app: &mut TuiApp,
    label: &str,
    timeout: Duration,
    mut done: impl FnMut(&TuiApp) -> bool,
) {
    let start = Instant::now();
    while start.elapsed() < timeout {
        app.pump();
        if done(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("等待「{label}」超时；状态：{}", app.status);
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("vw_tui_{tag}_{}_{}", std::process::id(), nonce));
        fs::create_dir_all(&path).expect("创建测试目录");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// 可运行 TUI 编码链路的条件：内置 ffmpeg + 系统字体。
fn pipeline_ready() -> Option<PathBuf> {
    if !ffbin::embedded_available() {
        eprintln!("跳过：构建未内嵌 ffmpeg（先运行 scripts/fetch-ffmpeg.sh）");
        return None;
    }
    if vw_core::font::default_font_name().is_none() {
        eprintln!("跳过：系统没有可用字体");
        return None;
    }
    Some(ffbin::ensure_embedded_ffmpeg().expect("解包内置 ffmpeg 失败"))
}

fn sample_video(ffmpeg: &Path, dir: &TempDir, name: &str, seconds: f64) -> PathBuf {
    let path = dir.path().join(name);
    encoder::generate_sample_video(ffmpeg, &path, (320, 180), seconds, 15, true).expect("生成样片");
    path
}

fn sample_config() -> WatermarkConfig {
    WatermarkConfig {
        kind: "text".to_string(),
        text: "机密文件\n第二行".to_string(),
        image_path: "logo.png".to_string(),
        font_name: String::new(),
        font_size: 32,
        text_color: [0, 0, 0],
        text_opacity: 100,
        stroke_width: 2,
        stroke_color: [255, 0, 0],
        img_scale: 0.4,
        img_opacity: 111,
        img_radius: 8,
        mode: "motion".to_string(),
        angle: -45.5,
        tile_dx: 100,
        tile_dy: 50,
        offset_x: 3,
        offset_y: -4,
        trajectory: "circle".to_string(),
        speed: 2.5,
        motion_scale: 0.35,
        motion_opacity: 150,
        motion_rotate: true,
        start_sec: 1.5,
        end_sec: Some(8.0),
    }
}

// ---------------------------------------------------------------------------
// 表单 / 配置
// ---------------------------------------------------------------------------

#[test]
fn main_screen_renders_form_and_navigates() {
    let mut app = TuiApp::new(None);
    let text = render_text(&app, 110, 60);
    assert_contains(&text, "视频水印工具");
    for label in [
        "视频文件",
        "输入视频",
        "水印来源",
        "字号",
        "轨迹",
        "质量",
        "配置文件",
    ] {
        assert_contains(&text, label);
    }
    assert_eq!(app.focus, 0);

    // Tab 前进、Shift+Tab 后退（环绕）。
    app.handle_key(key(KeyCode::Tab));
    assert_eq!(app.focus, 1);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.focus, 0);
    app.handle_key(key(KeyCode::BackTab));
    assert_eq!(app.focus, super::form::FIELDS.len() - 1);

    // 文本字段直接输入。
    app.focus = super::form::FIELDS
        .iter()
        .position(|field| *field == Field::InputPath)
        .unwrap();
    for ch in "video.mp4".chars() {
        app.handle_key(key(KeyCode::Char(ch)));
    }
    assert_eq!(app.form.text_value(Field::InputPath), "video.mp4");
    app.handle_key(key(KeyCode::Backspace));
    assert_eq!(app.form.text_value(Field::InputPath), "video.mp");

    // 下拉框用左右切换。
    app.focus = super::form::FIELDS
        .iter()
        .position(|field| *field == Field::Mode)
        .unwrap();
    app.handle_key(key(KeyCode::Right));
    assert_eq!(app.form.select_value(Field::Mode), "motion");
    app.handle_key(key(KeyCode::Left));
    assert_eq!(app.form.select_value(Field::Mode), "tiled");

    // 复选框空格切换。
    app.focus = super::form::FIELDS
        .iter()
        .position(|field| *field == Field::MotionRotate)
        .unwrap();
    app.handle_key(key(KeyCode::Char(' ')));
    assert!(app.form.bool_value(Field::MotionRotate).unwrap());
}

#[test]
fn config_collect_save_and_load_roundtrip() {
    let dir = TempDir::new("config");
    let mut app = TuiApp::new(None);
    let cfg = sample_config();
    app.form.fill_from_config(&cfg);
    assert_eq!(app.form.collect_config().unwrap(), cfg);

    let path = dir.path().join("cfg.json");
    app.form.set_text(Field::ConfigPath, path.to_string_lossy());
    app.handle_key(ctrl(KeyCode::Char('s')));
    assert!(!app.status_error, "保存失败：{}", app.status);
    let saved = fs::read_to_string(&path).expect("配置文件应存在");
    assert_eq!(WatermarkConfig::from_json(&saved).unwrap(), cfg);

    // 新实例用 --config 预载。
    let reopened = TuiApp::new(Some(path.clone()));
    assert_eq!(reopened.form.collect_config().unwrap(), cfg);
    assert_eq!(
        reopened.form.text_value(Field::ConfigPath),
        path.to_string_lossy()
    );

    // Ctrl+L 重新加载（先改一个字段，再加载回来）。
    let mut app = TuiApp::new(None);
    app.form.set_text(Field::ConfigPath, path.to_string_lossy());
    app.form.set_text(Field::FontSize, "99");
    app.handle_key(ctrl(KeyCode::Char('l')));
    assert!(!app.status_error, "加载失败：{}", app.status);
    assert_eq!(app.form.text_value(Field::FontSize), "32");
}

#[test]
fn invalid_values_are_reported_in_status_bar() {
    let dir = TempDir::new("invalid");
    let mut app = TuiApp::new(None);
    app.form.set_text(
        Field::ConfigPath,
        dir.path().join("c.json").to_string_lossy(),
    );
    app.form.set_text(Field::FontSize, "abc");

    app.handle_key(key(KeyCode::F(4)));
    assert_eq!(app.screen, Screen::Main, "非法值不应打开 JSON 屏");
    assert!(app.status_error);
    assert!(app.status.contains("「字号」需为整数"), "{}", app.status);

    app.handle_key(ctrl(KeyCode::Char('s')));
    assert!(app.status_error);
    assert!(!dir.path().join("c.json").exists(), "非法值时不应写文件");
}

#[test]
fn json_screen_renders_config_and_esc_returns() {
    let mut app = TuiApp::new(None);
    app.handle_key(key(KeyCode::F(4)));
    match &app.screen {
        Screen::Json(json) => assert!(json.contains("\"font_size\"")),
        other => panic!("应打开 JSON 屏，实际：{other:?}"),
    }
    let text = render_text(&app, 90, 40);
    assert_contains(&text, "配置 JSON");
    assert_contains(&text, "font_size");

    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Main);
}

// ---------------------------------------------------------------------------
// 预览 / 导出 / 批量 / 检测（需要 ffmpeg + 字体）
// ---------------------------------------------------------------------------

#[test]
fn preview_flow_renders_frame_and_sketch() {
    let Some(_ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("preview");
    let input = sample_video(&_ffmpeg, &dir, "in.mp4", 0.6);
    let mut app = TuiApp::new(None);
    app.form.set_text(Field::InputPath, input.to_string_lossy());
    app.form.set_text(Field::PreviewTime, "0.3");

    app.handle_key(key(KeyCode::F(5)));
    wait_until(&mut app, "预览生成", Duration::from_secs(60), |app| {
        matches!(app.screen, Screen::Preview(_))
    });
    let Screen::Preview(state) = &app.screen else {
        unreachable!()
    };
    let frame_image = state.frame.as_ref().expect("F5 应生成视频帧");
    assert!(frame_image.width > 0 && frame_image.height > 0);
    assert_eq!(
        frame_image.rgba.len(),
        (frame_image.width * frame_image.height * 4) as usize
    );
    assert!(state.sketch.is_some(), "F5 应同时生成轨迹示意");

    let text = render_text(&app, 110, 48);
    assert_contains(&text, "视频帧预览");
    assert!(text.contains('▀'), "预览应包含半块像素");

    // 回归：终端不高时（常见 24~30 行），帧区不能被固定高度的轨迹区挤成
    // 0 行——以前会表现为"只显示了轨迹"。
    for (width, height) in [(80, 24), (100, 30), (110, 48)] {
        let small = render_text(&app, width, height);
        assert_contains(&small, "视频帧预览");
        let blocks = small.chars().filter(|ch| *ch == '▀').count();
        assert!(
            blocks >= 200,
            "{width}x{height} 下预览半块像素过少（{blocks}），帧可能被挤掉"
        );
    }

    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Main);

    // F6 只生成移动轨迹示意。
    app.form.set_text(Field::Mode, "motion");
    app.handle_key(key(KeyCode::F(6)));
    wait_until(&mut app, "轨迹预览", Duration::from_secs(60), |app| {
        matches!(app.screen, Screen::Preview(_))
    });
    let Screen::Preview(state) = &app.screen else {
        unreachable!()
    };
    assert!(state.sketch.is_some(), "F6 应生成轨迹示意");
    assert!(state.frame.is_none(), "F6 只画轨迹，不重复渲染视频帧");
    assert_contains(&render_text(&app, 110, 48), "移动轨迹示意");
}

#[test]
fn export_flow_writes_output_and_reports_success() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("export");
    let input = sample_video(&ffmpeg, &dir, "in.mp4", 0.6);
    let output = dir.path().join("out.mp4");
    let mut app = TuiApp::new(None);
    app.form.set_text(Field::InputPath, input.to_string_lossy());
    app.form
        .set_text(Field::OutputPath, output.to_string_lossy());
    app.form.set_text(Field::Parallel, "1");

    app.handle_key(key(KeyCode::F(7)));
    wait_until(&mut app, "导出完成", Duration::from_secs(120), |app| {
        app.export_state()
            .is_some_and(|state| state.finished.is_some())
    });
    let state = app.export_state().expect("导出屏");
    let (ok, message) = state.finished.clone().expect("完成消息");
    assert!(ok, "导出失败：{message}");
    assert!(message.contains("完成"), "{message}");
    assert!(
        message.contains("帧/秒"),
        "完成消息应包含处理帧率：{message}"
    );
    assert!(output.exists(), "输出文件应存在");

    let meta = probe::probe(&ffmpeg, &output).expect("探测导出输出");
    assert_eq!(meta.frames, 9, "0.6s@15fps 应为 9 帧");
    assert!(meta.has_audio, "应保留音轨");

    let text = render_text(&app, 100, 30);
    assert_contains(&text, "完成");
    assert_contains(&text, "导出");

    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.screen, Screen::Main);
}

#[test]
fn export_cancel_stops_and_leaves_no_output() {
    let Some(_ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("cancel");
    let input = sample_video(&_ffmpeg, &dir, "in.mp4", 2.0);
    let output = dir.path().join("out.mp4");
    let mut app = TuiApp::new(None);
    app.form.set_text(Field::InputPath, input.to_string_lossy());
    app.form
        .set_text(Field::OutputPath, output.to_string_lossy());

    app.handle_key(key(KeyCode::F(7)));
    // 立刻取消：取消令牌在 worker 启动前就置位，process 会在开头直接返回取消。
    app.handle_key(key(KeyCode::Esc));
    wait_until(&mut app, "取消完成", Duration::from_secs(60), |app| {
        app.export_state()
            .is_some_and(|state| state.finished.is_some())
    });
    let state = app.export_state().expect("导出屏");
    let (ok, message) = state.finished.clone().expect("结束消息");
    assert!(!ok, "取消不应报成功：{message}");
    assert!(message.contains("取消"), "{message}");
    assert!(!output.exists(), "取消后不应留下输出文件");
}

#[test]
fn batch_flow_processes_directory_and_reports_progress() {
    let Some(ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("batch");
    let input_dir = dir.path().join("in");
    fs::create_dir_all(&input_dir).unwrap();
    sample_video(&ffmpeg, &dir, "a.mp4", 0.5);
    fs::copy(dir.path().join("a.mp4"), input_dir.join("a.mp4")).unwrap();
    fs::copy(dir.path().join("a.mp4"), input_dir.join("b.mp4")).unwrap();
    let out_dir = dir.path().join("out");

    let mut app = TuiApp::new(None);
    app.handle_key(key(KeyCode::F(8)));
    assert_eq!(app.screen, Screen::Batch);
    app.batch_add_paths(&input_dir.to_string_lossy());
    assert_eq!(app.batch().unwrap().inputs.len(), 2);
    if let Some(batch) = app.batch.as_mut() {
        batch.out_dir = TextInput::new(out_dir.to_string_lossy());
    }
    app.batch_start();
    wait_until(&mut app, "批量完成", Duration::from_secs(180), |app| {
        app.batch().is_some_and(|batch| batch.summary.is_some())
    });
    let batch = app.batch().unwrap();
    let summary = batch.summary.expect("批量结果");
    assert_eq!((summary.ok, summary.fail), (2, 0));
    assert!(!summary.cancelled);
    for name in ["a_水印.mp4", "b_水印.mp4"] {
        let path = out_dir.join(name);
        assert!(path.exists(), "缺少输出：{}", path.display());
        let meta = probe::probe(&ffmpeg, &path).expect("探测批量输出");
        assert!(meta.has_audio);
        assert!(meta.frames > 0);
    }
    let text = render_text(&app, 110, 40);
    assert_contains(&text, "批量处理");
    assert_contains(&text, "完成");
}

#[test]
fn batch_cancel_stops_and_leaves_no_outputs() {
    let Some(_ffmpeg) = pipeline_ready() else {
        return;
    };
    let dir = TempDir::new("batch_cancel");
    let input_dir = dir.path().join("in");
    fs::create_dir_all(&input_dir).unwrap();
    sample_video(&_ffmpeg, &dir, "a.mp4", 1.0);
    fs::copy(dir.path().join("a.mp4"), input_dir.join("a.mp4")).unwrap();
    fs::copy(dir.path().join("a.mp4"), input_dir.join("b.mp4")).unwrap();
    let out_dir = dir.path().join("out");

    let mut app = TuiApp::new(None);
    app.handle_key(key(KeyCode::F(8)));
    app.batch_add_paths(&input_dir.to_string_lossy());
    if let Some(batch) = app.batch.as_mut() {
        batch.out_dir = TextInput::new(out_dir.to_string_lossy());
    }
    app.batch_start();
    app.batch_cancel();
    wait_until(&mut app, "批量取消", Duration::from_secs(60), |app| {
        app.batch().is_some_and(|batch| batch.summary.is_some())
    });
    let batch = app.batch().unwrap();
    let summary = batch.summary.expect("批量结果");
    assert!(summary.cancelled, "应标记取消：{summary:?}");
    assert_eq!(summary.ok + summary.fail, 0);
    if out_dir.exists() {
        assert_eq!(
            fs::read_dir(&out_dir).unwrap().count(),
            0,
            "取消后不应有输出"
        );
    }
}

#[test]
fn hardware_detect_screen_shows_availability() {
    let Some(_ffmpeg) = pipeline_ready() else {
        return;
    };
    let mut app = TuiApp::new(None);
    app.handle_key(key(KeyCode::F(9)));
    wait_until(&mut app, "硬件检测", Duration::from_secs(120), |app| {
        matches!(app.screen, Screen::Hardware(_))
    });
    let text = render_text(&app, 110, 40);
    assert_contains(&text, "硬件检测");
    assert!(
        contains_text(&text, "硬件解码器") || contains_text(&text, "硬件编码器"),
        "硬件检测结果缺少编码/解码信息：{}",
        text.chars().take(400).collect::<String>()
    );
    app.handle_key(key(KeyCode::Esc));
    assert_eq!(app.screen, Screen::Main);
}

#[test]
fn multiline_text_field_shows_all_lines() {
    let mut app = TuiApp::new(None);
    let index = form::FIELDS
        .iter()
        .position(|field| *field == Field::Text)
        .expect("文字内容字段");
    app.focus = index;
    app.form.set_text(Field::Text, "第一行\n第二行\n第三行");
    let text = render_text(&app, 100, 40);
    assert_contains(&text, "第一行");
    assert_contains(&text, "第二行");
    assert_contains(&text, "第三行");
}

#[test]
fn enter_inserts_newline_in_text_field() {
    let mut app = TuiApp::new(None);
    let index = form::FIELDS
        .iter()
        .position(|field| *field == Field::Text)
        .expect("文字内容字段");
    app.focus = index;
    app.form.set_text(Field::Text, "");
    app.handle_key(key(KeyCode::Enter));
    assert_eq!(app.form.text_value(Field::Text), "\n");
    app.handle_key(key(KeyCode::Char('齐')));
    assert_eq!(app.form.text_value(Field::Text), "\n齐");
}

#[test]
fn paste_inserts_whole_path_into_focused_field() {
    let mut app = TuiApp::new(None);
    let index = form::FIELDS
        .iter()
        .position(|field| *field == Field::InputPath)
        .expect("输入视频字段");
    app.focus = index;
    let path = r"E:\视频素材\a.mp4";
    app.handle_paste(path);
    assert_eq!(app.form.text_value(Field::InputPath), path);
}

#[test]
fn mouse_wheel_moves_form_focus() {
    let mut app = TuiApp::new(None);
    assert_eq!(app.focus, 0);
    let scroll = |kind| MouseEvent {
        kind,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse(scroll(MouseEventKind::ScrollDown));
    assert_eq!(app.focus, 1);
    app.handle_mouse(scroll(MouseEventKind::ScrollUp));
    assert_eq!(app.focus, 0);
}

#[test]
fn mouse_click_focuses_field() {
    let mut app = TuiApp::new(None);
    // 先渲染一帧，让应用记录字段点击区域。
    let _ = render_text(&app, 100, 40);
    assert_eq!(app.focus, 0);
    app.handle_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 5,
        row: 3,
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(app.focus, 1, "点击第二行应聚焦「输出视频」");
}
