import { useEffect, useRef, useState, type CSSProperties } from "react";
import { mcpCall } from "../api";
import "./WorkspacePanels.css";

type Value = number | boolean | string;
type Values = Record<string, Value>;
type Field = { id: string; label: string; color?: string; width?: number };
type Control = Field & {
  kind: "number" | "range" | "select" | "toggle" | "text" | "color" | "bits";
  default: Value;
  min?: number;
  max?: number;
  step?: number;
  options: { value: string; label: string }[];
};
type Mode = "simulation" | "build";
type Action = { id: string; label: string; mode: Mode };
type Panel = {
  id: string;
  version: string;
  title: string;
  description: string;
  last_build?: Result & { values: Values };
  controls: Control[];
  presets: { label: string; values: Values }[];
  actions: Action[];
  outputs: (Field & { kind: "bits" | "flag" | "value" })[];
};
type Result = { outputs: Values; blocks?: number; tick?: number };
type Props = {
  workspace: string;
  versions: string;
  open: boolean;
  onClose: () => void;
  onComplete: (mode: Mode) => Promise<void>;
};

function tint(field: Field) {
  return { "--tint": field.color || "var(--accent)" } as CSSProperties;
}

function hex(n: number, width: number) {
  return "0x" + n.toString(16).toUpperCase().padStart(Math.ceil(width / 4), "0");
}

function Bits({ field, value, change }: { field: Field; value?: Value; change?: (v: number) => void }) {
  const width = field.width ?? 8;
  const count = Math.min(width, width > 12 ? 8 : 12);
  return (
    <div className="panel-bits" style={{ gridTemplateColumns: `repeat(${count}, 1fr)` }}>
      {Array.from({ length: width }, (_, i) => {
        const bit = width - i - 1;
        const set = Boolean((Number(value) >>> bit) & 1);
        const digit = value == null ? "·" : Number(set);
        return change ? (
          <button type="button" key={bit} aria-pressed={set} aria-label={`${field.label} bit ${bit}`}
            title={`Bit ${bit} · ${2 ** bit}`} onClick={() => change((Number(value) ^ (1 << bit)) >>> 0)}>
            {digit}
          </button>
        ) : <span key={bit} data-set={set}>{digit}</span>;
      })}
    </div>
  );
}

