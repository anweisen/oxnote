// In-memory stand-in for the File System Access API, injected with page.addInitScript before the page loads.
// window.__oxnoteFs.seed([{path, bytes}]) adds files to the folder (paths start with the folder's name, as the app's
// own paths do; files already there stay, so a second pick sees what was saved). showDirectoryPicker returns that
// folder; every write lands in it and in __oxnoteFs.written under the path relative to the picked folder.
(() => {
  const error = (name, message) => new DOMException(message, name);
  let root = { name: "picked", children: new Map() };
  const written = {};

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
          node.children.set(name, (child = { name, bytes: new Uint8Array(0) }));
        }
        return fileHandle(child, `${rel}${name}`);
      },
    };
  }

  function fileHandle(node, rel) {
    return {
      kind: "file",
      name: node.name,
      async getFile() {
        return new File([node.bytes], node.name);
      },
      async createWritable() {
        const chunks = [];
        return {
          async write(data) {
            const blob = data instanceof Blob ? data : new Blob([data]);
            chunks.push(new Uint8Array(await blob.arrayBuffer()));
          },
          async close() {
            const bytes = new Uint8Array(await new Blob(chunks).arrayBuffer());
            node.bytes = bytes;
            written[rel] = bytes;
          },
        };
      },
    };
  }

  function seed(files) {
    for (const { path, bytes } of files) {
      const parts = path.split("/");
      if (root.children.size === 0) root.name = parts[0];
      let node = root;
      for (const p of parts.slice(1, -1)) {
        if (!node.children.has(p)) node.children.set(p, { name: p, children: new Map() });
        node = node.children.get(p);
      }
      node.children.set(parts.at(-1), { name: parts.at(-1), bytes: new Uint8Array(bytes) });
    }
  }

  function files() {
    const out = [];
    const walk = (node, prefix) => {
      for (const [name, child] of node.children) {
        if (child.children) walk(child, `${prefix}${name}/`);
        else out.push({ path: prefix + name, bytes: child.bytes });
      }
    };
    walk(root, `${root.name}/`);
    return out;
  }

  window.__oxnoteFs = { seed, written, files };
  window.showDirectoryPicker = async () => dirHandle(root, "");
  window.showSaveFilePicker = async () => {
    throw error("AbortError", "showSaveFilePicker is stubbed in tests");
  };
})();
