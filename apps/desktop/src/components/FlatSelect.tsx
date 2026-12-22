import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown } from "lucide-react";

export interface SelectOption {
  value: string;
  label: string;
  meta?: string;
}

interface FlatSelectProps {
  value: string;
  options: SelectOption[];
  onChange: (value: string) => void;
  direction?: "up" | "down";
  align?: "left" | "right";
  variant?: "inline" | "field";
  minMenuWidth?: number;
  triggerLabel?: string;
}

export function FlatSelect({
  value,
  options,
  onChange,
  direction = "up",
  align = "left",
  variant = "inline",
  minMenuWidth = 170,
  triggerLabel,
}: FlatSelectProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDocClick = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDocClick);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocClick);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const active = options.find((o) => o.value === value) || options[0];

  return (
    <div className={`flat-select ${variant === "field" ? "is-field" : ""}`} ref={rootRef}>
      <button
        type="button"
        className={`flat-select-trigger ${open ? "is-open" : ""}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="flat-select-label">{triggerLabel || active?.label || value}</span>
        <ChevronDown
          size={14}
          style={{
            flexShrink: 0,
            color: "var(--ink-muted)",
            transform: open ? "rotate(180deg)" : "none",
            transition: "transform 0.14s ease",
          }}
        />
      </button>

      {open && (
        <div
          className={`flat-select-menu ${direction === "up" ? "is-up" : "is-down"} ${align === "right" ? "is-right" : ""}`}
          role="listbox"
          style={{ minWidth: minMenuWidth, maxWidth: 360 }}
        >
          {options.map((opt) => {
            const isSel = opt.value === value;
            return (
              <button
                key={opt.value}
                type="button"
                role="option"
                aria-selected={isSel}
                className={`flat-select-option ${isSel ? "is-selected" : ""}`}
                onClick={() => {
                  onChange(opt.value);
                  setOpen(false);
                }}
              >
                <span className="flat-select-opt-main">
                  <span className="flat-select-check">
                    {isSel ? <Check size={13} strokeWidth={2.3} /> : null}
                  </span>
                  <span className="flat-select-opt-text">{opt.label}</span>
                </span>
                {opt.meta ? <span className="flat-select-meta">{opt.meta}</span> : null}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
