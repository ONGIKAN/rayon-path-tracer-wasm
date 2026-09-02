// ============================================================
// three.js 3D 场景编辑器主逻辑
// - 可视化编辑：球体 / 平面 / 点光源 / 方向光，拖拽变换 + 参数面板
// - 材质编辑：映射到路径追踪器 JSON（见 scene_export.js）
// - 渲染：导出场景 JSON -> WASM render_scene_rows 分块渲染（CPU, pkg/）
//         或 render_scene_gpu 整幅渲染（GPU, pkg_gpu/ 动态 import）
// ============================================================
import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { TransformControls } from "three/addons/controls/TransformControls.js";
import init, { initThreadPool, render_scene_rows } from "../pkg/rayon_path_tracer.js";
import { sceneToRendererJson } from "./scene_export.js";

// GPU（cubecl/WebGPU）产物为独立 WASM（pkg_gpu/），经动态 import 懒加载，
// 避免与 CPU 产物（wasm-bindgen-rayon, atomics）在静态加载阶段互相干扰
let gpuApi = null; // { gpu_init, render_scene_gpu } | null

/* ---------------- DOM ---------------- */
const $ = (id) => document.getElementById(id);
const dom = {
  statusDot: $("statusDot"), statusText: $("statusText"),
  paramW: $("paramW"), paramH: $("paramH"), paramSamples: $("paramSamples"), paramThreads: $("paramThreads"),
  modeCpu: $("modeCpu"), modeGpu: $("modeGpu"),
  btnRender: $("btnRender"), progressWrap: $("progressWrap"), progressFill: $("progressFill"), progressText: $("progressText"),
  objList: $("objList"), emptyHint: $("emptyHint"),
  btnAddSphere: $("btnAddSphere"), btnAddPlane: $("btnAddPlane"), btnAddPoint: $("btnAddPoint"), btnAddDir: $("btnAddDir"),
  modeTranslate: $("modeTranslate"), modeRotate: $("modeRotate"), modeScale: $("modeScale"),
  propSection: $("propSection"), propTitle: $("propTitle"), propName: $("propName"),
  propPosX: $("propPosX"), propPosY: $("propPosY"), propPosZ: $("propPosZ"),
  propRadius: $("propRadius"), propRadiusRow: $("propRadiusRow"), propNormalRow: $("propNormalRow"), propNormalText: $("propNormalText"),
  matSection: $("matSection"), matType: $("matType"),
  matColor: $("matColor"),
  matMetal: $("matMetal"), matMetalVal: $("matMetalVal"),
  matRough: $("matRough"), matRoughVal: $("matRoughVal"),
  matTrans: $("matTrans"), matTransVal: $("matTransVal"),
  matIor: $("matIor"),
  matEmiColor: $("matEmiColor"), matEmiInt: $("matEmiInt"),
  matOpacity: $("matOpacity"), matOpacityVal: $("matOpacityVal"),
  matMapHint: $("matMapHint"),
  lightSection: $("lightSection"), lightColor: $("lightColor"), lightIntensity: $("lightIntensity"),
  camFov: $("camFov"), camAperture: $("camAperture"), camFocusDist: $("camFocusDist"),
  viewport: $("viewport"), resultWrap: $("resultWrap"), resultArea: $("resultArea"),
  resultPlaceholder: $("resultPlaceholder"), resultCanvas: $("resultCanvas"), resultStatus: $("resultStatus"),
  tabEditBtn: $("tabEditBtn"), tabResultBtn: $("tabResultBtn"), panelEdit: $("panelEdit"), panelResult: $("panelResult"),
  previewCanvas: $("previewCanvas"), previewArea: $("previewArea"), previewPlaceholder: $("previewPlaceholder"), previewStatus: $("previewStatus"),
  previewRes: $("previewRes"), previewSamples: $("previewSamples"), previewMode: $("previewMode"),
  btnPreviewPause: $("btnPreviewPause"),
};

/* ---------------- three.js 基础 ---------------- */
const renderer = new THREE.WebGLRenderer({ antialias: true });
renderer.setPixelRatio(window.devicePixelRatio);
renderer.shadowMap.enabled = true;
dom.viewport.appendChild(renderer.domElement);

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x14161d);

const camera = new THREE.PerspectiveCamera(60, 1, 0.01, 1000);
camera.position.set(0, 1.8, 5);

const controls = new OrbitControls(camera, renderer.domElement);
controls.target.set(0, 0.5, 0);
controls.enableDamping = true;
controls.addEventListener("change", () => schedulePreview(300));

// 灯光辅助与地面网格
scene.add(new THREE.AmbientLight(0xffffff, 0.35));
const grid = new THREE.GridHelper(12, 12, 0x3a4152, 0x262b38);
scene.add(grid);
const axes = new THREE.AxesHelper(2);
scene.add(axes);

// 变换工具
const transform = new TransformControls(camera, renderer.domElement);
transform.addEventListener("dragging-changed", (e) => {
  controls.enabled = !e.value;
  if (e.value) transform.updateMatrixWorld();
});
transform.addEventListener("objectChange", () => {
  if (selected) refreshPropPanel();
  schedulePreview(300);
});
scene.add(transform);

