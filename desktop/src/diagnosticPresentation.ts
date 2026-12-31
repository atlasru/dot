// SPDX-License-Identifier: GPL-3.0-or-later
import type { NodeView, PingSettings } from "./types";

const LABELS: Record<PingSettings["method"], string> = {
  proxy_get: "PROXY GET",
  proxy_head: "PROXY HEAD",
  tcp: "TCP PING",
  icmp: "ICMP PING",
};

// Preferences and groups are read with separate IPC calls. A result can only
// appear under the method and settings that actually produced it; freshness
// itself is enforced by the backend on each group refresh.
export function homePingPresentation(node: NodeView | undefined, settings: PingSettings, testing: boolean) {
  const keys: (keyof PingSettings)[] = [
    "method", "url", "timeout_seconds", "attempts", "aggregation", "parallelism",
    "on_start", "repeat_minutes", "selected_only",
  ];
  const diagnostic = node?.diagnostic;
  const result = diagnostic && !diagnostic.active_tunnel && diagnostic.method === settings.method
    && keys.every(key => diagnostic.settings[key] === settings[key]) ? diagnostic : null;
  const failed = !!result && !result.success && !!node?.latency_failed && !testing;
  let status = "READY";
  if (testing) status = "TESTING…";
  else if (failed) status = "FAILED";
  else if (result?.success && result.latency_ms !== null) status = `${result.latency_ms} ms`;
  else if (result && !result.success) status = "UNAVAILABLE";
  return { label: LABELS[settings.method], status, failed };
}
