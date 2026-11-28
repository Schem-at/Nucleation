export const SCRIPT_PRELUDE: string;

export function normalizeBlockId(name: string): string;
export function wrapUserScript(source: string): string;

export interface ScriptSessionOptions {
  nuc?: Record<string, unknown>;
  onPreview?: (schemId: string, schem: unknown, label: string) => unknown;
  onAsk?: (prompt: string, options: string[], call: { key: string }) => unknown;
  onTrace?: (entry: { tool: string; ms: number }) => void;
}

export class NucleationScriptSession {
  constructor(options?: ScriptSessionOptions);
  registerSchematic(schem: unknown): string;
  flushSchematic(id: string): number;
  flushAll(): void;
  getSchematic(id: string): unknown;
  getGrid(id: string): unknown;
  getField(id: string): unknown;
  getMaterial(id: string): unknown;
  getPalette(id: string): unknown;
  getSim(id: string): unknown;
  buildRawMethods(): Record<string, (...args: unknown[]) => unknown>;
}

export function buildPsychoscriptGlobals(
  session: NucleationScriptSession,
  Host: { fn: Function; fail: Function },
  options?: {
    onAsk?: (prompt: string, options: string[], call: { key: string }) => unknown;
  },
): { __nuc: Record<string, unknown> };
