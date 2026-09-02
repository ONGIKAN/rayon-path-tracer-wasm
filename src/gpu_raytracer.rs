//! cubecl GPU 路径追踪渲染核心（wgpu / WebGPU 后端）。
//!
//! 与 CPU 核心（raytracer.rs）算法等价：
//! - 几何：球体（线性遍历）+ 无限平面
//! - 材质：漫反射（Lambertian）/ 金属（Metal）/ 电介质（Dielectric）/ 自发光（Emissive）
//! - 光源：点光源 + 方向光（多光源直接光照 + 阴影射线）
//! - 相机：position / look_at / up / fov / aperture / focus_dist（host 预计算基向量）
//! - 抗锯齿：每像素 samples 次随机采样（xorshift32 种子由 像素×采样 派生）
//! - 俄罗斯轮盘赌：深度 > 5 后按 0.65 概率终止
//! - 数值精度 f32（WGSL 无 f64），输出伽马校正 RGBA
//!
//! ABI：
//! - native：`init_native()` + `render_gpu(scene_json, w, h, samples) -> Result<Vec<u8>, String>`
//! - WASM：`init_wasm().await` + `render_gpu(...).await`（WebGPU 必须异步初始化 / 读回）

use cubecl::prelude::*;
use cubecl::server::Handle;
use cubecl::wgpu::{init_setup, init_setup_async, AutoGraphicsApi, RuntimeOptions, WgpuDevice, WgpuRuntime, WgpuSetup};
use serde_json::Value;
use std::sync::{Mutex, OnceLock};

// ================= 全局 WGPU 状态 =================
// WgpuSetup 拥有 wgpu::Device / Queue，必须全局存活；
// wasm 端初始化是异步的，且 render 调用之间必须保持设备有效。

static GPU_STATE: OnceLock<Mutex<Option<WgpuSetup>>> = OnceLock::new();

fn gpu_state() -> &'static Mutex<Option<WgpuSetup>> {
    GPU_STATE.get_or_init(|| Mutex::new(None))
}

fn client() -> ComputeClient<WgpuRuntime> {
    WgpuRuntime::client(&WgpuDevice::DefaultDevice)
}

/// native 同步初始化（注册 default device 的 compute server）。幂等。
#[cfg(not(target_family = "wasm"))]
pub fn init_native() -> Result<(), String> {
    let mut guard = gpu_state().lock().map_err(|_| "GPU state lock poisoned".to_string())?;
    if guard.is_none() {
        let setup = init_setup::<AutoGraphicsApi>(&WgpuDevice::DefaultDevice, RuntimeOptions::default());
        *guard = Some(setup);
    }
    Ok(())
}

/// wasm 异步初始化（WebGPU 必须异步 request adapter / device）。幂等。
#[cfg(target_family = "wasm")]
pub async fn init_wasm() -> Result<(), String> {
    let mut guard = gpu_state().lock().map_err(|_| "GPU state lock poisoned".to_string())?;
    if guard.is_none() {
        let setup = init_setup_async::<AutoGraphicsApi>(&WgpuDevice::DefaultDevice, RuntimeOptions::default())
            .await
            .map_err(|e| format!("WebGPU 初始化失败: {e}"))?;
        *guard = Some(setup);
    }
    Ok(())
}

/// 通用幂等初始化（native 同步 / wasm 异步双平台入口，供 lib.rs 使用）
#[cfg(target_family = "wasm")]
pub async fn ensure_init() -> Result<(), String> {
    init_wasm().await
}
#[cfg(not(target_family = "wasm"))]
pub fn ensure_init() -> Result<(), String> {
    init_native()
}

// ================= 场景数据（serde JSON -> 扁平 f32 buffer） =================

/// 与 raytracer::CameraConfig 相同的反序列化字段，精度 f32
#[derive(Clone)]
pub struct CameraF {
    pub position: [f32; 3],
    pub look_at: [f32; 3],
    pub up: [f32; 3],
    pub fov: f32,
    pub aperture: f32,
    pub focus_dist: f32,
}

#[derive(Clone)]
pub struct GpuScene {
    pub camera: CameraF,
    /// 每球体 9 个 f32：cx cy cz | radius | mat_type | albedo_r albedo_g albedo_b | extra
    pub spheres: Vec<f32>,
    /// 每平面 11 个 f32：px py pz | nx ny nz | mat_type | albedo_r albedo_g albedo_b | extra
    pub planes: Vec<f32>,
    /// 每光源 8 个 f32：px py pz | type(0=point,1=dir) | color_r color_g color_b | intensity
    pub lights: Vec<f32>,
    pub sphere_count: u32,
    pub plane_count: u32,
    pub light_count: u32,
}

