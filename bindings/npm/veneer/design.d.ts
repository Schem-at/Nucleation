/** Typings for the JS design veneer (`nucleation/design`), the mirror of
 *  `bindings/python/nucleation/design.py` over the generated wasm core. */

import type { CellExecutor, Design as CoreDesign, Schematic, Value } from "../index.mjs";

/** `[x, y, z]`, integers. */
export type Vec3 = [number, number, number] | number[];

/** A checkpoint a bus must pass through. */
export interface GateObj {
  /** Where bit 0 crosses. */
  anchor: Vec3;
  /** Leads from one bit to the next. */
  step: Vec3;
  /** Unnamed gates become `g0`, `g1`, ... in order. */
  name?: string | null;
}
/**
 * A bus gate; unnamed gates auto-name `g0`, `g1`, ... in order.
 *
 * @example
 * Gate([10, 4, 0], [0, 2, 0])
 */
export function Gate(anchor: Vec3, step: Vec3, name?: string | null): GateObj;

/** Per-bus routing style, as block names. */
export interface StyleOpts {
  /** Carries the dust. */
  busBlock?: string | null;
  /** Goes where a solid block would cut a neighbouring wire. */
  transparentBlock?: string | null;
  /** Wire-format spelling of `busBlock`. */
  bus_block?: string;
  /** Wire-format spelling of `transparentBlock`. */
  transparent_block?: string;
}
/** Per-bus routing style; omitted fields fall back to router defaults. */
export function Style(opts?: StyleOpts): Record<string, string>;

/** Whatever `routeBus` and friends accept as `style`; a string is wire JSON. */
export type StyleLike = StyleOpts | Record<string, string> | string | null;

/** What a typed port takes. */
export type PortValue = number | boolean | string;

/** A bus's timing, in redstone ticks. */
export interface Skew {
  per_bit_rt: number[];
  skew_rt: number;
  max_rt: number;
}

/** What moving a gate did. */
export interface MoveGateReport {
  /** `"routed"` or `"failed: <reason>"`. */
  state: string;
  rerouted_segments: number;
  /** Every layer whose blocks changed. */
  changed?: string[];
}

/** What moving an instance did to the buses around it. */
export interface MoveReport {
  rerouted: string[];
  /** Bus name to the reason it could not be routed. */
  failed: Record<string, string>;
}

/** What removing an instance did. */
export interface RemoveInstanceReport extends MoveReport {
  /** Buses that ended on the instance, now deleted. */
  removed_buses: string[];
}

/** A port the router switched to dust so a bus could land on it. */
export interface Promotion {
  port: string;
  from: string;
  to: string;
  note: string;
}

/** Parsed `design.check()`. */
export declare class CheckReport {
  constructor(raw: Record<string, any>);
  /** The whole document, by wire name. */
  raw: Record<string, any>;
  /** Whether nothing at all was found. */
  readonly clean: boolean;
  /** Design-rule violations: wires that touch what they should not. */
  readonly drc: any[];
  /** Layout versus schematic: nets that do not match the declaration. */
  readonly lvs: Record<string, any>;
  /** Violations of the rules set with `setBusRule`. */
  readonly rules: any[];
  /** Per-bus results, by bus name. */
  readonly buses: Record<string, any>;
  /** Per-bus timing skew, by bus name. */
  readonly skew: Record<string, any>;
  /** Any section by its wire name. */
  get(key: string): any;
  /** `CheckReport(clean=…, drc=…, rules=…)`. */
  toString(): string;
}

/** Thrown by `design.check({ strict: true })` when the report is not clean. */
export declare class DesignCheckError extends Error {
  constructor(report: CheckReport);
  /** What was found. */
  report: CheckReport;
}

