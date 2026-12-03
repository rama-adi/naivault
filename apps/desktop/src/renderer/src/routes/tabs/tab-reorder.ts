/** A tab's place in the strip when a drag starts. */
export interface TabSlot {
  left: number
  width: number
}

/**
 * The index a dragged tab would land on: it passes a neighbour once its leading edge crosses
 * that neighbour's middle, as in a browser's tab strip.
 */
export function reorderIndex(slots: TabSlot[], from: number, dx: number): number {
  const dragged = slots[from]
  if (!dragged) return from
  const leftEdge = dragged.left + dx
  const rightEdge = dragged.left + dragged.width + dx
  let target = from
  slots.forEach((slot, index) => {
    const middle = slot.left + slot.width / 2
    if (index < from && dx < 0 && leftEdge < middle) target = Math.min(target, index)
    if (index > from && dx > 0 && rightEdge > middle) target = Math.max(target, index)
  })
  return target
}

/** How far a tab slides aside to open the gap for a tab dragged from `from` to `target`. */
export function reorderShift(index: number, from: number, target: number, width: number): number {
  if (from < target && index > from && index <= target) return -width
  if (target < from && index >= target && index < from) return width
  return 0
}
