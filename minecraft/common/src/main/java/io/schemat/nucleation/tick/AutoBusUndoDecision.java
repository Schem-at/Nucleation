package io.schemat.nucleation.tick;

import java.util.Locale;
import java.util.concurrent.atomic.AtomicLong;

/**
 * Shared pure-Java lifecycle &amp; undo priority resolver for Auto-Bus previews,
 * committed bus pastes (including {@code paintFloor} floor restoration), and
 * interactive pin/waypoint edits across both Fabric and Spigot/Paper.
 */
public final class AutoBusUndoDecision {
    private static final AtomicLong ACTION_SEQ = new AtomicLong(1L);

    private AutoBusUndoDecision() {}

    /** Priority action selected when the player runs {@code /nuc bus undo}. */
    public enum UndoAction {
        /** Dismiss an active Auto-Bus ghost hologram preview without modifying the world. */
        CANCEL_BUS_GHOST,
        /** Revert the most recent committed Auto-Bus paste (including painted floor blocks). */
        UNDO_BUS_PASTE,
        /** Pop the most recent S/D pin, auto-scan batch, or waypoint. */
        UNDO_PIN,
        /** Nothing left to undo. */
        NONE
    }

    /** Returns a strictly increasing monotonic sequence number for ordering pin edits vs bus pastes. */
    public static long nextActionSeq() {
        return ACTION_SEQ.getAndIncrement();
    }

    /** Returns {@code true} when a ghost or paste undo label belongs to Auto-Bus. */
    public static boolean isAutoBusLabel(String label) {
        if (label == null || label.isBlank()) {
            return false;
        }
        String lower = label.trim().toLowerCase(Locale.ROOT);
        return lower.equals("autobus")
                || lower.startsWith("autobus_")
                || lower.startsWith("autobus-");
    }

    /**
     * Resolves what {@code /nuc bus undo} should undo next:
     * <ol>
     *   <li>If an Auto-Bus ghost preview is currently open, cancel it cleanly.</li>
     *   <li>Else if an Auto-Bus paste sits atop the paste undo stack and is newer than
     *       the last pin/waypoint edit (or no pins remain), revert that committed paste
     *       so overwritten floor blocks (e.g. from {@code paintFloor}) are restored.</li>
     *   <li>Else if pin/waypoint history is non-empty, pop the last pin/waypoint edit.</li>
     *   <li>Else if an Auto-Bus paste sits atop the paste undo stack, revert it.</li>
     *   <li>Else nothing to undo.</li>
     * </ol>
     */
    public static UndoAction resolveBusUndo(
            boolean hasActiveBusGhost,
            boolean hasTopBusPaste,
            long topBusPasteSeq,
            boolean hasPinHistory,
            long lastPinEditSeq
    ) {
        if (hasActiveBusGhost) {
            return UndoAction.CANCEL_BUS_GHOST;
        }
        if (hasTopBusPaste && (!hasPinHistory || topBusPasteSeq > lastPinEditSeq)) {
            return UndoAction.UNDO_BUS_PASTE;
        }
        if (hasPinHistory) {
            return UndoAction.UNDO_PIN;
        }
        if (hasTopBusPaste) {
            return UndoAction.UNDO_BUS_PASTE;
        }
        return UndoAction.NONE;
    }
}
