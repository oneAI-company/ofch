/**
 * On-device Silero VAD v6 neural voice activity detector running via ONNX Runtime WASM
 * (zero cloud cost, <1ms per 32ms frame on Apple Silicon, offline bundled assets in /vad/).
 *
 * Includes a lightweight adaptive-noise-floor energy fallback if WebAssembly/ONNX
 * cannot initialize in a restricted environment.
 */

export type VadEngineKind = "silero-v6" | "energy-fallback" | "off";

export interface VadDetector {
  readonly kind: VadEngineKind;
  score(frame512: Float32Array): Promise<number>;
  reset(): void;
  dispose(): Promise<void>;
}

const CONTEXT_SAMPLES = 64;
const STATE_LEN = 2 * 128;

class SileroV6Detector implements VadDetector {
  readonly kind: VadEngineKind = "silero-v6";
  private ort: typeof import("onnxruntime-web/wasm");
  private session: import("onnxruntime-web/wasm").InferenceSession;
  private sr: import("onnxruntime-web/wasm").Tensor;
  private state: import("onnxruntime-web/wasm").Tensor;
  private context = new Float32Array(CONTEXT_SAMPLES);
  private disposed = false;

  constructor(
    ort: typeof import("onnxruntime-web/wasm"),
    session: import("onnxruntime-web/wasm").InferenceSession,
  ) {
    this.ort = ort;
    this.session = session;
    this.sr = new ort.Tensor("int64", BigInt64Array.from([16000n]));
    this.state = new ort.Tensor("float32", new Float32Array(STATE_LEN), [2, 1, 128]);
  }

  async score(frame512: Float32Array): Promise<number> {
    if (this.disposed) return 0;
    const withContext = new Float32Array(CONTEXT_SAMPLES + frame512.length);
    withContext.set(this.context, 0);
    withContext.set(frame512, CONTEXT_SAMPLES);
    this.context.set(frame512.subarray(frame512.length - CONTEXT_SAMPLES));

    const inputTensor = new this.ort.Tensor("float32", withContext, [1, withContext.length]);
    const prevState = this.state;
    try {
      const out = await this.session.run({
        input: inputTensor,
        state: prevState,
        sr: this.sr,
      });
      const nextState = out.stateN;
      const probTensor = out.output;
      const prob = probTensor?.data && typeof probTensor.data[0] === "number" ? probTensor.data[0] : 0;
      if (nextState) {
        this.state = nextState;
        if (prevState !== nextState) {
          prevState.dispose();
        }
      }
      probTensor?.dispose();
      return Math.max(0, Math.min(1, prob));
    } finally {
      inputTensor.dispose();
    }
  }

  reset() {
    if (this.disposed) return;
    const prev = this.state;
    this.state = new this.ort.Tensor("float32", new Float32Array(STATE_LEN), [2, 1, 128]);
    prev.dispose();
    this.context.fill(0);
  }

  async dispose() {
    if (this.disposed) return;
    this.disposed = true;
    try {
      this.state.dispose();
    } catch {
      /* ignore */
    }
    try {
      this.sr.dispose();
    } catch {
      /* ignore */
    }
    try {
      await this.session.release();
    } catch {
      /* ignore */
    }
  }
}

/**
 * Fallback zero-dependency adaptive noise-floor energy detector
 * (used only if ONNX/WASM is unavailable).
 */
class EnergyFallbackDetector implements VadDetector {
  readonly kind: VadEngineKind = "energy-fallback";
  private noiseFloor = 0.008;

  async score(frame512: Float32Array): Promise<number> {
    let sumSq = 0;
    let zcr = 0;
    let prev = frame512[0] || 0;
    for (let i = 0; i < frame512.length; i++) {
      const v = frame512[i];
      sumSq += v * v;
      if ((v >= 0 && prev < 0) || (v < 0 && prev >= 0)) zcr += 1;
      prev = v;
    }
    const rms = Math.sqrt(sumSq / Math.max(1, frame512.length));
    const zcrRatio = zcr / Math.max(1, frame512.length);
    // Reject ultra-high-frequency click bursts (keystrokes have high ZCR and short spikes)
    const voiceBandOk = zcrRatio > 0.015 && zcrRatio < 0.32;

    if (rms < this.noiseFloor * 1.8) {
      this.noiseFloor = this.noiseFloor * 0.96 + Math.max(0.004, rms) * 0.04;
    }
    const snr = rms / Math.max(0.005, this.noiseFloor);
    if (!voiceBandOk || rms < 0.012) return Math.min(0.25, snr * 0.08);
    // Smooth logistic mapping around SNR ~ 3.0
    const p = 1 / (1 + Math.exp(-(snr - 2.8) * 1.4));
    return Math.max(0, Math.min(1, p));
  }

  reset() {
    this.noiseFloor = 0.008;
  }

  async dispose() {
    /* noop */
  }
}

export async function createLocalVadDetector(): Promise<VadDetector> {
  try {
    const ort = await import("onnxruntime-web/wasm");
    ort.env.wasm.numThreads = 1;
    ort.env.wasm.proxy = false;
    ort.env.wasm.wasmPaths = "/vad/";

    const [wasmRes, modelRes] = await Promise.all([
      fetch("/vad/ort-wasm-simd-threaded.wasm"),
      fetch("/vad/silero_vad_v6.onnx"),
    ]);
    if (!wasmRes.ok) {
      throw new Error(`Failed loading /vad/ort-wasm-simd-threaded.wasm (HTTP ${wasmRes.status})`);
    }
    if (!modelRes.ok) {
      throw new Error(`Failed loading /vad/silero_vad_v6.onnx (HTTP ${modelRes.status})`);
    }
    const [wasmBuf, modelBuf] = await Promise.all([wasmRes.arrayBuffer(), modelRes.arrayBuffer()]);
    ort.env.wasm.wasmBinary = new Uint8Array(wasmBuf);

    const session = await ort.InferenceSession.create(modelBuf, {
      executionProviders: ["wasm"],
    });
    return new SileroV6Detector(ort, session);
  } catch (err) {
    console.warn("[oneai-vad] Silero v6 WASM unavailable, falling back to energy VAD:", err);
    return new EnergyFallbackDetector();
  }
}