/** Handle returned by `routeBus`: live `.state`, drag and rip. */
export declare class Bus {
  constructor(
    design: Design,
    name: string,
    gateNames: Iterable<string>,
    report?: Record<string, any> | null,
  );
  design: Design;
  name: string;
  /** The gates' names, in order. */
  gateNames: string[];
  /** What routing did beyond the bus itself; `null` when nothing. */
  report: Record<string, any> | null;
  /** Ports the router switched to dust so the bus could land. */
  readonly promotions: Promotion[];
  /** `"routed"` or `"failed: <reason>"`. Read live. */
  readonly state: string;
  /** The bus's timing, in redstone ticks. */
  readonly skew: Skew;
  /** Drag a gate, by index or name. */
  moveGate(gate: number | string, anchor: Vec3): MoveGateReport;
  /** Add a gate and reroute through it; returns the new state. */
  addGate(anchor: Vec3, step: Vec3, name?: string | null): string;
  /** Attach a rule `design.check()` enforces, such as `{ max_len_rt: 8 }`. */
  rule(rule?: Record<string, any>): void;
  /** Remove the routed blocks but keep the declaration. */
  rip(): void;
  /** Route again from the declaration; returns the new state. */
  reroute(): string;
  /** `Bus("name", state)`. */
  toString(): string;
}

/**
 * Drive a built circuit by port name.
 *
 * @example
 * const ex = design.bake().executor();
 * ex.set("a", 0x55);
 * ex.settle();
 * ex.get("a_out");
 */
export declare class Executor {
  constructor(cell: CellExecutor);
  /** The core executor. */
  cell: CellExecutor;
  /** An executor for a schematic that declares its ports. Runs up to `settle`
   *  ticks first (4000 by default, 0 for none). */
  static forSchematic(schematic: Schematic | Flat, settle?: number): Executor;
  /** Set an input port. */
  set(name: string, value: PortValue | Value): void;
  /** An output port as a plain value; a Boolean port reads as 0 or 1. */
  get(name: string): PortValue;
  /** Same as `set`. */
  setInput(name: string, value: PortValue | Value): void;
  /** An output port as a typed core `Value`. */
  readOutput(name: string): Value;
  /** Run until nothing is pending; `false` when `budget` ticks (4000 by
   *  default) were not enough. */
  settle(budget?: number): boolean;
  /** Return to the state the circuit started in. */
  reset(): void;
}

/** A flattened or baked artifact: the core `Schematic` plus sugar. */
export declare class Flat {
  constructor(raw: Schematic);
  /** The core `Schematic`, for APIs that want it. */
  raw: Schematic;
  /** A settled executor over the declared ports. */
  executor(settle?: number): Executor;
  /** File contents: `schem` (default), `litematic`, `snapshot` or `mcstructure`. */
  toBytes(format?: string): Uint8Array;
  /** Write a file, with the format from its extension. Node only. */
  save(path: string): Promise<void>;
}

/** Where a design port is and what it carries. */
export interface PortDecl {
  /** Where bit 0 connects. */
  anchor: Vec3;
  /** Leads from one bit to the next. */
  step: Vec3;
  /** How many bits. */
  width: number;
  /** `"uint"` by default. */
  ty?: "uint" | "bool" | (string & {});
}

/** Options for `Design.routeBus`. */
export interface RouteOpts {
  /** The port that drives the bus. */
  driver: string;
  /** The port or ports it drives. */
  sinks: string | string[];
  /** Checkpoints to pass through, in order. */
  gates?: GateObj[];
  /** Which blocks to build it from. */
  style?: StyleLike;
}

/** Options for `Design.routeBusAdapted`. */
export interface AdaptedRouteOpts extends RouteOpts {
  /** `"lsb"` (default) lines up bit 0, so the number is unchanged; `"msb"`
   *  lines up the top bits; `"shift"` moves by `shift` bits. */
  align?: "lsb" | "msb" | "shift";
  /** For `align: "shift"`; positive moves toward the top bit. */
  shift?: number;
  /** Allow bits that do not fit to be lost; otherwise they are an error. */
  truncate?: boolean;
}