// 场景对象容器（几何 + 灯光）
const itemsGroup = new THREE.Group();
scene.add(itemsGroup);

/* ---------------- 状态 ---------------- */
let selected = null;          // 当前选中对象（three Object3D）
let objCounters = { sphere: 0, plane: 0, pointLight: 0, directionalLight: 0 };
let wasmReady = false;
let gpuReady = false;
let bootThreads = 0;
let rendering = false;
let renderMode = "cpu"; // "cpu" | "gpu"
let previewBusy = false;   // 预览渲染进行中（防止并发）
let previewPending = false; // 预览渲染期间又有新请求，标记待补渲
let previewPaused = false;  // 用户手动暂停自动预览刷新
let previewTimer = null;   // 防抖定时器

/* ---------------- 状态栏 ---------------- */
function setStatus(text, state) {
  dom.statusText.textContent = text;
  dom.statusDot.className = "dot " + (state || "ready");
}

/* ---------------- 对象命名 ---------------- */
function makeName(kind) {
  objCounters[kind] += 1;
  const label = { sphere: "球体", plane: "平面", pointLight: "点光源", directionalLight: "方向光" }[kind];
  return `${label} ${objCounters[kind]}`;
}

/* ---------------- three 材质 -> 渲染器材质 ---------------- */
function extractMaterial(mat) {
  return {
    type: mat.userData.materialType || "auto",
    color: [mat.color.r, mat.color.g, mat.color.b],
    metalness: mat.metalness,
    roughness: mat.roughness,
    transmission: mat.transmission,
    ior: mat.ior,
    emissive: [mat.emissive.r, mat.emissive.g, mat.emissive.b],
    emissiveIntensity: mat.emissiveIntensity,
  };
}

/* ---------------- 渲染器材质 -> three 材质 ---------------- */
function materialFromRenderer(m) {
  const color = new THREE.Color(m.albedo ? m.albedo[0] : 0.8, m.albedo ? m.albedo[1] : 0.8, m.albedo ? m.albedo[2] : 0.8);
  const mat = new THREE.MeshPhysicalMaterial({ color });
  switch (m.type) {
    case "lambertian":
      mat.metalness = 0; mat.roughness = 0.85;
      mat.userData.materialType = "lambertian";
      break;
    case "metal":
      mat.metalness = 1; mat.roughness = m.fuzz ?? 0.1;
      mat.userData.materialType = "metal";
      break;
    case "dielectric":
      mat.transmission = 1; mat.ior = m.ior ?? 1.5; mat.roughness = 0.05; mat.metalness = 0;
      mat.userData.materialType = "dielectric";
      break;
    case "emissive":
      mat.emissive = new THREE.Color(m.color ? m.color[0] : 1, m.color ? m.color[1] : 1, m.color ? m.color[2] : 1);
      mat.emissiveIntensity = m.intensity ?? 1;
      mat.userData.materialType = "emissive";
      break;
    default:
      mat.userData.materialType = "auto";
  }
  return mat;
}

/* ---------------- 从渲染器 JSON 构建 three 场景 ---------------- */
function buildSceneFromJson(sceneJson) {
  // 清空
  while (itemsGroup.children.length) {
    const c = itemsGroup.children[0];
    itemsGroup.remove(c);
    disposeObj(c);
  }
  objCounters = { sphere: 0, plane: 0, pointLight: 0, directionalLight: 0 };

  if (!sceneJson) sceneJson = { materials: [], spheres: [], planes: [], lights: [] };

  const materials = (sceneJson.materials || []).map(materialFromRenderer);

  for (const s of sceneJson.spheres || []) {
    const mesh = new THREE.Mesh(new THREE.SphereGeometry(1, 32, 16), materials[s.material] || materials[0]);
    mesh.position.set(s.center[0], s.center[1], s.center[2]);
    mesh.scale.setScalar(s.radius || 0.5);
    mesh.userData.kind = "sphere";
    mesh.userData.objName = makeName("sphere");
    itemsGroup.add(mesh);
  }
  for (const p of sceneJson.planes || []) {
    const mesh = new THREE.Mesh(new THREE.PlaneGeometry(8, 8), materials[p.material] || materials[0]);
    mesh.position.set(p.point[0], p.point[1], p.point[2]);
    // 默认法线 +Z -> 目标法线
    const q = new THREE.Quaternion().setFromUnitVectors(new THREE.Vector3(0, 0, 1), new THREE.Vector3(...p.normal).normalize());
    mesh.quaternion.copy(q);
    mesh.userData.kind = "plane";
    mesh.userData.objName = makeName("plane");
    itemsGroup.add(mesh);
  }
  for (const l of sceneJson.lights || []) {
    if (l.type === "point") {
      addPointLightAt(l.position, l.color, l.intensity);
    } else if (l.type === "directional") {
      addDirLightAt(l.direction, l.color, l.intensity);
    }
  }

  // 相机
  const cam = sceneJson.camera || {};
  if (cam.position) camera.position.set(cam.position[0], cam.position[1], cam.position[2]);
  if (cam.look_at) controls.target.set(cam.look_at[0], cam.look_at[1], cam.look_at[2]);
  if (cam.fov) dom.camFov.value = cam.fov;
  dom.camAperture.value = cam.aperture ?? 0;
  dom.camFocusDist.value = cam.focus_dist ?? camera.position.distanceTo(controls.target);

  refreshList();
}

