package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertThrows;

import org.junit.jupiter.api.Test;

final class EntityLimitsTest {
    @Test
    void onlyImpossibleSpeedsAreRefused() {
        assertDoesNotThrow(() -> EntityLimits.requireSpeed(0, -3.92, 50_000));
        for (double bad : new double[] {Double.NaN, Double.POSITIVE_INFINITY, Double.NEGATIVE_INFINITY, -1e9}) {
            assertThrows(IllegalArgumentException.class, () -> EntityLimits.requireSpeed(bad, 0, 0));
            assertThrows(IllegalArgumentException.class, () -> EntityLimits.requireSpeed(0, bad, 0));
            assertThrows(IllegalArgumentException.class, () -> EntityLimits.requireSpeed(0, 0, bad));
        }
    }
}
