// Builds `bru.sendRequest`, `axios` and `node-fetch` over the async host send, which it takes
// off the global object. The shared `send` stays on `__apinata` for later libraries.
(() => {
  const host = globalThis.__send;
  delete globalThis.__send;

  // node-fetch's Blob, kept off the global object: immutable bytes and a lower-cased type. The
  // bytes live in a WeakMap so a script cannot reach in and change them.
  const blobBytes = new WeakMap();
  class Blob {
    constructor(bytes, type) {
      blobBytes.set(this, bytes);
      this._type = String(type || "").toLowerCase();
    }
    get size() { return blobBytes.get(this).byteLength; }
    get type() { return this._type; }
    get [Symbol.toStringTag]() { return "Blob"; }
    async arrayBuffer() { return copyOut(blobBytes.get(this)); }
    async text() { return new globalThis.TextDecoder().decode(blobBytes.get(this)); }
    // Negative indexes count from the end and the window is clamped, as Array's slice does.
    slice(start, end, type) {
      const bytes = blobBytes.get(this);
      const at = (i, fallback) => {
        if (i === undefined) return fallback;
        i = Math.trunc(Number(i)) || 0;
        return i < 0 ? Math.max(bytes.length + i, 0) : Math.min(i, bytes.length);
      };
      const from = at(start, 0);
      const to = Math.max(at(end, bytes.length), from);
      return new Blob(bytes.subarray(from, to), type);
    }
    stream() { throw new Error("Blob.stream() is not supported"); }
  }

  // An ArrayBuffer holding exactly the view's bytes: a Buffer may be a window on a larger store.
  const copyOut = (view) => view.buffer.slice(view.byteOffset, view.byteOffset + view.byteLength);

  // A binary body crosses to the host as base64 of the view's own bytes, encoded at call time
  // so later writes to the buffer never reach the send; anything else answers null. A detached
  // buffer throws the engine's TypeError. `Buffer` is looked up per call, as libraries install
  // after this file.
  const bytesOf = (body) => {
    if (body instanceof Blob) return { b64: globalThis.Buffer.from(blobBytes.get(body)).toString("base64") };
    const shared = typeof SharedArrayBuffer === "function" && body instanceof SharedArrayBuffer;
    const whole = body instanceof ArrayBuffer || shared;
    if (!whole && !ArrayBuffer.isView(body)) return null;
    const buffer = whole ? body : body.buffer;
    if (buffer.detached) throw new TypeError("the body's buffer is detached");
    const view = whole
      ? new Uint8Array(body)
      : new Uint8Array(buffer, body.byteOffset, body.byteLength);
    return { b64: globalThis.Buffer.from(view).toString("base64") };
  };

  // axios's config shape: a string is the URL, binary data goes as its bytes with no added
  // type, and object data goes as JSON unless the caller chose a content type; string data goes
  // as is.
  const normalise = (config) => {
    if (typeof config === "string") config = { url: config };
    config = config || {};
    const headers = [];
    for (const [name, value] of Object.entries(config.headers || {})) {
      if (value !== undefined && value !== null) headers.push([name, String(value)]);
    }
    const out = {
      method: String(config.method || "get").toUpperCase(),
      url: String(config.url ?? ""),
      headers,
    };
    const data = config.data;
    const bytes = bytesOf(data);
    if (bytes) out.body_b64 = bytes.b64;
    else if (typeof data === "string") out.body = data;
    else if (data !== undefined && data !== null) {
      out.body = JSON.stringify(data);
      if (!headers.some(([name]) => name.toLowerCase() === "content-type")) {
        headers.push(["Content-Type", "application/json"]);
      }
    }
    if (config.timeout) out.timeout = Number(config.timeout);
    // Node's axios hands `arraybuffer` back as a Buffer and leaves `text` and `blob` unparsed.
    const type = config.responseType;
    if (type === "stream") throw new Error("responseType 'stream' is not supported");
    if (type === "arraybuffer") out.bytes = true;
    else if (type === "text" || type === "blob") out.raw = true;
    return out;
  };

  // A body's bytes, from base64 when the host sent them and from the UTF-8 text when that alone
  // rebuilds them; a body the host could not hand over rejects with its reason.
  const bodyBytes = (res) => {
    if (res.bin && "e" in res.bin) throw new Error(res.bin.e);
    if (res.bin) return globalThis.Buffer.from(res.bin.b64, "base64");
    return globalThis.Buffer.from(res.text, "utf8");
  };

  // A non-2xx status rejects as axios's `validateStatus` does, carrying the response.
  const send = async (config) => {
    const out = normalise(config);
    const answer = JSON.parse(await host(JSON.stringify(out)));
    if ("e" in answer) throw new Error(answer.e);
    const res = answer.v;
    if (out.bytes) res.data = bodyBytes(res);
    else if (out.raw) res.data = res.text;
    delete res.bin;
    delete res.text;
    if (res.status < 200 || res.status >= 300) {
      const e = new Error("Request failed with status code " + res.status);
      e.status = res.status;
      e.code = res.status < 500 ? "ERR_BAD_REQUEST" : "ERR_BAD_RESPONSE";
      e.response = res;
      throw e;
    }
    return res;
  };

  // With a callback, the callback sees the outcome first: a success resolves the response, a
  // failure resolves `undefined`, and a callback that throws rejects with its own error.
  bru.sendRequest = async (config, cb) => {
    if (typeof cb !== "function") return send(config);
    let res;
    try {
      res = await send(config);
    } catch (err) {
      await cb(err, null);
      return undefined;
    }
    await cb(null, res);
    return res;
  };

  const axios = (config) => send(config);
  for (const method of ["get", "delete"]) {
    axios[method] = (url, config) => send({ ...config, method, url });
  }
  for (const method of ["post", "put", "patch"]) {
    axios[method] = (url, data, config) => send({ ...config, method, url, data });
  }
  globalThis.axios = axios;

  // node-fetch's header bag: names lower-cased, each holding its values in order, read back in
  // name order with repeats joined by ", " except through `raw()`.
  class Headers {
    constructor(init) {
      this._map = new Map();
      // A copy takes the source's lists, so repeats stay apart for `raw()`.
      if (init instanceof Headers) {
        for (const [name, list] of init._map) this._map.set(name, list.slice());
      } else if (Array.isArray(init)) {
        for (const [name, value] of init) this.append(name, value);
      } else if (init) {
        for (const [name, value] of Object.entries(init)) {
          if (value !== undefined && value !== null) this.append(name, value);
        }
      }
    }
    append(name, value) {
      const key = String(name).toLowerCase();
      const list = this._map.get(key) || [];
      list.push(String(value));
      this._map.set(key, list);
    }
    set(name, value) { this._map.set(String(name).toLowerCase(), [String(value)]); }
    delete(name) { this._map.delete(String(name).toLowerCase()); }
    has(name) { return this._map.has(String(name).toLowerCase()); }
    get(name) {
      const list = this._map.get(String(name).toLowerCase());
      return list ? list.join(", ") : null;
    }
    raw() {
      const out = {};
      for (const [name, list] of this._map) out[name] = list.slice();
      return out;
    }
    *entries() {
      for (const name of [...this._map.keys()].sort()) yield [name, this.get(name)];
    }
    *keys() { for (const [name] of this.entries()) yield name; }
    *values() { for (const [, value] of this.entries()) yield value; }
    [Symbol.iterator]() { return this.entries(); }
    forEach(cb, thisArg) {
      for (const [name, value] of this.entries()) cb.call(thisArg, value, name, this);
    }
  }

  const fetchError = (message) => {
    const e = new Error(message);
    e.name = "FetchError";
    e.type = "system";
    return e;
  };

  // node-fetch over the same host send, asking for the body as text and, since any body method
  // may be called later, its bytes too. Every status resolves; only a host error rejects. A text
  // body gets node-fetch's default type unless one was given; a binary one gets none.
  const fetch = async (url, init) => {
    init = init || {};
    const headers = new Headers(init.headers);
    const config = {
      method: String(init.method || "get").toUpperCase(),
      url: typeof url === "string" ? url : String(url && url.href !== undefined ? url.href : url),
      raw: true,
      bin: true,
    };
    const body = init.body;
    if (body !== undefined && body !== null) {
      const bytes = bytesOf(body);
      if (bytes) {
        config.body_b64 = bytes.b64;
        if (body instanceof Blob && body.type && !headers.has("content-type")) {
          headers.set("Content-Type", body.type);
        }
      } else {
        // `URLSearchParams` is installed after this file, so it is looked up per call.
        const form = typeof URLSearchParams === "function" && body instanceof URLSearchParams;
        if (!headers.has("content-type")) {
          headers.set(
            "Content-Type",
            form ? "application/x-www-form-urlencoded;charset=UTF-8" : "text/plain;charset=UTF-8",
          );
        }
        config.body = String(body);
      }
    }
    config.headers = [...headers.entries()];
    if (init.timeout) config.timeout = Number(init.timeout);
    const answer = JSON.parse(await host(JSON.stringify(config)));
    if ("e" in answer) throw fetchError(answer.e);
    const res = answer.v;
    const received = new Headers();
    for (const [name, value] of Object.entries(res.headers)) {
      for (const one of Array.isArray(value) ? value : [value]) received.append(name, one);
    }
    // Each body method reads the body once, as node-fetch's do; a second read rejects.
    let used = false;
    const consume = (read) => async () => {
      if (used) throw new TypeError("body used already for: " + config.url);
      used = true;
      return read();
    };
    return {
      status: res.status,
      ok: res.status >= 200 && res.status < 300,
      statusText: res.statusText,
      url: config.url,
      headers: received,
      get bodyUsed() { return used; },
      text: consume(() => res.text),
      // A leading BOM is dropped before parsing, as the host's own body parse does.
      json: consume(() => JSON.parse(res.text.replace(/^\uFEFF/, ""))),
      buffer: consume(() => bodyBytes(res)),
      arrayBuffer: consume(() => copyOut(bodyBytes(res))),
      blob: consume(() => new Blob(bodyBytes(res), received.get("content-type"))),
    };
  };
  fetch.default = fetch;
  fetch.Headers = Headers;

  // Each library answers its own module names and hands the rest to the previous `require`.
  const previous = globalThis.require;
  globalThis.require = (name) => {
    name = String(name);
    if (name === "axios") return axios;
    if (name === "node-fetch") return fetch;
    return previous(name);
  };

  __apinata.send = send;
})();
