// The `fs` layer of `require`: answers the `fs` names under the collection's grant over the
// host's `__fs` and hands every other name to the previous `require`. Written for Apinata.
(() => {
  const off = globalThis.__fsOff;
  const refuse = globalThis.__fsRefuse;
  const host = globalThis.__fs;
  const hostAsync = globalThis.__fsAsync;
  delete globalThis.__fsOff;
  delete globalThis.__fsRefuse;
  delete globalThis.__fs;
  delete globalThis.__fsAsync;

  // JSON turns `undefined` into `null`, so a left-out argument crosses as a marker and the
  // host can name it as Node does.
  const wire = (args) =>
    JSON.stringify(args.map((a) => (a === undefined ? { $undefined: true } : a)));

  // File bytes arrive as base64 and become a Buffer, a failure becomes an Error carrying
  // Node's code, and a send `fs` cannot serve throws as unsupported.
  const settle = (text) => {
    const answer = JSON.parse(text);
    if ("u" in answer) __apinata.unsupportedBecause(answer.u);
    if ("e" in answer) {
      const e = new Error(answer.e);
      if (answer.code !== undefined) e.code = answer.code;
      throw e;
    }
    return "b" in answer ? Buffer.from(answer.b, "base64") : answer.v;
  };
  const call = (op, ...args) => settle(host(op, wire(args)));
  const callAsync = async (op, ...args) => settle(await hostAsync(op, wire(args)));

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

  const decoded = (bytes, options) => {
    const encoding = encodingOf(options);
    return encoding ? bytes.toString(encoding) : bytes;
  };

  // Each promise twin settles as its sync member would, through the host's async call.
  const promises = {
    readFile: async (path, options) => decoded(await callAsync("read", path), options),
    stat: async (path) => stats(await callAsync("stat", path)),
    readdir: (path) => callAsync("readdir", path),
    writeFile: async (path, data) => {
      await callAsync("write", path, bytesOf(data));
    },
    appendFile: async (path, data) => {
      await callAsync("append", path, bytesOf(data));
    },
    mkdir: async (path, options) => {
      await callAsync("mkdir", path, { recursive: !!(options && options.recursive) });
    },
    unlink: async (path) => {
      await callAsync("unlink", path);
    },
    rename: async (from, to) => {
      await callAsync("rename", from, to);
    },
  };

  const fs = {
    promises,
    readFileSync: (path, options) => decoded(call("read", path), options),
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
  for (const name of ["rm", "rmdir", "open", "watch", "chmod", "symlink", "link", "readlink", "lstat"]) {
    promises[name] = async () => {
      throw new Error(`fs.promises.${name} is not supported in scripts`);
    };
  }

  const names = new Set(["fs", "node:fs", "fs/promises", "node:fs/promises"]);
  const sync = new Set(["fs", "node:fs"]);
  const promised = new Set(["fs/promises", "node:fs/promises"]);
  const previous = globalThis.require;
  globalThis.require = (name) => {
    if (off && names.has(name)) throw new Error(refuse());
    if (sync.has(name)) return fs;
    if (promised.has(name)) return promises;
    return previous(name);
  };
})();
