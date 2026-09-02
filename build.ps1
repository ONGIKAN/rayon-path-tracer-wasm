# ============================================================
# Build dual WASM artifacts (dual-wasm architecture):
#   1) pkg/      - CPU artifact (rayon multi-core + wasm-bindgen-rayon)
#      - requires nightly toolchain / atomics target features / build-std
#        (handled by rust-toolchain.toml + .cargo/config.toml)
#      - exports: initThreadPool / render_scene / render_scene_rows
#
#   2) pkg_gpu/  - GPU artifact (cubecl / WebGPU / wgpu), standalone crate:
#      C:\Users\35378\Desktop\rayon-path-tracer-gpu-wasm
#      - deliberately NO atomics target feature: on non-atomics wasm the
#        official wgpu fragile-send-sync applies, satisfying cubecl-runtime
#        Send bounds without vendor patching
#      - exports: gpu_init / render_scene_gpu
#      - frontend editor.js dynamically imports ../pkg_gpu/rayon_path_tracer_gpu.js
#
# Prereq: rustup target add wasm32-unknown-unknown; cargo install wasm-pack
# ============================================================
# NOTE: use Continue (not Stop) - PowerShell 5.1 redirects native stderr
# (wasm-pack logs to stderr) into ErrorRecords, which would abort a Stop
# script. Exit codes are checked explicitly after each build step.
$ErrorActionPreference = "Continue"

# Ensure we run from the main project directory regardless of invocation cwd
Set-Location "C:\Users\35378\Desktop\rayon-path-tracer-wasm"

# ---------- 1) CPU artifact ----------
Write-Host "==> [CPU] wasm-pack build --target web --release"
wasm-pack build --target web --release
if ($LASTEXITCODE -ne 0) { throw "CPU artifact build failed" }

# ---------- 2) GPU artifact (standalone crate -> pkg_gpu/) ----------
$gpuDir = "C:\Users\35378\Desktop\rayon-path-tracer-gpu-wasm"
$gpuOut = "C:\Users\35378\Desktop\rayon-path-tracer-wasm\pkg_gpu"

Write-Host "==> [GPU] wasm-pack build --target web --release (crate: $gpuDir)"
Push-Location $gpuDir
try {
  wasm-pack build --target web --release --out-dir $gpuOut
  if ($LASTEXITCODE -ne 0) { throw "GPU artifact build failed" }
} finally {
  Pop-Location
}

Write-Host ""
Write-Host "Dual artifacts built:"
Write-Host "  pkg/      (CPU): initThreadPool / render_scene / render_scene_rows"
Write-Host "  pkg_gpu/  (GPU): gpu_init / render_scene_gpu"
Write-Host "Start local server (SharedArrayBuffer needs cross-origin isolation):"
Write-Host "  python serve.py"
Write-Host "Open http://localhost:8080/web/editor.html (CPU/GPU switch)"
