import { useState } from "react";
import type { DrcResponse } from "../types";

interface HdlInspectorPanelProps {
  drc: DrcResponse | null;
  loading: boolean;
  error: string | null;
  canWriteBus: boolean;
  busyKey: string | null;
  watches: Record<string, { value: number; hex: string; width: number }>;
  onRefresh: () => void;
  onClose: () => void;
  onInspectCoord: (pos: [number, number, number]) => void;
  onSetBus: (busName: string, pins: [number, number, number][], value: number) => Promise<void>;
}

function parseBusValue(raw: string): number | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  let value: number;
  if (/^0x[0-9a-f]+$/i.test(trimmed)) {
    value = Number.parseInt(trimmed.slice(2), 16);
  } else if (/^0b[01]+$/i.test(trimmed)) {
    value = Number.parseInt(trimmed.slice(2), 2);
  } else if (/^\d+$/.test(trimmed)) {
    value = Number.parseInt(trimmed, 10);
  } else {
    return null;
  }
  if (!Number.isSafeInteger(value) || value < 0) return null;
  return value;
}

function fmtPos(pos: [number, number, number]): string {
  return `[${pos[0]}, ${pos[1]}, ${pos[2]}]`;
}

export function HdlInspectorPanel({
  drc,
  loading,
  error,
  canWriteBus,
  busyKey,
  watches,
  onRefresh,
  onClose,
  onInspectCoord,
  onSetBus,
}: HdlInspectorPanelProps) {
  const [busDrafts, setBusDrafts] = useState<Record<string, string>>({});
  const [busErrors, setBusErrors] = useState<Record<string, string>>({});

  const inputEntries = drc ? Object.entries(drc.pins.inputs).sort(([a], [b]) => a.localeCompare(b)) : [];
  const outputEntries = drc ? Object.entries(drc.pins.outputs).sort(([a], [b]) => a.localeCompare(b)) : [];

  async function submitBus(name: string, pins: [number, number, number][]) {
    if (!canWriteBus || pins.length === 0) return;
    const raw = busDrafts[name] ?? "";
    const parsed = parseBusValue(raw);
    if (parsed === null) {
      setBusErrors((prev) => ({ ...prev, [name]: "Enter dec (42), hex (0x2a), or bin (0b1010)" }));
      return;
    }
    const maxVal = pins.length >= 31 ? Number.MAX_SAFE_INTEGER : (1 << pins.length) - 1;
    if (parsed > maxVal) {
      setBusErrors((prev) => ({
        ...prev,
        [name]: `Max for ${pins.length}-bit bus is ${maxVal} (0x${maxVal.toString(16)})`,
      }));
      return;
    }
    setBusErrors((prev) => {
      if (!(name in prev)) return prev;
      const next = { ...prev };
      delete next[name];
      return next;
    });
    await onSetBus(name, pins, parsed);
  }

  return (
    <section className="nuc-hdl-panel" role="region" aria-label="HDL Pins and DRC Inspector">
      <div className="nuc-hdl-head">
        <div className="nuc-hdl-head-left">
          <span className="nuc-label">PINS / DRC</span>
          {drc && (
            <span className={`nuc-tag ${drc.clean ? "positive" : "negative"}`}>
              {drc.clean ? "DRC CLEAN" : `${drc.issueCount} ${drc.issueCount === 1 ? "ISSUE" : "ISSUES"}`}
            </span>
          )}
          {loading && !drc && <span className="nuc-tag">LOADING…</span>}
        </div>
        <div className="nuc-hdl-head-actions">
          <button
            type="button"
            className="nuc-btn icon-only"
            style={{ height: 22, width: 22, fontSize: 11 }}
            disabled={loading}
            onClick={onRefresh}
            title="Refresh DRC & pins"
          >
            ↻
          </button>
          <button
            type="button"
            className="nuc-btn icon-only"
            style={{ height: 22, width: 22 }}
            onClick={onClose}
            title="Close HDL panel"
          >
            ×
          </button>
        </div>
      </div>

      <div className="nuc-hdl-body">
        {error && <div className="nuc-hdl-empty err">{error}</div>}

        {!error && !drc && loading && <div className="nuc-hdl-empty">Scanning HDL pins &amp; DRC…</div>}

        {drc && (
          <>
            {/* DRC Issues */}
            {drc.issues.length > 0 && (
              <div className="nuc-hdl-section">
                <div className="nuc-hdl-sec-head">
                  <span className="nuc-label">DRC ISSUES ({drc.issueCount})</span>
                  <span className="nuc-hdl-hint">Click to inspect</span>
                </div>
                <div className="nuc-hdl-list">
                  {drc.issues.map((issue, idx) => (
                    <button
                      key={`${issue.kind}-${issue.pos.join(",")}-${idx}`}
                      type="button"
                      className="nuc-hdl-issue-row"
                      onClick={() => onInspectCoord(issue.pos)}
                      title={`Inspect block at ${fmtPos(issue.pos)}`}
                    >
                      <div className="nuc-hdl-issue-top">
                        <span className="nuc-tag negative">{issue.kind}</span>
                        <span className="nuc-hdl-coord">{fmtPos(issue.pos)}</span>
                      </div>
                      <div className="nuc-hdl-issue-detail">{issue.detail}</div>
                    </button>
                  ))}
                </div>
              </div>
            )}

            {/* Input Buses */}
            <div className="nuc-hdl-section">
              <div className="nuc-hdl-sec-head">
                <span className="nuc-label">INPUT BUSES ({inputEntries.length})</span>
                {!canWriteBus && inputEntries.length > 0 && (
                  <span className="nuc-hdl-hint">Enable MC-TICK to write</span>
                )}
              </div>
              {inputEntries.length === 0 ? (
                <div className="nuc-hdl-empty">No input buses registered.</div>
              ) : (
                <div className="nuc-hdl-list">
                  {inputEntries.map(([name, pins]) => {
                    const lsb = pins[0];
                    const draft = busDrafts[name] ?? "";
                    const errText = busErrors[name];
                    const watch = watches[name];
                    const setting = busyKey === `bus:${name}`;
                    return (
                      <div key={name} className="nuc-hdl-bus-card">
                        <div className="nuc-hdl-bus-row">
                          <button
                            type="button"
                            className="nuc-hdl-bus-btn"
                            disabled={!lsb}
                            onClick={() => lsb && onInspectCoord(lsb)}
                            title={lsb ? `Inspect LSB at ${fmtPos(lsb)}` : "No pin coordinate"}
                          >
                            <span className="nuc-hdl-bus-name">
                              {name}
                              <span className="nuc-hdl-bus-width">[{pins.length}]</span>
                            </span>
                            {lsb && <span className="nuc-hdl-coord">{fmtPos(lsb)}</span>}
                          </button>

                          <div className="nuc-hdl-bus-writer">
                            <input
                              type="text"
                              className="nuc-input nuc-hdl-bus-input"
                              placeholder={watch ? `${watch.value}` : "0 / 0x0"}
                              value={draft}
                              onChange={(e) => {
                                const val = e.target.value;
                                setBusDrafts((prev) => ({ ...prev, [name]: val }));
                                if (busErrors[name]) {
                                  setBusErrors((prev) => {
                                    const next = { ...prev };
                                    delete next[name];
                                    return next;
                                  });
                                }
                              }}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" && canWriteBus && busyKey === null) {
                                  e.preventDefault();
                                  void submitBus(name, pins);
                                }
                              }}
                              aria-label={`Value for input bus ${name}`}
                            />
                            <button
                              type="button"
                              className={`nuc-btn ${canWriteBus ? "signal-active" : ""}`}
                              style={{ height: 24, padding: "0 8px", fontSize: 10.5 }}
                              disabled={!canWriteBus || busyKey !== null || pins.length === 0}
                              title={
                                canWriteBus
                                  ? `Drive ${name} via sim.set_bus`
                                  : "Switch to MC-TICK mode to write bus values"
                              }
                              onClick={() => void submitBus(name, pins)}
                            >
                              {setting ? "…" : "Set"}
                            </button>
                          </div>
                        </div>
                        {errText && <div className="nuc-hdl-bus-err">{errText}</div>}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* Output Buses */}
            <div className="nuc-hdl-section">
              <div className="nuc-hdl-sec-head">
                <span className="nuc-label">OUTPUT BUSES ({outputEntries.length})</span>
                {outputEntries.length > 0 && <span className="nuc-hdl-hint">Click to inspect LSB</span>}
              </div>
              {outputEntries.length === 0 ? (
                <div className="nuc-hdl-empty">No output buses registered.</div>
              ) : (
                <div className="nuc-hdl-list">
                  {outputEntries.map(([name, pins]) => {
                    const lsb = pins[0];
                    const watch = watches[name];
                    return (
                      <button
                        key={name}
                        type="button"
                        className="nuc-hdl-output-row"
                        disabled={!lsb}
                        onClick={() => lsb && onInspectCoord(lsb)}
                        title={lsb ? `Inspect LSB at ${fmtPos(lsb)}` : "No pin coordinate"}
                      >
                        <span className="nuc-hdl-bus-name">
                          {name}
                          <span className="nuc-hdl-bus-width">[{pins.length}]</span>
                        </span>
                        <span className="nuc-hdl-output-right">
                          {watch && (
                            <span className="nuc-tag signal">
                              {watch.value} ({watch.hex})
                            </span>
                          )}
                          {lsb && <span className="nuc-hdl-coord">{fmtPos(lsb)}</span>}
                        </span>
                      </button>
                    );
                  })}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </section>
  );
}
