// Compiled, never run: what an editor should accept, and what it should not.

import { Schematic } from "nucleation";
import type { Value } from "nucleation";
import { veneer, type Bus, type InstancePort } from "nucleation/design";
import {
  block, blockCounts, errorCode, errorMessage, fill, iterBlocks, toBytes,
} from "nucleation/helpers";
import {
  NucleationScriptSession, SCRIPT_PRELUDE, buildPsychoscriptGlobals, normalizeBlockId,
  wrapUserScript,
} from "nucleation/script";
import * as core from "nucleation";

const schematic = Schematic.create("typed");
const volume: number = fill(schematic, [0, 0, 0], [1, 1, 1], block("oak_log", { axis: "x" }));
const counts: Record<string, number> = blockCounts(schematic);
for (const { x, name, properties } of iterBlocks(schematic, "Main")) {
  const facing: string | undefined = properties.facing;
  console.log(x.toFixed(), name.length, facing, volume, counts);
}
const file: Uint8Array = toBytes(schematic, "schem");
// @ts-expect-error a format that does not exist
toBytes(schematic, "zip");
// @ts-expect-error a position is a list
fill(schematic, 0, 0, "stone");
try {
  schematic.getBlockName(9, 9, 9);
} catch (error) {
  if (errorCode(error) === "NotFound") console.log(errorMessage(error));
  // @ts-expect-error a code that does not exist
  if (errorCode(error) === "Missing") throw error;
}

const { Design, Executor, Gate, Style, DesignCheckError } = veneer(core);
const design = Design.forSchematic("typed", schematic);
design.declareInput("a", { anchor: [0, 1, 0], step: [0, 2, 0], width: 4 });
// @ts-expect-error `width` is required
design.declareOutput("b", { anchor: [0, 1, 0], step: [0, 2, 0] });
const bus: Bus = design.routeBus("a_bus", {
  driver: "a", sinks: "b", gates: [Gate([1, 1, 1], [0, 2, 0])], style: Style({ busBlock: "stone" }),
});
const state: string = bus.reroute();
design.routeBusAdapted("c", { driver: "a", sinks: ["b"], align: "msb", truncate: true });
// @ts-expect-error an alignment that does not exist
design.routeBusAdapted("c", { driver: "a", sinks: ["b"], align: "middle" });
const ports: InstancePort[] = design.instancePorts();
const raw: core.Design = design.raw;
const flat = design.flattenComposite();
const inner: Schematic = flat.raw;
const executor = Executor.forSchematic(flat, 0);
executor.set("a", 3);
const typed: Value = executor.readOutput("b");
// @ts-expect-error a port does not take an object
executor.set("a", {});
try {
  design.check({ strict: true });
} catch (error) {
  if (error instanceof DesignCheckError) console.log(error.report.drc.length);
}

const session = new NucleationScriptSession({ nuc: core });
const id: string = session.registerSchematic(schematic, { shared: true });
const width: number = session.getGrid(id).width();
buildPsychoscriptGlobals(session, { fn: () => {}, fail: () => {} }, { onAsk: (q) => q });
export const used = [
  file, state, ports, raw, inner, typed, width, session.getSchematicMut(id),
  SCRIPT_PRELUDE + normalizeBlockId("stone") + wrapUserScript(""),
];
