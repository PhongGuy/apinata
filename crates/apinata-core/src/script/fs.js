// The `fs` layer of `require`: answers the four `fs` names and hands every other name to the
// previous `require`. Written for Apinata.
(() => {
  const off = globalThis.__fsOff;
  const refuse = globalThis.__fsRefuse;
  delete globalThis.__fsOff;
  delete globalThis.__fsRefuse;

  const names = new Set(["fs", "node:fs", "fs/promises", "node:fs/promises"]);
  const previous = globalThis.require;
  globalThis.require = (name) => {
    if (off && names.has(name)) throw new Error(refuse());
    return previous(name);
  };
})();
