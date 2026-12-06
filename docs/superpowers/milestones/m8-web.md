# M8 Web viewer

Status: closed 2026-12-05.

Spec: [`specs/2026-12-04-m8-web-design.md`](../specs/2026-12-04-m8-web-design.md).
Plan: [`plans/2026-12-05-m8-web.md`](../plans/2026-12-05-m8-web.md).

- **M8 Web viewer:** canvas on wasm (WebGPU, WebGL2 fallback), plain JS page, light editing, Save through the File
  System Access API, PDF tiles in a Web Worker, text tool, insert image/PDF; `gpui_web` evaluated and not used.
  Deferred minors (accepted by the final review, fix only if they show up):
  - browser test check `ticketsDropped > 0` is timing dependent (possible CI flake);
  - `RenderedTile::rgba` copies each tile once more than needed;
  - a worker crash inside `renderer.open` makes the page re-send the PDF in a loop.
