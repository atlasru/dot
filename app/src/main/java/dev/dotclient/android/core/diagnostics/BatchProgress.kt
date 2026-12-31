package dev.dotclient.android.core.diagnostics

import java.util.concurrent.TimeUnit

/** Each unique, valid result renews the idle budget. Invalid or duplicate messages do not. */
internal class BatchProgress(
    expected: Set<String>,
    idleBudgetMs: Long,
    private val nowNanos: () -> Long = System::nanoTime,
) {
    private val pending = expected.toMutableSet()
    private val budgetNanos = TimeUnit.MILLISECONDS.toNanos(idleBudgetMs)
    private var lastProgress = nowNanos()
    val complete: Boolean get() = pending.isEmpty()

    fun remainingMs(): Long {
        val elapsed = nowNanos() - lastProgress
        if (elapsed < 0 || elapsed >= budgetNanos) return 0
        // Round up: sub-millisecond time must not become an immediate timeout.
        return (budgetNanos - elapsed + 999_999) / 1_000_000
    }

    fun accept(id: String): Boolean {
        if (remainingMs() == 0L || !pending.remove(id)) return false
        lastProgress = nowNanos()
        return true
    }
}
