// `bru.grpc` over the host's `__grpc` dispatch. Lists read through a function so the request's
// metadata stays live while before-call-start edits it; every read hands out copies.
(() => {
  const host = globalThis.__grpc;
  delete globalThis.__grpc;
  const unsupported = __apinata.unsupported;
  const ask = (op, ...args) => {
    const answer = JSON.parse(host(op, JSON.stringify(args)));
    if ("e" in answer) throw new Error(answer.e);
    if ("u" in answer) unsupported(answer.u);
    return answer.v;
  };
  const copy = (value) => (value === undefined ? undefined : JSON.parse(JSON.stringify(value)));
  const bound = (fn, self) => (self === undefined ? fn : fn.bind(self));

  // The iteration methods both list kinds share, over a fresh array per call; an extra
  // argument after the accumulator is `reduce`'s `this`.
  const iterate = (read) => ({
    each: (fn, self) => { read().forEach(bound(fn, self)); },
    find: (fn, self) => read().find(bound(fn, self)),
    filter: (fn, self) => read().filter(bound(fn, self)),
    map: (fn, self) => read().map(bound(fn, self)),
    reduce: (fn, ...args) => {
      const f = args.length > 1 ? fn.bind(args[1]) : fn;
      return args.length ? read().reduce(f, args[0]) : read().reduce(f);
    },
  });

  // Keys match case-insensitively, as a server reads metadata names. `write(method, op, ...args)`
  // makes one edit, `method` naming what the script called for the error a late write throws.
  const metadataList = (read, write) => {
    const entry = (key) =>
      typeof key === "string" ? read().find((e) => e.key.toLowerCase() === key.toLowerCase()) : undefined;
    const upsert = (method, key, value) => write(method, "upsert", key, String(value));
    // A string finds its key; an object must match its value too.
    const indexOf = (item) => {
      const found = entry(typeof item === "string" ? item : item?.key);
      if (found === undefined) return -1;
      const same = (e) => e.key === found.key && (typeof item === "string" || e.value === item.value);
      return read().findIndex(same);
    };
    // Defined rather than assigned, so a `__proto__` key stays an ordinary entry.
    const toObject = () =>
      read().reduce((out, e) => Object.defineProperty(out, e.key, {
        value: e.value, writable: true, enumerable: true, configurable: true,
      }), {});
    return {
      ...iterate(read),
      all: read,
      count: () => read().length,
      indexOf,
      toObject,
      toJSON: read,
      upsert: (key, value) => { upsert("upsert", key, value); },
      add: (item) => {
        if (item && typeof item === "object") upsert("add", item.key, item.value);
      },
      remove: (key) => { write("remove", "remove", key); },
      clear: () => { write("clear", "clear"); },
      get: (key) => entry(key)?.value,
      one: (key) => entry(key),
      has: (key, value) => {
        const e = entry(key);
        return e !== undefined && (value === undefined || e.value === value);
      },
      toString: () => read().map((e) => `${e.key}: ${e.value}`).join("\n"),
    };
  };

  const messageList = (items) => {
    const read = () => copy(items);
    return {
      ...iterate(read),
      all: read,
      get: (i = 0) => read()[i],
      count: () => items.length,
      toJSON: read,
    };
  };

  // The response's lists are what the server sent, so every write throws without the host.
  const late = (method) => {
    throw new Error(
      `metadata.${method}() is not available once the call has been sent; change metadata in the before-call-start hook`,
    );
  };

  const snap = ask("request");
  const response = ask("response");
  bru.grpc = {
    request: {
      url: snap.url,
      method: snap.method,
      methodType: snap.methodType,
      name: snap.name,
      protoPath: snap.protoPath,
      authMode: snap.authMode,
      metadata: metadataList(
        () => ask("request").metadata,
        (method, op, ...args) => ask(op, method, ...args),
      ),
      messages: messageList(snap.messages),
    },
  };
  // Before the call there is no `response` key at all, as in Bruno's before-call-start.
  if (response !== undefined) {
    bru.grpc.response = {
      statusCode: response.statusCode,
      statusText: response.statusText,
      duration: response.duration,
      messages: messageList(response.messages),
      metadata: metadataList(() => copy(response.metadata), late),
      trailers: metadataList(() => copy(response.trailers), late),
    };
  }
  bru.runRequest = () => Promise.reject(new Error("bru.runRequest is not supported in gRPC scripts"));
})();
