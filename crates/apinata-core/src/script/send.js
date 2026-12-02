// Builds `bru.sendRequest`, `axios` and `node-fetch` over the async host send, which it takes
// off the global object. The shared `send` stays on `__apinata` for later libraries.
(() => {
  const host = globalThis.__send;
  delete globalThis.__send;

  // A binary body crosses to the host as base64 of the view's own bytes, encoded at call time
  // so later writes to the buffer never reach the send; anything else answers null. A detached
  // buffer throws the engine's TypeError. `Buffer` is looked up per call, as libraries install
  // after this file.
  const bytesOf = (body) => {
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
    return out;
  };

  // A non-2xx status rejects as axios's `validateStatus` does, carrying the response.
  const send = async (config) => {
    const answer = JSON.parse(await host(JSON.stringify(normalise(config))));
    if ("e" in answer) throw new Error(answer.e);
    const res = answer.v;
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

  const BINARY = "binary bodies are not supported";
  const fetchError = (message) => {
    const e = new Error(message);
    e.name = "FetchError";
    e.type = "system";
    return e;
  };

  // node-fetch over the same host send, asking for the body as text. Every status resolves;
  // only a host error rejects. A text body gets node-fetch's default type unless one was given;
  // a binary one gets none.
  const fetch = async (url, init) => {
    init = init || {};
    const headers = new Headers(init.headers);
    const config = {
      method: String(init.method || "get").toUpperCase(),
      url: typeof url === "string" ? url : String(url && url.href !== undefined ? url.href : url),
      raw: true,
    };
    const body = init.body;
    if (body !== undefined && body !== null) {
      const bytes = bytesOf(body);
      if (bytes) config.body_b64 = bytes.b64;
      else {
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
    const refuse = async () => {
      throw new Error(BINARY);
    };
    return {
      status: res.status,
      ok: res.status >= 200 && res.status < 300,
      statusText: res.statusText,
      url: config.url,
      headers: received,
      text: async () => res.text,
      // A leading BOM is dropped before parsing, as the host's own body parse does.
      json: async () => JSON.parse(res.text.replace(/^\uFEFF/, "")),
      arrayBuffer: refuse,
      blob: refuse,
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
