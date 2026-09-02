#!/usr/bin/env python3
"""本地预览服务器：为 SharedArrayBuffer / wasm-bindgen-rayon 提供跨源隔离头。

用法：
    python serve.py            # 默认 8080 端口
    python serve.py 9000       # 指定端口
浏览器打开 http://localhost:8080/web/

注意：python -m http.server 无法附加自定义响应头，无法启用
Cross-Origin-Opener-Policy / Cross-Origin-Embedder-Policy，
多线程 Worker 会因缺少 SharedArrayBuffer 而初始化失败，故必须使用本脚本。
"""
import http.server
import socketserver
import sys
import os

ROOT = os.path.dirname(os.path.abspath(__file__))
PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8080


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=ROOT, **kwargs)

    def end_headers(self):
        # 跨源隔离：wasm-bindgen-rayon 多线程 Worker 使用 SharedArrayBuffer 的前提
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        # wasm 与 js 均同源提供，无需 COEP 额外豁免
        super().end_headers()

    def log_message(self, fmt, *args):
        sys.stderr.write("%s - %s\n" % (self.address_string(), fmt % args))


if __name__ == "__main__":
    socketserver.TCPServer.allow_reuse_address = True
    with socketserver.ThreadingTCPServer(("", PORT), Handler) as httpd:
        print(f"预览服务器已启动：http://localhost:{PORT}/  （跨源隔离头已开启）")
        print(f"浏览器打开 http://localhost:{PORT}/web/")
        httpd.serve_forever()
