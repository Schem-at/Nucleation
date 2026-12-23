/**
 * Nucleation's signature scorched 3×7 voxel torus knot logo from the docs header.
 */
export function NucleationMark({ size = 28 }: { size?: number }) {
  return (
    <img
      src="/nucleation-torus.png"
      width={size}
      height={size}
      alt="Nucleation torus knot"
      className="nuc-torus-logo"
      draggable={false}
    />
  );
}
