//! 多核 CPU 路径追踪渲染核心（平台无关，可复用于 native / WASM）。
//!
//! 特性：
//! - 几何：球体（装入 BVH 加速结构）+ 无限平面
//! - 材质：漫反射（Lambertian）/ 金属镜面（Metal）/ 电介质折射（Dielectric）/ 自发光（Emissive）
//! - 光源：点光源 + 方向光（多光源直接光照 + 阴影射线）
//! - 相机：位置 / 朝向 / FOV / 景深（aperture + focus_dist）
//! - 抗锯齿：像素内随机采样
//! - 并行：rayon 按行块并行遍历像素，支持逐块进度回调

use rayon::prelude::*;
use serde::Deserialize;
use std::sync::atomic::{AtomicU32, Ordering};

// ================= 基础数学 =================

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Vec3 {
    pub fn new(x: f64, y: f64, z: f64) -> Self {
        Vec3 { x, y, z }
    }
    pub fn zero() -> Self {
        Vec3::new(0.0, 0.0, 0.0)
    }
    pub fn dot(self, o: Vec3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Vec3) -> Vec3 {
        Vec3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn length_squared(self) -> f64 {
        self.dot(self)
    }
    pub fn length(self) -> f64 {
        self.length_squared().sqrt()
    }
    pub fn normalize(self) -> Vec3 {
        let len = self.length();
        if len < 1e-12 {
            Vec3::zero()
        } else {
            self / len
        }
    }
    pub fn near_zero(self) -> bool {
        self.x.abs() < 1e-8 && self.y.abs() < 1e-8 && self.z.abs() < 1e-8
    }
    pub fn min_c(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x.min(o.x), self.y.min(o.y), self.z.min(o.z))
    }
    pub fn max_c(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x.max(o.x), self.y.max(o.y), self.z.max(o.z))
    }
}

impl std::ops::Add for Vec3 {
    type Output = Vec3;
    fn add(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}
impl std::ops::Sub for Vec3 {
    type Output = Vec3;
    fn sub(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}
impl std::ops::Mul<f64> for Vec3 {
    type Output = Vec3;
    fn mul(self, k: f64) -> Vec3 {
        Vec3::new(self.x * k, self.y * k, self.z * k)
    }
}
impl std::ops::Mul for Vec3 {
    type Output = Vec3;
    fn mul(self, o: Vec3) -> Vec3 {
        Vec3::new(self.x * o.x, self.y * o.y, self.z * o.z)
    }
}
impl std::ops::Div<f64> for Vec3 {
    type Output = Vec3;
    fn div(self, k: f64) -> Vec3 {
        Vec3::new(self.x / k, self.y / k, self.z / k)
    }
}
impl std::ops::AddAssign for Vec3 {
    fn add_assign(&mut self, o: Vec3) {
        *self = *self + o;
    }
}
impl std::ops::Neg for Vec3 {
    type Output = Vec3;
    fn neg(self) -> Vec3 {
        Vec3::new(-self.x, -self.y, -self.z)
    }
}

impl<'de> Deserialize<'de> for Vec3 {
    fn deserialize<D>(d: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let arr = <[f64; 3]>::deserialize(d)?;
        Ok(Vec3::new(arr[0], arr[1], arr[2]))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub origin: Vec3,
    pub dir: Vec3,
}

impl Ray {
    pub fn at(&self, t: f64) -> Vec3 {
        self.origin + self.dir * t
    }
}

// ================= 随机数（xorshift64*，无需外部依赖） =================

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(if seed == 0 { 0x9E3779B97F4A7C15 } else { seed })
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    /// 均匀 [0, 1)
    pub fn f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / 9007199254740992.0)
    }
    /// 单位球内均匀随机向量（rejection sampling）
    pub fn in_unit_sphere(&mut self) -> Vec3 {
        loop {
            let v = Vec3::new(self.f64() * 2.0 - 1.0, self.f64() * 2.0 - 1.0, self.f64() * 2.0 - 1.0);
            let l = v.length_squared();
            if 1e-8 < l && l <= 1.0 {
                return v / l.sqrt();
            }
        }
    }
    pub fn in_unit_disk(&mut self) -> Vec3 {
        loop {
            let p = Vec3::new(self.f64() * 2.0 - 1.0, self.f64() * 2.0 - 1.0, 0.0);
            if p.length_squared() < 1.0 {
                return p;
            }
        }
    }
}

