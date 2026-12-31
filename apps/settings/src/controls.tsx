import type { CSSProperties, ReactNode } from "react";

interface GroupProps {
  title: string;
  children: ReactNode;
}

/** One column of the settings board. */
export function Group({ title, children }: GroupProps) {
  return (
    <section className="group" aria-label={title}>
      <h2 className="group-title">{title}</h2>
      <div className="group-rule" />
      {children}
    </section>
  );
}

interface FieldProps {
  label: string;
  hint?: string;
  /** A switch or button that sits on the same line as its label. */
  inline?: boolean;
  children: ReactNode;
}

export function Field({ label, hint, inline, children }: FieldProps) {
  return (
    <div className={inline ? "field is-inline" : "field"}>
      <div className="field-text">
        <span className="field-label">{label}</span>
        {hint ? <span className="field-hint">{hint}</span> : null}
      </div>
      <div className="field-control">{children}</div>
    </div>
  );
}

interface SubFieldProps extends FieldProps {
  /** Whether the option it depends on is on; the field folds away while it is off. */
  open: boolean;
}

/**
 * An option that only makes sense while the field above it is on. It stays
 * mounted so it can fold open and shut, and is `inert` while folded so the
 * keyboard and screen readers skip it.
 */
export function SubField({ open, ...field }: SubFieldProps) {
  return (
    <div className="sub-field" data-open={open} inert={!open}>
      <div className="sub-field-clip">
        <Field {...field} />
      </div>
    </div>
  );
}

interface ToggleProps {
  checked: boolean;
  label: string;
  onChange: (checked: boolean) => void;
}

export function Toggle({ checked, label, onChange }: ToggleProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className="toggle"
      onClick={() => onChange(!checked)}
    >
      <span className="toggle-knob" />
    </button>
  );
}

interface SliderProps {
  value: number;
  min: number;
  max: number;
  label: string;
  before?: string;
  after?: string;
  /** The exact value shown after the ends, such as "44 px" or "72%". */
  valueText?: string;
  disabled?: boolean;
  onChange: (value: number) => void;
}

export function Slider({
  value,
  min,
  max,
  label,
  before,
  after,
  valueText,
  disabled,
  onChange,
}: SliderProps) {
  const filled = ((value - min) / (max - min)) * 100;
  return (
    <div className="slider">
      {before ? <span className="slider-edge">{before}</span> : null}
      <input
        type="range"
        aria-label={label}
        min={min}
        max={max}
        value={value}
        disabled={disabled}
        style={{ "--filled": `${filled}%` } as CSSProperties}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      {after ? <span className="slider-edge">{after}</span> : null}
      {valueText ? <span className="slider-value">{valueText}</span> : null}
    </div>
  );
}

export interface ChoiceOption<T extends string> {
  value: T;
  label: string;
  /** A miniature of the effect, used by the backdrop choices. */
  mode?: string;
}

interface ChoiceGridProps<T extends string> {
  value: T;
  label: string;
  options: readonly ChoiceOption<T>[];
  /** Two columns for image-like choices, three for short labels. */
  columns?: 2 | 3;
  onChange: (value: T) => void;
}

/** A grid of wide choices, each showing what it looks like. */
export function ChoiceGrid<T extends string>({
  value,
  label,
  options,
  columns = 2,
  onChange,
}: ChoiceGridProps<T>) {
  return (
    <div
      className={columns === 3 ? "choice-grid cols-3" : "choice-grid"}
      role="radiogroup"
      aria-label={label}
    >
      {options.map((option) => {
        const checked = option.value === value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={checked}
            className={`choice${option.mode ? "" : " is-text"}${checked ? " is-on" : ""}`}
            onClick={() => onChange(option.value)}
          >
            {option.mode ? (
              <span className={`choice-swatch mode-${option.mode}`} aria-hidden="true" />
            ) : null}
            <span>{option.label}</span>
          </button>
        );
      })}
    </div>
  );
}
