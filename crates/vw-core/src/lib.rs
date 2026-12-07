// SPDX-License-Identifier: GPL-3.0-or-later
//! VideoWatermark 引擎层。
//!
//! 模块规划（按里程碑逐步落地）：
//!
//! - `config`   —— `WatermarkConfig` 与旧版 JSON 的兼容解析（M2）
//! - `trajectory` —— 7 种移动轨迹（M2）
//! - `render`   —— 文字/图片单元格、旋转、平铺瓦片（M2）
//! - `compositor` —— 逐帧合成与时间范围门控（M2）
//! - `ffbin`    —— ffmpeg 二进制解析层（内置/显式/环境变量/系统回退）（M1）
//! - `encoder`  —— probe、原始帧读写、音频合并、取消（M1）
//! - `hwaccel`  —— 硬件编解码探测与参数映射（M4）
//! - `batch`    —— 批量扫描/计划/执行（M5）
//! - `preview`  —— 预览帧与轨迹示意图（M2）

/// 程序版本（单一来源：workspace.package.version）。
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_not_empty() {
        assert!(!VERSION.is_empty());
    }
}
