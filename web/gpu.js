// A mapped buffer is written in memory of the page. If that is not to be had, or the device is lost, these calls throw
// where any other one only makes an error of it, and wgpu (glyphon with it) then ends the viewer for good. So they give
// memory of ours instead, which is sent once the buffer is unmapped.
export function sturdyBuffers() {
  if (typeof GPUDevice !== "function") return;
  const create = GPUDevice.prototype.createBuffer;
  const range = GPUBuffer.prototype.getMappedRange;
  GPUDevice.prototype.createBuffer = function (desc) {
    try {
      return create.call(this, desc);
    } catch (e) {
      if (!desc.mappedAtCreation || desc.size % 4) throw e;
    }
    const { MAP_WRITE, COPY_DST } = GPUBufferUsage;
    const usage = (desc.usage & ~MAP_WRITE) | COPY_DST;
    const buffer = create.call(this, { label: desc.label, size: desc.size, usage });
    let bytes = new ArrayBuffer(desc.size);
    // the buffer lives longer than what was written into it
    const over = () => {
      delete buffer.getMappedRange;
      delete buffer.unmap;
      delete buffer.destroy;
      bytes = null;
    };
    buffer.getMappedRange = () => bytes;
    buffer.unmap = () => {
      this.queue.writeBuffer(buffer, 0, bytes);
      over();
    };
    buffer.destroy = () => {
      over();
      buffer.destroy();
    };
    buffer.mapAsync = () => Promise.reject(new Error("not a mapped buffer"));
    return buffer;
  };
  // a device lost since the buffer was made: nothing of it is drawn any more
  GPUBuffer.prototype.getMappedRange = function (offset = 0, size = this.size - offset) {
    try {
      return range.call(this, offset, size);
    } catch {
      return new ArrayBuffer(size);
    }
  };
}

// A lost WebGL2 context makes no objects in some browsers, and wgpu ends the viewer over that as well. It gets one that
// was made before instead: nothing done with it counts any more.
export function sturdyContexts() {
  if (typeof WebGL2RenderingContext !== "function") return;
  const proto = WebGL2RenderingContext.prototype;
  const kinds = ["Buffer", "Framebuffer", "Program", "Renderbuffer", "Sampler", "Shader", "Texture", "VertexArray"];
  const make = Object.fromEntries(kinds.map((kind) => [kind, proto[`create${kind}`]]));
  const spares = new WeakMap();
  for (const kind of kinds) {
    proto[`create${kind}`] = function (type) {
      if (!spares.has(this))
        spares.set(this, Object.fromEntries(kinds.map((k) => [k, make[k].call(this, this.VERTEX_SHADER)])));
      // one that lives and has no memory left must not get the same object twice
      return make[kind].call(this, type) ?? (this.isContextLost() ? spares.get(this)[kind] : null);
    };
  }
  const { getSupportedExtensions, getParameter } = proto;
  proto.getSupportedExtensions = function () {
    return getSupportedExtensions.call(this) ?? [];
  };
  proto.getParameter = function (name) {
    return getParameter.call(this, name) ?? (name === this.VERSION ? "WebGL 2.0" : null);
  };
}
