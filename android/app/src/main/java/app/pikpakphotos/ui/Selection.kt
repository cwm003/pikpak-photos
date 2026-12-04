package app.pikpakphotos.ui

import java.time.Instant
import java.time.LocalDate
import java.time.ZoneId
import uniffi.pikpak_core.Badge
import uniffi.pikpak_core.TimelineItem

/** Multi-select state for the timeline. Pure: no Android or Compose types. */
data class Selection(
    val keys: Set<String> = emptySet(),
    val anchor: Int? = null,
    val dragBase: Set<String> = emptySet(),
) {
    fun toggle(key: String): Selection = copy(keys = if (key in keys) keys - key else keys + key)

    /** Long-press on [index]: remember what was selected before and select the pressed item. */
    fun beginDrag(index: Int, items: List<TimelineItem>): Selection {
        val item = items.getOrNull(index) ?: return this
        return copy(keys = keys + item.key, anchor = index, dragBase = keys)
    }

    /** Selection is the pre-drag set plus every item between the anchor and [index]. */
    fun dragTo(index: Int, items: List<TimelineItem>): Selection {
        val a = anchor ?: return this
        if (items.isEmpty()) return this
        val lo = minOf(a, index).coerceIn(0, items.lastIndex)
        val hi = maxOf(a, index).coerceIn(0, items.lastIndex)
        return copy(keys = dragBase + items.subList(lo, hi + 1).map { it.key })
    }

    /** All of the day's items selected: deselect them; otherwise select them all. */
    fun toggleDay(day: LocalDate, items: List<TimelineItem>, zone: ZoneId): Selection {
        val dayKeys = items.filter { dayOf(it, zone) == day }.map { it.key }
        if (dayKeys.isEmpty()) return this
        return copy(keys = if (keys.containsAll(dayKeys)) keys - dayKeys.toSet() else keys + dayKeys)
    }

    fun prune(items: List<TimelineItem>): Selection {
        val live = items.mapTo(HashSet(items.size)) { it.key }
        return copy(keys = keys.filterTo(HashSet()) { it in live }, dragBase = dragBase.filterTo(HashSet()) { it in live })
    }
}

private fun dayOf(item: TimelineItem, zone: ZoneId): LocalDate =
    Instant.ofEpochSecond(item.takenAt).atZone(zone).toLocalDate()

/** False only for the last loaded day while more pages exist: its remaining items are not loaded yet. */
fun isDayComplete(day: LocalDate, items: List<TimelineItem>, endReached: Boolean, zone: ZoneId): Boolean {
    if (endReached) return true
    val last = items.lastOrNull() ?: return true
    return dayOf(last, zone) != day
}

data class SelectionCounts(
    /** Local ids that may be removed from the phone. */
    val removable: List<String>,
    /** Remote paths that may be deleted from PikPak. */
    val deletable: List<String>,
    val onlyCopy: Int,
    val phoneCopyStays: Int,
    val savable: List<TimelineItem>,
    val shareable: List<TimelineItem>,
)

fun counts(selected: List<TimelineItem>): SelectionCounts {
    val deletable = selected.filter { it.remotePath != null && (it.badge == Badge.BACKED_UP || it.badge == Badge.CLOUD_ONLY) }
    return SelectionCounts(
        removable = selected.filter { it.localId != null && it.badge == Badge.BACKED_UP }.mapNotNull { it.localId },
        deletable = deletable.mapNotNull { it.remotePath },
        onlyCopy = deletable.count { it.localId == null },
        phoneCopyStays = deletable.count { it.localId != null },
        savable = selected.filter { it.badge == Badge.CLOUD_ONLY },
        shareable = selected,
    )
}