function disposeObj(o) {
  if (o.geometry) o.geometry.dispose();
  if (o.material) {
    if (Array.isArray(o.material)) o.material.forEach((m) => m.dispose());
    else o.material.dispose();
  }
  if (o.children) o.children.forEach(disposeObj);
}

/* ---------------- 添加对象 ---------------- */
function addSphere() {
  const mat = new THREE.MeshPhysicalMaterial({ color: new THREE.Color(0.65, 0.42, 0.2), roughness: 0.5, metalness: 0.15 });
  mat.userData.materialType = "auto";
  const mesh = new THREE.Mesh(new THREE.SphereGeometry(1, 32, 16), mat);
  mesh.position.set((Math.random() - 0.5) * 2, 0.5, (Math.random() - 0.5) * 2);
  mesh.scale.setScalar(0.5);
  mesh.userData.kind = "sphere";
  mesh.userData.objName = makeName("sphere");
  itemsGroup.add(mesh);
  refreshList();
  selectObject(mesh);
  schedulePreview(300);
}

function addPlane() {
  const mat = new THREE.MeshPhysicalMaterial({ color: new THREE.Color(0.72, 0.72, 0.72), roughness: 0.85, metalness: 0 });
  mat.userData.materialType = "auto";
  const mesh = new THREE.Mesh(new THREE.PlaneGeometry(8, 8), mat);
  mesh.rotation.x = -Math.PI / 2;
  mesh.position.set(0, 0, 0);
  mesh.userData.kind = "plane";
  mesh.userData.objName = makeName("plane");
  itemsGroup.add(mesh);
  refreshList();
  selectObject(mesh);
  schedulePreview(300);
}

function addPointLightAt(position, color, intensity) {
  const c = new THREE.Color(color ? color[0] : 1, color ? color[1] : 1, color ? color[2] : 1);
  const light = new THREE.PointLight(c, intensity ?? 20);
  light.position.set(position ? position[0] : 0, position ? position[1] : 3, position ? position[2] : 1);
  // 视觉小球
  const vis = new THREE.Mesh(new THREE.SphereGeometry(0.08, 12, 12), new THREE.MeshBasicMaterial({ color: 0xffdd44 }));
  light.add(vis);
  light.userData.kind = "pointLight";
  light.userData.objName = makeName("pointLight");
  itemsGroup.add(light);
  refreshList();
  schedulePreview(300);
  return light;
}

function addDirLightAt(direction, color, intensity) {
  const c = new THREE.Color(color ? color[0] : 1, color ? color[1] : 1, color ? color[2] : 1);
  const light = new THREE.DirectionalLight(c, intensity ?? 3);
  // three 方向光默认指向 (0,0,0)；direction 为目标光传播方向
  const d = new THREE.Vector3(...(direction || [0, -1, 0])).normalize();
  const q = new THREE.Quaternion().setFromUnitVectors(new THREE.Vector3(0, 0, -1), d);
  light.quaternion.copy(q);
  light.position.copy(d.multiplyScalar(5));
  light.userData.kind = "directionalLight";
  light.userData.objName = makeName("directionalLight");
  itemsGroup.add(light);
  refreshList();
  schedulePreview(300);
  return light;
}

/* ---------------- 列表 ---------------- */
function refreshList() {
  dom.objList.innerHTML = "";
  const items = itemsGroup.children.filter((c) => c.userData.kind);
  dom.emptyHint.style.display = items.length ? "none" : "";
  for (const o of items) {
    const li = document.createElement("li");
    if (o === selected) li.className = "selected";
    const name = document.createElement("span");
    name.className = "name";
    name.textContent = o.userData.objName || o.userData.kind;
    name.addEventListener("click", () => selectObject(o));
    const del = document.createElement("span");
    del.className = "del";
    del.textContent = "×";
    del.addEventListener("click", (e) => {
      e.stopPropagation();
      removeObject(o);
    });
    li.appendChild(name);
    li.appendChild(del);
    dom.objList.appendChild(li);
  }
}

function selectObject(o) {
  selected = o;
  transform.attach(o);
  refreshList();
  refreshPropPanel();
}

function removeObject(o) {
  itemsGroup.remove(o);
  disposeObj(o);
  if (selected === o) {
    selected = null;
    transform.detach();
  }
  refreshList();
  refreshPropPanel();
  schedulePreview(300);
}

