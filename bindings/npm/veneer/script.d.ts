/** Typings for the scripting facade (`nucleation/script`). */

import type {
  Field,
  Grid2D,
  Material,
  Palette,
  Schematic,
  TickSimulation,
} from "../index.mjs";

/** The classes a script sees (`Build`, `Grid`, `Field`, `Material`, `Palette`,
 *  `Sim`, `world`, `preview`, `ask`), as source to run ahead of it. */
export const SCRIPT_PRELUDE: string;

/** `"stone"` to `"minecraft:stone"`; a name with a namespace is left alone and
 *  an empty one is air. */
export function normalizeBlockId(name: string): string;

/** The script with {@link SCRIPT_PRELUDE} in front of it. */
export function wrapUserScript(source: string): string;

/** Options for {@link NucleationScriptSession}. */
export interface ScriptSessionOptions {
  /** The loaded core: `await import("nucleation")`. */
  nuc?: Record<string, any>;
  /** Called by `preview(build, label)`; its result is what the script gets. */
  onPreview?: (schemId: string, schem: Schematic, label: string) => unknown;
  /** Kept on the session. To answer `ask`, pass `onAsk` to
   *  {@link buildPsychoscriptGlobals}. */
  onAsk?: (prompt: string, options: string[], call: { key: string }) => unknown;
  /** Kept on the session for the host to call. */
  onTrace?: (entry: { tool: string; ms: number }) => void;
}

/** A schematic a script holds, with writes waiting to be sent to the core. */
export interface SchematicEntry {
  schem: Schematic;
  /** Block name to palette index. */
  prepared: Map<string, number>;
  /** Pending `x, y, z, index` writes. */
  batch: number[];
  /** Copied before the first write, so the original stays as it is. */
  shared: boolean;
}

/**
 * Holds the objects a script works with, which it knows only by id. A `get`
 * with an unknown id throws.
 *
 * @example
 * const session = new NucleationScriptSession({ nuc: await import("nucleation") });
 * const id = session.registerSchematic(schematic, { shared: true });
 */
export class NucleationScriptSession {
  constructor(options?: ScriptSessionOptions);
  /** Hand a schematic to scripts; returns its id. With `shared`, the first
   *  write goes to a copy. */
  registerSchematic(schem: Schematic, options?: { shared?: boolean }): string;
  /** Make the next write go to a copy; reading stays free. */
  markSchematicShared(id: string): void;
  /** Make the copy now if one is due. */
  ensureSchematicMutable(id: string): SchematicEntry;
  /** The bookkeeping behind an id, with writes possibly still pending. */
  getSchematicEntry(id: string): SchematicEntry;
  /** `getSchematicEntry` for writing. */
  getSchematicEntryMut(id: string): SchematicEntry;
  /** Send pending writes to the core; returns how many blocks were set. */
  flushSchematic(id: string): number;
  /** `flushSchematic` for every schematic. */
  flushAll(): void;
  /** A schematic for reading, up to date. */
  getSchematic(id: string): Schematic;
  /** A schematic for writing, up to date. */
  getSchematicMut(id: string): Schematic;
  /** A grid by id. */
  getGrid(id: string): Grid2D;
  /** A field by id. */
  getField(id: string): Field;
  /** A material by id. */
  getMaterial(id: string): Material;
  /** A palette by id. */
  getPalette(id: string): Palette;
  /** A simulation by id. */
  getSim(id: string): TickSimulation;
  /** The host functions the prelude calls, by name. */
  buildRawMethods(): Record<string, (...args: any[]) => any>;
}

/**
 * The session as Psychoscript `globals`. Pass `Host` from `"psychoscript"`.
 *
 * @example
 * const globals = buildPsychoscriptGlobals(session, Host, { onAsk: showDialog });
 */
export function buildPsychoscriptGlobals(
  session: NucleationScriptSession,
  Host: { fn: Function; fail: Function },
  options?: {
    /** Answers `ask`; without it the first option is chosen. */
    onAsk?: (prompt: string, options: string[], call: { key: string }) => unknown;
  },
): { __nuc: Record<string, unknown> };
