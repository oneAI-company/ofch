import { createLocalVadDetector, type VadDetector, type VadEngineKind } from "./sileroVad";

export interface AudioLevel {
  rms: number;
  low: number;
  mid: number;
  high: number;
}

export interface VadStats {
  engine: VadEngineKind;
  gateOpen: boolean;
  speechProb: number;
  gatedMs: number;
  streamedMs: number;
  savedAudioTokens: number;
}

const FRAME_SAMPLES = 512; // 32ms @ 16kHz — native Silero VAD v6 frame size
const FRAME_MS = 32;
const PRE_ROLL_FRAMES = 10; // 320ms rolling pre-roll so first syllable is never clipped
const START_PROB = 0.52; // 2 consecutive frames (64ms) rejects sharp mechanical keystrokes
const STRONG_START_PROB = 0.78; // unmistakable loud vocal onset opens immediately
const KEEP_PROB = 0.35; // hysteresis keeps natural intra-sentence pauses open
const HANGOVER_FRAMES = 36; // ~1.15s trailing silence so Gemini VAD cleanly ends turn

const WORKLET_SOURCE = `
class Pcm16DownsamplerProcessor extends AudioWorkletProcessor {
  constructor() {
    super();
    this.targetRate = 16000;
    this.buffer = [];
    this.chunkSize = ${FRAME_SAMPLES};
    this.phase = 0;
  }

  process(inputs) {
    const input = inputs[0];
    if (!input || !input[0] || input[0].length === 0) return true;
    const channel = input[0];
    const ratio = sampleRate / this.targetRate;

    let idx = this.phase;
    while (idx < channel.length) {
      const i0 = Math.floor(idx);
      const frac = idx - i0;
      const s0 = channel[i0];
      const s1 = i0 + 1 < channel.length ? channel[i0 + 1] : s0;
      const sample = s0 + (s1 - s0) * frac;
      const clamped = Math.max(-1, Math.min(1, sample));
      this.buffer.push(clamped < 0 ? clamped * 0x8000 : clamped * 0x7fff);
      idx += ratio;
    }
    this.phase = idx - channel.length;

    while (this.buffer.length >= this.chunkSize) {
      const slice = this.buffer.splice(0, this.chunkSize);
      const int16 = new Int16Array(slice.length);
      for (let i = 0; i < slice.length; i++) int16[i] = slice[i];
      this.port.postMessage(int16.buffer, [int16.buffer]);
    }
    return true;
  }
}
registerProcessor('oneai-pcm16-downsampler', Pcm16DownsamplerProcessor);
`;

function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    binary += String.fromCharCode(...bytes.subarray(i, i + step));
  }
  return btoa(binary);
}

function base64ToInt16(base64: string): Int16Array {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return new Int16Array(bytes.buffer, bytes.byteOffset, Math.floor(bytes.byteLength / 2));
}

function readAnalyserLevel(analyser: AnalyserNode | null, freqBuf: Uint8Array<ArrayBuffer> | null): AudioLevel {
  if (!analyser || !freqBuf) return { rms: 0, low: 0, mid: 0, high: 0 };
  analyser.getByteFrequencyData(freqBuf);
  const len = freqBuf.length;
  let sumSq = 0;
  let low = 0;
  let mid = 0;
  let high = 0;
  const lowEnd = Math.max(1, Math.floor(len * 0.2));
  const midEnd = Math.max(lowEnd + 1, Math.floor(len * 0.6));
  for (let i = 0; i < len; i++) {
    const v = freqBuf[i] / 255;
    sumSq += v * v;
    if (i < lowEnd) low += v;
    else if (i < midEnd) mid += v;
    else high += v;
  }
  return {
    rms: Math.min(1, Math.sqrt(sumSq / len) * 1.75),
    low: low / lowEnd,
    mid: mid / (midEnd - lowEnd),
    high: high / Math.max(1, len - midEnd),
  };
}

export interface MicStartOptions {
  vadEnabled?: boolean;
  onVadStats?: (stats: VadStats) => void;
}

