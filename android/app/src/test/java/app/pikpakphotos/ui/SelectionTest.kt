package app.pikpakphotos.ui

import java.time.LocalDate
import java.time.ZoneId
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.pikpak_core.Badge
import uniffi.pikpak_core.MediaKind
import uniffi.pikpak_core.TimelineItem

class SelectionTest {
    private val zone = ZoneId.of("UTC")

    private fun item(
        key: String,
        day: LocalDate = LocalDate.of(2026, 3, 1),
        badge: Badge = Badge.BACKED_UP,
        local: String? = null,
        remote: String? = null,
    ) = TimelineItem(
        key = key, localId = local, remotePath = remote, fileName = "$key.jpg", kind = MediaKind.PHOTO,
        size = 1uL, takenAt = day.atStartOfDay(zone).toEpochSecond() + 3600, dateSource = null, badge = badge, motion = false,
    )

    private fun row(vararg keys: String) = keys.map { item(it) }

    @Test fun toggleAddsAndRemoves() {
        val s = Selection().toggle("a")
        assertEquals(setOf("a"), s.keys)
        assertEquals(emptySet<String>(), s.toggle("a").keys)
    }

    @Test fun dragSelectsRangeUnionBase() {
        val items = row("a", "b", "c", "d", "e")
        val s = Selection().toggle("a").beginDrag(2, items)
        assertEquals(setOf("a", "c"), s.keys)
        assertEquals(setOf("a", "c", "d", "e"), s.dragTo(4, items).keys)
        assertEquals(setOf("a", "b", "c"), s.dragTo(1, items).keys)
        // Shrinking back removes what the drag added but keeps the base.
        assertEquals(setOf("a", "c"), s.dragTo(4, items).dragTo(2, items).keys)
    }

    @Test fun toggleDayAllThenNone() {
        val d1 = LocalDate.of(2026, 3, 1)
        val d2 = LocalDate.of(2026, 3, 2)
        val items = listOf(item("a", d1), item("b", d1), item("c", d2))
        val s = Selection().toggle("a").toggleDay(d1, items, zone)
        assertEquals(setOf("a", "b"), s.keys)
        assertEquals(emptySet<String>(), s.toggleDay(d1, items, zone).keys)
        assertEquals(setOf("c"), Selection().toggle("c").toggleDay(d1, items, zone).toggleDay(d1, items, zone).keys)
    }

    @Test fun dayIncompleteWhenLastLoadedAndNotEnd() {
        val d1 = LocalDate.of(2026, 3, 1)
        val d2 = LocalDate.of(2026, 3, 2)
        val items = listOf(item("a", d1), item("b", d2))
        assertFalse(isDayComplete(d2, items, endReached = false, zone = zone))
        assertTrue(isDayComplete(d2, items, endReached = true, zone = zone))
        assertTrue(isDayComplete(d1, items, endReached = false, zone = zone))
    }

    @Test fun countsMixedSelection() {
        val items = listOf(
            item("a", badge = Badge.BACKED_UP, local = "i:1", remote = "/r/a"),
            item("b", badge = Badge.NOT_BACKED_UP, local = "i:2"),
            item("c", badge = Badge.CLOUD_ONLY, remote = "/r/c"),
            item("d", badge = Badge.UPLOADING, local = "i:4"),
        )
        val c = counts(items)
        assertEquals(listOf("i:1"), c.removable)
        assertEquals(listOf("/r/a", "/r/c"), c.deletable)
        assertEquals(1, c.onlyCopy)
        assertEquals(1, c.phoneCopyStays)
        assertEquals(1, c.savable.size)
        assertEquals(4, c.shareable.size)
    }

    @Test fun pruneDropsMissingKeys() {
        val s = Selection().toggle("a").toggle("z").toggle("b")
        assertEquals(setOf("a", "b"), s.prune(row("a", "b", "c")).keys)
    }
}
