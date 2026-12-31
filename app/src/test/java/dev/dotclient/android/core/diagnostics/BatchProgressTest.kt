package dev.dotclient.android.core.diagnostics

import org.junit.Assert.*
import org.junit.Test

class BatchProgressTest {
    @Test fun `unknown and duplicate messages cannot renew deadline or complete batch`() {
        var now = 0L
        val progress = BatchProgress(setOf("one", "two"), 50) { now }
        now = 40_000_000L
        assertFalse(progress.accept("unknown"))
        assertEquals(10L, progress.remainingMs())
        assertTrue(progress.accept("one"))
        assertFalse(progress.complete)
        now += 49_500_000L
        assertFalse(progress.accept("one"))
        assertEquals(1L, progress.remainingMs())
        now += 500_000L
        assertEquals(0L, progress.remainingMs())
        assertFalse(progress.accept("two"))
        assertFalse(progress.complete)
    }

    @Test fun `distinct results renew idle deadline for sequential sub batches`() {
        var now = 0L
        val progress = BatchProgress(setOf("A", "B"), 100) { now }
        now += 90_000_000L
        assertTrue(progress.accept("A"))
        now += 90_000_000L
        assertTrue(progress.accept("B"))
        assertTrue(progress.complete)
        assertFalse(progress.accept("B"))
        assertTrue(progress.complete)
    }
}