/** A port of a placed instance. */
export interface InstancePort {
  /** What `routeBus` accepts, such as `"u0.sum"`. */
  name: string;
  instance: string;
  port: string;
  /** Seen from the cell: `"output"` drives a bus, `"input"` receives one. */
  role: "input" | "output";
  ty: string;
  width: number;
  /** The levers, buttons or lamps the cell shipped with. */
  hardware: Vec3[];
  /** The dust a bus would connect to. */
  wires: Vec3[];
  step: Vec3;
  /** Whether a bus can land here as is; see `promotePort`. */
  routable: boolean;
  /** Why not, when it cannot. */
  blocked: string | null;
}

/** Where a bus to a port would connect. */
export interface ResolvedPort {
  name: string;
  anchor: Vec3;
  step: Vec3;
  width: number;
  /** Seen from the design: `"input"` drives buses. */
  direction: string;
  connectable: boolean;
}

/**
 * A redstone design: placed cells, and buses routed between their ports.
 *
 * @example
 * const { Design } = veneer(core);
 * const design = Design.create("adder");
 * design.addCell("add4", schematic);
 * design.place("u0", "add4", [0, 0, 0]);
 * design.declareInput("a", { anchor: [-8, 1, 0], step: [0, 2, 0], width: 4 });
 * design.routeBus("a_bus", { driver: "a", sinks: "u0.a" });
 * design.check({ strict: true });
 */
export declare class Design {
  constructor(raw: CoreDesign);
  /** The core `Design`: JSON strings and positional coordinates. */
  readonly raw: CoreDesign;
  /** An empty design. */
  static create(name: string): Design;
  /** A design on top of existing blocks. */
  static forSchematic(name: string, schematic: Schematic | Flat): Design;
  /** Reopen a `.nucm` project from bytes. */
  static fromNucm(data: Uint8Array | number[]): Design;
  /** Reopen a design exported as a layered `.litematic`, from bytes. */
  static fromLitematic(data: Uint8Array | number[]): Design;
  /** Reopen a `.nucm` project from a file. Node only. */
  static loadNucm(path: string): Promise<Design>;
  /** Reopen a layered `.litematic` from a file. Node only. */
  static importLitematic(path: string): Promise<Design>;

  /** Declare a port that drives buses. Each bit needs a lever next to it. */
  declareInput(name: string, port: PortDecl): void;
  /** Declare a port that buses drive. */
  declareOutput(name: string, port: PortDecl): void;

  /** Route a bus from one port to one or more others. A bus with no possible
   *  route does not throw: look at `bus.state`, or `check({ strict: true })`
   *  once at the end. */
  routeBus(name: string, opts: RouteOpts): Bus;
  /** Like `routeBus` with several drivers, wired together (OR). */
  routeBusOr(
    name: string,
    opts: Omit<RouteOpts, "driver"> & {
      /** The ports that drive the bus. */
      drivers: string | string[];
    },
  ): Bus;
  /** Route between ports of different widths. */
  routeBusAdapted(name: string, opts: AdaptedRouteOpts): Bus;
  /** How an adapted bus's bits line up; `null` when the widths matched. */
  busWidthMap(name: string): Record<string, any> | null;
  /** Add a named gate to a bus and reroute it; returns the new state. */
  addGate(bus: string, gate: string, anchor: Vec3, step: Vec3): string;
  /** Move a gate, rerouting only the two spans it joins. */
  moveGate(bus: string, gate: string, anchor: Vec3): MoveGateReport;
  /** Attach a rule `check()` enforces (`max_len_rt`, `y_band`, ...). */
  setBusRule(bus: string, rule?: Record<string, any>): void;
  /** `"routed"` or `"failed: <reason>"`. */
  busState(name: string): string;
  /** A bus's timing, in redstone ticks. */
  busSkew(name: string): Skew;
  /** Remove a bus's blocks but keep its declaration. */
  rip(name: string): void;
  /** Route a ripped or failed bus again; returns the new state. */
  reroute(name: string): string;
  /** Delete a bus and its declaration, freeing the name. */
  removeBus(name: string): void;

