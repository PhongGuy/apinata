// The packages layer of `require`: loads CommonJS packages from the collection's own
// `node_modules` over the host's `__pkgResolve` and `__pkgRead`, below every bundled layer so
// bundled names answer first. Written for Apinata.
(() => {
  const resolveHost = globalThis.__pkgResolve;
  const readHost = globalThis.__pkgRead;
  delete globalThis.__pkgResolve;
  delete globalThis.__pkgRead;

  const settle = (text) => {
    const answer = JSON.parse(text);
    if ("e" in answer) {
      const e = new Error(answer.e);
      if (answer.code !== undefined) e.code = answer.code;
      throw e;
    }
    return answer.v;
  };

  // Modules by resolved path, so a file reached through two links runs once. An entry is cached
  // before its body runs, so a require cycle sees the partial exports, and dropped if it throws.
  const cache = new Map();
  // The resolved folder of the package file whose `require` is running ("" for scripts), so a
  // bare name walks up from the package that asked.
  let from = "";

  const load = (found) => {
    const hit = cache.get(found.path);
    if (hit) return hit.exports;
    const source = settle(readHost(found.path));
    const module = { exports: {}, id: found.path, filename: found.path, loaded: false };
    cache.set(found.path, module);
    try {
      if (found.json) module.exports = JSON.parse(source);
      else {
        const body = new Function("exports", "require", "module", "__filename", "__dirname", source);
        body.call(module.exports, module.exports, requireFrom(found.dir), module, found.path, found.dir);
      }
    } catch (e) {
      cache.delete(found.path);
      throw e;
    }
    module.loaded = true;
    return module.exports;
  };

  // The host's path rule (`.`, `..`, `./`, `../`, absolute on any platform), widened to every
  // dotted name: the collection-module layer reads those as local files, which package code
  // must never reach.
  const isPath = (name) =>
    name.startsWith(".") || name.startsWith("/") || name.startsWith("\\") || /^[A-Za-z]:[\\/]/.test(name);

  // Paths stay package files; bare names go through the whole chain so bundled names win here too.
  const requireFrom = (dir) => (name) => {
    name = String(name);
    if (isPath(name)) return load(settle(resolveHost(name, dir)));
    const outer = from;
    from = dir;
    try {
      return globalThis.require(name);
    } finally {
      from = outer;
    }
  };

  // Node's own modules that are not bundled. Bundled ones never get this far; they stay listed
  // so unbundling one later refuses it rather than loading a copy from `node_modules`.
  const BUILTINS = new Set([
    "assert", "assert/strict", "async_hooks", "buffer", "child_process", "cluster", "console",
    "constants", "crypto", "dgram", "diagnostics_channel", "dns", "dns/promises", "domain", "events",
    "fs", "fs/promises", "http", "http2", "https", "inspector", "inspector/promises", "module", "net",
    "os", "path", "path/posix", "path/win32", "perf_hooks", "process", "punycode", "querystring",
    "readline", "readline/promises", "repl", "stream", "stream/consumers", "stream/promises",
    "stream/web", "string_decoder", "sys", "timers", "timers/promises", "tls", "trace_events", "tty",
    "url", "util", "util/types", "v8", "vm", "wasi", "worker_threads", "zlib",
  ]);

  const previous = globalThis.require;
  globalThis.require = (name) => {
    name = String(name);
    if (name === "chai") return previous(name);
    if (BUILTINS.has(name) || name.startsWith("node:")) {
      throw new Error(`Node built-in '${name}' is not available in scripts`);
    }
    return load(settle(resolveHost(name, from)));
  };
})();