/* ---------------- 属性 / 材质 / 灯光面板 ---------------- */
function refreshPropPanel() {
  dom.propSection.style.display = selected ? "" : "none";
  dom.matSection.style.display = selected && (selected.userData.kind === "sphere" || selected.userData.kind === "plane") ? "" : "none";
  dom.lightSection.style.display = selected && (selected.userData.kind === "pointLight" || selected.userData.kind === "directionalLight") ? "" : "none";
  if (!selected) return;

  const kind = selected.userData.kind;
  dom.propTitle.textContent = (selected.userData.objName || kind) + " · 属性";
  dom.propName.value = selected.userData.objName || "";
  dom.propPosX.value = +selected.position.x.toFixed(3);
  dom.propPosY.value = +selected.position.y.toFixed(3);
  dom.propPosZ.value = +selected.position.z.toFixed(3);

  if (kind === "sphere") {
    dom.propRadiusRow.style.display = "";
    dom.propRadius.value = +selected.scale.x.toFixed(3);
  } else {
    dom.propRadiusRow.style.display = "none";
  }
  if (kind === "plane") {
    dom.propNormalRow.style.display = "";
    const n = new THREE.Vector3(0, 0, 1).applyQuaternion(selected.quaternion).normalize();
    dom.propNormalText.textContent = `(${n.x.toFixed(2)}, ${n.y.toFixed(2)}, ${n.z.toFixed(2)})`;
  } else {
    dom.propNormalRow.style.display = "none";
  }

  if (kind === "sphere" || kind === "plane") {
    const m = selected.material;
    dom.matType.value = m.userData.materialType || "auto";
    dom.matColor.value = "#" + m.color.getHexString();
    dom.matMetal.value = m.metalness; dom.matMetalVal.textContent = m.metalness.toFixed(2);
    dom.matRough.value = m.roughness; dom.matRoughVal.textContent = m.roughness.toFixed(2);
    dom.matTrans.value = m.transmission; dom.matTransVal.textContent = m.transmission.toFixed(2);
    dom.matIor.value = m.ior;
    dom.matEmiColor.value = "#" + m.emissive.getHexString();
    dom.matEmiInt.value = m.emissiveIntensity;
    dom.matOpacity.value = m.opacity; dom.matOpacityVal.textContent = m.opacity.toFixed(2);
    syncMatRows();
  }
  if (kind === "pointLight" || kind === "directionalLight") {
    dom.lightColor.value = "#" + selected.color.getHexString();
    dom.lightIntensity.value = selected.intensity;
  }
}

function syncMatRows() {
  const t = dom.matType.value;
  const show = (id, on) => { dom[id].style.display = on ? "" : "none"; };
  show("matColorRow", true);
  show("matMetalRow", t === "auto" || t === "metal");
  show("matRoughRow", t === "auto" || t === "metal");
  show("matTransRow", t === "auto" || t === "dielectric");
  show("matIorRow", t === "dielectric");
  show("matEmiColorRow", t === "emissive");
  show("matEmiIntRow", t === "emissive");
  show("matOpacityRow", t === "auto");
}

/* ---------------- 面板事件绑定 ---------------- */
dom.btnAddSphere.addEventListener("click", addSphere);
dom.btnAddPlane.addEventListener("click", addPlane);
dom.btnAddPoint.addEventListener("click", () => addPointLightAt());
dom.btnAddDir.addEventListener("click", () => addDirLightAt());

// 变换模式
for (const btn of [dom.modeTranslate, dom.modeRotate, dom.modeScale]) {
  btn.addEventListener("click", () => {
    transform.setMode(btn.dataset.mode);
    for (const b of [dom.modeTranslate, dom.modeRotate, dom.modeScale]) b.classList.toggle("active", b === btn);
  });
}

// 名称 / 位置 / 半径
dom.propName.addEventListener("change", () => {
  if (!selected) return;
  selected.userData.objName = dom.propName.value || selected.userData.kind;
  refreshList();
  schedulePreview(300);
});
for (const [el, axis] of [[dom.propPosX, "x"], [dom.propPosY, "y"], [dom.propPosZ, "z"]]) {
  el.addEventListener("input", () => {
    if (!selected) return;
    selected.position[axis] = parseFloat(el.value) || 0;
    schedulePreview(300);
  });
}
dom.propRadius.addEventListener("input", () => {
  if (!selected || selected.userData.kind !== "sphere") return;
  const r = parseFloat(dom.propRadius.value) || 0.1;
  selected.scale.setScalar(r);
  schedulePreview(300);
});

