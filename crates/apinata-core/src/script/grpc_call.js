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

  // The iteration methods both list kinds share, over a fresh array per call.
  const iterate = (read) => ({
    each: (fn, self) => { read().forEach(bound(fn, self)); },
    find: (fn, self) => read().find(bound(fn, self)),
    filter: (fn, self) => read().filter(bound(fn, self)),
    map: (fn, self) => read().map(bound(fn, self)),
    reduce: (fn, ...init) => (init.length ? read().reduce(fn, init[0]) : read().reduce(fn)),
  });

  // Keys match case-insensitively, as a server reads metadata names. `write(method, op, ...args)`
  // makes one edit, `method` naming what the script called for the error a late write throws.
  const metadataList = (read, write) => {
    const entry = (key) =>
      typeof key === "string" ? read().find((e) => e.key.toLowerCase() === key.toLowerCase()) : undefined;
    const upsert = (method, key, value) => write(method, "upsert", key, String(value));
    return {
      ...iterate(read),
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
    response: response === undefined ? undefined : {
      statusCode: response.statusCode,
      statusText: response.statusText,
      duration: response.duration,
      messages: messageList(response.messages),
      metadata: metadataList(() => copy(response.metadata), late),
      trailers: metadataList(() => copy(response.trailers), late),
    },
  };
  bru.runRequest = () => Promise.reject(new Error("bru.runRequest is not supported in gRPC scripts"));
})();
