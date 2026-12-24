package io.schemat.nucleation.tick;

/**
 * GLSL for the five tech demo styles, spliced into the item fragment shader.
 *
 * <p>Outward front faces run the volume raymarch when the camera is outside the region, and inward
 * far faces seamlessly take over when the camera walks inside (single execution per ray). Every demo
 * outputs its exact world-block hit distance {@code hitS}, which {@code item.fsh} projects through
 * {@code ProjMat} into both {@code gl_FragDepth} and MC 26.3's OIT depth/transmittance/accumulation
 * passes so real Minecraft blocks, pistons, and translucent redstone physically slice through the 3D
 * raymarched geometry with zero client mod required.
 */
final class NucleationDemoShaders {
    private NucleationDemoShaders() {}

    static String glsl() {
        return """
                // ---------------------------------------------------------------------
                // Tech demo set. World axes, blocks, origin at the region centre.
                // ---------------------------------------------------------------------

                float nucIgn() {
                    return fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
                }

                float nucHash(vec3 p) {
                    p = fract(p * 0.1031);
                    p += dot(p, p.zyx + 31.32);
                    return fract((p.x + p.y) * p.z);
                }

                float nucNoise(vec3 p) {
                    vec3 i = floor(p);
                    vec3 f = p - i;
                    f = f * f * (3.0 - 2.0 * f);
                    vec4 a = vec4(nucHash(i), nucHash(i + vec3(1.0, 0.0, 0.0)),
                                  nucHash(i + vec3(0.0, 1.0, 0.0)), nucHash(i + vec3(1.0, 1.0, 0.0)));
                    vec4 b = vec4(nucHash(i + vec3(0.0, 0.0, 1.0)), nucHash(i + vec3(1.0, 0.0, 1.0)),
                                  nucHash(i + vec3(0.0, 1.0, 1.0)), nucHash(i + vec3(1.0, 1.0, 1.0)));
                    vec4 c = mix(a, b, f.z);
                    vec2 d = mix(c.xy, c.zw, f.y);
                    return mix(d.x, d.y, f.x);
                }

                vec3 nucSafe(vec3 d) {
                    return vec3(abs(d.x) < 1e-5 ? 1e-5 : d.x, abs(d.y) < 1e-5 ? 1e-5 : d.y, abs(d.z) < 1e-5 ? 1e-5 : d.z);
                }

                // --- 12: Optical bench ------------------------------------------------
                // Seven coated graticules in one lens barrel, each at its own depth. Fully analytic.

                float nucTicks(float ang, float r, float stepRad, float r0, float r1, float halfW, float fw) {
                    float a = abs(fract(ang / stepRad + 0.5) - 0.5) * stepRad * r;
                    float fade = 1.0 - smoothstep(0.25, 0.60, fw / (stepRad * r));
                    return nucHair(a, halfW, fw) * nucCov(abs(r - 0.5 * (r0 + r1)) - 0.5 * (r1 - r0), fw) * fade;
                }

                // x = neutral engraving, y = lamp-lit engraving
                vec2 nucGraticule(int i, vec2 q, float r, float fw, float t) {
                    float ang = atan(q.y, q.x);
                    if (i == 0) {
                        // Fresnel zone plate: ring radii grow as sqrt(n)
                        float u = r * r * 11.0;
                        float gap = 1.0 / (22.0 * max(r, 0.05));
                        float d = abs(fract(u) - 0.5) * gap;
                        float z = nucHair(d, 0.0030, fw) * (1.0 - smoothstep(0.25, 0.60, fw / gap));
                        return vec2(z * 0.55 * nucCov(r - 0.88, fw), 0.0);
                    }
                    if (i == 1) {
                        float a = ang + t * 0.02617994;
                        float m = max(nucTicks(a, r, 0.03490659, 0.875, 0.905, 0.0022, fw) * 0.6,
                                      nucTicks(a, r, 0.17453293, 0.845, 0.905, 0.0034, fw));
                        return vec2(max(m, nucHair(abs(r - 0.910), 0.0030, fw) * 0.8), 0.0);
                    }
                    if (i == 2) {
                        // Vernier: nine tenths of the main pitch, so coincidences race round as the scales turn
                        float a = ang - t * 0.05235988;
                        float m = max(nucTicks(a, r, 0.03141593, 0.780, 0.815, 0.0022, fw) * 0.6,
                                      nucTicks(a, r, 0.62831853, 0.745, 0.815, 0.0036, fw));
                        return vec2(max(m, nucHair(abs(r - 0.775), 0.0024, fw) * 0.5), 0.0);
                    }
                    if (i == 3) {
                        // Main reticle: open cross with mil dots
                        vec2 a = abs(q);
                        float arm = max(nucHair(a.x, 0.0034, fw) * nucCov(abs(a.y - 0.39) - 0.25, fw),
                                        nucHair(a.y, 0.0034, fw) * nucCov(abs(a.x - 0.39) - 0.25, fw));
                        vec2 g = abs(fract(a * 10.0 + 0.5) - 0.5) * 0.1;
                        float mil = max(nucDot(length(vec2(a.x, g.y)), 0.011, fw) * nucCov(abs(a.y - 0.39) - 0.24, fw),
                                        nucDot(length(vec2(a.y, g.x)), 0.011, fw) * nucCov(abs(a.x - 0.39) - 0.24, fw));
                        float ring = nucHair(abs(r - 0.640), 0.0036, fw);
                        return vec2(0.0, max(max(arm, mil), ring));
                    }
                    if (i == 4) {
                        // Stadiametric range curves with a ladder
                        float h = (abs(abs(q.x * q.y) - 0.045)) / max(length(q), 0.12);
                        float curve = nucHair(h, 0.0030, fw) * nucCov(abs(r - 0.44) - 0.12, fw);
                        float rung = nucHair(abs(fract(q.y * 12.0 + 0.5) - 0.5) / 12.0, 0.0024, fw)
                                   * nucCov(abs(abs(q.x) - 0.62) - 0.022, fw) * nucCov(abs(q.y) - 0.30, fw);
                        return vec2(max(curve * 0.8, rung), 0.0);
                    }
                    if (i == 5) {
                        float rings = nucHair(abs(fract(r * 5.0 + 0.5) - 0.5) / 5.0, 0.0022, fw) * nucCov(r - 0.70, fw)
                                    * smoothstep(0.08, 0.12, r);
                        float spokes = nucTicks(ang - t * 0.01047198, r, 0.52359878, 0.10, 0.70, 0.0020, fw);
                        return vec2(max(rings, spokes) * 0.42, 0.0);
                    }
                    return vec2(0.0, nucHair(abs(r - 0.930), 0.0036, fw) * 0.7);
                }

                void nucBarrel(vec3 o, vec3 d, vec3 rdW, bool ax, float s, float side, float L, float pf, vec3 lamp, float level,
                               float R, inout float hitS, inout vec4 body, inout vec3 emit) {
                    if (s <= 0.0) return;
                    vec3 p = o + d * s;
                    float pitch = L / 3.0;
                    float k = clamp(round(p.z / pitch), -3.0, 3.0);
                    float dz = abs(p.z - k * pitch);
                    float fw = pf * s / max(abs(dot(normalize(p.xy), d.xy)), 0.15);
                    float band = nucCov(dz - 0.040, pf * s);
                    // Four carrier rods tie the elements together
                    vec2 a = abs(p.xy);
                    float rod = nucCov(abs(a.x - a.y) * 0.70710678 - 0.018, fw) * nucCov(abs(p.z) - L, pf * s);
                    float cov = max(band, rod);
                    if (cov < 0.001) return;
                    if (cov > 0.02) hitS = min(hitS, max(s, 0.02) * R);
                    vec3 n = vec3(p.xy, 0.0) * side;
                    float cham = smoothstep(0.028, 0.034, dz) * band;
                    n = normalize(n + vec3(0.0, 0.0, sign(p.z - k * pitch) * cham));
                    vec3 nW = ax ? n.zyx : n;
                    vec3 e = nucCoat(nW, rdW, 0.080, 300.0) + lamp * level * nucHair(dz, 0.0050, pf * s) * band;
                    nucOver(body, emit, NUC_GRAPHITE, 0.94 * cov, e * cov);
                }

                void nucOptics(vec3 ro, vec3 rd, vec3 h, float px, vec4 st, float boost, float t,
                               inout vec4 body, inout vec3 emit, out float hitS) {
                    hitS = 1e5;
                    bool ax = h.x > h.z;
                    vec3 hh = ax ? h.zyx : h;
                    float R = 0.84 * min(hh.x, hh.y);
                    vec3 o = (ax ? ro.zyx : ro) / R;
                    vec3 d = nucSafe(ax ? rd.zyx : rd);
                    float L = min(0.84 * hh.z / R, 2.4);
                    vec3 lamp = st.rgb;

                    float a = dot(d.xy, d.xy);
                    float b = dot(o.xy, d.xy);
                    float disc = b * b - a * (dot(o.xy, o.xy) - 1.0);
                    float sq = sqrt(max(disc, 0.0));
                    bool hitCyl = disc > 0.0;
                    float run = fract(t * max(st.w, 0.0) / 24.0) * 9.0 - 1.0;

                    if (hitCyl) nucBarrel(o, d, rd, ax, (-b + sq) / a, -1.0, L, px, lamp, 1.1 + boost, R, hitS, body, emit);

                    vec3 nz = ax ? vec3(-sign(d.z), 0.0, 0.0) : vec3(0.0, 0.0, -sign(d.z));
                    vec3 sheen = nucCoat(nz, rd, 0.055, 330.0);
                    for (int j = 0; j < 7; j++) {
                        int i = (d.z > 0.0) ? 6 - j : j;
                        float z = L * (float(i) / 3.0 - 1.0);
                        float s = (z - o.z) / d.z;
                        if (s <= 0.0) continue;
                        vec2 q = o.xy + d.xy * s;
                        float r = length(q);
                        float fw = px * s / max(abs(d.z), 0.10);
                        float cov = nucCov(r - 0.985, fw);
                        if (cov < 0.001) continue;
                        if (cov > 0.02) hitS = min(hitS, max(s, 0.02) * R);
                        vec2 ink = nucGraticule(i, q, r, fw, t);
                        float fire = exp(-1.6 * abs(run - float(i))) * step(0.001, st.w);
                        // Edge-lit glass: the engraving catches light travelling inside the plate
                        float edge = 0.030 * smoothstep(0.80, 0.985, r);
                        vec3 e = sheen + vec3(0.62, 0.70, 0.80) * ink.x * 0.70
                               + lamp * (ink.y * (1.7 + 2.6 * fire + boost) + ink.x * fire * 0.9 + edge * (1.0 + 4.0 * fire));
                        nucOver(body, emit, NUC_SMOKE, cov * (0.055 + 0.30 * max(ink.x, ink.y)), e * cov);
                    }

                    if (hitCyl) nucBarrel(o, d, rd, ax, (-b - sq) / a, 1.0, L, px, lamp, 1.1 + boost, R, hitS, body, emit);

                    // Collimated sight: focused at infinity, so it depends on direction only and is masked by both end apertures
                    vec2 front = o.xy + d.xy * ((-L - o.z) / d.z);
                    vec2 back = o.xy + d.xy * ((L - o.z) / d.z);
                    float through = nucCov(length(front) - 0.96, 0.02) * nucCov(length(back) - 0.96, 0.02);
                    float ang = length(d.xy) / abs(d.z);
                    float sight = max(nucDot(ang, 0.0035, px), nucHair(abs(ang - 0.038), 0.0011, px)) + 0.05 * nucHalo(ang, 0.10);
                    // Two ghosts from reflections between elements: they float at depths outside the barrel
                    vec2 g1 = o.xy + d.xy * ((1.7 * L - o.z) / d.z);
                    vec2 g2 = o.xy + d.xy * ((-1.5 * L - o.z) / d.z);
                    float ghost = (1.0 - smoothstep(0.17, 0.21, length(g1))) * (0.35 + 0.65 * smoothstep(0.05, 0.19, length(g1)))
                                + 0.6 * (1.0 - smoothstep(0.30, 0.36, length(g2)));
                    vec3 ghostTint = 1.4 * nucThinFilm(clamp(abs(d.z), 0.0, 1.0), 300.0);
                    emit += through * (lamp * sight * 5.0 + ghostTint * ghost * 0.012);
                }

                // --- 13: Tokamak ------------------------------------------------------
                // Major radius 1. Twelve field coils around a q = 3 edge-lit plasma.

                float nucCoils(vec3 p) {
                    // Three mirror folds bring all twelve coils onto the +x axis
                    vec2 f = abs(p.xz);
                    if (f.y > f.x) f = f.yx;
                    const vec2 m = vec2(-0.25881905, 0.96592583);
                    f -= 2.0 * max(dot(f, m), 0.0) * m;
                    vec2 q = abs(vec2(length(vec2(f.x - 1.0, p.y)) - 0.47, f.y)) - vec2(0.020, 0.036);
                    return min(max(q.x, q.y), 0.0) + length(max(q, vec2(0.0))) - 0.006;
                }

                // Parabolic sine: a few multiplies, close enough for turbulence
                vec3 nucWave(vec3 x) {
                    vec3 g = fract(x * 0.15915494) - 0.5;
                    return g * (16.0 * abs(g) - 8.0);
                }

                void nucPlasma(vec3 ro, vec3 rd, vec3 h, float px, vec4 st, float boost, float t,
                               inout vec4 body, inout vec3 emit, out float hitS) {
                    hitS = 1e5;
                    float S = min(0.94 * min(h.x, h.z) / 1.52, 0.94 * h.y / 0.52);
                    vec3 o = ro / S;
                    vec3 d = nucSafe(rd);
                    vec3 lamp = st.rgb;

                    // Enclosing cylinder
                    float a = dot(d.xz, d.xz);
                    float b = dot(o.xz, d.xz);
                    float disc = b * b - a * (dot(o.xz, o.xz) - 2.3104);
                    if (disc <= 0.0) return;
                    float sq = sqrt(disc);
                    float yA = (-0.52 * sign(d.y) - o.y) / d.y;
                    float yB = (0.52 * sign(d.y) - o.y) / d.y;
                    float s0 = max(max((-b - sq) / a, yA), 0.0);
                    float s1 = min((-b + sq) / a, yB);
                    if (s1 <= s0) return;

                    // Coils: sphere traced, near misses give the antialiased edge
                    float s = s0;
                    float best = 10.0;
                    float sHit = s1;
                    for (int i = 0; i < 40; i++) {
                        float dist = nucCoils(o + d * s);
                        float rel = dist / max(px * s, 1e-4);
                        if (rel < best) {
                            best = rel;
                            sHit = s;
                        }
                        if (rel < 0.15 || s > s1) break;
                        s += max(dist, 0.0015);
                    }
                    float coil = clamp(1.15 - best, 0.0, 1.0);

                    #ifndef OIT_ALPHA_ONLY
                    if (coil > 0.001) {
                        vec3 p = o + d * sHit;
                        const vec2 k = vec2(1.0, -1.0);
                        vec3 n = normalize(k.xyy * nucCoils(p + k.xyy * 0.002) + k.yyx * nucCoils(p + k.yyx * 0.002)
                                         + k.yxy * nucCoils(p + k.yxy * 0.002) + k.xxx * nucCoils(p + k.xxx * 0.002));
                        vec3 L = vec3(normalize(p.xz) , 0.0).xzy - p;
                        float l2 = dot(L, L);
                        float lit = max(dot(n, L) / sqrt(l2), 0.0) / (1.0 + 8.0 * l2);
                        vec3 e = nucCoat(n, d, 0.080, 300.0) + lamp * lit * (0.16 + 0.12 * boost);
                        nucOver(body, emit, NUC_GRAPHITE, 0.95 * coil, e * coil);
                    }
                    #else
                    nucOver(body, emit, NUC_GRAPHITE, 0.95 * coil, vec3(0.0));
                    #endif

                    // Plasma: Beer-Lambert absorption with HG single scattering from the magnetic axis
                    float sEnd = (coil > 0.5) ? sHit : s1;
                    // Nearly all the optical depth sits in the edge shell, so steps are short there and long elsewhere
                    #ifdef OIT_ALPHA_ONLY
                    const float FINE = 0.070; // the wavelet passes only need the mean optical depth
                    #else
                    const float FINE = 0.034;
                    #endif
                    float ds = max((sEnd - s0) * FINE * 0.8, FINE);
                    float turn = 6.2831853 * fract(t * round(st.w * 24.0) / 1200.0);
                    vec2 spin = vec2(cos(turn), sin(turn));
                    float churn = t * 0.31415927;
                    float Tr = 1.0;
                    vec3 glow = vec3(0.0);
                    s = s0 + ds * nucIgn();
                    for (int i = 0; i < 36; i++) {
                        if (s > sEnd || Tr < 0.05) break;
                        vec3 p = o + d * s;
                        float r = max(length(p.xz), 1e-3);
                        vec2 m = vec2(r - 1.0, p.y);
                        float rho = max(length(m), 1e-3);
                        float dl = max(ds, 0.9 * (abs(rho - 0.302) - 0.085));

                        // Henyey-Greenstein, g = 0.6, lit from the nearest point of the magnetic axis
                        vec3 L = vec3(-m.x * p.x / r, -p.y, -m.x * p.z / r);
                        float hg = 1.36 - 1.2 * dot(L, d) / rho;
                        glow += lamp * Tr * 0.0055 * dl / ((rho * rho + 0.05) * hg * sqrt(hg));

                        float x = rho / 0.36;
                        if (x < 1.12) {
                            float e = (x - 0.84) / 0.10;
                            float shell = exp(-e * e);
                            float core = max(1.0 - x * x, 0.0);
                            #ifdef OIT_ALPHA_ONLY
                            float fil = 0.14;
                            #else
                            // Field-line label 3*theta - phi, from multiple-angle identities: no trigonometry per step
                            vec2 th = m / rho;
                            vec2 ph = p.xz / r;
                            float c3 = th.x * (4.0 * th.x * th.x - 3.0);
                            float s3 = th.y * (3.0 - 4.0 * th.y * th.y);
                            vec2 psi = vec2(c3 * ph.x + s3 * ph.y, s3 * ph.x - c3 * ph.y);
                            psi = vec2(psi.x * spin.x - psi.y * spin.y, psi.x * spin.y + psi.y * spin.x);
                            vec3 q = vec3(psi * 2.2, x * 2.6) + vec3(ph, th.x) * 0.8;
                            float g = dot(nucWave(q * 1.7 + churn * vec3(1.0, 0.0, -1.0)), nucWave(q.zxy * 2.1 + 1.5707963));
                            g += 0.45 * dot(nucWave(q * 3.1 + g), nucWave(q.yzx * 2.7 - churn + 1.5707963));
                            float fil = 1.0 - min(abs(g) * 1.15, 1.0);
                            fil *= fil * fil;
                            #endif
                            float dens = shell * (0.22 + 11.0 * fil) + 0.30 * core * core;
                            float ab = 1.0 - exp(-dens * dl);
                            vec3 src = lamp * (0.16 + 2.6 * fil + 0.6 * boost) + vec3(1.0, 0.82, 0.74) * 1.5 * fil * fil * shell;
                            glow += Tr * ab * src;
                            Tr *= 1.0 - ab;
                        }
                        s += dl;
                    }
                    nucOver(body, emit, NUC_SMOKE, 1.0 - Tr, glow);

                    // Bit-identical OIT depth: sphere-traced coils + deterministic front surface of the plasma torus
                    if (coil > 0.05) hitS = min(hitS, max(sHit, 0.02) * S);
                    float ts = s0;
                    float tHit = 1e5;
                    for (int i = 0; i < 10; i++) {
                        if (ts > sEnd) break;
                        vec3 tp = o + d * ts;
                        float td = length(vec2(length(tp.xz) - 1.0, tp.y)) - 0.34;
                        if (td < 0.008) {
                            tHit = ts;
                            break;
                        }
                        ts += max(td, 0.015);
                    }
                    if (tHit < sEnd) hitS = min(hitS, max(tHit, 0.02) * S);
                    else if (coil <= 0.05 && (1.0 - Tr > 0.005 || dot(glow, glow) > 0.0004)) {
                        hitS = min(hitS, max(0.5 * (s0 + sEnd), 0.02) * S);
                    }
                }

                // --- 14: Brilliant ----------------------------------------------------
                // A 57-facet cut solved exactly by plane clipping, traced once per wavelength.
                // The stone is eight-fold symmetric, so eight 45 degree turns of one wedge cover every facet.

                const vec4 NUC_CUT_R1 = vec4(0.566, 0.655, 0.375, 0.0);        // bezel, pavilion main, star, table
                const vec4 NUC_CUT_Y1 = vec4(0.824, -0.756, 0.927, 1.0);
                const vec4 NUC_CUT_D1 = vec4(0.5825, 0.6700, 0.5230, 0.3400);
                const vec4 NUC_CUT_R2 = vec4(0.643, 0.672, 0.643, 0.672);      // upper and lower girdle, both sides
                const vec4 NUC_CUT_Y2 = vec4(0.766, -0.7405, 0.766, -0.7405);
                const vec4 NUC_CUT_D2 = vec4(0.6550, 0.6835, 0.6550, 0.6835);
                const vec4 NUC_CUT_A1 = vec4(0.0, 0.0, 0.39269908, 0.0);
                const vec4 NUC_CUT_A2 = vec4(0.19634954, 0.19634954, -0.19634954, -0.19634954);

                void nucClip(vec4 t, vec4 den, vec4 nr, vec4 ny, vec4 az, float turn,
                             inout float tN, inout float tF, inout vec3 cN, inout vec3 cF) {
                    vec4 tf = mix(vec4(1e5), t, step(vec4(1e-5), den));
                    float f = min(min(tf.x, tf.y), min(tf.z, tf.w));
                    if (f < tF) {
                        tF = f;
                        vec4 k = (tf.x == f) ? vec4(1.0, 0.0, 0.0, 0.0) : (tf.y == f) ? vec4(0.0, 1.0, 0.0, 0.0)
                               : (tf.z == f) ? vec4(0.0, 0.0, 1.0, 0.0) : vec4(0.0, 0.0, 0.0, 1.0);
                        cF = vec3(dot(nr, k), dot(ny, k), turn + dot(az, k));
                    }
                    vec4 tn = mix(vec4(-1e5), t, step(den, vec4(-1e-5)));
                    float n = max(max(tn.x, tn.y), max(tn.z, tn.w));
                    if (n > tN) {
                        tN = n;
                        vec4 k = (tn.x == n) ? vec4(1.0, 0.0, 0.0, 0.0) : (tn.y == n) ? vec4(0.0, 1.0, 0.0, 0.0)
                               : (tn.z == n) ? vec4(0.0, 0.0, 1.0, 0.0) : vec4(0.0, 0.0, 0.0, 1.0);
                        cN = vec3(dot(nr, k), dot(ny, k), turn + dot(az, k));
                    }
                }

                // x = entry, y = exit distance
                vec2 nucGem(vec3 o, vec3 d, out vec3 nN, out vec3 nF) {
                    float tN = -1e4, tF = 1e4;
                    vec3 cN = vec3(0.0, 1.0, 0.0), cF = vec3(0.0, 1.0, 0.0);
                    vec2 op = o.xz, dp = d.xz;
                    for (int k = 0; k < 8; k++) {
                        vec4 oR = vec4(op.x, op.x, 0.92387953 * op.x + 0.38268343 * op.y, op.x);
                        vec4 dR = vec4(dp.x, dp.x, 0.92387953 * dp.x + 0.38268343 * dp.y, dp.x);
                        vec4 den = NUC_CUT_R1 * dR + NUC_CUT_Y1 * d.y;
                        vec4 num = NUC_CUT_D1 - NUC_CUT_R1 * oR - NUC_CUT_Y1 * o.y;
                        vec4 sd = mix(vec4(1e-6), den, step(vec4(1e-6), abs(den)));
                        nucClip(num / sd, den, NUC_CUT_R1, NUC_CUT_Y1, NUC_CUT_A1, float(k) * 0.78539816, tN, tF, cN, cF);

                        vec2 oc = 0.98078528 * op.x + vec2(0.19509032, -0.19509032) * op.y;
                        vec2 dc = 0.98078528 * dp.x + vec2(0.19509032, -0.19509032) * dp.y;
                        den = NUC_CUT_R2 * dc.xxyy + NUC_CUT_Y2 * d.y;
                        num = NUC_CUT_D2 - NUC_CUT_R2 * oc.xxyy - NUC_CUT_Y2 * o.y;
                        sd = mix(vec4(1e-6), den, step(vec4(1e-6), abs(den)));
                        nucClip(num / sd, den, NUC_CUT_R2, NUC_CUT_Y2, NUC_CUT_A2, float(k) * 0.78539816, tN, tF, cN, cF);

                        op = 0.70710678 * vec2(op.x + op.y, op.y - op.x);
                        dp = 0.70710678 * vec2(dp.x + dp.y, dp.y - dp.x);
                    }
                    nN = normalize(vec3(cN.x * cos(cN.z), cN.y, cN.x * sin(cN.z)));
                    nF = normalize(vec3(cF.x * cos(cF.z), cF.y, cF.x * sin(cF.z)));
                    return vec2(tN, tF);
                }

                // Exit facet only, for rays already inside the stone
                float nucGemExit(vec3 o, vec3 d, out vec3 n) {
                    float tF = 1e4;
                    vec3 cF = vec3(0.0, 1.0, 0.0);
                    vec2 op = o.xz, dp = d.xz;
                    for (int k = 0; k < 8; k++) {
                        vec4 oR = vec4(op.x, op.x, 0.92387953 * op.x + 0.38268343 * op.y, op.x);
                        vec4 dR = vec4(dp.x, dp.x, 0.92387953 * dp.x + 0.38268343 * dp.y, dp.x);
                        // Only planes the ray moves toward can be exits; the facet it just left must not count
                        vec4 den = NUC_CUT_R1 * dR + NUC_CUT_Y1 * d.y;
                        vec4 ta = mix(vec4(1e5), max(NUC_CUT_D1 - NUC_CUT_R1 * oR - NUC_CUT_Y1 * o.y, vec4(0.0)) / max(den, vec4(1e-5)),
                                      step(vec4(1e-5), den));
                        vec2 oc = 0.98078528 * op.x + vec2(0.19509032, -0.19509032) * op.y;
                        vec2 dc = 0.98078528 * dp.x + vec2(0.19509032, -0.19509032) * dp.y;
                        den = NUC_CUT_R2 * dc.xxyy + NUC_CUT_Y2 * d.y;
                        vec4 tb = mix(vec4(1e5), max(NUC_CUT_D2 - NUC_CUT_R2 * oc.xxyy - NUC_CUT_Y2 * o.y, vec4(0.0)) / max(den, vec4(1e-5)),
                                      step(vec4(1e-5), den));
                        vec4 lo = min(ta, tb);
                        float f = min(min(lo.x, lo.y), min(lo.z, lo.w));
                        if (f < tF) {
                            tF = f;
                            float turn = float(k) * 0.78539816;
                            int j = (lo.x == f) ? 0 : (lo.y == f) ? 1 : (lo.z == f) ? 2 : 3;
                            cF = (ta[j] == f) ? vec3(NUC_CUT_R1[j], NUC_CUT_Y1[j], turn + NUC_CUT_A1[j])
                                              : vec3(NUC_CUT_R2[j], NUC_CUT_Y2[j], turn + NUC_CUT_A2[j]);
                        }
                        op = 0.70710678 * vec2(op.x + op.y, op.y - op.x);
                        dp = 0.70710678 * vec2(dp.x + dp.y, dp.y - dp.x);
                    }
                    n = normalize(vec3(cF.x * cos(cF.z), cF.y, cF.x * sin(cF.z)));
                    return tF;
                }

                // Dim studio plus a rig of pinpoint lamps, folded by octahedral symmetry: three dot products, 72 lamps.
                // Small sources are what make a stone throw fire; broad ones smear the colours back to white.
                float nucJewelLight(vec3 d, float soft) {
                    vec3 a = abs(d);
                    if (a.x < a.y) a.xy = a.yx;
                    if (a.y < a.z) a.yz = a.zy;
                    if (a.x < a.y) a.xy = a.yx;
                    vec3 k = vec3(dot(a, vec3(0.9045, 0.3015, 0.3015)), dot(a, vec3(0.7682, 0.6402, 0.0)),
                                  dot(a, vec3(0.8018, 0.5345, 0.2673)));
                    vec3 g = smoothstep(vec3(0.9960 - soft), vec3(0.9990), k);
                    return 0.15 * nucStudio(d) + dot(g, vec3(3.6, 2.6, 4.6)) * (0.35 + 0.65 * smoothstep(-0.3, 0.3, d.y));
                }

                void nucCrystal(vec3 ro, vec3 rd, vec3 h, float px, vec4 st, float boost, float t,
                                inout vec4 body, inout vec3 emit, out float hitS) {
                    hitS = 1e5;
                    float S = 0.70 * min(h.x, min(h.y, h.z));
                    vec3 lamp = st.rgb;

                    // Stone: one turn a minute, table tipped toward the viewer's eye line
                    mat3 G = nucGimbal(t * 0.10471976, 0.30);
                    vec3 o = G * (ro / S) + vec3(0.0, -0.20, 0.0);
                    vec3 d = G * rd;
                    vec3 nN, nF;
                    vec2 hit = nucGem(o, d, nN, nF);
                    float pf = px * max(hit.x, 0.0);
                    bool inside = hit.x < 0.0;
                    float gem = (hit.y > max(hit.x, 0.0)) ? clamp((hit.y - max(hit.x, 0.0)) / max(2.5 * pf, 1e-4), 0.0, 1.0) : 0.0;

                    // Gimbal ring that carries it
                    const vec4 ring = vec4(1.24, 0.034, 0.040, 0.010);
                    mat3 M = nucGimbal(-t * 0.05235988, 0.46);
                    vec3 rRo = M * (ro / S);
                    vec3 rRd = M * rd;
                    float rpf = clamp(px * length(ro / S), 0.0008, 0.08);
                    vec2 mr = nucMarchBezel(rRo, rRd, ring, rpf);

                    vec3 gemE = vec3(0.0);
                    vec3 ringE = vec3(0.0);
                    #ifndef OIT_ALPHA_ONLY
                    if (mr.x > 0.001) {
                        vec3 hp = rRo + rRd * mr.y;
                        vec2 parts = nucBezel(hp, ring);
                        vec3 n = nucBezelNormal(hp, ring) * M;
                        ringE = mix(nucCoat(n, rd, 0.090, 290.0), lamp * (1.5 + boost), step(parts.y, parts.x)) * mr.x;
                    }
                    if (gem > 0.0) {
                        vec3 p0 = inside ? o : o + d * hit.x;
                        float fr = inside ? 0.0 : nucSchlick(clamp(-dot(nN, d), 0.0, 1.0), 0.17);
                        float soft = clamp(0.5 * pf, 0.0, 0.03);
                        // Cauchy n = 2.28 + 0.055 / lambda^2: diamond's index with four times its dispersion
                        const vec3 ior = vec3(2.4268, 2.4625, 2.5344);
                        for (int c = 0; c < 3; c++) {
                            float n1 = ior[c];
                            vec3 p = p0;
                            vec3 q = inside ? d : refract(d, nN, 1.0 / n1);
                            float thr = 1.0 - fr;
                            float sum = 0.0;
                            for (int i = 0; i < 4; i++) {
                                vec3 n;
                                float te = nucGemExit(p, q, n);
                                p += q * te;
                                thr *= exp(-0.10 * te);
                                float ci = clamp(dot(q, n), 0.0, 1.0);
                                float k = 1.0 - n1 * n1 * (1.0 - ci * ci);
                                if (k > 0.0) {
                                    float ct = sqrt(k);
                                    float f = nucSchlick(ct, 0.17);
                                    vec3 outD = n1 * q + (ct - n1 * ci) * n;
                                    sum += thr * (1.0 - f) * nucJewelLight(outD * G, soft);
                                    thr *= f;
                                }
                                if (thr < 0.05) break;
                                q = reflect(q, n);
                                p -= n * 1e-4;
                            }
                            gemE[c] = sum + thr * 0.03;
                        }
                        gemE *= mix(vec3(1.0), lamp / max(max(lamp.r, lamp.g), lamp.b), 0.10 + 0.25 * boost);
                        if (!inside) gemE += 0.55 * nucStudio(reflect(d, nN) * G) * fr;
                        gemE *= gem * 0.95;
                    }
                    #endif

                    if (gem > 0.01) hitS = min(hitS, max(hit.x, 0.02) * S);
                    if (mr.x > 0.01) hitS = min(hitS, max(mr.y, 0.02) * S);

                    if (gem > 0.0 && mr.y > hit.x) {
                        nucOver(body, emit, NUC_GRAPHITE, 0.94 * mr.x, ringE);
                        nucOver(body, emit, NUC_SMOKE, 0.955 * gem, gemE);
                    } else {
                        nucOver(body, emit, NUC_SMOKE, 0.955 * gem, gemE);
                        nucOver(body, emit, NUC_GRAPHITE, 0.94 * mr.x, ringE);
                    }
                }

                // --- 15: Singularity --------------------------------------------------
                // Schwarzschild null geodesics, in units of the horizon radius. The box is a window onto it.

                vec4 nucAccretion(vec3 p, vec3 v, vec4 st, float t) {
                    float r = length(p.xz);
                    float mask = smoothstep(2.95, 3.35, r) * (1.0 - smoothstep(6.0, 8.5, r));
                    if (mask <= 0.0) return vec4(0.0);
                    vec2 c = p.xz / r;

                    // Keplerian shear winds up without limit, so two half-offset copies cross-fade
                    float swing = sqrt(0.5 / (r * r * r)) * 9.6 * sqrt(max(st.w, 0.0));
                    float turb = 0.0;
                    for (int i = 0; i < 2; i++) {
                        float ph = fract(t / 12.0 + 0.5 * float(i));
                        float a = swing * (ph - 0.5);
                        float ca = cos(a), sa = sin(a);
                        vec2 q = vec2(ca * c.x + sa * c.y, ca * c.y - sa * c.x);
                        float n = 0.62 * nucNoise(vec3(r * 3.2, q * 2.4 + 9.0 * float(i)))
                                + 0.38 * nucNoise(vec3(r * 9.5, q * 4.6 + 31.0));
                        turb += n * (1.0 - abs(2.0 * ph - 1.0));
                    }

                    // Circular-orbit speed seen by a static observer; g is the total redshift, so I scales as g^4
                    float beta = sqrt(0.5 / (r - 1.0));
                    float g = sqrt(1.0 - 1.5 / r) / (1.0 + beta * sqrt(1.0 - 1.0 / r) * dot(vec2(-c.y, c.x), v.xz));
                    float kelvin = 9800.0 * pow(3.0 / r, 0.75) * pow(max(1.0 - sqrt(2.9 / r), 0.02), 0.25);
                    float flux = pow(3.4 / r, 2.2) * (0.10 + 2.6 * turb * turb * turb);
                    float g2 = g * g;
                    vec3 e = nucBlackbody(clamp(kelvin * g, 1200.0, 16000.0)) * flux * g2 * g2 * 5.5;
                    return vec4(e, 1.0) * mask * mix(0.55, 0.96, smoothstep(0.25, 0.60, turb));
                }

                vec3 nucCosmos(vec3 d, float fw, vec3 lamp) {
                    // Milky Way with dust lanes
                    const vec3 pole = vec3(0.4082, 0.8165, -0.4082);
                    float lat = dot(d, pole);
                    float n = 0.55 * nucNoise(d * 5.0 + 3.0) + 0.30 * nucNoise(d * 11.0) + 0.15 * nucNoise(d * 23.0);
                    float band = exp(-14.0 * lat * lat);
                    float dust = smoothstep(0.42, 0.62, n) * exp(-90.0 * lat * lat);
                    vec3 col = mix(vec3(0.030, 0.036, 0.055), vec3(0.115, 0.095, 0.080), band) * band * (0.25 + 1.5 * n * n)
                             * (1.0 - 0.85 * dust);

                    for (int i = 0; i < 2; i++) {
                        float sc = (i == 0) ? 38.0 : 85.0;
                        vec3 q = d * sc;
                        vec3 id = floor(q);
                        float pick = nucHash(id + 7.0 * float(i));
                        if (pick > 0.90) {
                            float h1 = nucHash(id + 17.3);
                            float h2 = nucHash(id + 41.9);
                            vec3 f = q - id - 0.5 - 0.5 * (vec3(h1, h2, fract(h1 * 17.0 + h2)) - 0.5);
                            float dist = length(f - d * dot(f, d));
                            float mag = pow((pick - 0.90) * 10.0, 5.0);
                            col += nucBlackbody(mix(3200.0, 13000.0, h1 * h1)) * nucDot(dist, 0.030, fw * sc) * (0.35 + 9.0 * mag);
                        }
                    }

                    // Celestial graticule every 15 degrees: straight lines before the light was bent
                    float cl = max(sqrt(max(1.0 - d.y * d.y, 0.0)), 1e-3);
                    float dLat = abs(fract(asin(clamp(d.y, -1.0, 1.0)) / 0.26179939 + 0.5) - 0.5) * 0.26179939;
                    float dLon = abs(fract(atan(d.z, d.x) / 0.26179939 + 0.5) - 0.5) * 0.26179939 * cl;
                    float grid = max(nucHair(dLat, 0.0009, fw), nucHair(dLon, 0.0009, fw) * smoothstep(0.10, 0.26, cl));
                    return col + lamp * grid * 0.16;
                }

                void nucSingularity(vec3 ro, vec3 rd, vec3 h, vec4 st, float boost, float t, float sFar,
                                    inout vec4 body, inout vec3 emit, out float hitS) {
                    body = vec4(0.0, 0.0, 0.0, 0.96);
                    float rs = 0.112 * min(min(h.x, h.z), 5.0 * h.y);
                    mat3 M = nucGimbal(0.5, 0.26);
                    vec3 p0 = M * (ro / rs);
                    vec3 v0 = M * rd;
                    float b0 = dot(p0, v0);
                    float rho2 = max(dot(p0, p0) - b0 * b0, 0.0);

                    // Analytic 3D depth (identical across all 3 OIT passes):
                    // Starfield backdrop sits on the far box wall so real blocks inside stand in front of it,
                    // while the black hole shadow, Einstein arches, and equatorial accretion disc sit at true 3D depth!
                    hitS = sFar;
                    float shDisc = 2.65 * 2.65 - rho2;
                    if (shDisc > 0.0 && (-b0 + sqrt(shDisc)) > 0.0) {
                        hitS = min(hitS, max(-b0 - sqrt(shDisc), 0.02) * rs);
                    } else if (rho2 < 4.3 * 4.3 && -b0 > 0.0) {
                        hitS = min(hitS, max(-b0, 0.02) * rs);
                    }
                    if (abs(v0.y) > 1e-4) {
                        float sPl = -p0.y / v0.y;
                        if (sPl > 0.0) {
                            float rPl = length((p0 + v0 * sPl).xz);
                            if (rPl >= 2.95 && rPl <= 8.5) {
                                hitS = min(hitS, max(sPl, 0.02) * rs);
                            }
                        }
                    }

                    #ifndef OIT_ALPHA_ONLY
                    vec3 p = p0;
                    vec3 v = v0;

                    // Space is taken as flat beyond 16 radii
                    const float RB = 16.0;
                    float b = b0;
                    float disc = b * b - dot(p, p) + RB * RB;
                    bool enters = disc > 0.0 && (-b + sqrt(max(disc, 0.0))) > 0.0;
                    vec3 col = vec3(0.0);
                    float Tr = 1.0;
                    bool captured = false;
                    if (enters) {
                        p += v * max(-b - sqrt(disc), 0.0);
                        vec3 hv = cross(p, v);
                        float k = -1.5 * dot(hv, hv);
                        float r2 = dot(p, p);
                        vec3 acc = p * k / (r2 * r2 * sqrt(r2));
                        captured = true;
                        for (int i = 0; i < 96; i++) {
                            float r = sqrt(r2);
                            float ds = r * mix(0.10, 0.22, smoothstep(2.0, 7.0, r));
                            vec3 pn = p + v * ds + acc * (0.5 * ds * ds);
                            r2 = dot(pn, pn);
                            float rn = sqrt(r2);
                            vec3 an = pn * k / (r2 * r2 * rn);
                            v += 0.5 * (acc + an) * ds;
                            acc = an;
                            if (p.y * pn.y < 0.0) {
                                vec4 a = nucAccretion(mix(p, pn, p.y / (p.y - pn.y)), normalize(v), st, t);
                                col += Tr * a.rgb;
                                Tr *= 1.0 - a.a;
                            }
                            p = pn;
                            if (rn < 1.02 || Tr < 0.02) break;
                            if (rn > RB && dot(p, v) > 0.0) {
                                captured = false;
                                break;
                            }
                        }
                    }
                    vec3 dir = normalize(v);
                    float fw = clamp(max(length(dFdx(dir)), length(dFdy(dir))), 1e-5, 1.0);
                    if (!captured) col += Tr * nucCosmos(dir, fw, st.rgb * (1.0 + 2.0 * boost));
                    emit = col;
                    #endif
                }

                // --- 16: Mandelbulb ---------------------------------------------------
                // Time-evolving 3D Mandelbulb fractal: power breathes smoothly across [2.8, 11.2]
                // with spherical phase twist, thin-film iridescent crests, 4-tap SDF AO, and
                // recessed HDR state-lamp orbit-trap veins.

                vec4 nucBulbDE(vec3 p, float power, float twist) {
                    vec3 z = p;
                    float dr = 1.0;
                    float r = 0.0;
                    float minR = 10.0;
                    float minY = 10.0;
                    float it = 0.0;
                    for (int i = 0; i < 7; i++) {
                        r = length(z);
                        if (r > 2.2) break;
                        minR = min(minR, r);
                        minY = min(minY, abs(z.y));
                        float invR = 1.0 / max(r, 1e-5);
                        float theta = acos(clamp(z.z * invR, -1.0, 1.0)) * power;
                        float phi = (abs(z.x) + abs(z.y) > 1e-6 ? atan(z.y, z.x) : 0.0) * power + twist;
                        float rp = pow(max(r, 1e-5), power - 1.0);
                        dr = rp * power * dr + 1.0;
                        float zr = rp * r;
                        float st = sin(theta);
                        z = zr * vec3(st * cos(phi), st * sin(phi), cos(theta)) + p;
                        it += 1.0;
                    }
                    float dist = 0.5 * log(max(r, 1.0001)) * r / max(dr, 1e-4);
                    return vec4(dist, minR, minY, it / 7.0);
                }

                void nucMandelbulb(vec3 ro, vec3 rd, vec3 h, float px, vec4 st, float boost, float t,
                                   inout vec4 body, inout vec3 emit, out float hitS) {
                    hitS = 1e5;
                    float S = 0.72 * min(h.x, min(h.y, h.z));
                    // Seamless across 1200s GameTime wrap: 24s + 12s power breathing, 40s twist, 80s yaw + 60s nutation
                    float power = 7.0 + 3.2 * sin(t * 0.26179939) + 1.1 * sin(t * 0.52359878);
                    float twist = 0.42 * sin(t * 0.15707963);
                    mat3 G = nucGimbal(t * 0.07853982, 0.34 + 0.14 * sin(t * 0.10471976));

                    vec3 o = G * (ro / S);
                    vec3 d = G * rd;

                    // Enclosing sphere early-out (Mandelbulb radius stays within ~1.28)
                    float b = dot(o, d);
                    float disc = b * b - dot(o, o) + 1.32 * 1.32;
                    if (disc <= 0.0) return;
                    float sq = sqrt(disc);
                    float s0 = max(-b - sq, 0.0);
                    float s1 = -b + sq;
                    if (s1 <= s0) return;

                    // Adaptive sphere trace (identical across all 3 OIT passes for exact gl_FragDepth)
                    float s = s0;
                    float bestRel = 10.0;
                    float sHit = s1;
                    vec4 hitDe = vec4(1.0);
                    for (int i = 0; i < 52; i++) {
                        if (s > s1) break;
                        vec4 de = nucBulbDE(o + d * s, power, twist);
                        float eps = max(0.0012, 0.42 * px * s);
                        float rel = de.x / max(px * s, 1e-4);
                        if (rel < bestRel) {
                            bestRel = rel;
                            sHit = s;
                            hitDe = de;
                        }
                        if (de.x < eps) break;
                        s += max(de.x * 0.85, 0.0014);
                    }
                    float cov = clamp(1.15 - bestRel * 0.85, 0.0, 1.0);
                    if (cov <= 0.005) return;

                    hitS = max(sHit, 0.02) * S;

                    #ifndef OIT_ALPHA_ONLY
                    vec3 hp = o + d * sHit;
                    float e = max(0.0015, 0.48 * px * sHit);
                    const vec2 k = vec2(1.0, -1.0);
                    vec3 n = normalize(
                        k.xyy * nucBulbDE(hp + k.xyy * e, power, twist).x +
                        k.yyx * nucBulbDE(hp + k.yyx * e, power, twist).x +
                        k.yxy * nucBulbDE(hp + k.yxy * e, power, twist).x +
                        k.xxx * nucBulbDE(hp + k.xxx * e, power, twist).x
                    );
                    vec3 nW = normalize(n * G);

                    // 4-tap SDF ambient occlusion for crisp sculptural cavities
                    float occ = 0.0;
                    float aoW = 1.0;
                    const float aoSteps[4] = float[4](0.028, 0.075, 0.165, 0.320);
                    for (int i = 0; i < 4; i++) {
                        float td = aoSteps[i];
                        float ad = nucBulbDE(hp + n * td, power, twist).x;
                        occ += max(td - ad, 0.0) * aoW;
                        aoW *= 0.55;
                    }
                    float ao = clamp(1.0 - occ * 2.1, 0.08, 1.0);

                    float trapR = clamp(hitDe.y, 0.0, 1.25);
                    float trapY = clamp(hitDe.z, 0.0, 1.0);
                    float crevice = pow(max(clamp(1.0 - trapR * 0.90, 0.0, 1.0), 1e-5), 2.3);
                    float pulse = 0.55 + 0.45 * sin(length(hp) * 9.5 - t * max(0.75, st.w * 0.65));
                    float cosV = clamp(-dot(nW, rd), 0.0, 1.0);
                    float rim = pow(max(1.0 - cosV, 1e-5), 3.0);

                    // Coated dichromatic optical crests + recessed HDR state-lamp veins in deep folds
                    float nm = mix(220.0, 580.0, clamp(trapR * 0.85, 0.0, 1.0)) + 80.0 * trapY;
                    vec3 sheen = nucCoat(nW, rd, 0.105, nm) * ao * 1.25;
                    vec3 keyDir = normalize(vec3(0.45, 0.82, 0.35));
                    float diff = max(dot(nW, keyDir), 0.0) * 0.45 + 0.12;
                    vec3 ceramic = mix(NUC_GRAPHITE, vec3(0.055, 0.062, 0.078), clamp(trapR, 0.0, 1.0)) * diff * ao;
                    vec3 lamp = st.rgb;
                    vec3 veins = lamp * (crevice * (2.6 + 2.0 * pulse + 1.4 * boost) * (0.35 + 0.65 * hitDe.w)
                                       + rim * (0.28 + 0.20 * boost) * ao);
                    nucOver(body, emit, ceramic, 0.96 * cov, (sheen + veins) * cov);
                    #else
                    nucOver(body, emit, NUC_GRAPHITE, 0.96 * cov, vec3(0.0));
                    #endif
                }

                // Shared entry: camera ray in region space. Runs on outward front faces when outside,
                // or inward far faces when the camera walks inside (single execution per ray).
                void nucDemo(int style, vec2 uv, vec3 T, vec3 B, vec3 N, vec3 rd, bool isOutward, vec4 st, float t, float boost,
                             inout vec4 body, inout vec3 emit, out float hitS) {
                    hitS = 1e5;
                    vec3 h = 0.5 * nucDims;
                    float sWall = length(nucViewPos);
                    vec3 wall = T * ((uv.x - 0.5) * nucMeta.x) + B * ((uv.y - 0.5) * nucMeta.y)
                              + N * (isOutward ? 1.0 : -1.0) * dot(abs(N), h);
                    vec3 ro = wall - rd * sWall;
                    if (!isOutward && !all(lessThan(abs(ro), h + vec3(0.02)))) return;
                    vec3 safeRd = nucSafe(rd);
                    vec3 tExit = (sign(safeRd) * h - ro) / safeRd;
                    float sFar = max(min(tExit.x, min(tExit.y, tExit.z)), sWall);
                    float px = clamp(max(length(dFdx(rd)), length(dFdy(rd))), 1e-5, 0.02);
                    if (style == 12) nucOptics(ro, rd, h, px, st, boost, t, body, emit, hitS);
                    else if (style == 13) nucPlasma(ro, rd, h, px, st, boost, t, body, emit, hitS);
                    else if (style == 14) nucCrystal(ro, rd, h, px, st, boost, t, body, emit, hitS);
                    else if (style == 15) nucSingularity(ro, rd, h, st, boost, t, sFar, body, emit, hitS);
                    else nucMandelbulb(ro, rd, h, px, st, boost, t, body, emit, hitS);
                }
                """;
    }
}