export class MicCapture {
  private ctx: AudioContext | null = null;
  private stream: MediaStream | null = null;
  private source: MediaStreamAudioSourceNode | null = null;
  private worklet: AudioWorkletNode | null = null;
  private analyser: AnalyserNode | null = null;
  private freqBuf: Uint8Array<ArrayBuffer> | null = null;
  private workletUrl: string | null = null;
  private muted = false;
  private vadEnabled = true;
  private detector: VadDetector | null = null;
  private loadingDetector = false;
  private onChunkCb: ((base64Pcm16: string) => void) | null = null;
  private onVadStatsCb: ((stats: VadStats) => void) | null = null;
  private frameQueue: ArrayBuffer[] = [];
  private draining = false;
  private preRoll: ArrayBuffer[] = [];
  private gateOpen = false;
  private speechStreak = 0;
  private silenceFrames = 0;
  private lastProb = 0;
  private gatedMs = 0;
  private streamedMs = 0;
  private lastStatsEmitMs = 0;
  private generation = 0;

  async start(
    deviceId: string | undefined,
    onChunkBase64: (base64Pcm16: string) => void,
    options?: MicStartOptions,
  ): Promise<void> {
    this.stop();
    const gen = ++this.generation;
    this.onChunkCb = onChunkBase64;
    this.onVadStatsCb = options?.onVadStats ?? null;
    this.vadEnabled = options?.vadEnabled ?? true;
    this.gatedMs = 0;
    this.streamedMs = 0;
    this.lastProb = 0;
    this.gateOpen = !this.vadEnabled;
    this.speechStreak = 0;
    this.silenceFrames = 0;
    this.preRoll = [];
    this.frameQueue = [];

    if (this.vadEnabled) {
      this.ensureDetectorLoaded(gen);
    } else {
      this.emitVadStats(true);
    }

    const audioConstraints: MediaTrackConstraints = {
      channelCount: 1,
      echoCancellation: true,
      noiseSuppression: true,
      autoGainControl: true,
      ...(deviceId ? { deviceId: { exact: deviceId } } : {}),
    };
    const stream = await navigator.mediaDevices.getUserMedia({ audio: audioConstraints });
    if (gen !== this.generation) {
      // stop() ran while the microphone was opening and could not see this stream yet
      stream.getTracks().forEach((t) => t.stop());
      return;
    }
    this.stream = stream;
    this.stream.getAudioTracks().forEach((t) => {
      t.enabled = !this.muted;
    });
    const ctx = new AudioContext();
    this.ctx = ctx;
    if (ctx.state === "suspended") await ctx.resume();
    if (gen !== this.generation) return;

    const blob = new Blob([WORKLET_SOURCE], { type: "application/javascript" });
    this.workletUrl = URL.createObjectURL(blob);
    await ctx.audioWorklet.addModule(this.workletUrl);
    if (gen !== this.generation) return;

    this.source = ctx.createMediaStreamSource(stream);
    this.analyser = ctx.createAnalyser();
    this.analyser.fftSize = 128;
    this.analyser.smoothingTimeConstant = 0.72;
    this.freqBuf = new Uint8Array(new ArrayBuffer(this.analyser.frequencyBinCount));

    this.worklet = new AudioWorkletNode(ctx, "oneai-pcm16-downsampler");
    this.worklet.port.onmessage = (ev: MessageEvent<ArrayBuffer>) => {
      if (this.muted) return;
      if (this.frameQueue.length >= 16) {
        this.frameQueue.shift();
      }
      this.frameQueue.push(ev.data);
      if (!this.draining) {
        void this.drainFrames(gen);
      }
    };

    const silentGain = ctx.createGain();
    silentGain.gain.value = 0;

    this.source.connect(this.analyser);
    this.analyser.connect(this.worklet);
    this.worklet.connect(silentGain);
    silentGain.connect(ctx.destination);
  }

  private ensureDetectorLoaded(gen: number) {
    if (this.detector || this.loadingDetector) return;
    this.loadingDetector = true;
    void createLocalVadDetector()
      .then((det) => {
        if (gen !== this.generation) {
          void det.dispose();
          return;
        }
        this.detector = det;
        this.emitVadStats(true);
      })
      .finally(() => {
        this.loadingDetector = false;
      });
  }

