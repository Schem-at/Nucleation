package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertThrows;

import org.junit.jupiter.api.Test;

/** WorldEdit is compile-only, so this test runs like a server without it. */
class WorldEditHookTest {
    @Test
    void loadsWithoutWorldEdit() {
        assertThrows(ClassNotFoundException.class, () -> Class.forName("com.sk89q.worldedit.WorldEdit"));
        assertDoesNotThrow(() -> Class.forName("io.schemat.nucleation.tick.WorldEditHook"));
    }
}
