// The `fs` layer of `require`: answers the `fs` names under the collection's grant over the
// host's `__fs` and hands every other name to the previous `require`. Written for Apinata.
(() => {
  const off = globalThis.__fsOff;
  const refuse = globalThis.__fsRefuse;
  const host = globalThis.__fs;
  delete globalThis.__fsOff;
  delete globalThis.__fsRefuse;
  delete globalThis.__fs;

  // One host call: file bytes arrive as base64 and become a Buffer, a failure becomes an
  // Error carrying Node's code.
  const call = (op, ...args) => {
    const answer = JSON.parse(host(op, JSON.stringify(args)));
    if ("e" in answer) {
      const e = new Error(answer.e);
      if (answer.code !== undefined) e.code = answer.code;
      throw e;
    }
    return "b" in answer ? Buffer.from(answer.b, "base64") : answer.v;
  };

  const encodingOf = (options) =>
    typeof options === "string" ? options : (options && options.encoding) || null;

  const stats = (s) => ({
    size: s.size,
    mtimeMs: s.mtimeMs,
    mtime: new Date(s.mtimeMs),
    isFile: () => s.isFile,
    isDirectory: () => s.isDirectory,
  });

  // Written data crosses as base64 whatever its kind; strings are encoded as UTF-8.
  const bytesOf = (data) => {
    if (typeof data === "string") return Buffer.from(data, "utf8").toString("base64");
    if (data instanceof Uint8Array) return Buffer.from(data).toString("base64");
    throw new TypeError("data must be a string or a Uint8Array");
  };

  const fs = {
    readFileSync(path, options) {
      const bytes = call("read", path);
      const encoding = encodingOf(options);
      return encoding ? bytes.toString(encoding) : bytes;
    },
    existsSync: (path) => call("exists", path),
    statSync: (path) => stats(call("stat", path)),
    readdirSync: (path) => call("readdir", path),
    writeFileSync(path, data) {
      call("write", path, bytesOf(data));
    },
    appendFileSync(path, data) {
      call("append", path, bytesOf(data));
    },
    mkdirSync(path, options) {
      call("mkdir", path, { recursive: !!(options && options.recursive) });
    },
    unlinkSync(path) {
      call("unlink", path);
    },
    renameSync(from, to) {
      call("rename", from, to);
    },
  };
  const unsupported = [
    "rmSync", "rmdirSync", "openSync", "createReadStream", "createWriteStream", "watch",
    "chmodSync", "symlinkSync", "linkSync", "readlinkSync", "lstatSync",
  ];
  for (const name of unsupported) {
    fs[name] = () => {
      throw new Error(`fs.${name} is not supported in scripts`);
    };
  }

  const names = new Set(["fs", "node:fs", "fs/promises", "node:fs/promises"]);
  const sync = new Set(["fs", "node:fs"]);
  const previous = globalThis.require;
  globalThis.require = (name) => {
    if (off && names.has(name)) throw new Error(refuse());
    if (sync.has(name)) return fs;
    return previous(name);
  };
})();