fn f3(v: &Value, key: &str, default: [f32; 3]) -> Result<[f32; 3], String> {
    let arr = v
        .get(key)
        .and_then(|a| a.as_array())
        .ok_or_else(|| format!("camera.{key} 必须是 [x,y,z] 数组"))?;
    if arr.len() < 3 {
        return Err(format!("camera.{key} 至少 3 个元素"));
    }
    Ok([
        arr[0].as_f64().unwrap_or(default[0] as f64) as f32,
        arr[1].as_f64().unwrap_or(default[1] as f64) as f32,
        arr[2].as_f64().unwrap_or(default[2] as f64) as f32,
    ])
}

impl GpuScene {
    pub fn from_json(json: &str) -> Result<GpuScene, String> {
        let v: Value = serde_json::from_str(json).map_err(|e| format!("场景 JSON 解析失败: {e}"))?;

        let cam = v.get("camera").ok_or("场景缺少 camera 字段")?;
        let position = f3(cam, "position", [0.0, 0.0, 0.0])?;
        let look_at = f3(cam, "look_at", [0.0, 0.0, -1.0])?;
        let up = f3(cam, "up", [0.0, 1.0, 0.0])?;
        let fov = cam.get("fov").and_then(|f| f.as_f64()).unwrap_or(60.0) as f32;
        let aperture = cam.get("aperture").and_then(|f| f.as_f64()).unwrap_or(0.0) as f32;
        let focus_dist = cam.get("focus_dist").and_then(|f| f.as_f64()).map(|x| x as f32);

        let dx = position[0] - look_at[0];
        let dy = position[1] - look_at[1];
        let dz = position[2] - look_at[2];
        let focus_dist = focus_dist.unwrap_or_else(|| (dx * dx + dy * dy + dz * dz).sqrt());

        // materials（index -> 编码）
        let mats: Vec<(f32, [f32; 3], f32)> = match v.get("materials") {
            Some(Value::Array(arr)) => arr.iter().map(encode_material).collect(),
            _ => Vec::new(),
        };

        // spheres
        let mut spheres = Vec::new();
        if let Some(Value::Array(arr)) = v.get("spheres") {
            for s in arr {
                let c = f3(s, "center", [0.0, 0.0, 0.0])?;
                let r = s.get("radius").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                let mi = s.get("material").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                let (mt, alb, extra) = mats.get(mi).copied().unwrap_or((0.0, [0.8, 0.8, 0.8], 0.0));
                spheres.extend_from_slice(&[c[0], c[1], c[2], r, mt, alb[0], alb[1], alb[2], extra]);
            }
        }

        // planes
        let mut planes = Vec::new();
        if let Some(Value::Array(arr)) = v.get("planes") {
            for p in arr {
                let pt = f3(p, "point", [0.0, 0.0, 0.0])?;
                let n = f3(p, "normal", [0.0, 1.0, 0.0])?;
                let mi = p.get("material").and_then(|x| x.as_u64()).unwrap_or(0) as usize;
                let (mt, alb, extra) = mats.get(mi).copied().unwrap_or((0.0, [0.8, 0.8, 0.8], 0.0));
                planes.extend_from_slice(&[pt[0], pt[1], pt[2], n[0], n[1], n[2], mt, alb[0], alb[1], alb[2], extra]);
            }
        }

        // lights
        let mut lights = Vec::new();
        if let Some(Value::Array(arr)) = v.get("lights") {
            for l in arr {
                let ty = l.get("type").and_then(|t| t.as_str()).unwrap_or("point");
                let intensity = l.get("intensity").and_then(|x| x.as_f64()).unwrap_or(1.0) as f32;
                let color = f3(l, "color", [1.0, 1.0, 1.0])?;
                if ty == "directional" {
                    let d = f3(l, "direction", [0.0, -1.0, 0.0])?;
                    // 方向光方向已归一化（host 侧）
                    let inv = 1.0 / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                    lights.extend_from_slice(&[d[0] * inv, d[1] * inv, d[2] * inv, 1.0, color[0], color[1], color[2], intensity]);
                } else {
                    let p = f3(l, "position", [0.0, 0.0, 0.0])?;
                    lights.extend_from_slice(&[p[0], p[1], p[2], 0.0, color[0], color[1], color[2], intensity]);
                }
            }
        }

        let sphere_count = (spheres.len() / 9) as u32;
        let plane_count = (planes.len() / 11) as u32;
        let light_count = (lights.len() / 8) as u32;

        Ok(GpuScene {
            camera: CameraF { position, look_at, up, fov, aperture, focus_dist },
            spheres,
            planes,
            lights,
            sphere_count,
            plane_count,
            light_count,
        })
    }

