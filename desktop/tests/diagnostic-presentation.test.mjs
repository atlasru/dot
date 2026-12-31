import assert from "node:assert/strict";
import { test } from "node:test";
import { homePingPresentation } from "../src/diagnosticPresentation.ts";

const settings = {
  method: "proxy_get", url: "https://example.invalid/test", timeout_seconds: 5,
  attempts: 3, aggregation: "median", parallelism: 4, on_start: false,
  repeat_minutes: 0, selected_only: false,
};
function resultNode(measurement = settings, overrides = {}) {
  const diagnostic = {
    method: measurement.method, latency_ms: 12, tested_at_ms: 1000, success: true,
    error: null, url: measurement.method.startsWith("proxy") ? measurement.url : null,
    samples: [12, 12, 12], active_tunnel: false, settings: measurement, ...overrides,
  };
  return {
    id: "fixture", diagnostic, latency_ms: diagnostic.latency_ms,
    latency_failed: !diagnostic.success && diagnostic.error === "fixture failure",
  };
}

test("Home labels method-specific diagnostics and shows a matching success", () => {
  for (const [method, label] of Object.entries({
    proxy_get: "PROXY GET", proxy_head: "PROXY HEAD", tcp: "TCP PING", icmp: "ICMP PING",
  })) {
    const current = { ...settings, method };
    assert.deepEqual(homePingPresentation(resultNode(current), current, false), { label, status: "12 ms", failed: false });
  }
  assert.equal(homePingPresentation(resultNode(settings, { latency_ms: 0 }), settings, false).status, "0 ms");
});

test("Home distinguishes unavailable, failed, unmeasured and active testing", () => {
  const head = { ...settings, method: "proxy_head" };
  const unsupported = resultNode(head, { latency_ms: null, success: false, error: "HEAD unsupported by test server", samples: [] });
  assert.deepEqual(homePingPresentation(unsupported, head, false), { label: "PROXY HEAD", status: "UNAVAILABLE", failed: false });
  const failed = resultNode(head, { latency_ms: null, success: false, error: "fixture failure", samples: [] });
  assert.equal(homePingPresentation(failed, head, false).status, "FAILED");
  assert.equal(homePingPresentation(failed, head, false).failed, true);
  assert.equal(homePingPresentation(failed, head, true).status, "TESTING…");
  assert.equal(homePingPresentation(failed, head, true).failed, false);
  assert.equal(homePingPresentation({ diagnostic: null, latency_ms: 12, latency_failed: true }, head, false).status, "READY");
});

test("An out-of-order preference refresh cannot relabel a cached result", () => {
  const old = resultNode(settings);
  const tcp = { ...settings, method: "tcp" };
  assert.deepEqual(homePingPresentation(old, tcp, false), { label: "TCP PING", status: "READY", failed: false });
  for (const changed of [{ url: "https://example.invalid/other" }, { attempts: 1 }, { timeout_seconds: 10 }]) {
    assert.equal(homePingPresentation(old, { ...settings, ...changed }, false).status, "READY");
  }
  assert.equal(homePingPresentation(resultNode(settings, { method: "tcp" }), settings, false).status, "READY");
  assert.equal(homePingPresentation(resultNode(settings, { active_tunnel: true }), settings, false).status, "READY");
});
