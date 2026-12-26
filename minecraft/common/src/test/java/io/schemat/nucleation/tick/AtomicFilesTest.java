package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.io.TempDir;

class AtomicFilesTest {
    @Test
    void replacesContentsAndLeavesNoTemporaryFiles(@TempDir Path dir) throws IOException {
        Path file = dir.resolve("sub/regions.json");
        AtomicFiles.writeString(file, "old");
        AtomicFiles.writeString(file, "new");
        assertEquals("new", Files.readString(file));
        try (var files = Files.list(file.getParent())) {
            assertEquals(1, files.count());
        }

        Path kept = AtomicFiles.setAside(file);
        assertFalse(Files.exists(file));
        assertEquals("new", Files.readString(kept));
    }

    @Test
    void safeNamesCannotLeaveTheirDirectory() {
        assertEquals("______etc_passwd", AtomicFiles.safeName("../../etc/passwd"));
        assertEquals("door-3x3_v2", AtomicFiles.safeName("door-3x3_v2"));
        assertEquals("_", AtomicFiles.safeName(""));
    }
}
