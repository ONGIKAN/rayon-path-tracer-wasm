---
AIGC:
    Label: "1"
    ContentProducer: 001191440300708461136T1XGW3
    ProduceID: 72dc50d6f4389b9dce04df2503d5ab9b_47d63321a5cb11f1b8ae525400287e28
    ReservedCode1: Hs9EYr3uhRm770NSATpoS6ndHyTD20+Jwe8/dVp4gVPKuptS/N+h3mdR3IjjjBRYDudOhYvih945BHpPYjGRuQXTy0TsXOnmmNpScCYXRNMWU9EKNw6Ql2WlTFzk5iCbFGTj1ipbFy6F2TQtcplyW2rkfVej9GwrhSs9b3fgT7x48ErvvZrV4L4SqZI=
    ContentPropagator: 001191440300708461136T1XGW3
    PropagateID: 72dc50d6f4389b9dce04df2503d5ab9b_47d63321a5cb11f1b8ae525400287e28
    ReservedCode2: Hs9EYr3uhRm770NSATpoS6ndHyTD20+Jwe8/dVp4gVPKuptS/N+h3mdR3IjjjBRYDudOhYvih945BHpPYjGRuQXTy0TsXOnmmNpScCYXRNMWU9EKNw6Ql2WlTFzk5iCbFGTj1ipbFy6F2TQtcplyW2rkfVej9GwrhSs9b3fgT7x48ErvvZrV4L4SqZI=
---

# Rayon 多核 CPU 路径追踪渲染器（WASM 网页版）

