# M3 Read-only viewer

Status: closed 2026-12-04.

Spec: [`specs/2026-12-04-m3-viewer-design.md`](../specs/2026-12-04-m3-viewer-design.md).
Plan: none.

- **M3 Read-only viewer:** wgpu canvas (tiles, instanced ink), GPUI desktop shell; Windows hosts the canvas in a child
  HWND, elsewhere offscreen + readback (`docs/research/gpui-wgpu-embedding.md`).
