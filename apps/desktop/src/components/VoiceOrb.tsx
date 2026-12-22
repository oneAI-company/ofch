import { useEffect, useRef } from "react";
import { THEME_CHANGE_EVENT, hexToRgb, mixHex, normalizeHex } from "../lib/themes";
import type { AudioLevel } from "../lib/voiceAudio";

export type VoiceOrbState = "idle" | "listening" | "speaking" | "acting";

interface VoiceOrbProps {
  state: VoiceOrbState;
  getAudioLevel: () => AudioLevel;
  onClick?: () => void;
  size?: number;
}

interface SpherePoint {
  x: number;
  y: number;
  z: number;
  phase: number;
}

function buildFibonacciSphere(count: number): SpherePoint[] {
  const pts: SpherePoint[] = [];
  const golden = Math.PI * (3 - Math.sqrt(5));
  for (let i = 0; i < count; i++) {
    const y = 1 - (i / (count - 1)) * 2;
    const r = Math.sqrt(Math.max(0, 1 - y * y));
    const theta = golden * i;
    pts.push({
      x: Math.cos(theta) * r,
      y,
      z: Math.sin(theta) * r,
      phase: i * 0.13,
    });
  }
  return pts;
}

interface OrbThemeColors {
  dark: boolean;
  accentHex: string;
  mutedHex: string;
}

function readOrbThemeColors(): OrbThemeColors {
  const dark = document.documentElement.getAttribute("data-theme") === "dark";
  const cs = getComputedStyle(document.documentElement);
  const accentHex =
    normalizeHex(cs.getPropertyValue("--accent-pine")) || (dark ? "#76c9ad" : "#154236");
  const mutedHex =
    normalizeHex(cs.getPropertyValue("--ink-muted")) || (dark ? "#93a09a" : "#66706c");
  return { dark, accentHex, mutedHex };
}

function getPalette(state: VoiceOrbState, colors: OrbThemeColors) {
  const { dark, accentHex, mutedHex } = colors;
  const accentRgb = hexToRgb(accentHex);
  const accentLightRgb = hexToRgb(mixHex(accentHex, dark ? "#ffffff" : "#2e7d66", 0.3));
  const accentDeepRgb = hexToRgb(mixHex(accentHex, mutedHex, 0.35));
  const mutedRgb = hexToRgb(mutedHex);

  if (state === "acting") {
    return dark
      ? { dotA: [232, 184, 96], dotB: accentRgb, glow: "rgba(232, 184, 96, 0.30)" }
      : { dotA: [168, 106, 22], dotB: accentRgb, glow: "rgba(168, 106, 22, 0.22)" };
  }
  if (state === "speaking") {
    return {
      dotA: accentRgb,
      dotB: accentLightRgb,
      glow: `rgba(${accentRgb[0]}, ${accentRgb[1]}, ${accentRgb[2]}, ${dark ? 0.34 : 0.22})`,
    };
  }
  if (state === "listening") {
    return {
      dotA: accentRgb,
      dotB: accentDeepRgb,
      glow: `rgba(${accentRgb[0]}, ${accentRgb[1]}, ${accentRgb[2]}, ${dark ? 0.26 : 0.16})`,
    };
  }
  return {
    dotA: mutedRgb,
    dotB: accentDeepRgb,
    glow: `rgba(${accentRgb[0]}, ${accentRgb[1]}, ${accentRgb[2]}, ${dark ? 0.14 : 0.10})`,
  };
}

