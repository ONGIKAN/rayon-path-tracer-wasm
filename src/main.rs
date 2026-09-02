//! 本地调试入口：
//! - `cargo run --release`：渲染内置 demo 场景到 output.ppm
//! - `cargo run --release -- <scene.json> [width] [height] [samples]`：渲染外部场景 JSON（CPU）
//! 仅用于无浏览器环境下的快速验证，Web 渲染请走 WASM 导出。
//! GPU（cubecl/WebGPU）渲染入口位于独立 crate：rayon-path-tracer-gpu-wasm
use rayon_path_tracer::raytracer;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let (scene, w, h, samples) = if let Some(path) = args.first() {
        let json = std::fs::read_to_string(path).expect("读取场景 JSON 失败");
        let s = raytracer::Scene::from_json(&json).expect("场景 JSON 解析失败（请检查字段格式）");
        let w = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(640u32);
        let h = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(360u32);
        let n = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(64u32);
        (s, w, h, n)
    } else {
        (raytracer::Scene::demo(), 640u32, 360u32, 64u32)
    };

    println!(
        "渲染 {}x{}，每像素 {} 采样（rayon 多核）...",
        w, h, samples
    );
    let rgba = raytracer::render(&scene, w, h, samples);
    raytracer::write_ppm("output.ppm", w, h, &rgba).expect("写入 output.ppm 失败");
    println!("完成：output.ppm（可用 IrfanView / GIMP 打开）");
}