  /** Add a schematic to the library so it can be placed. It must declare its
   *  ports; returns warnings, as a JSON list. */
  addCell(name: string, schematic: Schematic | Flat): string;
  /** Place library cell `cell` as instance `name`, turned `rot` degrees (a
   *  multiple of 90). */
  place(name: string, cell: string, at: Vec3, rot?: number): void;
  /** Move an instance and reroute the buses it touches. */
  moveInstance(name: string, at: Vec3, rot?: number): MoveReport;
  /** Remove an instance, and every bus that ended on it. */
  removeInstance(name: string): RemoveInstanceReport;

  /** Every port of the placed instances. */
  instancePorts(): InstancePort[];
  /** Executor hardware (levers/lamps, hand-drivable) vs a routable dust
   *  input. Reversible: `"executor"` restores the shipped blocks exactly. */
  setPortMode(instance: string, port: string, mode: "bus" | "executor"): PortModeReport;
  /** `setPortMode(instance, port, "bus")`. */
  promotePort(instance: string, port: string): PortModeReport;
  /** Ports whose mode was switched. */
  portModes(): Array<{ name: string; mode: "bus" | "executor"; patch: PortPatch }>;
  /** What `promotePort` would change, without changing it. */
  planPortPromotion(instance: string, port: string): PortPatch;
  /** Where a bus to `name` would connect. Throws when nothing can. */
  resolvePort(name: string): ResolvedPort;

  /** Place one block outside any cell or bus. */
  setBlock(x: number, y: number, z: number, block: string): void;

  /** Check the wiring against the declarations. With `strict`, throw a
   *  `DesignCheckError` unless the report is clean. */
  check(opts?: { strict?: boolean }): CheckReport;
  /** All layers as one schematic, one region per layer. */
  flatten(): Flat;
  /** All layers as one schematic with a single region, which is what other
   *  tools expect. */
  flattenComposite(): Flat;
  /** Flatten, then run up to `budget` ticks (4000 by default) and keep the
   *  settled state, so the build is at rest when pasted. */
  bake(budget?: number): Flat;

  /** The project, to reopen with `fromNucm`, base64-encoded. */
  toNucmB64(): string;
  /** A layered `.litematic`, to reopen with `fromLitematic`, base64-encoded. */
  toLitematicB64(): string;
  /** The composited artifact as a `.schem`, base64-encoded. */
  toSchemB64(): string;
  /** File contents by extension: `nucm` is the project, `litematic` the
   *  layered export, anything else the composited artifact. */
  toBytes(pathOrSuffix: string): Uint8Array;
  /** Write `toBytes(path)` to a file. Node only. */
  save(path: string): Promise<void>;
}

/** What Bus mode lays down, and the executor hardware it replaces. */
export interface PortPatch {
  wires: Vec3[];
  hardware: Vec3[];
  step: Vec3;
  removed: number;
  added: number;
  /** True when the port's hardware was a horizontal ROW and a form adapter
   *  was grown to reach the vertical 2y-pitch bus stack. */
  pivoted: boolean;
  note: string;
}

/** Outcome of a port-mode switch. `changed` is in WORLD coordinates. */
export interface PortModeReport {
  port: string;
  mode: "bus" | "executor";
  note: string;
  changed: Array<{ at: Vec3; from: string | null; to: string | null }>;
  /** Buses ripped because their endpoint stopped existing. */
  removed_buses: string[];
  moves: MoveReport;
  patch: PortPatch;
}

/** What `veneer(core)` returns. */
export interface VeneerSurface {
  Design: typeof Design;
  Executor: typeof Executor;
  Flat: typeof Flat;
  Bus: typeof Bus;
  CheckReport: typeof CheckReport;
  DesignCheckError: typeof DesignCheckError;
  Gate: typeof Gate;
  Style: typeof Style;
}

/**
 * Bind the veneer to a loaded wasm core module; memoized on the core. The
 * core must include `Design`, which the published package does not: build one
 * with the `routing` feature.
 *
 * @example
 * import * as core from "nucleation";
 * import { veneer } from "nucleation/design";
 * const { Design, Gate, Style, Executor } = veneer(core);
 */
export function veneer(core: any): VeneerSurface;