    /// 与 CPU Camera::from 相同的基向量 / 视口计算（f32）
    fn pack_camera(&self, width: u32, height: u32) -> [f32; 19] {
        let aspect = width as f32 / height.max(1) as f32;
        let theta = self.camera.fov.to_radians();
        let hh = (theta * 0.5).tan();
        let vh = 2.0 * hh;
        let vw = vh * aspect;

        let p = self.camera.position;
        let l = self.camera.look_at;
        // w = normalize(position - look_at)
        let wv = norm3(sub3(p, l));
        let u = norm3(cross3(self.camera.up, wv));
        let v = cross3(wv, u);

        let focus = self.camera.focus_dist;
        let horizontal = mul3(u, vw * focus);
        let vertical = mul3(v, vh * focus);
        let half_h = mul3(horizontal, 0.5);
        let half_v = mul3(vertical, 0.5);
        let w_f = mul3(wv, focus);
        let lower_left = sub3(sub3(sub3(p, half_h), half_v), w_f);
        let lens = self.camera.aperture * 0.5;

        [
            p[0], p[1], p[2],
            lower_left[0], lower_left[1], lower_left[2],
            horizontal[0], horizontal[1], horizontal[2],
            vertical[0], vertical[1], vertical[2],
            u[0], u[1], u[2],
            v[0], v[1], v[2],
            lens,
        ]
    }
}

fn encode_material(m: &Value) -> (f32, [f32; 3], f32) {
    let ty = m.get("type").and_then(|t| t.as_str()).unwrap_or("lambertian");
    match ty {
        "metal" => {
            let albedo = f3(m, "albedo", [0.8, 0.8, 0.8]).unwrap_or([0.8, 0.8, 0.8]);
            let fuzz = m.get("fuzz").and_then(|f| f.as_f64()).unwrap_or(0.0) as f32;
            (1.0, albedo, fuzz)
        }
        "dielectric" => {
            let ior = m.get("ior").and_then(|f| f.as_f64()).unwrap_or(1.5) as f32;
            (2.0, [1.0, 1.0, 1.0], ior)
        }
        "emissive" => {
            let color = f3(m, "color", [1.0, 1.0, 1.0]).unwrap_or([1.0, 1.0, 1.0]);
            let int = m.get("intensity").and_then(|f| f.as_f64()).unwrap_or(1.0) as f32;
            (3.0, color, int)
        }
        _ => {
            let albedo = f3(m, "albedo", [0.8, 0.8, 0.8]).unwrap_or([0.8, 0.8, 0.8]);
            (0.0, albedo, 0.0)
        }
    }
}

// ================= host 端三维向量小工具 =================

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul3(a: [f32; 3], k: f32) -> [f32; 3] {
    [a[0] * k, a[1] * k, a[2] * k]
}
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm3(a: [f32; 3]) -> [f32; 3] {
    let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
    if l < 1e-12 { [0.0, 0.0, 0.0] } else { [a[0] / l, a[1] / l, a[2] / l] }
}

// ================= cubecl compute kernel =================

const INV_24: f32 = 0.000000059604644775390625; // 1 / 2^24

#[cube]
fn gpu_rng_next(state: u32) -> u32 {
    let mut x = state;
    x = x ^ (x << 13);
    x = x ^ (x >> 17);
    x = x ^ (x << 5);
    x
}

#[cube]
fn gpu_hash01(state: u32) -> f32 {
    // 高 24 位 -> [0, 1)
    f32::cast_from(state >> 8) * INV_24
}

#[cube]
fn gpu_dot(ax: f32, ay: f32, az: f32, bx: f32, by: f32, bz: f32) -> f32 {
    ax * bx + ay * by + az * bz
}

#[cube]
fn gpu_len(ax: f32, ay: f32, az: f32) -> f32 {
    (ax * ax + ay * ay + az * az).sqrt()
}