// 材质
dom.matType.addEventListener("change", () => {
  if (!selected || !(selected.userData.kind === "sphere" || selected.userData.kind === "plane")) return;
  selected.material.userData.materialType = dom.matType.value;
  syncMatRows();
  schedulePreview(300);
});
dom.matColor.addEventListener("input", () => {
  if (!selected) return;
  selected.material.color.set(dom.matColor.value);
  schedulePreview(300);
});
dom.matMetal.addEventListener("input", () => {
  if (!selected) return;
  selected.material.metalness = parseFloat(dom.matMetal.value);
  dom.matMetalVal.textContent = selected.material.metalness.toFixed(2);
  schedulePreview(300);
});
dom.matRough.addEventListener("input", () => {
  if (!selected) return;
  selected.material.roughness = parseFloat(dom.matRough.value);
  dom.matRoughVal.textContent = selected.material.roughness.toFixed(2);
  schedulePreview(300);
});
dom.matTrans.addEventListener("input", () => {
  if (!selected) return;
  selected.material.transmission = parseFloat(dom.matTrans.value);
  dom.matTransVal.textContent = selected.material.transmission.toFixed(2);
  schedulePreview(300);
});
dom.matIor.addEventListener("input", () => {
  if (!selected) return;
  selected.material.ior = parseFloat(dom.matIor.value) || 1.5;
  schedulePreview(300);
});
dom.matEmiColor.addEventListener("input", () => {
  if (!selected) return;
  selected.material.emissive.set(dom.matEmiColor.value);
  schedulePreview(300);
});
dom.matEmiInt.addEventListener("input", () => {
  if (!selected) return;
  selected.material.emissiveIntensity = parseFloat(dom.matEmiInt.value) || 0;
  schedulePreview(300);
});
dom.matOpacity.addEventListener("input", () => {
  if (!selected) return;
  selected.material.opacity = parseFloat(dom.matOpacity.value);
  selected.material.transparent = selected.material.opacity < 1;
  dom.matOpacityVal.textContent = selected.material.opacity.toFixed(2);
  schedulePreview(300);
});

// 灯光
dom.lightColor.addEventListener("input", () => {
  if (!selected) return;
  selected.color.set(dom.lightColor.value);
  schedulePreview(300);
});
dom.lightIntensity.addEventListener("input", () => {
  if (!selected) return;
  selected.intensity = parseFloat(dom.lightIntensity.value) || 0;
  schedulePreview(300);
});

// 关闭结果
// （渲染窗口常驻可见，无需关闭按钮）

/* ---------------- 渲染流程 ---------------- */
function extractCamera() {
  return {
    position: [camera.position.x, camera.position.y, camera.position.z],
    look_at: [controls.target.x, controls.target.y, controls.target.z],
    up: [0, 1, 0],
    fov: parseFloat(dom.camFov.value) || 60,
    aperture: parseFloat(dom.camAperture.value) || 0,
    focus_dist: parseFloat(dom.camFocusDist.value) || 5,
  };
}

function extractItems() {
  const items = [];
  for (const o of itemsGroup.children) {
    const kind = o.userData.kind;
    if (kind === "sphere") {
      items.push({
        kind: "sphere",
        position: [o.position.x, o.position.y, o.position.z],
        radius: o.scale.x,
        material: extractMaterial(o.material),
      });
    } else if (kind === "plane") {
      const n = new THREE.Vector3(0, 0, 1).applyQuaternion(o.quaternion).normalize();
      items.push({
        kind: "plane",
        position: [o.position.x, o.position.y, o.position.z],
        normal: [n.x, n.y, n.z],
        material: extractMaterial(o.material),
      });
    } else if (kind === "pointLight") {
      items.push({
        kind: "pointLight",
        position: [o.position.x, o.position.y, o.position.z],
        color: [o.color.r, o.color.g, o.color.b],
        intensity: o.intensity,
      });
    } else if (kind === "directionalLight") {
      const d = o.getWorldDirection(new THREE.Vector3()).normalize();
      items.push({
        kind: "directionalLight",
        direction: [d.x, d.y, d.z],
        color: [o.color.r, o.color.g, o.color.b],
        intensity: o.intensity,
      });
    }
  }
  return items;
}

function updateProgress(pct, text) {
  dom.progressFill.style.width = pct + "%";
  dom.progressText.textContent = text || pct.toFixed(1) + "%";
}

