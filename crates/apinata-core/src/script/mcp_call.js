// `bru.mcp` over the host's `__mcp` dispatch, built for the stage the script runs in: nothing
// before the session connects, one call's request and response, or the closed session. None of
// them change while the scripts run, so each view is read once and handed out as a plain object.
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
  const stage = ask("stage");
  if (stage === "call") bru.mcp = { request: ask("request"), response: ask("response") };
  if (stage === "session") bru.mcp = { session: ask("session") };
  bru.runRequest = () => Promise.reject(new Error("bru.runRequest is not supported in MCP scripts"));
})();