/// 主渲染 kernel：每个线程处理一个像素，累加 samples 条路径。
///
/// Buffer 布局（host 打包，见 GpuScene）：
/// - camera  [19]：origin(3) | lower_left(3) | horizontal(3) | vertical(3) | u(3) | v(3) | lens_radius
/// - spheres [9n]：cx cy cz | radius | mat_type | albedo_rgb | extra
/// - planes  [11m]：px py pz | nx ny nz | mat_type | albedo_rgb | extra
/// - lights  [8k]：px py pz | type | color_rgb | intensity
#[cube(launch)]
fn gpu_render_kernel(
    camera: &Array<f32>,
    spheres: &Array<f32>,
    planes: &Array<f32>,
    lights: &Array<f32>,
    output: &mut Array<u32>,
    width: u32,
    height: u32,
    samples: u32,
    sphere_count: u32,
    plane_count: u32,
    light_count: u32,
    seed: u32,
) {
    let idx = ABSOLUTE_POS;
    let wu = width as usize;
    let hu = height as usize;
    if idx >= wu * hu {
        terminate!();
    }
    let x = idx % wu;
    let y = idx / wu;
    let wf = f32::cast_from(width);
    let hf = f32::cast_from(height);

    let cam_ox = camera[0];
    let cam_oy = camera[1];
    let cam_oz = camera[2];
    let llx = camera[3];
    let lly = camera[4];
    let llz = camera[5];
    let hx0 = camera[6];
    let hy0 = camera[7];
    let hz0 = camera[8];
    let vx0 = camera[9];
    let vy0 = camera[10];
    let vz0 = camera[11];
    let ux = camera[12];
    let uy = camera[13];
    let uz = camera[14];
    let vdx0 = camera[15];
    let vdy0 = camera[16];
    let vdz0 = camera[17];
    let lens_radius = camera[18];

    let mut acc_r = 0.0;
    let mut acc_g = 0.0;
    let mut acc_b = 0.0;

    let mut sample = 0u32;
    while sample < samples {
        let mut s = seed + (idx as u32) + sample * 12345u32 + 1u32;

        // 抗锯齿：像素内随机偏移
        s = gpu_rng_next(s);
        let ru = gpu_hash01(s);
        s = gpu_rng_next(s);
        let rv = gpu_hash01(s);
        let pu = (f32::cast_from(x as u32) + ru) / wf;
        // 与 CPU 渲染器对齐（render_rows 中 generate_ray(u, 1.0 - v)）：
        // 翻转 v 使输出缓冲第 0 行对应图像顶部，避免画面上下颠倒
        let pv = 1.0 - (f32::cast_from(y as u32) + rv) / hf;

        // 景深：均匀单位圆盘（cos/sin + sqrt 半径）
        s = gpu_rng_next(s);
        let a1 = gpu_hash01(s);
        s = gpu_rng_next(s);
        let a2 = gpu_hash01(s);
        let ang = a1 * 6.28318530718;
        let rad = a2.sqrt();
        let off_u = ang.cos() * rad * lens_radius;
        let off_v = ang.sin() * rad * lens_radius;

        // 生成射线
        let rox = cam_ox + ux * off_u + vdx0 * off_v;
        let roy = cam_oy + uy * off_u + vdy0 * off_v;
        let roz = cam_oz + uz * off_u + vdz0 * off_v;
        let ptx = llx + hx0 * pu + vx0 * pv - rox;
        let pty = lly + hy0 * pu + vy0 * pv - roy;
        let ptz = llz + hz0 * pu + vz0 * pv - roz;
        let inv_len = 1.0 / gpu_len(ptx, pty, ptz);
        let mut rdx = ptx * inv_len;
        let mut rdy = pty * inv_len;
        let mut rdz = ptz * inv_len;
        let mut rox2 = rox;
        let mut roy2 = roy;
        let mut roz2 = roz;

        // 路径追踪（递归展开为循环 + 俄罗斯轮盘赌）
        let mut cr = 1.0;
        let mut cg = 1.0;
        let mut cb = 1.0;
        let mut pr = 0.0;
        let mut pg = 0.0;
        let mut pb = 0.0;
        let mut depth: u32 = 0;
        let mut active = true;

        while active && depth < 50u32 {
            // ---- 求最近交点 ----
            let mut best_t = 1.0e30;
            let mut hnx = 0.0;
            let mut hny = 0.0;
            let mut hnz = 0.0;
            let mut hmt = 0.0;
            let mut har = 0.0;
            let mut hag = 0.0;
            let mut hab = 0.0;
            let mut hextra = 0.0;
            let mut hface = 0.0;

            let ns = sphere_count as usize;
            let mut i = 0usize;
            while i < ns {
                let b = i * 9;
                let scx = spheres[b];
                let scy = spheres[b + 1];
                let scz = spheres[b + 2];
                let sr = spheres[b + 3];
                let ocx = rox2 - scx;
                let ocy = roy2 - scy;
                let ocz = roz2 - scz;
                let a = gpu_dot(rdx, rdy, rdz, rdx, rdy, rdz);
                let half_b = ocx * rdx + ocy * rdy + ocz * rdz;
                let c = gpu_dot(ocx, ocy, ocz, ocx, ocy, ocz) - sr * sr;
                let disc = half_b * half_b - a * c;
                if disc > 0.0 {
                    let sd = disc.sqrt();
                    let mut t = (-half_b - sd) / a;
                    if t < 0.0001 || t > best_t {
                        t = (-half_b + sd) / a;
                    }
                    if t > 0.0001 && t < best_t {
                        best_t = t;
                        let ppx = rox2 + rdx * t;
                        let ppy = roy2 + rdy * t;
                        let ppz = roz2 + rdz * t;
                        let nx = (ppx - scx) / sr;
                        let ny = (ppy - scy) / sr;
                        let nz = (ppz - scz) / sr;
                        if gpu_dot(rdx, rdy, rdz, nx, ny, nz) < 0.0 {
                            hnx = nx;
                            hny = ny;
                            hnz = nz;
                            hface = 1.0;
                        } else {
                            hnx = -nx;
                            hny = -ny;
                            hnz = -nz;
                            hface = -1.0;
                        }
                        hmt = spheres[b + 4];
                        har = spheres[b + 5];
                        hag = spheres[b + 6];
                        hab = spheres[b + 7];
                        hextra = spheres[b + 8];
                    }
                }
                i += 1;
            }

            let np = plane_count as usize;
            let mut j = 0usize;
            while j < np {
                let b = j * 11;
                let ppx = planes[b];
                let ppy = planes[b + 1];
                let ppz = planes[b + 2];
                let pnx = planes[b + 3];
                let pny = planes[b + 4];
                let pnz = planes[b + 5];
                let denom = gpu_dot(pnx, pny, pnz, rdx, rdy, rdz);
                if denom.abs() > 0.000000001 {
                    let t = ((ppx - rox2) * pnx + (ppy - roy2) * pny + (ppz - roz2) * pnz) / denom;
                    if t > 0.0001 && t < best_t {
                        best_t = t;
                        if gpu_dot(rdx, rdy, rdz, pnx, pny, pnz) < 0.0 {
                            hnx = pnx;
                            hny = pny;
                            hnz = pnz;
                            hface = 1.0;
                        } else {
                            hnx = -pnx;
                            hny = -pny;
                            hnz = -pnz;
                            hface = -1.0;
                        }
                        hmt = planes[b + 6];
                        har = planes[b + 7];
                        hag = planes[b + 8];
                        hab = planes[b + 9];
                        hextra = planes[b + 10];
                    }
                }
                j += 1;
            }

            // ---- 未命中：背景渐变 ----
            if best_t >= 1.0e30 {
                let tt = 0.5 * (rdy + 1.0);
                let bg_r = 1.0 * (1.0 - tt) + 0.5 * tt;
                let bg_g = 1.0 * (1.0 - tt) + 0.7 * tt;
                let bg_b = 1.0 * (1.0 - tt) + 1.0 * tt;
                pr += cr * bg_r;
                pg += cg * bg_g;
                pb += cb * bg_b;
                active = false;
                break;
            }

            let hpx = rox2 + rdx * best_t;
            let hpy = roy2 + rdy * best_t;
            let hpz = roz2 + rdz * best_t;

            // ---- 直接光照（多光源 + 阴影射线） ----
            let nl = light_count as usize;
            let mut k = 0usize;
            while k < nl {
                let b = k * 8;
                let ltype = lights[b + 3];
                let lcr = lights[b + 4];
                let lcg = lights[b + 5];
                let lcb = lights[b + 6];
                let lint = lights[b + 7];
                let srox = hpx + hnx * 0.0001;
                let sroy = hpy + hny * 0.0001;
                let sroz = hpz + hnz * 0.0001;
                if ltype < 0.5 {
                    // 点光源
                    let tlx = lights[b] - hpx;
                    let tly = lights[b + 1] - hpy;
                    let tlz = lights[b + 2] - hpz;
                    let dist2 = gpu_dot(tlx, tly, tlz, tlx, tly, tlz);
                    let dist = dist2.sqrt();
                    let sdx = tlx / dist;
                    let sdy = tly / dist;
                    let sdz = tlz / dist;
                    let max_t = dist - 0.001;
                    // 阴影遮挡判断
                    let mut occl = false;
                    let mut a1 = 0usize;
                    while a1 < ns && !occl {
                        let sb = a1 * 9;
                        let scx = spheres[sb];
                        let scy = spheres[sb + 1];
                        let scz = spheres[sb + 2];
                        let sr = spheres[sb + 3];
                        let ocx = srox - scx;
                        let ocy = sroy - scy;
                        let ocz = sroz - scz;
                        let aa = gpu_dot(sdx, sdy, sdz, sdx, sdy, sdz);
                        let hb = ocx * sdx + ocy * sdy + ocz * sdz;
                        let cc = gpu_dot(ocx, ocy, ocz, ocx, ocy, ocz) - sr * sr;
                        let disc = hb * hb - aa * cc;
                        if disc > 0.0 {
                            let sd = disc.sqrt();
                            let mut t = (-hb - sd) / aa;
                            if t < 0.0001 || t > max_t {
                                t = (-hb + sd) / aa;
                            }
                            if t > 0.0001 && t < max_t {
                                occl = true;
                            }
                        }
                        a1 += 1;
                    }
                    let mut a2 = 0usize;
                    while a2 < np && !occl {
                        let sb = a2 * 11;
                        let ppx = planes[sb];
                        let ppy = planes[sb + 1];
                        let ppz = planes[sb + 2];
                        let pnx = planes[sb + 3];
                        let pny = planes[sb + 4];
                        let pnz = planes[sb + 5];
                        let denom = gpu_dot(pnx, pny, pnz, sdx, sdy, sdz);
                        if denom.abs() > 0.000000001 {
                            let t = ((ppx - srox) * pnx + (ppy - sroy) * pny + (ppz - sroz) * pnz) / denom;
                            if t > 0.0001 && t < max_t {
                                occl = true;
                            }
                        }
                        a2 += 1;
                    }
                    if !occl {
                        let ndotl = gpu_dot(hnx, hny, hnz, sdx, sdy, sdz);
                        if ndotl > 0.0 {
                            pr += cr * (lcr * (lint * ndotl / dist2));
                            pg += cg * (lcg * (lint * ndotl / dist2));
                            pb += cb * (lcb * (lint * ndotl / dist2));
                        }
                    }
                } else {
                    // 方向光（方向已归一化，阴影到无穷远）
                    let sdx = lights[b];
                    let sdy = lights[b + 1];
                    let sdz = lights[b + 2];
                    let max_t = 1.0e30;
                    let mut occl = false;
                    let mut a1 = 0usize;
                    while a1 < ns && !occl {
                        let sb = a1 * 9;
                        let scx = spheres[sb];
                        let scy = spheres[sb + 1];
                        let scz = spheres[sb + 2];
                        let sr = spheres[sb + 3];
                        let ocx = srox - scx;
                        let ocy = sroy - scy;
                        let ocz = sroz - scz;
                        let aa = gpu_dot(sdx, sdy, sdz, sdx, sdy, sdz);
                        let hb = ocx * sdx + ocy * sdy + ocz * sdz;
                        let cc = gpu_dot(ocx, ocy, ocz, ocx, ocy, ocz) - sr * sr;
                        let disc = hb * hb - aa * cc;
                        if disc > 0.0 {
                            let sd = disc.sqrt();
                            let mut t = (-hb - sd) / aa;
                            if t < 0.0001 || t > max_t {
                                t = (-hb + sd) / aa;
                            }
                            if t > 0.0001 && t < max_t {
                                occl = true;
                            }
                        }
                        a1 += 1;
                    }
                    let mut a2 = 0usize;
                    while a2 < np && !occl {
                        let sb = a2 * 11;
                        let ppx = planes[sb];
                        let ppy = planes[sb + 1];
                        let ppz = planes[sb + 2];
                        let pnx = planes[sb + 3];
                        let pny = planes[sb + 4];
                        let pnz = planes[sb + 5];
                        let denom = gpu_dot(pnx, pny, pnz, sdx, sdy, sdz);
                        if denom.abs() > 0.000000001 {
                            let t = ((ppx - srox) * pnx + (ppy - sroy) * pny + (ppz - sroz) * pnz) / denom;
                            if t > 0.0001 && t < max_t {
                                occl = true;
                            }
                        }
                        a2 += 1;
                    }
                    if !occl {
                        let ndotl = gpu_dot(hnx, hny, hnz, sdx, sdy, sdz);
                        if ndotl > 0.0 {
                            pr += cr * (lcr * (lint * ndotl));
                            pg += cg * (lcg * (lint * ndotl));
                            pb += cb * (lcb * (lint * ndotl));
                        }
                    }
                }
                k += 1;
            }

            // ---- 自发光材质 ----
            if hmt > 2.5 && hmt < 3.5 {
                pr += cr * har * hextra;
                pg += cg * hag * hextra;
                pb += cb * hab * hextra;
                active = false;
                break;
            }

            // ---- 俄罗斯轮盘赌 ----
            let mut cont = 1.0;
            if depth > 5u32 {
                s = gpu_rng_next(s);
                if gpu_hash01(s) > 0.65 {
                    active = false;
                    break;
                }
                cont = 1.0 / 0.65;
            }

            // ---- 材质散射 ----
            if hmt < 0.5 {
                // Lambertian：normal + 单位球内随机向量
                let mut found = false;
                while !found {
                    s = gpu_rng_next(s);
                    let rx = gpu_hash01(s) * 2.0 - 1.0;
                    s = gpu_rng_next(s);
                    let ry = gpu_hash01(s) * 2.0 - 1.0;
                    s = gpu_rng_next(s);
                    let rz = gpu_hash01(s) * 2.0 - 1.0;
                    let l2 = rx * rx + ry * ry + rz * rz;
                    if l2 > 0.00000001 && l2 <= 1.0 {
                        let il = 1.0 / l2.sqrt();
                        let dxx = hnx + rx * il;
                        let dyy = hny + ry * il;
                        let dzz = hnz + rz * il;
                        let dl = gpu_len(dxx, dyy, dzz);
                        rdx = dxx / dl;
                        rdy = dyy / dl;
                        rdz = dzz / dl;
                        found = true;
                    }
                }
                cr *= har * cont;
                cg *= hag * cont;
                cb *= hab * cont;
            } else if hmt < 1.5 {
                // Metal：反射 + fuzz 扰动
                let refl = 2.0 * gpu_dot(rdx, rdy, rdz, hnx, hny, hnz);
                let rfx = rdx - hnx * refl;
                let rfy = rdy - hny * refl;
                let rfz = rdz - hnz * refl;
                let mut found = false;
                while !found {
                    s = gpu_rng_next(s);
                    let rx = gpu_hash01(s) * 2.0 - 1.0;
                    s = gpu_rng_next(s);
                    let ry = gpu_hash01(s) * 2.0 - 1.0;
                    s = gpu_rng_next(s);
                    let rz = gpu_hash01(s) * 2.0 - 1.0;
                    let l2 = rx * rx + ry * ry + rz * rz;
                    if l2 > 0.00000001 && l2 <= 1.0 {
                        let il = 1.0 / l2.sqrt();
                        let dxx = rfx + rx * il * hextra;
                        let dyy = rfy + ry * il * hextra;
                        let dzz = rfz + rz * il * hextra;
                        let dl = gpu_len(dxx, dyy, dzz);
                        rdx = dxx / dl;
                        rdy = dyy / dl;
                        rdz = dzz / dl;
                        found = true;
                    }
                }
                if gpu_dot(rdx, rdy, rdz, hnx, hny, hnz) > 0.0 {
                    cr *= har;
                    cg *= hag;
                    cb *= hab;
                } else {
                    active = false;
                    break;
                }
            } else if hmt < 2.5 {
                // Dielectric：折射 / 全反射 / Schlick 菲涅尔
                let et = if hface > 0.0 { 1.0 / hextra } else { hextra };
                let cos_theta = (-gpu_dot(rdx, rdy, rdz, hnx, hny, hnz)).min(1.0);
                let sin_theta = (1.0 - cos_theta * cos_theta).sqrt();
                let cannot_refract = et * sin_theta > 1.0;
                let r0 = ((1.0 - et) / (1.0 + et)) * ((1.0 - et) / (1.0 + et));
                let sch = r0 + (1.0 - r0) * (1.0 - cos_theta) * (1.0 - cos_theta) * (1.0 - cos_theta) * (1.0 - cos_theta) * (1.0 - cos_theta);
                s = gpu_rng_next(s);
                if cannot_refract || sch > gpu_hash01(s) {
                    // 反射
                    let refl = 2.0 * gpu_dot(rdx, rdy, rdz, hnx, hny, hnz);
                    let rfx = rdx - hnx * refl;
                    let rfy = rdy - hny * refl;
                    let rfz = rdz - hnz * refl;
                    let dl = gpu_len(rfx, rfy, rfz);
                    rdx = rfx / dl;
                    rdy = rfy / dl;
                    rdz = rfz / dl;
                } else {
                    // 折射
                    let cth = (-gpu_dot(rdx, rdy, rdz, hnx, hny, hnz)).min(1.0);
                    let perp_x = (rdx + hnx * cth) * et;
                    let perp_y = (rdy + hny * cth) * et;
                    let perp_z = (rdz + hnz * cth) * et;
                    let plen2 = perp_x * perp_x + perp_y * perp_y + perp_z * perp_z;
                    let plen = -(1.0 - plen2).abs().sqrt();
                    let rfx = perp_x + hnx * plen;
                    let rfy = perp_y + hny * plen;
                    let rfz = perp_z + hnz * plen;
                    let dl = gpu_len(rfx, rfy, rfz);
                    rdx = rfx / dl;
                    rdy = rfy / dl;
                    rdz = rfz / dl;
                }
                // 衰减 1（透明）
            } else {
                // 其他类型（已处理 emissive）→ 终止
                active = false;
                break;
            }

            // 更新射线起点（沿法线偏移防自交）
            rox2 = hpx + hnx * 0.0001;
            roy2 = hpy + hny * 0.0001;
            roz2 = hpz + hnz * 0.0001;
            depth += 1;
        }

        acc_r += pr;
        acc_g += pg;
        acc_b += pb;
        sample += 1;
    }

    // 伽马校正（sqrt）并打包 RGBA 到单个 u32（cubecl-wgpu 不支持 Array<u8>）
    let inv_samples = 1.0 / f32::cast_from(samples);
    let or_ = (acc_r * inv_samples).sqrt() * 255.0;
    let og_ = (acc_g * inv_samples).sqrt() * 255.0;
    let ob_ = (acc_b * inv_samples).sqrt() * 255.0;
    let ri = u32::cast_from(or_.clamp(0.0, 255.0));
    let gi = u32::cast_from(og_.clamp(0.0, 255.0));
    let bi = u32::cast_from(ob_.clamp(0.0, 255.0));
    output[idx] = (ri << 24) | (gi << 16) | (bi << 8) | 255u32;
}