async function renderScene() {
  if (rendering) return;
  const isGpu = renderMode === "gpu";
  // CPU 多线程渲染依赖 CPU wasm 线程池（wasmReady）；GPU 走独立 pkg_gpu 产物，
  // 不依赖 CPU wasm 初始化，仅要求 navigator.gpu / gpuApi / gpu_init 就绪（renderSceneGpu 内处理）
  if (!isGpu && !wasmReady) {
    setStatus(
      crossOriginIsolated
        ? "WASM 未就绪，请稍候重试"
        : "CPU 多线程模式需要跨源隔离环境（COOP/COEP），当前页面环境不支持；请切换到 GPU 模式或使用本地 serve.py 启动",
      "error"
    );
    return;
  }
  const w = Math.round(parseFloat(dom.paramW.value) || 640);
  const h = Math.round(parseFloat(dom.paramH.value) || 360);
  const samples = Math.round(parseFloat(dom.paramSamples.value) || 64);
  const threads = Math.round(parseFloat(dom.paramThreads.value) || 0);
  if (!isGpu && threads !== 0 && threads !== bootThreads) {
    setStatus(`线程数变更需刷新页面后生效（当前使用 ${bootThreads}）`, "error");
    return;
  }

  const sceneJson = sceneToRendererJson({ camera: extractCamera(), items: extractItems() });
  const jsonStr = JSON.stringify(sceneJson);

  rendering = true;
  setStatus("渲染中…", "busy");
  dom.resultPlaceholder.style.display = "none";
  dom.resultCanvas.width = w;
  dom.resultCanvas.height = h;
  dom.progressWrap.style.display = "block";
  dom.resultStatus.textContent = "渲染中 0%";
  updateProgress(0, "0%");

  const ctx = dom.resultCanvas.getContext("2d");
  const full = ctx.createImageData(w, h);
  for (let i = 3; i < full.data.length; i += 4) full.data[i] = 255;

  try {
    if (renderMode === "gpu") {
      await renderSceneGpu(jsonStr, w, h, samples, full, ctx);
    } else {
      await renderSceneCpuRows(jsonStr, w, h, samples, full, ctx);
    }
    setStatus("渲染完成", "ready");
    updateProgress(100, "100% 完成");
    dom.resultStatus.textContent = "渲染完成";
  } catch (err) {
    console.error(err);
    const isGpu = renderMode === "gpu";
    setStatus((isGpu ? "GPU 渲染失败: " : "渲染失败: ") + err, "error");
    dom.resultStatus.textContent = isGpu ? "GPU 渲染失败" : "渲染失败";
  } finally {
    rendering = false;
    schedulePreview(300);
  }
}

// CPU：rayon 分块渲染，逐批绘制实现实时显示
async function renderSceneCpuRows(jsonStr, w, h, samples, full, ctx) {
  const rowsPerBatch = Math.max(1, Math.round(h / 24));
  for (let y = 0; y < h; y += rowsPerBatch) {
    const yEnd = Math.min(y + rowsPerBatch, h);
    const bytes = render_scene_rows(jsonStr, w, h, y, yEnd, samples);
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    const dst = full.data;
    for (let r = y; r < yEnd; r++) {
      const srcOff = (r - y) * w * 4;
      const dstOff = r * w * 4;
      dst.set(src.subarray(srcOff, srcOff + w * 4), dstOff);
    }
    ctx.putImageData(full, 0, 0);
    const pct = ((yEnd / h) * 100).toFixed(1);
    updateProgress(pct, pct + "%");
    dom.resultStatus.textContent = "渲染中 " + pct + "%";
    await new Promise((res) => setTimeout(res, 0));
  }
}

// GPU：cubecl / WebGPU 整幅渲染（首次自动初始化）
// GPU ABI 位于独立 WASM 产物 pkg_gpu/rayon_path_tracer_gpu.js，首次使用时动态加载
async function renderSceneGpu(jsonStr, w, h, samples, full, ctx) {
  if (!("gpu" in navigator)) {
    throw new Error("当前浏览器不支持 WebGPU（navigator.gpu 不可用），已建议回退 CPU");
  }
  if (!gpuApi) {
    setStatus("加载 GPU 模块…", "busy");
    dom.resultStatus.textContent = "加载 GPU 模块…";
    try {
      gpuApi = await import("../pkg_gpu/rayon_path_tracer_gpu.js");
    } catch (e) {
      throw new Error("GPU WASM 模块加载失败（pkg_gpu/ 未构建？）：" + e);
    }
  }
  if (!gpuReady) {
    setStatus("初始化 WebGPU…", "busy");
    dom.resultStatus.textContent = "初始化 WebGPU…";
    try {
      await gpuApi.default();
      await gpuApi.gpu_init();
      gpuReady = true;
    } catch (e) {
      gpuReady = false;
      throw new Error("WebGPU 初始化失败，已建议回退 CPU：" + e);
    }
  }
  const bytes = await gpuApi.render_scene_gpu(jsonStr, w, h, samples);
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  full.data.set(src.subarray(0, w * h * 4), 0);
  ctx.putImageData(full, 0, 0);
  updateProgress(100, "100% 完成");
  dom.resultStatus.textContent = "GPU 渲染完成";
}

// 渲染方式切换：GPU 不可用时自动回退 CPU 并提示
function setRenderMode(mode) {
  renderMode = mode;
  dom.modeCpu.classList.toggle("active", mode === "cpu");
  dom.modeGpu.classList.toggle("active", mode === "gpu");
  setStatus(mode === "gpu" ? "已选择 GPU (WebGPU)" : "已选择 CPU (rayon)", "ready");
  if (mode === "gpu" && !("gpu" in navigator)) {
    renderMode = "cpu";
    dom.modeCpu.classList.toggle("active", true);
    dom.modeGpu.classList.toggle("active", false);
    setStatus("当前浏览器不支持 WebGPU，已回退 CPU", "error");
    alert("当前浏览器不支持 WebGPU（需 Chrome/Edge 等支持 navigator.gpu 的浏览器），已自动回退 CPU 渲染。");
  }
  // 预览为"跟随主模式"时，主模式切换后同步刷新预览
  if (dom.previewMode.value === "auto") schedulePreview(300);
}

