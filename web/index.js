// ============================================================
// JS 胶水：加载 WASM，初始化 wasm-bindgen-rayon 线程池，
// 分批调用 render_scene_rows 把渲染进度实时画到 Canvas。
// ============================================================

import init, { initThreadPool, render_scene_rows } from "../pkg/rayon_path_tracer.js";

// ---------- 场景预设 ----------
const PRESETS = {
  "经典三球（漫反射 / 金属 / 玻璃）": {
    camera: { position: [0, 1.5, 5], look_at: [0, 0.5, 0], up: [0, 1, 0], fov: 60, aperture: 0.05, focus_dist: 5 },
    materials: [
      { type: "lambertian", albedo: [0.8, 0.3, 0.3] },
      { type: "metal", albedo: [0.9, 0.9, 0.95], fuzz: 0.05 },
      { type: "dielectric", ior: 1.5 },
      { type: "lambertian", albedo: [0.72, 0.72, 0.72] },
      { type: "emissive", color: [1.0, 0.9, 0.7], intensity: 2.0 }
    ],
    spheres: [
      { center: [-1.2, 0.6, 0], radius: 0.6, material: 1 },
      { center: [0, 0.7, -0.5], radius: 0.7, material: 2 },
      { center: [1.2, 0.4, 0.2], radius: 0.4, material: 0 }
    ],
    planes: [{ point: [0, 0, 0], normal: [0, 1, 0], material: 3 }],
    lights: [
      { type: "point", position: [-2, 4, 2], color: [1, 1, 1], intensity: 30 },
      { type: "point", position: [2.5, 2, -1], color: [1, 0.6, 0.3], intensity: 15 },
      { type: "directional", direction: [-0.3, -1, -0.5], color: [0.6, 0.7, 1], intensity: 0.8 }
    ]
  },
  "多球体随机场景（BVH 压力测试）": {
    camera: { position: [0, 2, 8], look_at: [0, 1.2, 0], up: [0, 1, 0], fov: 70, aperture: 0, focus_dist: 8 },
    materials: [
      { type: "lambertian", albedo: [0.75, 0.75, 0.75] },
      { type: "lambertian", albedo: [0.9, 0.2, 0.2] },
      { type: "lambertian", albedo: [0.2, 0.7, 0.3] },
      { type: "metal", albedo: [0.95, 0.85, 0.4], fuzz: 0.1 },
      { type: "dielectric", ior: 1.5 },
      { type: "emissive", color: [1, 1, 1], intensity: 3 }
    ],
    spheres: [
      { center: [0, 0.35, 0], radius: 0.35, material: 4 },
      { center: [-2.2, 0.55, -0.5], radius: 0.55, material: 3 },
      { center: [2.3, 0.4, -0.3], radius: 0.4, material: 2 },
      { center: [-1.1, 0.3, 0.9], radius: 0.3, material: 1 },
      { center: [1.2, 0.28, 1.1], radius: 0.28, material: 0 },
      { center: [-3.0, 0.25, 1.5], radius: 0.25, material: 2 },
      { center: [3.1, 0.32, 1.3], radius: 0.32, material: 4 },
      { center: [0.8, 0.22, -1.8], radius: 0.22, material: 1 }
    ],
    planes: [{ point: [0, 0, 0], normal: [0, 1, 0], material: 0 }],
    lights: [
      { type: "point", position: [0, 6, 0], color: [1, 1, 1], intensity: 50 },
      { type: "directional", direction: [-0.4, -1, -0.3], color: [0.7, 0.8, 1], intensity: 0.6 }
    ]
  },
  "玻璃球 + 双平面（折射测试）": {
    camera: { position: [0, 1.2, 6], look_at: [0, 0.8, 0], up: [0, 1, 0], fov: 55, aperture: 0, focus_dist: 6 },
    materials: [
      { type: "lambertian", albedo: [0.9, 0.85, 0.8] },
      { type: "dielectric", ior: 1.6 },
      { type: "metal", albedo: [0.8, 0.8, 0.9], fuzz: 0.02 },
      { type: "emissive", color: [1.0, 0.95, 0.85], intensity: 1.5 }
    ],
    spheres: [
      { center: [0, 0.8, 0], radius: 0.8, material: 1 },
      { center: [-1.6, 0.4, 1.0], radius: 0.4, material: 2 }
    ],
    planes: [
      { point: [0, 0, 0], normal: [0, 1, 0], material: 0 },
      { point: [0, 0, -4], normal: [0, 0, 1], material: 0 }
    ],
    lights: [
      { type: "point", position: [0, 5, 3], color: [1, 1, 1], intensity: 40 },
      { type: "point", position: [-3, 2, -2], color: [0.4, 0.6, 1], intensity: 20 }
    ]
  }
};

