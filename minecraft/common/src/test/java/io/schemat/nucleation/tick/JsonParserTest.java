package io.schemat.nucleation.tick;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;

import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.Test;

class JsonParserTest {
    @Test
    void refusesNestingThatWouldOverflowTheStack() {
        assertThrows(IllegalArgumentException.class,
                () -> NucleationCoreUi.parseJson("[".repeat(100_000)));
        String deep = "[".repeat(200) + "]".repeat(200);
        assertEquals(deep, NucleationCoreUi.toJson(NucleationCoreUi.parseJson(deep)));
    }

    @Test
    void manySiblingsAreNotDepth() {
        String wide = "[" + "{},".repeat(2_000) + "[]]";
        assertEquals(2_001, ((List<?>) NucleationCoreUi.parseJson(wide)).size());
        assertEquals(Map.of("a", List.of(1.0)), NucleationCoreUi.parseJson("{\"a\":[1.0]}"));
    }
}