dom.btnRender.addEventListener("click", renderScene);
dom.modeCpu.addEventListener("click", () => setRenderMode("cpu"));
dom.modeGpu.addEventListener("click", () => setRenderMode("gpu"));

/* ---------------- Tab 切换 ---------------- */
function switchTab(tab) {
  const edit = tab === "edit";
  dom.tabEditBtn.classList.toggle("active", edit);
  dom.tabResultBtn.classList.toggle("active", !edit);
  dom.panelEdit.classList.toggle("active", edit);
  dom.panelResult.classList.toggle("active", !edit);
  if (edit) {
    // 面板由隐藏变为可见，需重新测量 three.js 渲染器尺寸
    resize();
    schedulePreview(300);
  }
}
dom.tabEditBtn.addEventListener("click", () => switchTab("edit"));
dom.tabResultBtn.addEventListener("click", () => switchTab("result"));

/* ---------------- 实时预览（小窗口，防抖自动刷新，不阻塞编辑） ---------------- */
// 预览分辨率/采样率/方式变化时立即重新渲染
for (const el of [dom.previewRes, dom.previewSamples, dom.previewMode]) {
  el.addEventListener("change", () => schedulePreview(100));
}

// 手动暂停/恢复自动预览刷新：暂停时清掉未触发的防抖与待补渲，恢复时立即渲染一次当前状态
dom.btnPreviewPause.addEventListener("click", () => {
  previewPaused = !previewPaused;
  dom.btnPreviewPause.textContent = previewPaused ? "继续" : "暂停";
  dom.btnPreviewPause.classList.toggle("active", previewPaused);
  if (previewPaused) {
    clearTimeout(previewTimer);
    previewTimer = null;
    previewPending = false;
    dom.previewStatus.textContent = "预览已暂停";
  } else {
    schedulePreview(0);
  }
});

// 调度预览：防抖 delay 毫秒后执行；只对当前激活的编辑 Tab 生效；
// 用户手动暂停（previewPaused）时不触发任何自动刷新
function schedulePreview(delay) {
  if (previewPaused) return;
  clearTimeout(previewTimer);
  previewTimer = setTimeout(() => {
    previewTimer = null;
    renderPreview();
  }, delay == null ? 300 : delay);
}

// 预览实际使用的方式：跟随主模式 / 固定 CPU / 固定 GPU
function getPreviewMode() {
  const sel = dom.previewMode.value;
  if (sel === "auto") return renderMode;
  return sel; // "cpu" | "gpu"
}

async function renderPreview() {
  // 主渲染进行中、未停留在编辑 Tab 或用户已暂停时跳过；
  // WASM 就绪仅 CPU 预览需要（GPU 走独立 pkg_gpu，见下方 mode 判断）
  if (rendering) return;
  if (!dom.panelEdit.classList.contains("active")) return;
  if (previewPaused) return;
  if (previewBusy) { previewPending = true; return; }
  previewBusy = true;

  const resParts = dom.previewRes.value.split("x");
  const w = parseInt(resParts[0], 10) || 320;
  const h = parseInt(resParts[1], 10) || 180;
  const samples = parseInt(dom.previewSamples.value, 10) || 4;
  const mode = getPreviewMode();
  if (mode !== "gpu" && !wasmReady) return;

  const sceneJson = sceneToRendererJson({ camera: extractCamera(), items: extractItems() });
  const jsonStr = JSON.stringify(sceneJson);

  dom.previewPlaceholder.style.display = "none";
  dom.previewStatus.textContent = "预览渲染中…";
  dom.previewCanvas.width = w;
  dom.previewCanvas.height = h;
  const ctx = dom.previewCanvas.getContext("2d");
  const full = ctx.createImageData(w, h);
  for (let i = 3; i < full.data.length; i += 4) full.data[i] = 255;

  try {
    if (mode === "gpu") {
      await renderPreviewGpu(jsonStr, w, h, samples, full, ctx);
    } else {
      await renderPreviewCpu(jsonStr, w, h, samples, full, ctx);
    }
    dom.previewStatus.textContent = `预览已更新 · ${w}×${h} · ${samples} spp`;
  } catch (err) {
    console.error("预览渲染失败:", err);
    dom.previewStatus.textContent = "预览失败: " + (err && err.message || err);
    dom.previewPlaceholder.style.display = "flex";
  } finally {
    previewBusy = false;
    if (previewPending) {
      previewPending = false;
      schedulePreview(80);
    }
  }
}

// CPU 预览：小尺寸分 4 批绘制，渲染间隙让出事件循环，不阻塞编辑交互
async function renderPreviewCpu(jsonStr, w, h, samples, full, ctx) {
  const rowsPerBatch = Math.max(1, Math.ceil(h / 4));
  for (let y = 0; y < h; y += rowsPerBatch) {
    const yEnd = Math.min(y + rowsPerBatch, h);
    const bytes = render_scene_rows(jsonStr, w, h, y, yEnd, samples);
    const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
    for (let r = y; r < yEnd; r++) {
      full.data.set(src.subarray((r - y) * w * 4, (r - y) * w * 4 + w * 4), r * w * 4);
    }
    ctx.putImageData(full, 0, 0);
    await new Promise((res) => setTimeout(res, 0));
  }
}

