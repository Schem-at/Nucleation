/** Everyday schematic chores as plain JS values. Import from
 *  `nucleation/helpers`. Mirrors `nucleation/helpers.py` in Python. */

import type { Schematic } from "../index.mjs";

/** `[x, y, z]`, integers. */
export type Position = readonly [x: number, y: number, z: number] | readonly number[];

/** One block of a schematic, from {@link iterBlocks}. */
export interface PlacedBlock {
  x: number;
  y: number;
  z: number;
  /** The block id, such as `"minecraft:oak_stairs"`. */
  name: string;
  /** The block state, such as `{ facing: "north" }`. */
  properties: Record<string, string>;
}

/** What {@link toBytes} can write. */
export type SchematicFormat =
  | "litematic"
  | "schem"
  | "schematic"
  | "mcstructure"
  | "nbt"
  | "structure_nbt"
  | "snbt"
  | "structure_snbt"
  | "snapshot";

/** The kinds of failure the engine reports. */
export type ErrorCode =
  | "NullArgument"
  | "InvalidArgument"
  | "Parse"
  | "Serialize"
  | "Io"
  | "Lock"
  | "Store"
  | "Mesh"
  | "Render"
  | "Simulation"
  | "AlreadyConsumed"
  | "NotFound"
  | "Generation";

/**
 * A block string from a name and its state. `minecraft:` is implied.
 *
 * @example
 * block("repeater", { facing: "north", delay: 2, locked: false })
 * // "minecraft:repeater[facing=north,delay=2,locked=false]"
 */
export function block(
  name: string,
  properties?: Record<string, string | number | boolean>,
): string;

/** How many of each block there are, by id, most common first. No air. */
export function blockCounts(schematic: Schematic): Record<string, number>;

/**
 * Every block except air, in one region or (by default) all of them.
 *
 * @example
 * for (const { x, y, z, name } of iterBlocks(schematic)) console.log(x, y, z, name);
 */
export function iterBlocks(
  schematic: Schematic,
  region?: string | null,
): Generator<PlacedBlock, void, unknown>;

/**
 * Fill the box between two corners, both included; returns its volume.
 *
 * `blockString` is a name with or without a state, and `minecraft:` is implied.
 * (`Schematic.fillCuboid` takes `"oak_log[axis=x]"` for a name.)
 */
export function fill(
  schematic: Schematic,
  start: Position,
  end: Position,
  blockString: string,
): number;

/**
 * The schematic as a file's contents (`"litematic"` by default). Read it back
 * with `Schematic.fromData`.
 *
 * @example
 * fs.writeFileSync("hut.schem", toBytes(schematic, "schem"));
 */
export function toBytes(schematic: Schematic, format?: SchematicFormat): Uint8Array;

/**
 * Which engine failure a caught error is, or `null` for any other error.
 *
 * @example
 * try { schematic.getBlockName(x, y, z); }
 * catch (e) { if (errorCode(e) !== "NotFound") throw e; }
 */
export function errorCode(error: unknown): ErrorCode | null;

/**
 * A sentence for people, from anything caught around a Nucleation call: what
 * the code means, or the engine's own explanation when it gave one. Ask before
 * the next Nucleation call, which may replace the explanation.
 */
export function errorMessage(error: unknown): string;
