// In-memory stand-in for the File System Access API, injected with page.addInitScript before the page loads.
// window.__oxnoteFs.seed([{path, bytes}]) adds files to the folder (paths start with the folder's name, as the app's
// own paths do; files already there stay, so a second pick sees what was saved). showDirectoryPicker returns that
// folder; every write lands in it and in __oxnoteFs.written under the path relative to the picked folder.
// reset() starts another, empty folder for the next pick (the earlier one keeps its files and handles);
// files(name) lists a folder by name, the current one without; delayMs slows down every write (saves in progress),
// and hold, a promise, keeps every write waiting for it.
// A seeded file with `fail: "message"` cannot be read: its File's arrayBuffer() rejects, as a cloud file that is not
// downloaded does.
(() => {
  const error = (name, message) => new DOMException(message, name);
  const roots = new Map();
  let root = { name: "picked", children: new Map() };
  roots.set(root.name, root);
  const written = {};
  const fs = { seed, written, files, reset, assetReads: [], delayMs: 0, hold: null };

  function dirHandle(node, rel) {
    return {
      kind: "directory",
      name: node.name,
      async *entries() {
        for (const [name, child] of node.children) {
          yield [name, child.children ? dirHandle(child, `${rel}${name}/`) : fileHandle(child, `${rel}${name}`)];
        }
      },
      async getDirectoryHandle(name, { create = false } = {}) {
        let child = node.children.get(name);
        if (child && !child.children) throw error("TypeMismatchError", `${rel}${name} is a file`);
        if (!child) {
          if (!create) throw error("NotFoundError", `${rel}${name} not found`);
          node.children.set(name, (child = { name, children: new Map() }));
        }
        return dirHandle(child, `${rel}${name}/`);
      },
      async getFileHandle(name, { create = false } = {}) {
        let child = node.children.get(name);
        if (child && child.children) throw error("TypeMismatchError", `${rel}${name} is a folder`);
        if (!child) {
          if (!create) throw error("NotFoundError", `${rel}${name} not found`);
          node.children.set(name, (child = { name, bytes: new Uint8Array(0), modified: Date.now() }));
        }
        return fileHandle(child, `${rel}${name}`);
      },
    };
  }

  class UnreadableFile extends File {
    constructor(bytes, name, message) {
      super([bytes], name);
      this.message = message;
    }
    arrayBuffer() {
      return Promise.reject(error("NotReadableError", this.message));
    }
  }

  function fileHandle(node, rel) {
    return {
      kind: "file",
      name: node.name,
      async getFile() {
        if (node.fail) return new UnreadableFile(node.bytes, node.name, node.fail);
        const file = new File([node.bytes], node.name, { lastModified: node.modified });
        if (rel.startsWith("assets/")) {
          file.arrayBuffer = () => {
            fs.assetReads.push(rel);
            return File.prototype.arrayBuffer.call(file);
          };
        }
        return file;
      },
      async createWritable() {
        const chunks = [];
        return {
          async write(data) {
            const blob = data instanceof Blob ? data : new Blob([data]);
            chunks.push(new Uint8Array(await blob.arrayBuffer()));
          },
          async abort() {},
          async close() {
            await fs.hold;
            if (fs.delayMs) await new Promise((ok) => setTimeout(ok, fs.delayMs));
            const bytes = new Uint8Array(await new Blob(chunks).arrayBuffer());
            node.bytes = bytes;
            node.modified = Date.now();
            written[rel] = bytes;
          },
        };
      },
    };
  }

  function seed(files) {
    for (const { path, bytes, fail } of files) {
      const parts = path.split("/");
      if (root.children.size === 0) {
        roots.delete(root.name);
        root.name = parts[0];
        roots.set(root.name, root);
      }
      let node = root;
      for (const p of parts.slice(1, -1)) {
        if (!node.children.has(p)) node.children.set(p, { name: p, children: new Map() });
        node = node.children.get(p);
      }
      const name = parts.at(-1);
      node.children.set(name, { name, bytes: new Uint8Array(bytes), modified: Date.now(), fail });
    }
  }

  function reset() {
    root = { name: "picked", children: new Map() };
    roots.set(root.name, root);
  }

  function files(name) {
    const top = name === undefined ? root : roots.get(name);
    const out = [];
    const walk = (node, prefix) => {
      for (const [n, child] of node.children) {
        if (child.children) walk(child, `${prefix}${n}/`);
        else out.push({ path: prefix + n, bytes: child.bytes });
      }
    };
    if (top) walk(top, `${top.name}/`);
    return out;
  }

  window.__oxnoteFs = fs;
  window.showDirectoryPicker = async () => dirHandle(root, "");
  window.showSaveFilePicker = async () => {
    throw error("AbortError", "showSaveFilePicker is stubbed in tests");
  };
})();