// GPU 预览：复用懒加载的 pkg_gpu WASM，首次使用时初始化 WebGPU
async function renderPreviewGpu(jsonStr, w, h, samples, full, ctx) {
  if (!("gpu" in navigator)) {
    throw new Error("当前浏览器不支持 WebGPU");
  }
  if (!gpuApi) {
    dom.previewStatus.textContent = "加载 GPU 模块…";
    try {
      gpuApi = await import("../pkg_gpu/rayon_path_tracer_gpu.js");
    } catch (e) {
      throw new Error("GPU WASM 模块加载失败（pkg_gpu/ 未构建？）：" + e);
    }
  }
  if (!gpuReady) {
    dom.previewStatus.textContent = "初始化 WebGPU…";
    try {
      await gpuApi.default();
      await gpuApi.gpu_init();
      gpuReady = true;
    } catch (e) {
      gpuReady = false;
      throw new Error("WebGPU 初始化失败：" + e);
    }
  }
  const bytes = await gpuApi.render_scene_gpu(jsonStr, w, h, samples);
  const src = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  full.data.set(src.subarray(0, w * h * 4), 0);
  ctx.putImageData(full, 0, 0);
}

/* ---------------- 窗口尺寸 ---------------- */
function resize() {
  const w = dom.viewport.clientWidth;
  const h = dom.viewport.clientHeight;
  renderer.setSize(w, h);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
}
window.addEventListener("resize", resize);

/* ---------------- 动画循环 ---------------- */
function animate() {
  requestAnimationFrame(animate);
  controls.update();
  renderer.render(scene, camera);
}

/* ---------------- WASM 初始化 ---------------- */
async function boot() {
  try {
    await init();
    bootThreads = Math.round(parseFloat(dom.paramThreads.value) || 0) || navigator.hardwareConcurrency || 4;
    await initThreadPool(bootThreads);
    wasmReady = true;
    if (!crossOriginIsolated) {
      setStatus("警告：非跨源隔离环境，多线程不可用（请用 serve.py 访问）", "error");
    } else {
      setStatus(`WASM 就绪 · ${bootThreads} 线程`, "ready");
    }
    // WASM 就绪后调度首次预览（与 loadDemo 的调度合并防抖）
    schedulePreview(1500);
  } catch (err) {
    console.error(err);
    const msg = String(err && err.message ? err.message : err);
    const isIsolationError =
      !crossOriginIsolated &&
      ((err instanceof DOMException && err.name === "DataCloneError") ||
        /SharedArrayBuffer|crossOriginIsolated/i.test(msg));
    if (isIsolationError) {
      // 非跨源隔离环境：GitHub Pages 等不发送 COOP/COEP，多线程 wasm 无法启动
      if ("gpu" in navigator) {
        // 自动回落 GPU 模式，保证打开页面即可渲染
        setRenderMode("gpu");
        setStatus(
          "CPU 多线程模式需要跨源隔离环境（COOP/COEP），当前页面环境不支持；已自动切换 GPU 模式",
          "ready"
        );
        schedulePreview(300);
      } else {
        setStatus(
          "CPU 多线程模式需要跨源隔离环境（COOP/COEP），当前页面环境不支持，且当前浏览器不支持 WebGPU；请使用本地 serve.py 启动",
          "error"
        );
      }
    } else {
      setStatus("WASM 初始化失败: " + err, "error");
    }
  }
}

/* ---------------- 初始场景 ---------------- */
async function loadDemo() {
  try {
    const resp = await fetch("../src/demo_scene.json");
    if (resp.ok) {
      const sceneJson = await resp.json();
      buildSceneFromJson(sceneJson);
    } else {
      buildSceneFromJson(null);
    }
  } catch (e) {
    console.warn("加载 demo 场景失败", e);
    buildSceneFromJson(null);
  }
  resize();
  // 首次进入编辑 Tab 后自动渲染一次实时预览（WASM 就绪后再真正执行）
  schedulePreview(1500);
}

// 非跨源隔离环境（如 GitHub Pages）：CPU 多线程不可用，默认预览跟随主模式，
// 使 boot() 自动回落 GPU 后实时预览也能直接走 GPU（原默认固定 CPU 会被 wasmReady 挡住）
if (!crossOriginIsolated && "gpu" in navigator && dom.previewMode.value === "cpu") {
  dom.previewMode.value = "auto";
}

boot();
loadDemo();
animate();


/* === AUTO GPU TEST HOOK (temporary) === */
if (new URLSearchParams(location.search).has("autogpu")) {
  (async () => {
    try {
      await new Promise(r => setTimeout(r, 1200));
      setRenderMode("gpu");
      await renderScene();
    } catch (e) {
      console.error("autogpu render error:", e);
      try { setStatus("autogpu 渲染失败: " + (e && e.message || e), "error"); } catch (e2) {}
    }
  })();
}