  private async drainFrames(gen: number) {
    this.draining = true;
    try {
      while (this.frameQueue.length > 0) {
        if (gen !== this.generation) break;
        const buf = this.frameQueue.shift()!;
        if (this.muted || !this.onChunkCb) continue;

        if (!this.vadEnabled) {
          this.gateOpen = true;
          this.streamedMs += FRAME_MS;
          this.onChunkCb(arrayBufferToBase64(buf));
          this.emitVadStats(false);
          continue;
        }

        const det = this.detector;
        if (!det) {
          // While Silero WASM finishes loading (~150ms on cold start), buffer pre-roll
          // instead of leaking silence frames to Vertex.
          this.preRoll.push(buf);
          if (this.preRoll.length > PRE_ROLL_FRAMES) this.preRoll.shift();
          this.gatedMs += FRAME_MS;
          this.emitVadStats(false);
          continue;
        }

        const int16 = new Int16Array(buf);
        const f32 = new Float32Array(int16.length);
        for (let i = 0; i < int16.length; i++) f32[i] = int16[i] / 32768;

        const prob = await det.score(f32);
        if (gen !== this.generation || this.muted || !this.onChunkCb) continue;
        this.lastProb = prob;

        const prevOpen = this.gateOpen;
        if (!this.gateOpen) {
          this.preRoll.push(buf);
          if (this.preRoll.length > PRE_ROLL_FRAMES) this.preRoll.shift();

          if (prob >= START_PROB) {
            this.speechStreak += 1;
          } else {
            this.speechStreak = 0;
          }

          if (this.speechStreak >= 2 || prob >= STRONG_START_PROB) {
            this.gateOpen = true;
            this.silenceFrames = 0;
            this.speechStreak = 0;
            // Flush rolling pre-roll so the opening syllable is completely unclipped
            const flushed = this.preRoll.length;
            const rewindMs = Math.max(0, flushed - 1) * FRAME_MS;
            this.gatedMs = Math.max(0, this.gatedMs - rewindMs);
            for (const preBuf of this.preRoll) {
              this.streamedMs += FRAME_MS;
              this.onChunkCb(arrayBufferToBase64(preBuf));
            }
            this.preRoll = [];
          } else {
            this.gatedMs += FRAME_MS;
          }
        } else {
          this.streamedMs += FRAME_MS;
          this.onChunkCb(arrayBufferToBase64(buf));
          if (prob >= KEEP_PROB) {
            this.silenceFrames = 0;
          } else {
            this.silenceFrames += 1;
            if (this.silenceFrames >= HANGOVER_FRAMES) {
              this.gateOpen = false;
              this.silenceFrames = 0;
              this.speechStreak = 0;
              this.preRoll = [];
            }
          }
        }

        this.emitVadStats(this.gateOpen !== prevOpen);
      }
    } finally {
      this.draining = false;
    }
  }

  private emitVadStats(force: boolean) {
    if (!this.onVadStatsCb) return;
    const now = performance.now();
    if (!force && now - this.lastStatsEmitMs < 180) return;
    this.lastStatsEmitMs = now;
    const engine: VadEngineKind = !this.vadEnabled ? "off" : this.detector ? this.detector.kind : "silero-v6";
    this.onVadStatsCb({
      engine,
      gateOpen: !this.muted && this.gateOpen,
      speechProb: this.muted ? 0 : this.lastProb,
      gatedMs: this.gatedMs,
      streamedMs: this.streamedMs,
      savedAudioTokens: Math.round((this.gatedMs / 1000) * 25),
    });
  }

  setVadEnabled(enabled: boolean) {
    this.vadEnabled = enabled;
    this.preRoll = [];
    this.speechStreak = 0;
    this.silenceFrames = 0;
    this.gateOpen = !enabled;
    if (enabled) {
      this.ensureDetectorLoaded(this.generation);
      this.detector?.reset();
    }
    this.emitVadStats(true);
  }

  setMuted(muted: boolean) {
    this.muted = muted;
    this.stream?.getAudioTracks().forEach((t) => {
      t.enabled = !muted;
    });
    if (muted) {
      this.gateOpen = false;
      this.speechStreak = 0;
      this.silenceFrames = 0;
      this.preRoll = [];
      this.frameQueue = [];
      this.detector?.reset();
    } else if (!this.vadEnabled) {
      this.gateOpen = true;
    }
    this.emitVadStats(true);
  }