function Input({ field: f, value, change }: { field: Control; value: Value; change: (v: Value) => void }) {
  const id = "panel-" + f.id;
  const width = f.width ?? 8;
  const numeric = f.kind === "number" || f.kind === "range" || f.kind === "bits";
  const bounds = f.kind === "bits" ? { min: 0, max: 2 ** width - 1, step: 1 }
    : { min: f.min ?? undefined, max: f.max ?? undefined, step: f.step ?? 1 };
  return (
    <div className="panel-input" style={tint(f)}>
      <div className="panel-line">
        <label htmlFor={id}>{f.label}</label>
        {f.kind === "bits" && <small>{hex(Number(value), width)}</small>}
        {numeric && <input id={id} className="nuc-input" type="number" required {...bounds} value={String(value)}
          onChange={(e) => change(e.target.value === "" ? "" : e.target.valueAsNumber)} />}
        {f.kind === "toggle" && <input id={id} type="checkbox" role="switch" checked={Boolean(value)}
          onChange={(e) => change(e.target.checked)} />}
        {f.kind === "color" && <input id={id} type="color" value={String(value)} onChange={(e) => change(e.target.value)} />}
      </div>
      {f.kind === "bits" && <Bits field={f} value={value} change={change} />}
      {f.kind === "range" && <input type="range" aria-label={f.label + " slider"} {...bounds}
        value={String(value)} onChange={(e) => change(e.target.valueAsNumber)} />}
      {f.kind === "text" && (String(f.default).includes("\n")
        ? <textarea id={id} className="nuc-input" rows={7} maxLength={4096} spellCheck={false}
            autoCapitalize="off" value={String(value)} onChange={(e) => change(e.target.value)} />
        : <input id={id} type="text" className="nuc-input" maxLength={4096}
            value={String(value)} onChange={(e) => change(e.target.value)} />)}
      {f.kind === "select" && <select id={id} className="nuc-input" value={String(value)}
        onChange={(e) => change(e.target.value)}>
        {f.options.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
      </select>}
    </div>
  );
}

function PanelForm({ panel, workspace, onComplete }: { panel: Panel } & Pick<Props, "workspace" | "onComplete">) {
  const defaults = Object.fromEntries(panel.controls.map((f) => [f.id, f.default]));
  const [values, setValues] = useState<Values>(panel.last_build?.values ?? defaults);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [result, setResult] = useState<Result | undefined>(panel.last_build);
  const mounted = useRef(false);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);

  function update(next: Values) {
    setValues(next);
    setError("");
    setResult(undefined);
  }

  async function execute(action: Action) {
    if (busy) return;
    setBusy(action.id);
    setError("");
    setResult(undefined);
    try {
      const response = await mcpCall<Result>("run", {
        workspace, op: action.mode === "build" ? "ui.build" : "ui.simulate",
        args: { id: panel.id, version: panel.version, action: action.id, values },
      });
      setResult(response);
      if (mounted.current) await onComplete(action.mode);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy("");
    }
  }

  return (
    <form onSubmit={(e) => {
      e.preventDefault();
      const id = ((e.nativeEvent as SubmitEvent).submitter as HTMLButtonElement | null)?.value;
      const action = panel.actions.find((item) => item.id === id);
      if (action) void execute(action);
    }}>
      <h2>{panel.title}</h2>
      {panel.description && <p>{panel.description}</p>}
      <fieldset disabled={!!busy}>
        {!!panel.presets.length && <div className="panel-buttons">
          {panel.presets.map((p, i) => <button key={i} className="nuc-btn" type="button"
            onClick={() => update({ ...values, ...p.values })}>{p.label}</button>)}
        </div>}
        {panel.controls.map((f) => <Input key={f.id} field={f} value={values[f.id]}
          change={(value) => update({ ...values, [f.id]: value })} />)}
        <div className="panel-buttons panel-actions">
          {panel.actions.map((a, i) => <button className={`nuc-btn ${i === 0 ? "solid" : ""}`}
            key={a.id} type="submit" value={a.id} title={a.mode === "build" ? "Regenerate scene object" : "Run in mc-tick"}>
            {busy === a.id ? "Running…" : a.label}
          </button>)}
          {!!panel.controls.length && <button className="nuc-btn" type="button" title="Restore form defaults" onClick={() => update(defaults)}>Defaults</button>}
        </div>
      </fieldset>
      {error && <p className="panel-error" role="alert">{error}</p>}
      <div className="panel-readouts" aria-live="polite">
        {panel.outputs.map((o) => {
          const v = result?.outputs[o.id];
          return <div key={o.id} style={tint(o)} className={o.kind === "flag" ? "panel-flag" : "panel-reading"}>
            <div className="panel-line">
              <span>{o.label}</span>
              {o.kind === "bits" && v != null && <small>{hex(Number(v), o.width ?? 8)}</small>}
              <strong data-on={o.kind === "flag" && !!v}>{v == null ? "–" : o.kind === "flag" ? Number(v) : String(v)}</strong>
            </div>
            {o.kind === "bits" && <Bits field={o} value={v} />}
          </div>;
        })}
        {result && <small>{result.tick != null ? `mc-tick · tick ${result.tick}` : `${result.blocks?.toLocaleString()} blocks generated`}</small>}
      </div>
    </form>
  );
}

export function WorkspacePanels({ workspace, versions, open, onClose, onComplete }: Props) {
  const [panels, setPanels] = useState<Panel[]>([]);
  const [selected, setSelected] = useState("");
  const [error, setError] = useState("");
  const panel = panels.find((p) => p.id === selected) ?? panels[0];
  useEffect(() => {
    let ignore = false;
    setError("");
    void mcpCall<{ panels: Panel[] }>("run", { workspace, op: "ui.list", args: {} })
      .then((data) => { if (!ignore) setPanels(data.panels); })
      .catch((err) => { if (!ignore) setError(String(err)); });
    return () => { ignore = true; };
  }, [workspace, versions]);

  return (
    <aside className="studio-panels" hidden={!open} aria-label="Workspace controls">
      <div className="panel-heading">
        <span className="nuc-label">Controls</span>
        <button className="nuc-btn" aria-label="Close controls" onClick={onClose}>×</button>
      </div>
      {error && <p role="alert">{error}</p>}
      {panels.length > 1 && <select className="nuc-input" aria-label="Panel" value={panel.id}
        onChange={(e) => setSelected(e.target.value)}>
        {panels.map((p) => <option key={p.id} value={p.id}>{p.title}</option>)}
      </select>}
      {panel && <PanelForm key={panel.version} workspace={workspace} panel={panel} onComplete={onComplete} />}
    </aside>
  );
}
