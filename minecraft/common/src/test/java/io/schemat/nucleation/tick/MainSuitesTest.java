package io.schemat.nucleation.tick;

import org.junit.jupiter.api.Test;

/** Runs the older {@code main}-style suites, which throw on failure, under JUnit. */
class MainSuitesTest {
    @Test
    void presets() throws Exception {
        NucleationPresetsTest.main(new String[0]);
    }

    @Test
    void blockGrid() throws Exception {
        NucleationBlockGridTest.main(new String[0]);
    }

    @Test
    void wandState() throws Exception {
        NucleationWandStateTest.main(new String[0]);
    }
}