// ================= 场景数据结构（serde 反序列化自 JSON） =================

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Material {
    Lambertian { albedo: Vec3 },
    Metal { albedo: Vec3, #[serde(default = "default_fuzz")] fuzz: f64 },
    Dielectric { #[serde(default = "default_ior")] ior: f64 },
    Emissive { color: Vec3, #[serde(default = "default_intensity")] intensity: f64 },
}

fn default_fuzz() -> f64 {
    0.0
}
fn default_ior() -> f64 {
    1.5
}
fn default_intensity() -> f64 {
    1.0
}
fn default_up() -> Vec3 {
    Vec3::new(0.0, 1.0, 0.0)
}
fn default_fov() -> f64 {
    60.0
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Sphere {
    pub center: Vec3,
    pub radius: f64,
    pub material: usize,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Plane {
    pub point: Vec3,
    pub normal: Vec3,
    pub material: usize,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Light {
    Point {
        position: Vec3,
        #[serde(default)] color: Vec3,
        #[serde(default = "default_intensity")] intensity: f64,
    },
    Directional {
        direction: Vec3,
        #[serde(default)] color: Vec3,
        #[serde(default = "default_intensity")] intensity: f64,
    },
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct CameraConfig {
    pub position: Vec3,
    pub look_at: Vec3,
    #[serde(default = "default_up")] pub up: Vec3,
    #[serde(default = "default_fov")] pub fov: f64,
    #[serde(default)] pub aperture: f64,
    #[serde(default)] pub focus_dist: Option<f64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Scene {
    pub camera: CameraConfig,
    pub materials: Vec<Material>,
    #[serde(default)] pub spheres: Vec<Sphere>,
    #[serde(default)] pub planes: Vec<Plane>,
    #[serde(default)] pub lights: Vec<Light>,
}

impl Scene {
    pub fn from_json(json: &str) -> Result<Scene, String> {
        serde_json::from_str(json).map_err(|e| e.to_string())
    }

    /// 内置演示场景（经典三球：红漫反射 / 金属 / 玻璃 + 地板 + 双光源）
    pub fn demo() -> Scene {
        serde_json::from_str(include_str!("demo_scene.json"))
            .expect("内置演示场景 JSON 必须合法")
    }
}

// ================= 加速结构：AABB + BVH（球体） =================

#[derive(Clone, Copy, Debug)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub fn new(a: Vec3, b: Vec3) -> Self {
        Aabb { min: a.min_c(b), max: a.max_c(b) }
    }
    pub fn surrounding(a: Aabb, b: Aabb) -> Aabb {
        Aabb { min: a.min.min_c(b.min), max: a.max.max_c(b.max) }
    }
    pub fn hit(&self, r: Ray, mut tmin: f64, mut tmax: f64) -> bool {
        // 逐轴 slab 测试
        let (mut t0, mut t1) = if r.dir.x.abs() < 1e-12 {
            if r.origin.x < self.min.x || r.origin.x > self.max.x { return false; }
            (tmin, tmax)
        } else {
            let inv = 1.0 / r.dir.x;
            let ta = (self.min.x - r.origin.x) * inv;
            let tb = (self.max.x - r.origin.x) * inv;
            (ta.min(tb), ta.max(tb))
        };
        if t0 > tmin { tmin = t0; }
        if t1 < tmax { tmax = t1; }
        if tmax <= tmin { return false; }

        if r.dir.y.abs() < 1e-12 {
            if r.origin.y < self.min.y || r.origin.y > self.max.y { return false; }
        } else {
            let inv = 1.0 / r.dir.y;
            let ta = (self.min.y - r.origin.y) * inv;
            let tb = (self.max.y - r.origin.y) * inv;
            t0 = ta.min(tb);
            t1 = ta.max(tb);
            if t0 > tmin { tmin = t0; }
            if t1 < tmax { tmax = t1; }
            if tmax <= tmin { return false; }
        }

        if r.dir.z.abs() < 1e-12 {
            if r.origin.z < self.min.z || r.origin.z > self.max.z { return false; }
        } else {
            let inv = 1.0 / r.dir.z;
            let ta = (self.min.z - r.origin.z) * inv;
            let tb = (self.max.z - r.origin.z) * inv;
            t0 = ta.min(tb);
            t1 = ta.max(tb);
            if t0 > tmin { tmin = t0; }
            if t1 < tmax { tmax = t1; }
            if tmax <= tmin { return false; }
        }
        true
    }
}

enum BvhNode {
    Branch { left: usize, right: usize, bounds: Aabb },
    Leaf { indices: Vec<usize>, bounds: Aabb },
}

pub struct Bvh {
    nodes: Vec<BvhNode>,
    root: usize,
}

impl Bvh {
    pub fn build(spheres: &[Sphere]) -> Bvh {
        if spheres.is_empty() {
            return Bvh { nodes: vec![], root: usize::MAX };
        }
        let mut indices: Vec<usize> = (0..spheres.len()).collect();
        let mut nodes = Vec::new();
        let root = build_node(spheres, &mut indices, &mut nodes);
        Bvh { nodes, root }
    }

    pub fn hit(&self, spheres: &[Sphere], r: Ray, tmin: f64, tmax: f64, hit: &mut Option<Hit>) {
        if self.root == usize::MAX {
            return;
        }
        self.hit_node(self.root, spheres, r, tmin, tmax, hit);
    }

    fn hit_node(&self, idx: usize, spheres: &[Sphere], r: Ray, tmin: f64, tmax: f64, best: &mut Option<Hit>) {
        let node = &self.nodes[idx];
        match node {
            BvhNode::Branch { left, right, bounds } => {
                if !bounds.hit(r, tmin, tmax) {
                    return;
                }
                self.hit_node(*left, spheres, r, tmin, tmax, best);
                let cur_t = best.as_ref().map(|h| h.t).unwrap_or(tmax);
                self.hit_node(*right, spheres, r, tmin, cur_t, best);
            }
            BvhNode::Leaf { indices, bounds } => {
                if !bounds.hit(r, tmin, tmax) {
                    return;
                }
                for &i in indices {
                    if let Some(t) = sphere_hit(&spheres[i], r, tmin, tmax) {
                        if best.as_ref().map(|h| t < h.t).unwrap_or(true) {
                            *best = Some(Hit::from_sphere(&spheres[i], r, t));
                        }
                    }
                }
            }
        }
    }
}

fn sphere_aabb(s: &Sphere) -> Aabb {
    Aabb::new(s.center - Vec3::new(s.radius, s.radius, s.radius), s.center + Vec3::new(s.radius, s.radius, s.radius))
}

fn build_node(spheres: &[Sphere], indices: &mut [usize], nodes: &mut Vec<BvhNode>) -> usize {
    let bounds = indices.iter().fold(
        Aabb::new(spheres[indices[0]].center, spheres[indices[0]].center),
        |acc, &i| Aabb::surrounding(acc, sphere_aabb(&spheres[i])),
    );

    if indices.len() <= 4 {
        nodes.push(BvhNode::Leaf { indices: indices.to_vec(), bounds });
        return nodes.len() - 1;
    }

    // 选择跨度最大的轴，按中心排序后二分
    let extent = bounds.max - bounds.min;
    let axis = if extent.x >= extent.y && extent.x >= extent.z {
        0
    } else if extent.y >= extent.z {
        1
    } else {
        2
    };
    indices.sort_by(|&a, &b| {
        let ca = sphere_center_axis(&spheres[a], axis);
        let cb = sphere_center_axis(&spheres[b], axis);
        ca.partial_cmp(&cb).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mid = indices.len() / 2;
    let (left_part, right_part) = indices.split_at_mut(mid);
    let left = build_node(spheres, left_part, nodes);
    let right = build_node(spheres, right_part, nodes);
    nodes.push(BvhNode::Branch { left, right, bounds });
    nodes.len() - 1
}

fn sphere_center_axis(s: &Sphere, axis: usize) -> f64 {
    match axis {
        0 => s.center.x,
        1 => s.center.y,
        _ => s.center.z,
    }
}

fn sphere_hit(s: &Sphere, r: Ray, tmin: f64, tmax: f64) -> Option<f64> {
    let oc = r.origin - s.center;
    let a = r.dir.length_squared();
    let half_b = oc.dot(r.dir);
    let c = oc.length_squared() - s.radius * s.radius;
    let disc = half_b * half_b - a * c;
    if disc < 0.0 {
        return None;
    }
    let sqrt_d = disc.sqrt();
    let mut t = (-half_b - sqrt_d) / a;
    if t < tmin || t > tmax {
        t = (-half_b + sqrt_d) / a;
    }
    if t < tmin || t > tmax {
        return None;
    }
    Some(t)
}

fn plane_hit(p: &Plane, r: Ray, tmin: f64, tmax: f64) -> Option<f64> {
    let denom = p.normal.dot(r.dir);
    if denom.abs() < 1e-9 {
        return None;
    }
    let t = (p.point - r.origin).dot(p.normal) / denom;
    if t > tmin && t < tmax {
        Some(t)
    } else {
        None
    }
}

// ================= 交点与材质 =================

#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub t: f64,
    pub point: Vec3,
    pub normal: Vec3,
    pub material: usize,
    pub front_face: bool,
}

impl Hit {
    fn from_sphere(s: &Sphere, r: Ray, t: f64) -> Hit {
        let point = r.at(t);
        let outward = (point - s.center) / s.radius;
        let front_face = r.dir.dot(outward) < 0.0;
        let normal = if front_face { outward } else { -outward };
        Hit { t, point, normal, material: s.material, front_face }
    }
    fn from_plane(p: &Plane, r: Ray, t: f64) -> Hit {
        let point = r.at(t);
        let front_face = r.dir.dot(p.normal) < 0.0;
        let normal = if front_face { p.normal } else { -p.normal };
        Hit { t, point, normal, material: p.material, front_face }
    }
}

/// 求场景最近交点（球体走 BVH，平面逐一遍历）
fn hit_world(scene: &Scene, bvh: &Bvh, r: Ray, tmin: f64, tmax: f64) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    bvh.hit(&scene.spheres, r, tmin, tmax, &mut best);
    let cur_t = best.as_ref().map(|h| h.t).unwrap_or(tmax);
    for p in &scene.planes {
        if let Some(t) = plane_hit(p, r, tmin, cur_t) {
            best = Some(Hit::from_plane(p, r, t));
        }
    }
    best
}

/// 是否被物体遮挡（阴影射线测试）
fn occluded(scene: &Scene, bvh: &Bvh, r: Ray, max_t: f64) -> bool {
    hit_world(scene, bvh, r, 1e-4, max_t).is_some()
}

fn reflect(v: Vec3, n: Vec3) -> Vec3 {
    v - n * (2.0 * v.dot(n))
}

fn refract(uv: Vec3, n: Vec3, etai_over_etat: f64) -> Vec3 {
    let cos_theta = (-uv).dot(n).min(1.0);
    let r_out_perp = (uv + n * cos_theta) * etai_over_etat;
    let r_out_parallel = n * (-(1.0 - r_out_perp.length_squared()).abs().sqrt());
    r_out_perp + r_out_parallel
}

fn schlick(cosine: f64, ior: f64) -> f64 {
    let r0 = ((1.0 - ior) / (1.0 + ior)).powi(2);
    r0 + (1.0 - r0) * (1.0 - cosine).powi(5)
}

/// 材质散射：返回 (衰减颜色, 出射光线)；None 表示吸收终止
fn scatter(mat: &Material, rng: &mut Rng, hit: &Hit, ray_in: Ray) -> Option<(Vec3, Ray)> {
    match *mat {
        Material::Lambertian { albedo } => {
            let dir = (hit.normal + rng.in_unit_sphere()).normalize();
            Some((albedo, Ray { origin: hit.point + hit.normal * 1e-4, dir }))
        }
        Material::Metal { albedo, fuzz } => {
            let reflected = reflect(ray_in.dir.normalize(), hit.normal);
            let dir = (reflected + rng.in_unit_sphere() * fuzz).normalize();
            if dir.dot(hit.normal) > 0.0 {
                Some((albedo, Ray { origin: hit.point + hit.normal * 1e-4, dir }))
            } else {
                None
            }
        }
        Material::Dielectric { ior } => {
            let et = if hit.front_face { 1.0 / ior } else { ior };
            let cos_theta = (-ray_in.dir.normalize()).dot(hit.normal).min(1.0);
            let sin_theta = (1.0 - cos_theta * cos_theta).sqrt();
            let cannot_refract = et * sin_theta > 1.0;
            let dir = if cannot_refract || schlick(cos_theta, et) > rng.f64() {
                reflect(ray_in.dir.normalize(), hit.normal).normalize()
            } else {
                refract(ray_in.dir.normalize(), hit.normal, et).normalize()
            };
            Some((Vec3::new(1.0, 1.0, 1.0), Ray { origin: hit.point + hit.normal * 1e-4, dir }))
        }
        Material::Emissive { .. } => None,
    }
}

/// 多光源直接光照（含阴影）
fn direct_light(scene: &Scene, bvh: &Bvh, hit: &Hit, rng: &mut Rng) -> Vec3 {
    let mut sum = Vec3::zero();
    for light in &scene.lights {
        match *light {
            Light::Point { position, color, intensity } => {
                let to_light = position - hit.point;
                let dist = to_light.length();
                let dir = to_light / dist;
                let shadow = Ray { origin: hit.point + hit.normal * 1e-4, dir };
                if !occluded(scene, bvh, shadow, dist - 1e-3) {
                    let ndotl = hit.normal.dot(dir).max(0.0);
                    sum += color * (intensity * ndotl / (dist * dist));
                }
            }
            Light::Directional { direction, color, intensity } => {
                let dir = direction.normalize();
                let shadow = Ray { origin: hit.point + hit.normal * 1e-4, dir };
                if !occluded(scene, bvh, shadow, f64::INFINITY) {
                    let ndotl = hit.normal.dot(dir).max(0.0);
                    sum += color * (intensity * ndotl);
                }
            }
        }
    }
    let _ = rng;
    sum
}

const MAX_DEPTH: usize = 50;

/// 追踪一条路径
fn trace(scene: &Scene, bvh: &Bvh, rng: &mut Rng, ray: Ray, depth: usize) -> Vec3 {
    if depth >= MAX_DEPTH {
        return Vec3::zero();
    }
    let Some(hit) = hit_world(scene, bvh, ray, 1e-4, f64::INFINITY) else {
        // 背景渐变（天蓝 -> 白）
        let t = 0.5 * (ray.dir.normalize().y + 1.0);
        return Vec3::new(1.0, 1.0, 1.0) * (1.0 - t) + Vec3::new(0.5, 0.7, 1.0) * t;
    };

    let mat = scene.materials[hit.material];
    let mut color = direct_light(scene, bvh, &hit, rng);

    if let Material::Emissive { color: c, intensity } = mat {
        color += c * intensity;
    }

    // 俄罗斯轮盘赌：深度较深时随机终止，控制方差
    let mut continuation = 1.0;
    if depth > 5 {
        let p = 0.65;
        if rng.f64() > p {
            return color;
        }
        continuation = 1.0 / p;
    }

    if let Some((attenuation, new_ray)) = scatter(&mat, rng, &hit, ray) {
        color += attenuation * trace(scene, bvh, rng, new_ray, depth + 1) * continuation;
    }
    color
}

// ================= 相机 =================

pub struct Camera {
    origin: Vec3,
    lower_left: Vec3,
    horizontal: Vec3,
    vertical: Vec3,
    u: Vec3,
    v: Vec3,
    lens_radius: f64,
}

impl Camera {
    pub fn from(cfg: &CameraConfig, aspect: f64) -> Camera {
        let theta = cfg.fov.to_radians();
        let h = (theta * 0.5).tan();
        let viewport_height = 2.0 * h;
        let viewport_width = aspect * viewport_height;

        let w = (cfg.position - cfg.look_at).normalize();
        let u = cfg.up.cross(w).normalize();
        let v = w.cross(u);

        let focus_dist = cfg.focus_dist.unwrap_or_else(|| (cfg.position - cfg.look_at).length());
        let origin = cfg.position;
        let horizontal = u * viewport_width * focus_dist;
        let vertical = v * viewport_height * focus_dist;
        let lower_left = origin - horizontal * 0.5 - vertical * 0.5 - w * focus_dist;
        let lens_radius = cfg.aperture * 0.5;

        Camera { origin, lower_left, horizontal, vertical, u, v, lens_radius }
    }

    pub fn generate_ray(&self, u: f64, v: f64, rng: &mut Rng) -> Ray {
        let rd = rng.in_unit_disk() * self.lens_radius;
        let offset = self.u * rd.x + self.v * rd.y;
        let dir = (self.lower_left + self.horizontal * u + self.vertical * v - self.origin - offset).normalize();
        Ray { origin: self.origin + offset, dir }
    }
}

// ================= 渲染主流程（rayon 并行） =================

/// 将线性颜色做伽马校正并转 u8
fn to_byte(c: f64) -> u8 {
    // 曝光因子 0.5：默认场景背景渐变偏亮，整体乘 0.5 后再 gamma，避免过曝
    // （与 GPU gpu_raytracer.rs 的曝光处理保持一致）
    let c = if c > 0.0 { (c * 0.5).sqrt() } else { 0.0 }; // gamma 2.0
    let c = (c * 255.0).round();
    c.clamp(0.0, 255.0) as u8
}

/// 渲染整幅图像。
/// `on_progress(y_end, width, rgba_rows)`：每完成一批行调用一次，
/// 传入【已渲染的行数】以及【从顶部开始的已渲染 RGBA 字节】，
/// 供网页端做 Canvas 实时显示。
pub fn render_with_callback<F>(scene: &Scene, width: u32, height: u32, samples: u32, on_progress: F) -> Vec<u8>
where
    F: Fn(u32, u32, &[u8]) + Sync,
{
    let w = width as usize;
    let h = height as usize;
    let samples = samples.max(1) as usize;
    let mut buffer = vec![0u8; w * h * 4];

    if w == 0 || h == 0 || scene.materials.is_empty() {
        return buffer;
    }

    let camera = Camera::from(&scene.camera, w as f64 / h as f64);
    let bvh = Bvh::build(&scene.spheres);

    let block_h = 16usize;
    let completed_rows = AtomicU32::new(0);

    // 按行块处理：块间顺序（保证进度回调有序），块内 rayon 并行
    let rows: Vec<usize> = (0..h).collect();
    for chunk in rows.chunks(block_h) {
        let local_rows: Vec<usize> = chunk.to_vec();
        let row_buffers: Vec<(usize, Vec<u8>)> = local_rows
            .par_iter()
            .map(|&y| {
                let mut rng = Rng::new(((y as u64) + 1).wrapping_mul(0x9E3779B97F4A7C15));
                let mut row = Vec::with_capacity(w * 4);
                for x in 0..w {
                    let mut color = Vec3::zero();
                    for _ in 0..samples {
                        let u = (x as f64 + rng.f64()) / w as f64;
                        let v = (y as f64 + rng.f64()) / h as f64;
                        // 翻转 v 使图像第 0 行在顶部
                        let ray = camera.generate_ray(u, 1.0 - v, &mut rng);
                        color += trace(scene, &bvh, &mut rng, ray, 0);
                    }
                    color = color / samples as f64;
                    row.push(to_byte(color.x));
                    row.push(to_byte(color.y));
                    row.push(to_byte(color.z));
                    row.push(255);
                }
                (y, row)
            })
            .collect();

        for (y, row) in row_buffers {
            let off = y * w * 4;
            buffer[off..off + w * 4].copy_from_slice(&row);
        }
        let done = completed_rows.fetch_add(chunk.len() as u32, Ordering::SeqCst) + chunk.len() as u32;
        on_progress(done, w as u32, &buffer[..done as usize * w * 4]);
    }

    buffer
}

/// 无进度回调版本（native / 简单调用）
pub fn render(scene: &Scene, width: u32, height: u32, samples: u32) -> Vec<u8> {
    render_with_callback(scene, width, height, samples, |_, _, _| {})
}

/// 渲染 [y_start, y_end) 行范围，返回该范围的 RGBA 字节（行数 * width * 4）。
/// 供 WASM 端分批调用实现 Canvas 实时显示（JS 回调函数无法跨 rayon 线程传递，
/// 改用"分块渲染 + 主线程逐批绘制"模式，与 wasm-bindgen-rayon 官方 demo 一致）。
/// `height` 为整幅图像高度，用于计算相机宽高比。
pub fn render_rows(scene: &Scene, width: u32, height: u32, y_start: u32, y_end: u32, samples: u32) -> Vec<u8> {
    let w = width as usize;
    let y0 = y_start.min(height) as usize;
    let y1 = y_end.min(height).max(y0 as u32) as usize;
    let h = y1 - y0;
    let samples = samples.max(1) as usize;
    let mut out = vec![0u8; w * h * 4];

    if w == 0 || h == 0 || scene.materials.is_empty() {
        return out;
    }

    let camera = Camera::from(&scene.camera, w as f64 / height.max(1) as f64);
    let bvh = Bvh::build(&scene.spheres);

    let rows: Vec<usize> = (y0..y1).collect();
    let row_buffers: Vec<Vec<u8>> = rows
        .par_iter()
        .map(|&y| {
            let mut rng = Rng::new(((y as u64) + 1).wrapping_mul(0x9E3779B97F4A7C15));
            let mut row = Vec::with_capacity(w * 4);
            for x in 0..w {
                let mut color = Vec3::zero();
                for _ in 0..samples {
                    let u = (x as f64 + rng.f64()) / w as f64;
                    let v = (y as f64 + rng.f64()) / height.max(1) as f64;
                    // 翻转 v 使图像第 0 行在顶部
                    let ray = camera.generate_ray(u, 1.0 - v, &mut rng);
                    color += trace(scene, &bvh, &mut rng, ray, 0);
                }
                color = color / samples as f64;
                row.push(to_byte(color.x));
                row.push(to_byte(color.y));
                row.push(to_byte(color.z));
                row.push(255);
            }
            row
        })
        .collect();

    for (i, row) in row_buffers.into_iter().enumerate() {
        out[i * w * 4..(i + 1) * w * 4].copy_from_slice(&row);
    }
    out
}

/// 把 RGBA 缓冲写成 PPM（本地调试用）
pub fn write_ppm(path: &str, width: u32, height: u32, rgba: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut out = std::fs::File::create(path)?;
    write!(out, "P3\n{} {}\n255\n", width, height)?;
    for px in rgba.chunks_exact(4) {
        writeln!(out, "{} {} {}", px[0], px[1], px[2])?;
    }
    Ok(())
}
