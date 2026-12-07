// SPDX-License-Identifier: GPL-3.0-or-later
//! VideoWatermark 引擎层。
//!
//! 模块规划（按里程碑逐步落地）：
//!
//! - `ffbin`     —— ffmpeg 二进制解析层（内置/显式/环境变量/系统回退）（M1）
//! - `probe`     —— `ffmpeg -i` 媒体信息解析（M1）
//! - `encoder`   —— 原始帧读写、音频合并、取消、进度（M1）
//! - `subproc`   —— 子进程封装（Windows 隐藏控制台窗口、取消、超时）（M1）
//! - `config`    —— `WatermarkConfig` 与旧版 JSON 的兼容解析（M2）
//! - `trajectory` —— 7 种移动轨迹（M2）
//! - `render`    —— 文字/图片单元格、旋转、平铺瓦片（M2）
//! - `compositor` —— 逐帧合成与时间范围门控（M2）
//! - `hwaccel`   —— 硬件编解码探测与参数映射（M4）
//! - `batch`     —— 批量扫描/计划/执行（M5）
//! - `preview`   —— 预览帧与轨迹示意图（M2）

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod batch;
pub mod compositor;
pub mod config;
pub mod encoder;
pub mod ffbin;
pub mod font;
pub mod hwaccel;
pub mod preview;
pub mod probe;
pub mod render;
pub mod subproc;
pub mod trajectory;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_not_empty() {
        assert!(!VERSION.is_empty());
    }
}
