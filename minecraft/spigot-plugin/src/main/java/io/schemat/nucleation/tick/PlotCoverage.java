package io.schemat.nucleation.tick;

import java.util.ArrayDeque;
import java.util.Collection;
import java.util.Deque;
import java.util.List;

/**
 * Decides whether a selection stays inside the plots a player may use. Looks at every column of
 * the selection, by cutting whole plots out of it, instead of at a few sample points: between
 * those, a selection could span roads and other players' plots.
 */
final class PlotCoverage {
    /** Inclusive columns. */
    record Rect(int minX, int minZ, int maxX, int maxZ) {
        boolean contains(int x, int z) {
            return x >= minX && x <= maxX && z >= minZ && z <= maxZ;
        }

        /** Null if they have no column in common. */
        Rect intersect(Rect o) {
            Rect r = new Rect(Math.max(minX, o.minX), Math.max(minZ, o.minZ),
                    Math.min(maxX, o.maxX), Math.min(maxZ, o.maxZ));
            return r.minX > r.maxX || r.minZ > r.maxZ ? null : r;
        }
    }

    /**
     * @param refusal shown to a player who may not use this plot, or null if they may
     * @param regions what it covers, including the plots it is merged with
     */
    record Plot(String refusal, Collection<Rect> regions) {}

    interface Lookup {
        /** The areas of the world that PlotSquared manages. */
        Collection<Rect> areas() throws Exception;

        /** The plot at a column inside such an area, or null for a road. */
        Plot plotAt(int x, int z) throws Exception;
    }

    /**
     * @param refusal null if the player may use the whole selection
     * @param onlyPlots whether all of it lies in areas that PlotSquared manages
     */
    record Result(String refusal, boolean onlyPlots) {}

    static final String ROAD =
            "Region extends onto a PlotSquared road or unclaimed area (selection must stay inside your plot).";
    /** Far above what a selection inside anyone's plots needs. */
    private static final int MAX_LOOKUPS = 100_000;

    private PlotCoverage() {}

    static Result check(Rect selection, Lookup lookup) throws Exception {
        Deque<Rect> outside = new ArrayDeque<>(List.of(selection));
        Deque<Rect> managed = new ArrayDeque<>();
        for (Rect area : lookup.areas()) {
            Deque<Rect> rest = new ArrayDeque<>();
            for (Rect part : outside) {
                Rect inside = part.intersect(area);
                if (inside == null) {
                    rest.add(part);
                } else {
                    managed.add(inside);
                    subtract(part, inside, rest);
                }
            }
            outside = rest;
        }
        boolean onlyPlots = outside.isEmpty();

        int lookups = 0;
        while (!managed.isEmpty()) {
            Rect part = managed.pop();
            if (++lookups > MAX_LOOKUPS) {
                return new Result("Region covers too many plots to check.", onlyPlots);
            }
            int x = part.minX;
            int z = part.minZ;
            Plot plot = lookup.plotAt(x, z);
            if (plot == null) {
                return new Result(ROAD, onlyPlots);
            }
            if (plot.refusal != null) {
                return new Result(plot.refusal, onlyPlots);
            }
            Rect checked = new Rect(x, z, x, z);
            for (Rect region : plot.regions) {
                if (region.contains(x, z)) {
                    checked = part.intersect(region);
                    break;
                }
            }
            subtract(part, checked, managed);
        }
        return new Result(null, onlyPlots);
    }

    /** Adds what is left of {@code from} without {@code part}, which lies inside it. */
    private static void subtract(Rect from, Rect part, Deque<Rect> out) {
        if (part.minX > from.minX) out.push(new Rect(from.minX, from.minZ, part.minX - 1, from.maxZ));
        if (part.maxX < from.maxX) out.push(new Rect(part.maxX + 1, from.minZ, from.maxX, from.maxZ));
        if (part.minZ > from.minZ) out.push(new Rect(part.minX, from.minZ, part.maxX, part.minZ - 1));
        if (part.maxZ < from.maxZ) out.push(new Rect(part.minX, part.maxZ + 1, part.maxX, from.maxZ));
    }
}
