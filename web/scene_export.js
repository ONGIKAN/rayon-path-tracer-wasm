// ============================================================
// 场景导出模块（纯函数，无 three.js / DOM 依赖，可在 Node 中直接测试）
//
// 职责：把编辑器中的"纯数据场景对象列表"转换为路径追踪渲染器
// （Rust 侧 Scene::from_json，见 src/raytracer.rs）兼容的场景 JSON。
//
// 输入 items 元素结构（由 editor.js 从 three.js 场景提取）：
//   { kind: 'sphere', position: [x,y,z], radius: number,
//     material: { type:'auto'|'lambertian'|'metal'|'dielectric'|'emissive',
//                 color:[r,g,b], metalness, roughness, transmission, ior,
//                 emissive:[r,g,b], emissiveIntensity } }
//   { kind: 'plane', position: [x,y,z], normal: [x,y,z], material: {...} }
//   { kind: 'pointLight', position: [x,y,z], color: [r,g,b], intensity: number }
//   { kind: 'directionalLight', direction: [x,y,z], color: [r,g,b], intensity: number }
//
// 输出：渲染器 Scene JSON（camera / materials / spheres / planes / lights）
// ============================================================

const clamp01 = (v) => Math.min(1, Math.max(0, v));
const isBlack = (c) => !c || (c[0] < 0.01 && c[1] < 0.01 && c[2] < 0.01);

// three.js 标准材质参数 -> 路径追踪器材质（映射规则见 README "材质映射"）
export function materialToRenderer(m) {
  const type = (m.type || "auto").toLowerCase();
  const color = m.color || [0.8, 0.8, 0.8];

  switch (type) {
    case "lambertian":
      return { type: "lambertian", albedo: color };
    case "metal":
      // three roughness(0光滑~1粗糙) 直接映射为渲染器 fuzz(0镜面~1粗糙)
      return { type: "metal", albedo: color, fuzz: clamp01(m.roughness ?? 0.1) };
    case "dielectric":
      return { type: "dielectric", ior: m.ior ?? 1.5 };
    case "emissive":
      return {
        type: "emissive",
        color: m.emissive || color,
        intensity: m.emissiveIntensity ?? 1,
      };
    default:
      // type = 'auto'：按 three 标准材质参数推导
      if ((m.emissiveIntensity ?? 0) > 0.01 && !isBlack(m.emissive)) {
        return { type: "emissive", color: m.emissive, intensity: m.emissiveIntensity };
      }
      if ((m.metalness ?? 0) > 0.5) {
        return { type: "metal", albedo: color, fuzz: clamp01(m.roughness ?? 0.1) };
      }
      if ((m.transmission ?? 0) > 0.1) {
        return { type: "dielectric", ior: m.ior ?? 1.5 };
      }
      return { type: "lambertian", albedo: color };
  }
}

// 场景对象列表 -> 渲染器 Scene JSON
// 相同材质自动去重复用（materials 数组按索引引用）
export function sceneToRendererJson({ camera, items }) {
  const materials = [];
  const materialIndex = new Map();

  const getMaterialIndex = (mat) => {
    const key = JSON.stringify(mat);
    if (materialIndex.has(key)) return materialIndex.get(key);
    const idx = materials.length;
    materials.push(materialToRenderer(mat));
    materialIndex.set(key, idx);
    return idx;
  };

  const spheres = [];
  const planes = [];
  const lights = [];

  for (const it of items) {
    switch (it.kind) {
      case "sphere":
        spheres.push({
          center: it.position,
          radius: it.radius,
          material: getMaterialIndex(it.material),
        });
        break;
      case "plane":
        planes.push({
          point: it.position,
          normal: it.normal,
          material: getMaterialIndex(it.material),
        });
        break;
      case "pointLight":
        lights.push({
          type: "point",
          position: it.position,
          color: it.color,
          intensity: it.intensity,
        });
        break;
      case "directionalLight":
        lights.push({
          type: "directional",
          direction: it.direction,
          color: it.color,
          intensity: it.intensity,
        });
        break;
      default:
        break;
    }
  }

  return { camera, materials, spheres, planes, lights };
}

// 渲染器默认场景（无几何时至少保证能渲染，防止纯黑）
export function defaultSceneJson() {
  return {
    camera: {
      position: [0, 1.5, 5],
      look_at: [0, 0.5, 0],
      up: [0, 1, 0],
      fov: 60,
      aperture: 0,
      focus_dist: 5,
    },
    materials: [
      { type: "lambertian", albedo: [0.8, 0.3, 0.3] },
      { type: "lambertian", albedo: [0.72, 0.72, 0.72] },
    ],
    spheres: [
      { center: [0, 0.5, 0], radius: 0.5, material: 0 },
    ],
    planes: [{ point: [0, 0, 0], normal: [0, 1, 0], material: 1 }],
    lights: [
      { type: "point", position: [0, 4, 2], color: [1, 1, 1], intensity: 20 },
    ],
  };
}
