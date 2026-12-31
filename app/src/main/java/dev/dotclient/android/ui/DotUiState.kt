package dev.dotclient.android.ui

import dev.dotclient.android.core.diagnostics.ConnectionProbeResult
import dev.dotclient.android.core.diagnostics.PingResult
import dev.dotclient.android.core.diagnostics.currentNodeResults
import dev.dotclient.android.core.reliability.AutoNodeSelector
import dev.dotclient.android.core.model.NodeSortMode
import dev.dotclient.android.core.model.NodeSorter
import dev.dotclient.android.core.model.Subscription
import dev.dotclient.android.core.model.ProxyNode
import dev.dotclient.android.ui.theme.DotThemeMode
import dev.dotclient.android.vpn.VpnConnectionState
import dev.dotclient.android.vpn.VpnFailureCategory

data class DotUiState(
    val settings: dev.dotclient.android.core.settings.AppSettings = dev.dotclient.android.core.settings.AppSettings(),
    val savingSettings: Boolean = false,
    val pingResults: Map<String, PingResult> = emptyMap(),
    val subscriptions: List<Subscription> = emptyList(),
    val selectedSubscriptionId: String? = null,
    val loadingSubscriptionId: String? = null,
    val requestingVpnPermission: Boolean = false,
    val vpnPermissionGranted: Boolean = false,
    val vpnState: VpnConnectionState = VpnConnectionState.DISCONNECTED,
    val message: String? = null,
    val vpnFailureCategory: VpnFailureCategory? = null,
    val vpnFailureDetail: String? = null,
    val reconnectAttempt: Int = 0,
    val autoNodeEnabled: Boolean = false,
    val themeMode: DotThemeMode = DotThemeMode.AMOLED,
    val runningNodeId: String? = null,
    val runningNodeName: String? = null,
    val diagnosticsRunning: Boolean = false,
    val testingNodeIds: Set<String> = emptySet(),
    val diagnosticBatch: DiagnosticBatch? = null,
    val connectionTestRunning: Boolean = false,
    val connectionTestResult: ConnectionProbeResult? = null,
    val subscriptionUpdateResult: SubscriptionUpdateResult? = null,
) {
    val selectedSubscription: Subscription?
        get() = subscriptions.firstOrNull { it.id == selectedSubscriptionId }

    val profiles: List<ProxyNode>
        get() = selectedSubscription?.profiles.orEmpty()

    val selectedSortMode: NodeSortMode
        get() = selectedSubscription?.sortMode ?: NodeSortMode.ORIGIN

    val sortedProfiles: List<ProxyNode>
        get() = NodeSorter.sort(profiles, selectedSortMode,
            if (selectedSortMode == NodeSortMode.DELAY) currentMeasuredResults(selectedSubscriptionId) else emptyMap())

    internal fun uncheckedDiagnosticLabel(groupId: String?, id: String): String? =
        diagnosticBatch?.takeIf { it.groupId == groupId }?.uncheckedLabel(id)

    internal fun measuredResult(groupId: String?, id: String, nowMs: Long = System.currentTimeMillis()): PingResult? =
        pingResults[id]?.takeIf {
            id !in testingNodeIds && uncheckedDiagnosticLabel(groupId, id) == null && it.isCurrent(settings.ping, nowMs)
        }

    internal fun currentMeasuredResults(groupId: String?, nowMs: Long = System.currentTimeMillis()): Map<String, PingResult> {
        val current = pingResults.currentNodeResults(settings.ping, nowMs)
        val batch = diagnosticBatch?.takeIf { it.groupId == groupId && !it.running }
        if (batch == null && testingNodeIds.isEmpty()) return current
        return current.filterKeys { it !in testingNodeIds && batch?.uncheckedLabel(it) == null }
    }

    internal fun verifiedAutoProfile(group: Subscription? = selectedSubscription, nowMs: Long = System.currentTimeMillis()): ProxyNode? =
        group?.let { AutoNodeSelector.selectVerified(it.profiles, currentMeasuredResults(it.id, nowMs),
            settings.ping, settings.autoExcluded, settings.autoMaxLatencyMs, nowMs) }

    val selectedProfileId: String?
        get() = selectedSubscription?.selectedProfileId

    val selectedProfile: ProxyNode?
        get() = selectedSubscription?.profiles?.firstOrNull { it.id == selectedSubscription?.selectedProfileId }

    val loading: Boolean
        get() = loadingSubscriptionId != null

    val vpnBusy: Boolean
        get() = vpnState == VpnConnectionState.CONNECTING ||
            vpnState == VpnConnectionState.RECONNECTING ||
            vpnState == VpnConnectionState.WAITING_FOR_NETWORK ||
            vpnState == VpnConnectionState.DISCONNECTING

    val vpnConnected: Boolean
        get() = vpnState == VpnConnectionState.CONNECTED
}
