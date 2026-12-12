// `bru.mcp` over the host's `__mcp` dispatch. A finished call does not change while its
// scripts run, so both views are read once and handed out as plain objects.
(() => {
  const host = globalThis.__mcp;
  delete globalThis.__mcp;
  const unsupported = __apinata.unsupported;
  const ask = (op) => {
    const answer = JSON.parse(host(op, "[]"));
    if ("e" in answer) throw new Error(answer.e);
    if ("u" in answer) unsupported(answer.u);
    return answer.v;
  };
  bru.mcp = { request: ask("request"), response: ask("response") };
  bru.runRequest = () => Promise.reject(new Error("bru.runRequest is not supported in MCP scripts"));
})();