export function VoiceOrb({ state, getAudioLevel, onClick, size = 148 }: VoiceOrbProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const stateRef = useRef<VoiceOrbState>(state);
  const getLevelRef = useRef(getAudioLevel);

  useEffect(() => {
    stateRef.current = state;
    getLevelRef.current = getAudioLevel;
  }, [state, getAudioLevel]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    canvas.width = size * dpr;
    canvas.height = size * dpr;
    ctx.scale(dpr, dpr);

    const points = buildFibonacciSphere(420);
    let rotY = 0;
    let rotX = 0.22;
    let smoothRms = 0;
    let rafId = 0;
    let last = performance.now();
    let orbColors = readOrbThemeColors();
    const onThemeChange = () => {
      orbColors = readOrbThemeColors();
    };
    window.addEventListener(THEME_CHANGE_EVENT, onThemeChange);

    const frame = (now: number) => {
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      const t = now * 0.001;
      const curState = stateRef.current;
      const palette = getPalette(curState, orbColors);
      const level = getLevelRef.current();
      const targetRms =
        curState === "speaking"
          ? Math.max(0.2, level.rms)
          : curState === "listening"
            ? Math.max(0.07, level.rms)
            : curState === "acting"
              ? 0.42
              : 0;
      smoothRms += (targetRms - smoothRms) * Math.min(1, dt * 12);

      const spinSpeed =
        curState === "acting" ? 2.0 : curState === "speaking" ? 0.9 : curState === "listening" ? 0.48 : 0.22;
      rotY += dt * spinSpeed;
      rotX = 0.24 + Math.sin(t * 0.5) * 0.14;

      const cx = size / 2;
      const cy = size / 2;
      const baseRadius = size * 0.34;
      ctx.clearRect(0, 0, size, size);

      const glowRadius = baseRadius * (1.35 + smoothRms * 0.35);
      const grad = ctx.createRadialGradient(cx, cy, baseRadius * 0.1, cx, cy, glowRadius);
      grad.addColorStop(0, palette.glow);
      grad.addColorStop(1, "rgba(0,0,0,0)");
      ctx.fillStyle = grad;
      ctx.beginPath();
      ctx.arc(cx, cy, glowRadius, 0, Math.PI * 2);
      ctx.fill();

      const cosY = Math.cos(rotY);
      const sinY = Math.sin(rotY);
      const cosX = Math.cos(rotX);
      const sinX = Math.sin(rotX);

      const projected: Array<{ sx: number; sy: number; z: number; mix: number; r: number }> = [];
      for (let i = 0; i < points.length; i++) {
        const p = points[i];
        const wave =
          curState === "acting"
            ? Math.sin(p.y * 8 + t * 7) * 0.1
            : curState === "speaking"
              ? (Math.sin(p.y * 6 - t * 8) * level.mid + Math.cos(p.x * 4 + t * 5) * level.low) * 0.14
              : curState === "listening"
                ? Math.sin(p.phase + t * 4.5) * (0.03 + smoothRms * 0.11)
                : Math.sin(p.y * 3 + t * 1.4) * 0.025;

        const rad = baseRadius * (1 + smoothRms * 0.13 + wave);
        const x1 = p.x * cosY - p.z * sinY;
        const z1 = p.x * sinY + p.z * cosY;
        const y2 = p.y * cosX - z1 * sinX;
        const z2 = p.y * sinX + z1 * cosX;

        const depth = 2.6 / (2.6 - z2 * 0.9);
        const sx = cx + x1 * rad * depth;
        const sy = cy + y2 * rad * depth;
        const dotR = Math.max(0.65, (1.1 + z2 * 0.72 + smoothRms * 0.65) * depth * 0.85);
        projected.push({ sx, sy, z: z2, mix: (p.y + 1) * 0.5, r: dotR });
      }

      projected.sort((a, b) => a.z - b.z);

      for (let i = 0; i < projected.length; i++) {
        const pt = projected[i];
        const alpha = Math.max(0.16, Math.min(0.95, 0.36 + (pt.z + 1) * 0.34));
        const cr = Math.round(palette.dotA[0] + (palette.dotB[0] - palette.dotA[0]) * pt.mix);
        const cg = Math.round(palette.dotA[1] + (palette.dotB[1] - palette.dotA[1]) * pt.mix);
        const cb = Math.round(palette.dotA[2] + (palette.dotB[2] - palette.dotA[2]) * pt.mix);
        ctx.fillStyle = `rgba(${cr},${cg},${cb},${alpha.toFixed(2)})`;
        ctx.beginPath();
        ctx.arc(pt.sx, pt.sy, pt.r, 0, Math.PI * 2);
        ctx.fill();
      }

      rafId = requestAnimationFrame(frame);
    };

    rafId = requestAnimationFrame(frame);
    return () => {
      cancelAnimationFrame(rafId);
      window.removeEventListener(THEME_CHANGE_EVENT, onThemeChange);
    };
  }, [size]);

  return (
    <button
      type="button"
      className="voice-orb-btn"
      onClick={onClick}
      style={{ width: size, height: size }}
      aria-label="Toggle Voice Copilot"
      title={state === "idle" ? "Click to start hands-free voice" : "Click to mute/unmute mic"}
    >
      <canvas ref={canvasRef} style={{ width: size, height: size, display: "block" }} />
    </button>
  );
}
