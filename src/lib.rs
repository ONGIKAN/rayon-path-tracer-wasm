//! rayon 多核 CPU 路径追踪渲染器（WASM 产物）。
//!
//! - native：`cargo run --release` 渲染内置场景到 output.ppm
//! - WASM：`wasm-pack build --target web --release` 后由 web/editor.html 调用
//!
//! GPU（cubecl/WebGPU）后端位于独立 crate
//! `C:\Users\35378\Desktop\rayon-path-tracer-gpu-wasm`，编译为独立 WASM 产物
//! pkg_gpu/（双 wasm 产物架构，避免 wasm-bindgen-rayon 的 atomics 目标特性
//! 与 wgpu WebGPU 句柄 Send/Sync 的冲突）。

pub mod raytracer;

// ================= WASM 导出层（仅 wasm32 目标编译） =================
//
// ABI 约定：
// - initThreadPool(threads) -> Promise<void>：初始化 rayon 线程池（wasm-bindgen-rayon）
// - render_scene(sceneJson, width, height, samples, threads) -> Uint8Array
//   ：CPU 一次性渲染，返回 RGBA 像素缓冲（宽度×高度×4）；threads 仅供 ABI 兼容
// - render_scene_rows(sceneJson, width, height, yStart, yEnd, samples) -> Uint8Array
//   ：CPU 分块渲染 [yStart, yEnd) 行，网页端分批调用实现 Canvas 实时显示
// - GPU：gpu_init / render_scene_gpu 位于独立 GPU crate（pkg_gpu/），
//   前端经动态 import "../pkg_gpu/rayon_path_tracer_gpu.js" 调用

#[cfg(target_arch = "wasm32")]
mod wasm_api {
    use super::raytracer;
    use wasm_bindgen::prelude::*;

    /// 初始化 rayon 线程池（必须在任何 CPU render 调用之前执行一次）
    /// Rust 侧符号为 init_thread_pool，经 wasm-bindgen 导出后 JS 侧为 initThreadPool
    pub use wasm_bindgen_rayon::init_thread_pool;

    /// 一次性渲染（CPU）：返回 RGBA 像素缓冲（width * height * 4 字节）
    ///
    /// `threads` 参数保留用于 ABI 兼容：实际线程数由 initThreadPool 决定
    /// （网页端取 navigator.hardwareConcurrency）。
    #[wasm_bindgen]
    pub fn render_scene(
        scene_json: &str,
        width: u32,
        height: u32,
        samples: u32,
        _threads: u32,
    ) -> Vec<u8> {
        let scene = raytracer::Scene::from_json(scene_json)
            .expect("场景 JSON 解析失败，请检查格式");
        raytracer::render(&scene, width, height, samples)
    }

    /// 分块渲染（CPU）：渲染 [y_start, y_end) 行范围，返回该范围的 RGBA 像素缓冲
    /// （(y_end - y_start) * width * 4 字节）。网页端分批调用并逐批绘制到
    /// Canvas 实现实时显示（JS 回调函数无法跨 rayon 线程传递，故采用官方
    /// wasm-bindgen-rayon demo 同款"分块渲染"模式）。
    #[wasm_bindgen]
    pub fn render_scene_rows(
        scene_json: &str,
        width: u32,
        height: u32,
        y_start: u32,
        y_end: u32,
        samples: u32,
    ) -> Vec<u8> {
        let scene = raytracer::Scene::from_json(scene_json)
            .expect("场景 JSON 解析失败，请检查格式");
        raytracer::render_rows(&scene, width, height, y_start, y_end, samples)
    }
}