// ================= host 渲染入口 =================

fn div_ceil_u32(a: u32, b: u32) -> u32 {
    (a + b - 1) / b
}

/// 提交渲染任务，返回输出 buffer 句柄（读回前必须保持有效）。
/// 场景为空（无球体且无平面）时返回空输出。
fn launch_render(
    client: &ComputeClient<WgpuRuntime>,
    scene: &GpuScene,
    width: u32,
    height: u32,
    samples: u32,
    seed: u32,
) -> Result<Handle, String> {
    let pixels = width * height;
    let out_len = pixels as usize;
    if pixels == 0 || (scene.sphere_count == 0 && scene.plane_count == 0) {
        return Ok(client.empty(0));
    }

    let cam = scene.pack_camera(width, height);
    let cam_handle = client.create_from_slice(f32::as_bytes(&cam));
    let sph_handle = client.create_from_slice(f32::as_bytes(&scene.spheres));
    let pla_handle = client.create_from_slice(f32::as_bytes(&scene.planes));
    let lig_handle = client.create_from_slice(f32::as_bytes(&scene.lights));
    let out_handle = client.empty(out_len * 4);

    let count = div_ceil_u32(pixels, 256);
    unsafe {
        gpu_render_kernel::launch::<WgpuRuntime>(
            client,
            CubeCount::Static(count, 1, 1),
            CubeDim::new_1d(256),
            ArrayArg::from_raw_parts(cam_handle, 19),
            ArrayArg::from_raw_parts(sph_handle, scene.spheres.len()),
            ArrayArg::from_raw_parts(pla_handle, scene.planes.len()),
            ArrayArg::from_raw_parts(lig_handle, scene.lights.len()),
            ArrayArg::from_raw_parts(out_handle.clone(), out_len),
            width,
            height,
            samples.max(1),
            scene.sphere_count,
            scene.plane_count,
            scene.light_count,
            seed,
        );
    }
    Ok(out_handle)
}

