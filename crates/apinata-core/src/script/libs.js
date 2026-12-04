// `moment`, `_` (lodash), `tv4`, `Buffer`, `Ajv`, `addFormats`, `cheerio` and `xml2Json` are globals and their modules answer
// `require`, all evaluated on first use so a phase that never uses them never pays. `CryptoJS` is not a
// global (use `require('crypto-js')`), nor is `handlebars`; `Ajv` and `addFormats` come from one bundle, evaluated once for both.
(() => {
  const load = globalThis.__loadLib;
  const proxyTarget = globalThis.__proxyTarget;
  delete globalThis.__loadLib;
  delete globalThis.__proxyTarget;
  const cache = {};
  const get = (name) => (cache[name] ??= name === "buffer" ? nodeBuffer(load(name)) : load(name));
  const modules = {
    moment: () => get("moment"), lodash: () => get("lodash"), "crypto-js": () => get("crypto-js"), tv4: () => get("tv4"),
    buffer: () => get("buffer"), "node:buffer": () => get("buffer"), ajv: () => get("ajv").Ajv, "ajv-formats": () => get("ajv").addFormats,
    cheerio: () => get("cheerio"), xml2js: () => get("xml2js"), handlebars: () => get("handlebars"),
  };
  // Postman's xml2Json: one synchronous parse with its options, answering xml2js's result as is,
  // so text that is not XML gives `undefined` and empty text `null`.
  const xml2Json = () => (text) => {
    let out = {};
    const options = { explicitArray: false, async: false, trim: true, mergeAttrs: false };
    get("xml2js").parseString(text, options, (_, result) => { out = result; });
    return out;
  };
  const globals = { moment: modules.moment, _: modules.lodash, tv4: modules.tv4, Buffer: () => get("buffer").Buffer,
    Ajv: modules.ajv, addFormats: modules["ajv-formats"], cheerio: modules.cheerio, xml2Json };

  // Reflection and brand checks the inspect text uses, captured now so a script cannot swap one for a
  // function that receives a value the formatter unwrapped from a proxy.
  const uncurry = Function.prototype.bind.bind(Function.prototype.call);
  const { getOwnPropertyDescriptor: gopd, getPrototypeOf: gpo, keys: okeys, hasOwn, is: oIs } = Object;
  const ownKeys = Reflect.ownKeys, isArray = Array.isArray, isNaNum = Number.isNaN, toObject = Object, toStr = String;
  const pie = uncurry(Object.prototype.propertyIsEnumerable), objTag = uncurry(Object.prototype.toString);
  const dateTime = uncurry(Date.prototype.getTime), dateISO = uncurry(Date.prototype.toISOString);
  const datePrim = Date.prototype[Symbol.toPrimitive];
  const getterOf = (proto, k) => uncurry(gopd(proto, k).get);
  const reSource = getterOf(RegExp.prototype, "source");
  const reFlags = Object.entries({ hasIndices: "d", global: "g", ignoreCase: "i", multiline: "m", dotAll: "s", unicode: "u", unicodeSets: "v", sticky: "y" })
    .map(([k, c]) => [c, getterOf(RegExp.prototype, k)]);
  const mapHas = uncurry(Map.prototype.has), setHas = uncurry(Set.prototype.has);
  const mapSize = getterOf(Map.prototype, "size"), setSize = getterOf(Set.prototype, "size");
  const mapEntries = uncurry(Map.prototype.entries), setValues = uncurry(Set.prototype.values);
  const mapNext = uncurry(gopd(gpo(new Map().entries()), "next").value), setNext = uncurry(gopd(gpo(new Set().values()), "next").value);

  // The vendored Buffer predates Node's base64url. Decoding goes through base64, whose decoder already
  // reads `-_` and missing padding; encoding maps base64's `+/` to `-_` and strips the padding. Its
  // UTF-8 decoder replaces each bad byte, so utf8 decodes the clamped byte range itself with the WHATWG
  // replacement rules, as Node does.
  function nodeBuffer(mod) {
    const B = mod.Buffer, P = B.prototype;
    const url = (e) => e != null && String(e).toLowerCase() === "base64url";
    const utf8 = (e) => e === undefined || /^utf-?8$/i.test(String(e));
    const plain = (args) => args.map((a, i) => (i > 0 && url(a) ? "base64" : a));
    const { isEncoding, from, byteLength } = B;
    const { toString, write, fill } = P;
    // Node turns the encoding into a string first; the engine's own messages differ, so throw Node's.
    const asText = (e) => {
      if (typeof e === "symbol") throw new TypeError("Cannot convert a Symbol value to a string");
      const callable = (k) => typeof e[k] === "function";
      if (Object(e) === e && ![Symbol.toPrimitive, "toString", "valueOf"].some(callable)) {
        throw new TypeError("Cannot convert object to primitive value");
      }
      // Joining a sparse array past the engine's string limit fails in Node at once; do not walk the holes.
      if (Array.isArray(e) && e.length >= 536870890 && e.toString === Array.prototype.toString && e.join === Array.prototype.join) {
        throw new RangeError("Invalid string length");
      }
      return String(e);
    };
    // util.format's %s: an object with a builtin toString is inspected one level deep, the rest as String().
    // The inspect subset covers plain objects, class instances, arrays, Date, RegExp, Map and Set.
    // util.inspect's string form: single quotes unless the text holds one, control characters escaped.
    const ESCAPES = /[\x00-\x1f\x27\x5c\x7f-\x9f]|[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/g;
    const NAMED = { 8: "\\b", 9: "\\t", 10: "\\n", 12: "\\f", 13: "\\r", 39: "\\'", 92: "\\\\" };
    const quote = (s) => {
      let mark = "'";
      if (s.includes("'")) mark = !s.includes('"') ? '"' : !s.includes("`") && !s.includes("${") ? "`" : "'";
      return mark + s.replace(ESCAPES, (c) => {
        const code = c.charCodeAt(0);
        if (code === 39 && mark !== "'") return c;
        if (code in NAMED) return NAMED[code];
        return code >= 0xd800 && code <= 0xdfff ? `\\u${code.toString(16)}` : `\\x${code.toString(16).toUpperCase().padStart(2, "0")}`;
      }) + mark;
    };
    // The formatter runs on an error path, so it reads properties through descriptors and never runs a getter.
    const find = (o, k) => {
      for (; o !== null; o = gpo(o)) {
        const d = gopd(o, k);
        if (d) return { d, holder: o };
      }
      return null;
    };
    const fnName = (f) => {
      const d = gopd(f, "name");
      return d && typeof d.value === "string" ? d.value : "";
    };
    const GLOBALS = () => Object.getOwnPropertyNames(globalThis).filter((n) => /^[A-Z][a-zA-Z0-9]+$/.test(n));
    const builtinCtor = (holder) => {
      const c = gopd(holder, "constructor");
      return c !== undefined && typeof c.value === "function" && GLOBALS().includes(fnName(c.value));
    };
    // Builtins are told apart by brand, never by a Symbol.toStringTag a script can set.
    const brandOf = (v) => {
      if (isArray(v)) return "Array";
      const probes = {
        Date: () => dateTime(v),
        RegExp: () => reSource(v),
        Map: () => mapHas(v),
        Set: () => setHas(v),
      };
      for (const [name, probe] of Object.entries(probes)) {
        try { probe(); return name; } catch { /* not this brand */ }
      }
      return null;
    };
    // "Object" for anything a script tagged itself; a builtin's own tag (Error, Promise, ...) otherwise.
    const tagOf = (v) => {
      const t = find(v, Symbol.toStringTag);
      if (t && (!("value" in t.d) || !builtinCtor(t.holder))) return "Object";
      return objTag(v).slice(8, -1);
    };
    const ctorName = (v) => {
      for (let o = v; o !== null; o = gpo(o)) {
        const d = gopd(o, "constructor");
        if (d && typeof d.value === "function" && fnName(d.value) !== "") return fnName(d.value);
      }
      return null;
    };
    // Node treats a toString found on a builtin's prototype as builtin, so a class instance still gets inspected.
    const builtinToString = (e) => {
      const prim = find(e, Symbol.toPrimitive);
      if (prim && (!("value" in prim.d) || (typeof prim.d.value === "function" && prim.d.value !== datePrim && !(prim.holder !== e && builtinCtor(prim.holder))))) return false;
      const t = find(e, "toString");
      if (!t) return true;
      if (!("value" in t.d)) return false;
      if (typeof t.d.value !== "function") return true;
      return t.holder !== e && builtinCtor(t.holder);
    };
    const isIndex = (k) => typeof k === "string" && /^(0|[1-9]\d*)$/.test(k) && Number(k) < 2 ** 32 - 1;
    // Node packs more than six array entries into aligned columns; this is its groupArrayElements at breakLength 80.
    const group = (output, value) => {
      let total = 0, widest = 0, count = output.length;
      if (100 < output.length) count--;
      const lengths = [];
      for (let i = 0; i < count; i++) {
        lengths.push(output[i].length);
        total += output[i].length + 2;
        widest = Math.max(widest, output[i].length);
      }
      const cell = widest + 2;
      if (cell * 3 >= 80 || !(total / cell > 5 || widest <= 6)) return output;
      const bias = Math.max(cell - 3 - Math.sqrt(cell - total / output.length), 1);
      const columns = Math.min(Math.round(Math.sqrt(2.5 * bias * count) / bias), Math.floor(80 / cell), 12, 15);
      if (columns <= 1) return output;
      const widths = [];
      for (let i = 0; i < columns; i++) {
        let w = 0;
        for (let j = i; j < output.length; j += columns) w = Math.max(w, lengths[j] ?? 0);
        widths.push(w + 2);
      }
      const typeAt = (i) => {
        const d = gopd(value, i);
        return d && "value" in d ? typeof d.value : "accessor";
      };
      const numeric = Array.from({ length: output.length }, (_, i) => i).every((i) => typeAt(i) === "number" || typeAt(i) === "bigint");
      const pad = (t, n) => (numeric ? t.padStart(n) : t.padEnd(n));
      const rows = [];
      for (let i = 0; i < count; i += columns) {
        const max = Math.min(i + columns, count);
        let row = "", j = i;
        for (; j < max - 1; j++) row += pad(`${output[j]}, `, widths[j - i]);
        row += numeric ? output[j].padStart(widths[j - i] - 2) : output[j];
        rows.push(row);
      }
      if (100 < output.length) rows.push(output[count]);
      return rows;
    };
    // One line when it fits in 80 columns, otherwise one entry per line.
    const join = (open, close, output, array, value) => {
      const entries = output.length;
      if (array && entries > 6) output = group(output, value);
      if (entries === output.length) {
        let total = output.length + output.length + open.length + 10;
        if (total + output.length <= 80 && output.every((o) => (total += o.length) <= 80)) return `${open} ${output.join(", ")} ${close}`;
      }
      return `${open}\n  ${output.join(",\n  ")}\n${close}`;
    };
    const MAX_ITEMS = 100;
    const more = (n) => `... ${n} more item${n > 1 ? "s" : ""}`;
    const sizeOf = {
      Map: mapSize,
      Set: setSize,
    };
    const prop = (v, k) => {
      const d = gopd(v, k);
      if (!d) return "undefined";
      if (!("value" in d)) return d.get ? (d.set ? "[Getter/Setter]" : "[Getter]") : "[Setter]";
      return shown(d.value);
    };
    // Node's formatArray, which jumps from hole to hole through the present keys and stops after 100 entries.
    const arrayItems = (v, size) => {
      const output = [], max = Math.min(MAX_ITEMS, size);
      let i = 0;
      for (; i < max; i++) {
        if (!hasOwn(v, i)) break;
        output.push(prop(v, i));
      }
      if (i === max) {
        if (size > max) output.push(more(size - max));
        return output;
      }
      const keys = okeys(v);
      let index = i;
      for (; i < keys.length && output.length < max; i++) {
        const key = keys[i];
        if (!/^(0|[1-9][0-9]*)$/.test(key) || Number(key) > 2 ** 32 - 2) break;
        if (`${index}` !== key) {
          const gap = Number(key) - index;
          output.push(`<${gap} empty item${gap > 1 ? "s" : ""}>`);
          index = Number(key);
          if (output.length === max) break;
        }
        output.push(prop(v, key));
        index++;
      }
      const rest = size - index;
      if (output.length !== max) {
        if (rest > 0) output.push(`<${rest} empty item${rest > 1 ? "s" : ""}>`);
      } else if (rest > 0) output.push(more(rest));
      return output;
    };
    // Node formats a proxy from its target and never runs a trap; a revoked one shows as such.
    const REVOKED = {};
    const unwrap = (v) => {
      if (toObject(v) !== v) return v;
      const t = proxyTarget(v);
      return t === undefined || t === false ? v : t === null ? REVOKED : t;
    };
    // The one own string tag a null-prototype value can carry, since it inherits none.
    const ownTag = (v) => {
      const d = gopd(v, Symbol.toStringTag);
      return d && typeof d.value === "string" && d.value !== "" ? d : null;
    };
    const keyText = (k) => (typeof k === "symbol" ? String(k) : /^[A-Za-z_$][\w$]*$/.test(k) ? k : quote(k));
    // The flags come from each brand-checked getter, since `flags` itself reads properties a null prototype lacks.
    const flagsOf = (v) => reFlags.map(([c, get]) => (get(v) ? c : "")).join("");
    const inspect = (v, top) => {
      const brand = brandOf(v);
      const array = brand === "Array", map = brand === "Map", set = brand === "Set", text = brand === "Date" || brand === "RegExp";
      const name = ctorName(v);
      if (!brand && tagOf(v) !== "Object") return `[${name ?? tagOf(v)}]`;
      const size = array ? v.length : map || set ? sizeOf[brand](v) : 0;
      // A nested container with items prints as its name alone, so its keys need not be listed.
      const keys = !top && size > 0 ? [] : ownKeys(v).filter((k) => !(array && isIndex(k)) && pie(v, k));
      // Node's getPrefix: a null prototype names the kind, a shown tag renames a plain object and a hidden one follows it.
      const own = name === null ? ownTag(v) : null;
      const kind = brand ?? (own?.enumerable ? own.value : "Object");
      const hidden = own && !own.enumerable && own.value !== kind ? `[${own.value}] ` : "";
      const tag = name !== null && (map || set) && !name.includes(brand) ? `[${brand}] ` : "";
      const prefix = (count) => (name === null ? `[${kind}${count}: null prototype] ${hidden}` : `${name}${count} ${tag}`);
      const cut = () => (name === null ? prefix("").trimEnd() : `[${prefix("").trimEnd()}]`);
      if (text) {
        const base = brand === "Date"
          ? (isNaNum(dateTime(v)) ? "Invalid Date" : dateISO(v))
          : `/${reSource(v)}/${flagsOf(v)}`;
        const lead = prefix("");
        const body = lead === `${brand} ` ? base : lead + base;
        if (keys.length === 0) return body;
        if (!top) return cut();
        return join(`${body} {`, "}", keys.map((k) => `${keyText(k)}: ${prop(v, k)}`), false, v);
      }
      const open = array ? (name === "Array" ? "[" : `${prefix(`(${size})`)}[`)
        : map || set ? `${prefix(`(${size})`)}{`
        : name === "Object" ? "{" : `${prefix("")}{`;
      const close = array ? "]" : "}";
      if (size === 0 && keys.length === 0) return open + close;
      if (!top) return cut();
      let output = [];
      if (array) output = arrayItems(v, size);
      else if (map || set) {
        const it = map ? mapEntries(v) : setValues(v);
        const max = Math.min(MAX_ITEMS, size);
        for (let n = 0; n < max; n++) {
          const { value } = map ? mapNext(it) : setNext(it);
          output.push(map ? `${shown(value[0])} => ${shown(value[1])}` : shown(value));
        }
        if (size > max) output.push(more(size - max));
      }
      for (const k of keys) output.push(`${keyText(k)}: ${prop(v, k)}`);
      return join(open, close, output, array, v);
    };
    const shown = (v) => {
      if (typeof v === "string") return quote(v);
      if (toObject(v) === v && (v = unwrap(v)) === REVOKED) return "<Revoked Proxy>";
      if (typeof v === "function") return fnName(v) ? `[Function: ${fnName(v)}]` : "[Function (anonymous)]";
      return toObject(v) === v ? inspect(v, false) : nameOf(v);
    };
    const nameOf = (e) => {
      // Node inspects a proxy's target but converts the proxy itself with String(), so keep both.
      const original = e;
      if (toObject(e) === e && (e = unwrap(e)) === REVOKED) return "<Revoked Proxy>";
      if (typeof e === "bigint") return `${e}n`;
      if (oIs(e, -0)) return "-0";
      // A proxied function has no source to show, so the engine's own text for it would differ from Node's.
      if (typeof e === "function" && proxyTarget(original) !== undefined) return "function () { [native code] }";
      if (toObject(e) !== e || typeof e === "function") return toStr(original);
      // A proxy trap or a hostile prototype can still throw; the error text must not.
      try {
        const brand = brandOf(e);
        const inspectable = builtinToString(e) && (brand !== null || tagOf(e) === "Object");
        return inspectable ? inspect(e, true) : toStr(original);
      } catch {
        return "[Object]";
      }
    };
    B.isEncoding = (e) => url(e) || isEncoding(e);
    B.from = function (...args) { return from.apply(this, plain(args)); };
    B.byteLength = (...args) => byteLength(...plain(args));
    P.write = function (...args) { return write.apply(this, plain(args)); };
    P.fill = function (...args) { return fill.apply(this, plain(args)); };
    P.toString = function (encoding, start, end) {
      // Only a non-string can fail to convert, and Node returns "" for an empty range before converting it.
      const empty = () => toString.call(this, "latin1", start, end) === "";
      if (encoding !== undefined && typeof encoding !== "string" && empty()) return "";
      const name = encoding === undefined ? "utf8" : asText(encoding);
      if (utf8(name)) {
        // Decode the bytes in place, clamped exactly as the vendored toString clamps its range.
        let s = start, e = end;
        if (s === undefined || s < 0) s = 0;
        if (s > this.length) return "";
        if (e === undefined || e > this.length) e = this.length;
        if (e <= 0) return "";
        e >>>= 0; s >>>= 0;
        return e <= s ? "" : __apinata.utf8Decode(this.subarray(s, e));
      }
      if (url(name)) {
        const text = toString.call(this, "base64", start, end);
        return text.replace(/[+/=]/g, (c) => (c === "+" ? "-" : c === "/" ? "_" : ""));
      }
      if (isEncoding(name)) return toString.call(this, name, start, end);
      // Node names any other encoding unknown, but only once the clamped range holds a byte.
      if (empty()) return "";
      throw Object.assign(new TypeError("Unknown encoding: " + nameOf(encoding)), { code: "ERR_UNKNOWN_ENCODING" });
    };
    P.toLocaleString = P.toString;
    return mod;
  }

  const settle = (name, value) =>
    Object.defineProperty(globalThis, name, { value, writable: true, configurable: true });
  const reading = new Set();
  for (const [name, read] of Object.entries(globals)) {
    Object.defineProperty(globalThis, name, {
      configurable: true,
      get() {
        // lodash reads the old `_` while it loads; answer undefined then, not another load.
        if (reading.has(name)) return undefined;
        reading.add(name);
        try { const value = read(); settle(name, value); return value; } finally { reading.delete(name); }
      },
      set(value) { settle(name, value); },
    });
  }

  // The chai `jsonSchema` assertion reads ajv here, out of reach of a script that rebinds `require` or `Ajv`.
  Object.defineProperty(__apinata, "ajv", { value: () => get("ajv") });

  // Each library answers its own module names and hands the rest to the previous `require`.
  const previous = globalThis.require;
  globalThis.require = (name) => {
    name = String(name);
    return Object.hasOwn(modules, name) ? modules[name]() : previous(name);
  };
})();
