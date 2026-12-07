// SPDX-License-Identifier: GPL-3.0-or-later
//! 内嵌 ffmpeg 的 DEFLATE 压缩字节与构建元信息。
//!
//! 本 crate **只有数据**，构建脚本在编译期完成压缩与 sha256 校验；
//! `vw-core` 通过常量引用这些字节并在运行时流式解压。
//!
//! 为什么独立成 crate：`include_bytes!` 产生的 69MB 常量如果和引擎代码
//! 一起参与 release codegen，rustc 峰值内存会超过 8GB（9.5GB WSL 会 OOM）；
//! 隔离到只含常量的 crate 并设置 `opt-level = 0` 后峰值约 0.4GB。

include!(concat!(env!("OUT_DIR"), "/embedded_ffmpeg.rs"));