基于 Rust + [rayon](https://github.com/rayon-rs/rayon) 的多核 CPU 路径追踪渲染器，
通过 [wasm-bindgen-rayon](https://github.com/GoogleChromeLabs/wasm-bindgen-rayon) 在浏览器
Worker 池中并行渲染，网页端 Canvas 实时显示渲染进度。同时提供基于
[cubecl](https://github.com/tracel-ai/cubecl) / WebGPU 的 GPU 后端（独立仓库，见下）。

## 在线演示

- [3D 场景编辑器（GPU / CPU 双模式）](https://ONGIKAN.github.io/rayon-path-tracer-wasm/web/editor.html)
- [经典参数渲染页](https://ONGIKAN.github.io/rayon-path-tracer-wasm/web/index.html)

> **说明**：GitHub Pages 不携带 `COOP` / `COEP` 响应头，因此 **CPU 多线程模式（rayon Worker 池）在 Pages 上不可用**。
> 请优先使用 **GPU 模式**（需 WebGPU 浏览器，如 Chrome / Edge）；如需完整多线程 CPU 体验，请在本地克隆仓库后运行 `python serve.py` 访问。

## GPU 内核仓库

GPU 渲染内核为独立 crate（cubecl / WebGPU 路径追踪）：[rayon-path-tracer-gpu-wasm](https://github.com/ONGIKAN/rayon-path-tracer-gpu-wasm)。
网页端 GPU 模式动态加载其编译产物 `pkg_gpu/` 进行渲染。

## 特性

- **几何**：球体（BVH 加速结构）+ 无限平面
- **材质**：漫反射（Lambertian）/ 金属镜面（Metal）/ 电介质折射（Dielectric）/ 自发光（Emissive）
- **光源**：点光源 + 方向光，多光源直接光照 + 阴影射线
- **相机**：位置 / 朝向 / FOV / 景深（光圈 + 焦距）
- **抗锯齿**：像素内随机采样
- **并行**：rayon 按行块并行遍历像素；网页端 `navigator.hardwareConcurrency` 获取核数初始化线程池

## 目录结构

```
rayon-path-tracer-wasm/
├── Cargo.toml            # Cargo 工程配置（wasm 依赖限定 wasm32 target）
├── rust-toolchain.toml   # 固定 nightly 工具链（wasm-bindgen-rayon 必需）
├── .cargo/config.toml    # atomics 目标特性 + build-std 配置
├── build.ps1             # 一键 WASM 构建脚本
├── README.md
├── src/
│   ├── lib.rs            # WASM 导出层（render_scene / render_scene_rows / initThreadPool）
│   ├── main.rs           # 本地调试入口（cargo run 渲染 output.ppm）
│   ├── raytracer.rs      # 渲染核心（平台无关）：几何 / 材质 / 光源 / BVH / 相机 / 采样
│   └── demo_scene.json   # 内置演示场景
└── web/
    ├── index.html        # 页面：场景参数表单 + Canvas
    ├── index.js          # JS 胶水：加载 WASM、初始化线程池、分批渲染实时绘制
    ├── editor.html       # three.js 3D 场景编辑器页面（可视化编辑 + 渲染输出）
    ├── editor.js         # 编辑器主逻辑：three.js 场景、变换、材质面板、导出渲染
    ├── scene_export.js   # 纯函数场景导出：three 场景对象 -> 渲染器 JSON（Node 可测）
    └── (由 build.ps1 生成 pkg/)
```

## 编译（WASM）

前置要求：

```powershell
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
```

### 方式一：一键脚本（推荐）

```powershell
.\build.ps1
```

脚本内部执行 `wasm-pack build --target web --release`。
wasm-bindgen-rayon 已启用 `no-bundler` feature，Worker 脚本以 blob 自包含，
无需额外复制文件。

### 方式二：手动命令

```powershell
rustup run nightly-2026-08-31 wasm-pack build --target web --release -- -Z build-std=panic_abort,std
```

> **关键配置**：wasm-bindgen-rayon 要求
> ① nightly 工具链（见 `rust-toolchain.toml`，固定 `nightly-2026-08-31`）；
> ② `.cargo/config.toml` 中 `[target.wasm32-unknown-unknown] rustflags = ["-C", "target-feature=+atomics,+bulk-memory"]`；
> ③ `[unstable] build-std = ["panic_abort", "std"]` 用 atomics 特性重建标准库。
> 三者缺一不可；`atomics` 在当前 stable 工具链已被标记为不稳定特性，直接 `cargo build` 无法通过。

### 本地调试（不依赖浏览器）

```powershell
cargo run --release   # 渲染内置场景到 output.ppm
```

native 构建不引入 wasm 依赖（`[target.'cfg(target_arch = "wasm32")'.dependencies]`）。

## 运行网页

WASM 模块 + Worker 必须通过 HTTP 协议加载（不能直接双击 file://）；
且 wasm-bindgen-rayon 多线程依赖 `SharedArrayBuffer`，需要跨源隔离头
（COOP/COEP），`python -m http.server` 无法附加自定义头，请使用仓库自带的
`serve.py`：

```powershell
python serve.py
```

浏览器打开 <http://localhost:8080/web/>（如需换端口：`python serve.py 9000`）。

网页自动使用 `navigator.hardwareConcurrency` 初始化 rayon 线程池；
场景 JSON 可编辑，参数（宽高 / 采样数）可调，渲染过程自上而下实时刷新到 Canvas。

## three.js 3D 场景编辑器

经典页左上角「打开 3D 场景编辑器 →」进入 <http://localhost:8080/web/editor.html>。
基于 three.js（CDN 引入，含 OrbitControls / TransformControls），提供可视化编辑：

- **几何**：添加/删除/选中球体、平面；OrbitControls 旋转视图，TransformControls 拖拽
  移动 / 旋转 / 缩放（球体缩放=半径）；右侧参数面板可精确编辑名称、位置、半径
- **灯光**：点光源 / 方向光，颜色、强度面板可调；灯光在 3D 视图中可移动
- **材质**：漫反射颜色、金属度 / 粗糙度、透射 / 折射率、自发光色与强度、不透明度；
  「导出类型」下拉可强制指定 lambertian / metal / dielectric / emissive，
  「auto」则按标准参数自动推导
- **相机**：渲染相机 = 3D 视图当前相机位置 + 目标点；面板可调 FOV / 光圈 / 焦距
- **渲染**：宽高 / 采样数 / 线程数（线程变更需刷新页面生效）；点击「开始渲染」导出
  场景 JSON 后调用 WASM `render_scene_rows` 分块渲染，实时进度条 + Canvas 实时刷新

### three.js 字段 -> 路径追踪器 JSON 映射

| 编辑器对象 | 导出字段 |
|---|---|
| 相机位置 / OrbitControls 目标点 / FOV / 光圈 / 焦距 | `camera.position / look_at / fov / aperture / focus_dist` |
| 球体 position + 缩放(半径) | `spheres[].center / radius`，材质按索引引用 `materials[]` |
| 平面 position + 旋转(法线=(0,0,1)旋转后归一化) | `planes[].point / normal` |
| 点光源 position / color / intensity | `lights[]{type:"point"}` |
| 方向光 `getWorldDirection()` / color / intensity | `lights[]{type:"directional", direction}` |

材质映射（type=auto 推导顺序，与渲染器 `Material` 枚举一一对应）：

| three 参数条件 | 渲染器材质 |
|---|---|
| `emissiveIntensity > 0.01` 且自发光色非黑 | `{type:"emissive", color, intensity}` |
| `metalness > 0.5` | `{type:"metal", albedo:color, fuzz:roughness}` |
| `transmission > 0.1` | `{type:"dielectric", ior}` |
| 其它 | `{type:"lambertian", albedo:color}` |

相同材质在导出时自动去重复用索引。导出逻辑集中在 `web/scene_export.js`
（纯函数，无 three/DOM 依赖，Node 可直接单元测试）。

### 编辑器场景导出验证（本地）

```powershell
node tools/test_scene_export.mjs      # Node 断言：导出 JSON 字段合法
cargo run --release -- <导出.json> 320 180 32   # Rust 渲染器实渲，确认非黑
```

## WASM ABI

| 函数 | 签名 | 说明 |
|---|---|---|
| `initThreadPool` | `(threads: number) => Promise<void>` | 初始化 rayon 线程池（需先 `init()`） |
| `render_scene` | `(sceneJson: string, width, height, samples, threads) => Uint8Array` | 一次性渲染整幅图像，返回 RGBA 像素缓冲（`threads` 仅供 ABI 兼容，实际线程数由 `initThreadPool` 决定） |
| `render_scene_rows` | `(sceneJson, width, height, yStart, yEnd, samples) => Uint8Array` | 分块渲染 `[yStart, yEnd)` 行；网页端分批调用实现 Canvas 实时显示 |

场景 JSON 格式见 `src/demo_scene.json`，核心字段：

```json
{
  "camera":   { "position": [x,y,z], "look_at": [x,y,z], "up": [0,1,0], "fov": 60, "aperture": 0.05, "focus_dist": 5 },
  "materials":[ { "type": "lambertian", "albedo": [r,g,b] },
                { "type": "metal", "albedo": [r,g,b], "fuzz": 0.05 },
                { "type": "dielectric", "ior": 1.5 },
                { "type": "emissive", "color": [r,g,b], "intensity": 2 } ],
  "spheres":  [ { "center": [x,y,z], "radius": 0.6, "material": 0 } ],
  "planes":   [ { "point": [x,y,z], "normal": [0,1,0], "material": 0 } ],
  "lights":   [ { "type": "point", "position": [x,y,z], "color": [r,g,b], "intensity": 30 },
                { "type": "directional", "direction": [x,y,z], "color": [r,g,b], "intensity": 0.8 } ]
}
```
*（内容由AI生成，仅供参考）*
