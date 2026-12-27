package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.schemat.nucleation.tick.PlotCoverage.Plot;
import io.schemat.nucleation.tick.PlotCoverage.Rect;
import java.util.Collection;
import java.util.List;
import java.util.Random;
import java.util.Set;
import org.junit.jupiter.api.Test;

class PlotCoverageTest {
    /** A grid of 32-block plots with 8-block roads: plot (i, j) starts at (40i, 40j). */
    private static class Grid implements PlotCoverage.Lookup {
        final Rect area;
        final Set<List<Integer>> mine;
        int lookups = 0;

        Grid(Rect area, Set<List<Integer>> mine) {
            this.area = area;
            this.mine = mine;
        }

        @Override public Collection<Rect> areas() {
            return List.of(area);
        }

        @Override public Plot plotAt(int x, int z) {
            assertTrue(area.contains(x, z), "asked about a column outside the plot area");
            lookups++;
            if (Math.floorMod(x, 40) >= 32 || Math.floorMod(z, 40) >= 32) {
                return null;
            }
            int i = Math.floorDiv(x, 40);
            int j = Math.floorDiv(z, 40);
            return new Plot(mine.contains(List.of(i, j)) ? null : "not yours: " + i + ";" + j,
                    List.of(new Rect(i * 40, j * 40, i * 40 + 31, j * 40 + 31)));
        }
    }

    private static final Rect WORLD = new Rect(-30_000_000, -30_000_000, 30_000_000, 30_000_000);

    private static String check(PlotCoverage.Lookup plots, int x0, int z0, int x1, int z1) throws Exception {
        return PlotCoverage.check(new Rect(x0, z0, x1, z1), plots).refusal();
    }

    @Test
    void findsRoadsAndPlotsBetweenTheOldSamplePoints() throws Exception {
        // Corners and centre are all on plots of the player; the plots between them are not.
        Grid g = new Grid(WORLD, Set.of(List.of(0, 0), List.of(4, 0), List.of(0, 4), List.of(4, 4), List.of(2, 2)));
        assertNull(check(g, 0, 0, 31, 31));
        assertEquals(PlotCoverage.ROAD, check(g, 0, 0, 191, 191));
        assertEquals(PlotCoverage.ROAD, check(g, 0, 0, 32, 31), "one column of road");
        assertEquals("not yours: 1;0", check(g, 40, 0, 41, 1));
    }

    @Test
    void aCentreOnTheRoadIsNoWayAround() throws Exception {
        // The centre of this selection used to decide whether there were plots at all.
        Grid g = new Grid(new Rect(0, 0, 199, 199), Set.of());
        assertNotNull(check(g, 150, 0, 1000, 10));
    }

    @Test
    void mergedPlotsCountAsOne() throws Exception {
        Plot merged = new Plot(null, List.of(new Rect(0, 0, 71, 31), new Rect(0, 32, 31, 71)));
        var l = new PlotCoverage.Lookup() {
            @Override public Collection<Rect> areas() { return List.of(WORLD); }
            @Override public Plot plotAt(int x, int z) {
                return merged.regions().stream().anyMatch(r -> r.contains(x, z)) ? merged : null;
            }
        };
        assertNull(check(l, 0, 0, 71, 31));
        assertNull(check(l, 10, 10, 31, 71));
        assertNotNull(check(l, 10, 10, 32, 71));
    }

    @Test
    void landWithoutPlotsIsFree() throws Exception {
        Grid g = new Grid(new Rect(0, 0, 199, 199), Set.of(List.of(0, 0)));
        PlotCoverage.Result away = PlotCoverage.check(new Rect(-20_000, 300, 20_000, 900), g);
        assertNull(away.refusal());
        assertFalse(away.onlyPlots());
        PlotCoverage.Result across = PlotCoverage.check(new Rect(-10, 5, 10, 6), g);
        assertNull(across.refusal());
        assertFalse(across.onlyPlots(), "the owner of the region still matters here");
        assertTrue(PlotCoverage.check(new Rect(1, 1, 2, 2), g).onlyPlots());
    }

    @Test
    void agreesWithLookingAtEveryColumn() throws Exception {
        Random rnd = new Random(7);
        for (int n = 0; n < 3000; n++) {
            Set<List<Integer>> mine = new java.util.HashSet<>();
            for (int i = -1; i < 3; i++) {
                for (int j = -1; j < 3; j++) {
                    if (rnd.nextInt(3) > 0) mine.add(List.of(i, j));
                }
            }
            Rect area = new Rect(-rnd.nextInt(40), -rnd.nextInt(40), rnd.nextInt(80), rnd.nextInt(80));
            int x = rnd.nextInt(100) - 40;
            int z = rnd.nextInt(100) - 40;
            Rect sel = new Rect(x, z, x + rnd.nextInt(45), z + rnd.nextInt(45));
            Grid g = new Grid(area, mine);
            boolean allowed = true;
            for (int cx = sel.minX(); cx <= sel.maxX(); cx++) {
                for (int cz = sel.minZ(); cz <= sel.maxZ(); cz++) {
                    if (area.contains(cx, cz)) {
                        Plot p = g.plotAt(cx, cz);
                        allowed &= p != null && p.refusal() == null;
                    }
                }
            }
            assertEquals(allowed, PlotCoverage.check(sel, new Grid(area, mine)).refusal() == null, sel + " " + area);
        }
    }

    @Test
    void aHugeSelectionIsCheapToCheck() throws Exception {
        Grid g = new Grid(WORLD, Set.of(List.of(0, 0)));
        assertNotNull(check(g, 0, 0, 20_000_000, 20_000_000));
        assertTrue(g.lookups < 10, "" + g.lookups);
    }
}