  getLevel(): AudioLevel {
    if (this.muted) return { rms: 0, low: 0, mid: 0, high: 0 };
    return readAnalyserLevel(this.analyser, this.freqBuf);
  }

  stop() {
    this.generation += 1;
    this.frameQueue = [];
    this.preRoll = [];
    this.gateOpen = false;
    this.speechStreak = 0;
    this.silenceFrames = 0;
    this.onChunkCb = null;
    if (this.detector) {
      const d = this.detector;
      this.detector = null;
      void d.dispose();
    }
    if (this.worklet) {
      this.worklet.port.onmessage = null;
      this.worklet.disconnect();
      this.worklet = null;
    }
    this.source?.disconnect();
    this.source = null;
    this.analyser?.disconnect();
    this.analyser = null;
    this.stream?.getTracks().forEach((t) => t.stop());
    this.stream = null;
    this.ctx?.close().catch(() => {});
    this.ctx = null;
    if (this.workletUrl) {
      URL.revokeObjectURL(this.workletUrl);
      this.workletUrl = null;
    }
    this.freqBuf = null;
  }
}

export class AudioPlayer {
  private ctx: AudioContext | null = null;
  private analyser: AnalyserNode | null = null;
  private freqBuf: Uint8Array<ArrayBuffer> | null = null;
  private gain: GainNode | null = null;
  private activeSources = new Set<AudioBufferSourceNode>();
  private nextStartTime = 0;
  private onSpeakingChange?: (speaking: boolean) => void;

  constructor(onSpeakingChange?: (speaking: boolean) => void) {
    this.onSpeakingChange = onSpeakingChange;
  }

  private ensureContext(): AudioContext {
    if (!this.ctx) {
      this.ctx = new AudioContext({ sampleRate: 24000 });
      this.analyser = this.ctx.createAnalyser();
      this.analyser.fftSize = 128;
      this.analyser.smoothingTimeConstant = 0.7;
      this.freqBuf = new Uint8Array(new ArrayBuffer(this.analyser.frequencyBinCount));
      this.gain = this.ctx.createGain();
      this.gain.gain.value = 1;
      this.gain.connect(this.analyser);
      this.analyser.connect(this.ctx.destination);
    }
    if (this.ctx.state === "suspended") this.ctx.resume().catch(() => {});
    return this.ctx;
  }

  unlock() {
    this.ensureContext();
  }

  enqueuePcm24k(base64: string) {
    const ctx = this.ensureContext();
    const pcm16 = base64ToInt16(base64);
    if (pcm16.length === 0) return;

    const float32 = new Float32Array(pcm16.length);
    for (let i = 0; i < pcm16.length; i++) float32[i] = pcm16[i] / 0x8000;

    const buffer = ctx.createBuffer(1, float32.length, 24000);
    buffer.copyToChannel(float32, 0);

    const src = ctx.createBufferSource();
    src.buffer = buffer;
    src.connect(this.gain!);

    const now = ctx.currentTime;
    const startAt = Math.max(now + 0.015, this.nextStartTime);
    this.nextStartTime = startAt + buffer.duration;

    const wasSilent = this.activeSources.size === 0;
    this.activeSources.add(src);
    if (wasSilent) this.onSpeakingChange?.(true);

    src.onended = () => {
      this.activeSources.delete(src);
      if (this.activeSources.size === 0) this.onSpeakingChange?.(false);
    };

    src.start(startAt);
  }

  interrupt() {
    for (const src of this.activeSources) {
      try {
        src.stop();
      } catch {
        /* ignore */
      }
    }
    this.activeSources.clear();
    if (this.ctx) this.nextStartTime = this.ctx.currentTime;
    this.onSpeakingChange?.(false);
  }

  isSpeaking(): boolean {
    return this.activeSources.size > 0;
  }

  getLevel(): AudioLevel {
    if (this.activeSources.size === 0) return { rms: 0, low: 0, mid: 0, high: 0 };
    return readAnalyserLevel(this.analyser, this.freqBuf);
  }

  dispose() {
    this.interrupt();
    this.ctx?.close().catch(() => {});
    this.ctx = null;
    this.analyser = null;
    this.gain = null;
    this.freqBuf = null;
  }
}
