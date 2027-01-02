import { useState, type CSSProperties, type ReactNode } from "react";
import { ChevronIcon } from "./icons";

interface SectionGroupProps {
  title?: string;
  children: ReactNode;
}

/** Clean bordered card group matching the reference layout. */
export function CardGroup({ title, children }: SectionGroupProps) {
  return (
    <section className="s-group" aria-label={title}>
      {title ? <h3 className="s-group-title">{title}</h3> : null}
      <div className="s-card">{children}</div>
    </section>
  );
}

interface RowProps {
  label: string;
  hint?: string;
  children: ReactNode;
  stack?: boolean;
}

export function Row({ label, hint, children, stack }: RowProps) {
  return (
    <div className={stack ? "s-row is-stack" : "s-row"}>
      <div className="s-row-text">
        <span className="s-row-label">{label}</span>
        {hint ? <span className="s-row-hint">{hint}</span> : null}
      </div>
      <div className="s-row-ctrl">{children}</div>
    </div>
  );
}

interface SubSectionProps {
  open: boolean;
  children: ReactNode;
}

/** Smoothly reveals dependent controls only when the parent switch is on. */
export function Reveal({ open, children }: SubSectionProps) {
  if (!open) return null;
  return <div className="s-reveal">{children}</div>;
}

interface DisclosureProps {
  label: string;
  defaultOpen?: boolean;
  children: ReactNode;
}

/** Progressive disclosure drawer for advanced / low-frequency settings. */
export function Disclosure({ label, defaultOpen = false, children }: DisclosureProps) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div className="s-disclosure">
      <button
        type="button"
        className="s-disclosure-trigger"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{label}</span>
        <ChevronIcon open={open} />
      </button>
      {open ? <div className="s-disclosure-body">{children}</div> : null}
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
      className="s-toggle"
      onClick={() => onChange(!checked)}
    >
      <span className="s-toggle-knob" />
    </button>
  );
}

interface SliderProps {
  value: number;
  min: number;
  max: number;
  label: string;
  valueText?: string;
  disabled?: boolean;
  onChange: (value: number) => void;
}

export function Slider({ value, min, max, label, valueText, disabled, onChange }: SliderProps) {
  const pct = max > min ? ((value - min) / (max - min)) * 100 : 0;
  return (
    <div className="s-slider">
      <input
        type="range"
        aria-label={label}
        min={min}
        max={max}
        value={value}
        disabled={disabled}
        style={{ "--pct": `${pct}%` } as CSSProperties}
        onChange={(e) => onChange(Number(e.target.value))}
      />
      {valueText ? <span className="s-slider-val">{valueText}</span> : null}
    </div>
  );
}

export interface SegOption<T extends string> {
  value: T;
  label: string;
}

interface SegmentedProps<T extends string> {
  value: T;
  label: string;
  options: readonly SegOption<T>[];
  onChange: (value: T) => void;
}

export function Segmented<T extends string>({ value, label, options, onChange }: SegmentedProps<T>) {
  return (
    <div className="s-seg" role="radiogroup" aria-label={label}>
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="radio"
            aria-checked={active}
            className={active ? "s-seg-btn is-on" : "s-seg-btn"}
            onClick={() => onChange(opt.value)}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}

export interface ModeCardOption<T extends string> {
  value: T;
  title: string;
  desc: string;
  icon?: ReactNode;
}

interface ModeCardsProps<T extends string> {
  value: T;
  label: string;
  options: readonly ModeCardOption<T>[];
  disabled?: boolean;
  onChange: (value: T) => void;
}

/** 2-up minimalist mode selector cards matching the reference screenshot. */
export function ModeCards<T extends string>({
  value,
  label,
  options,
  disabled,
  onChange,
}: ModeCardsProps<T>) {
  return (
    <div className="s-modes" role="radiogroup" aria-label={label}>
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="radio"
            aria-checked={active}
            disabled={disabled}
            className={active ? "s-mode-card is-on" : "s-mode-card"}
            onClick={() => onChange(opt.value)}
          >
            {opt.icon ? <span className="s-mode-ic">{opt.icon}</span> : null}
            <span className="s-mode-title">{opt.title}</span>
            <span className="s-mode-desc">{opt.desc}</span>
          </button>
        );
      })}
    </div>
  );
}