/// 将 GPU 读回的打包 u32（R<<24|G<<16|B<<8|A）解包为 RGBA8 字节流。
fn unpack_packed_rgba(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    for c in raw.chunks_exact(4) {
        let v = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        out.push((v >> 24) as u8);
        out.push((v >> 16) as u8);
        out.push((v >> 8) as u8);
        out.push((v & 0xFF) as u8);
    }
    out
}

/// native 同步渲染整幅图像：返回 RGBA 像素缓冲（width * height * 4 字节）。
#[cfg(not(target_family = "wasm"))]
pub fn render_gpu(scene_json: &str, width: u32, height: u32, samples: u32) -> Result<Vec<u8>, String> {
    init_native()?;
    let scene = GpuScene::from_json(scene_json)?;
    let out_handle = launch_render(&client(), &scene, width, height, samples, 0x9E3779B9u32)?;
    if scene.sphere_count == 0 && scene.plane_count == 0 {
        return Ok(vec![0u8; (width * height) as usize * 4]);
    }
    let bytes = client().read_one(out_handle).map_err(|e| format!("读取 GPU 结果失败: {e:?}"))?;
    Ok(unpack_packed_rgba(&bytes))
}

/// wasm 异步渲染整幅图像：返回 RGBA 像素缓冲（width * height * 4 字节）。
#[cfg(target_family = "wasm")]
pub async fn render_gpu(scene_json: &str, width: u32, height: u32, samples: u32) -> Result<Vec<u8>, String> {
    init_wasm().await?;
    let scene = GpuScene::from_json(scene_json)?;
    let out_handle = launch_render(&client(), &scene, width, height, samples, 0x9E3779B9u32)?;
    if scene.sphere_count == 0 && scene.plane_count == 0 {
        return Ok(vec![0u8; (width * height) as usize * 4]);
    }
    let mut bytes = client()
        .read_async(vec![out_handle])
        .await
        .map_err(|e| format!("读取 GPU 结果失败: {e:?}"))?;
    Ok(unpack_packed_rgba(&bytes.remove(0)))
}
