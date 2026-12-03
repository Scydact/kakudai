#!/usr/bin/env python3
"""Local dev server for the browser app: serves web/ on http://localhost:8077.
If KAKUDAI_MODELS is set, that folder is also served at /models/ (local
testing only; open /?model=models/NAME.stl)."""
import functools, http.server, os, sys

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "web")
MODELS = os.environ.get("KAKUDAI_MODELS")


class H(http.server.SimpleHTTPRequestHandler):
    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map, ".wasm": "application/wasm", ".js": "text/javascript", ".mjs": "text/javascript"}

    def translate_path(self, path):
        p = path.split("?", 1)[0]
        if MODELS and p.startswith("/models/"):
            name = os.path.basename(p)
            return os.path.join(MODELS, name)
        return super().translate_path(path)

    def end_headers(self):
        # cross-origin isolation for WASM threads
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("Cache-Control", "no-store")
        super().end_headers()


port = int(sys.argv[1]) if len(sys.argv) > 1 else 8077
http.server.ThreadingHTTPServer(("127.0.0.1", port), functools.partial(H, directory=ROOT)).serve_forever()
