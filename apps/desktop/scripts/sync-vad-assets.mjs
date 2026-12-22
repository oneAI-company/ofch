import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const outDir = path.join(root, "public", "vad");
fs.mkdirSync(outDir, { recursive: true });

const files = [
  {
    src: path.join(root, "node_modules/@ricky0123/vad-web/dist/silero_vad_v6.onnx"),
    dst: path.join(outDir, "silero_vad_v6.onnx"),
  },
  {
    src: path.join(root, "node_modules/onnxruntime-web/dist/ort-wasm-simd-threaded.mjs"),
    dst: path.join(outDir, "ort-wasm-simd-threaded.mjs"),
  },
  {
    src: path.join(root, "node_modules/onnxruntime-web/dist/ort-wasm-simd-threaded.wasm"),
    dst: path.join(outDir, "ort-wasm-simd-threaded.wasm"),
  },
];

for (const { src, dst } of files) {
  if (!fs.existsSync(src)) {
    throw new Error(`Missing VAD asset source: ${src}. Run pnpm install first.`);
  }
  const srcStat = fs.statSync(src);
  const needsCopy = !fs.existsSync(dst) || fs.statSync(dst).size !== srcStat.size;
  if (needsCopy) {
    fs.copyFileSync(src, dst);
  }
}
