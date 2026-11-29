import at.schem.nucleation.SdfExpr;

/** Compile-time Java interop smoke for the handwritten exception/int facade. */
public final class FieldJavaSmoke {
    private FieldJavaSmoke() {}

    public static void compileSmoke() {
        SdfExpr field = SdfExpr.expr("length(p) - 2.0");
        if (!(field.evalAt(0.0f, 0.0f, 0.0f) < 0.0f)) {
            throw new AssertionError("expression field did not evaluate inside the sphere");
        }

        SdfExpr iq = SdfExpr.squarePyramid(2.0f, 4.0f)
            .elongate(1.0f, 0.0f, 1.0f)
            .twist(0.1f)
            .bend(0.05f)
            .warp(0.1f, 0.2f, 7)
            .xorWith(SdfExpr.sphere(1.0f));
        if (!Float.isFinite(iq.evalAt(4.0f, 0.0f, 0.0f))) {
            throw new AssertionError("IQ façade evaluation was non-finite");
        }
        if (!(SdfExpr.infiniteCone(45.0f).evalAt(0.0f, -1.0f, 0.0f) > 0.0f)) {
            throw new AssertionError("infinite cone orientation was incorrect");
        }
    }
}
