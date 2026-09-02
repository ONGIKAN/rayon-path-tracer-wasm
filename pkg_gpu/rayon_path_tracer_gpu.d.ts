/* tslint:disable */
/* eslint-disable */

/**
 * 初始化 cubecl WebGPU 渲染后端。
 * 必须在任何 GPU 渲染调用之前执行一次；浏览器不支持 WebGPU 时返回错误。
 */
export function gpu_init(): Promise<void>;

/**
 * GPU 整幅渲染（cubecl / WebGPU）：返回 RGBA 像素缓冲（width * height * 4 字节）。
 * 依赖 gpu_init() 已成功初始化；WebGPU 不可用或渲染失败时返回错误。
 */
export function render_scene_gpu(scene_json: string, width: number, height: number, samples: number): Promise<Uint8Array>;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly gpu_init: () => any;
    readonly render_scene_gpu: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly wasm_bindgen_dfb5185a281592___convert__closures_____invoke___wasm_bindgen_dfb5185a281592___JsValue__core_516c4fd58981d8f6___result__Result_____wasm_bindgen_dfb5185a281592___JsError___true_: (a: number, b: number, c: any) => [number, number];
    readonly wasm_bindgen_dfb5185a281592___convert__closures_____invoke___js_sys_f87dcb00bf49990a___Function_fn_wasm_bindgen_dfb5185a281592___JsValue_____wasm_bindgen_dfb5185a281592___sys__Undefined___js_sys_f87dcb00bf49990a___Function_fn_wasm_bindgen_dfb5185a281592___JsValue_____wasm_bindgen_dfb5185a281592___sys__Undefined_______true_: (a: number, b: number, c: any, d: any) => void;
    readonly wasm_bindgen_dfb5185a281592___convert__closures_____invoke___wasm_bindgen_dfb5185a281592___JsValue______true_: (a: number, b: number, c: any) => void;
    readonly wasm_bindgen_dfb5185a281592___convert__closures_____invoke___wasm_bindgen_dfb5185a281592___JsValue______true__2: (a: number, b: number, c: any) => void;
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_destroy_closure: (a: number, b: number) => void;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
