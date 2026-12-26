package io.schemat.nucleation.tick;

import java.io.IOException;
import java.nio.file.AtomicMoveNotSupportedException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardCopyOption;

/** Whole-file writes that leave the previous contents intact if anything goes wrong. */
public final class AtomicFiles {
    private AtomicFiles() {}

    /** Replaces {@code target} with {@code text} through a temporary file in the same directory. */
    public static void writeString(Path target, String text) throws IOException {
        Path dir = target.toAbsolutePath().getParent();
        Files.createDirectories(dir);
        Path tmp = Files.createTempFile(dir, target.getFileName().toString(), ".tmp");
        try {
            Files.writeString(tmp, text);
            try {
                Files.move(tmp, target, StandardCopyOption.ATOMIC_MOVE, StandardCopyOption.REPLACE_EXISTING);
            } catch (AtomicMoveNotSupportedException e) {
                Files.move(tmp, target, StandardCopyOption.REPLACE_EXISTING);
            }
        } finally {
            Files.deleteIfExists(tmp);
        }
    }

    /**
     * Moves an unreadable file to {@code <name>.unreadable-<millis>} so that the next save
     * cannot destroy it. Returns the new path.
     */
    public static Path setAside(Path file) throws IOException {
        Path kept = file.resolveSibling(file.getFileName() + ".unreadable-" + System.currentTimeMillis());
        return Files.move(file, kept);
    }

    /** Makes a user-chosen name usable as one file name: no separators and no "..". */
    public static String safeName(String name) {
        String safe = name.replaceAll("[^A-Za-z0-9_-]", "_");
        return safe.isEmpty() ? "_" : safe;
    }
}