// ---------- 页面元素 ----------
const $ = (id) => document.getElementById(id);
const canvas = $("canvas");
const ctx = canvas.getContext("2d");
const statusEl = $("status");
const renderBtn = $("renderBtn");

let hardwareThreads = 4;
let wasmReady = false;

// ---------- 预设下拉 ----------
const presetSelect = $("preset");
for (const name of Object.keys(PRESETS)) {
  const opt = document.createElement("option");
  opt.value = name;
  opt.textContent = name;
  presetSelect.appendChild(opt);
}
function applyPreset() {
  $("sceneJson").value = JSON.stringify(PRESETS[presetSelect.value], null, 2);
}
presetSelect.addEventListener("change", applyPreset);
applyPreset();

// ---------- 初始化 WASM + 线程池 ----------
async function boot() {
  try {
    await init();
    if (!crossOriginIsolated) {
      statusEl.textContent = "警告：页面未启用跨源隔离（COOP/COEP），SharedArrayBuffer 不可用，多线程无法启动。请用项目根目录的 python serve.py 启动服务器。";
      return;
    }
    hardwareThreads = navigator.hardwareConcurrency || 4;
    $("threads").value = hardwareThreads;
    await initThreadPool(hardwareThreads);
    wasmReady = true;
    statusEl.textContent = `WASM 就绪，检测到 ${hardwareThreads} 逻辑核心，rayon 线程池已初始化。`;
    renderBtn.disabled = false;
  } catch (e) {
    statusEl.textContent = "初始化失败：" + e;
    console.error(e);
  }
}

// ---------- 渲染 ----------
let rendering = false;

async function render() {
  if (!wasmReady || rendering) return;
  rendering = true;
  renderBtn.disabled = true;

  const width = Math.max(64, +$("width").value | 0);
  const height = Math.max(64, +$("height").value | 0);
  const samples = Math.max(1, +$("samples").value | 0);
  const threads = +$("threads").value | 0; // 0 = 使用硬件核数（线程池已初始化，此值仅展示用）

  canvas.width = width;
  canvas.height = height;
  ctx.fillStyle = "#000";
  ctx.fillRect(0, 0, width, height);

  const imgData = ctx.createImageData(width, height);
  imgData.data.fill(255); // 先填白底，方便观察进度（未渲染区域为白色）

  const sceneJson = $("sceneJson").value;
  const t0 = performance.now();
  statusEl.textContent = `渲染中：${width}x${height}，每像素 ${samples} 采样 ...`;

  try {
    // 分块渲染：每批 block 行，rayon 在 Rust 侧并行渲染该行块，
    // 返回后立即绘制到 Canvas 对应区域，实现实时显示
    const block = Math.max(8, Math.min(64, Math.ceil(height / 24)));
    for (let y = 0; y < height; y += block) {
      const yEnd = Math.min(y + block, height);
      const buf = render_scene_rows(sceneJson, width, height, y, yEnd, samples);
      const rows = new Uint8ClampedArray(buf.buffer, buf.byteOffset, buf.byteLength);
      imgData.data.set(rows, y * width * 4);
      ctx.putImageData(imgData, 0, 0);
      statusEl.textContent = `渲染中：已完成 ${yEnd} / ${height} 行（${((yEnd / height) * 100).toFixed(1)}%）`;
      await new Promise((r) => setTimeout(r, 0)); // 让出主线程刷新 UI
    }
    const elapsed = ((performance.now() - t0) / 1000).toFixed(2);
    statusEl.textContent = `渲染完成，耗时 ${elapsed}s（${width}x${height}，${samples} spp，${hardwareThreads} 线程）`;
  } catch (e) {
    statusEl.textContent = "渲染失败：" + e;
    console.error(e);
  } finally {
    rendering = false;
    renderBtn.disabled = false;
  }
}

renderBtn.addEventListener("click", render);
boot();
