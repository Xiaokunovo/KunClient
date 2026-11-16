// 生成 resources/chime.wav：刷机成功提示音（"叮咚"双音铃声，22050 Hz / 16-bit / mono）。
// 为什么 Node：仓库里没有 Python 依赖，Node 随构建工具链一致可用。
// 用法：node tools/gen-chime-wav.js
const fs = require("fs");
const path = require("path");

const RATE = 22050;
const DURATION = 1.1; // 秒
const N = Math.floor(RATE * DURATION);

// 两个正弦分音（基频 + 八度泛音），指数衰减包络；第二音晚 0.18s 进入。
// 频率：A5 (880) → E6 (1318.5)，小三度上行，干净不刺耳。
const NOTES = [
  { freq: 880.0, start: 0.0, amp: 0.55 },
  { freq: 1318.5, start: 0.18, amp: 0.5 },
];

function sample(t) {
  let s = 0;
  for (const n of NOTES) {
    const local = t - n.start;
    if (local < 0) continue;
    const env = Math.exp(-3.2 * local);
    s += n.amp * env * (
      Math.sin(2 * Math.PI * n.freq * local) * 0.82 +
      Math.sin(2 * Math.PI * n.freq * 2 * local) * 0.12 +
      Math.sin(2 * Math.PI * n.freq * 3 * local) * 0.06
    );
  }
  return Math.max(-1, Math.min(1, s));
}

// 淡入 8ms，避免硬开头爆音；末尾自然衰减到零。
const PCM = Buffer.alloc(N * 2);
for (let i = 0; i < N; i++) {
  const t = i / RATE;
  const fadeIn = Math.min(1, t / 0.008);
  const v = Math.round(sample(t) * fadeIn * 32767 * 0.8);
  PCM.writeInt16LE(v, i * 2);
}

// RIFF/WAVE 头
const header = Buffer.alloc(44);
header.write("RIFF", 0);
header.writeUInt32LE(36 + PCM.length, 4);
header.write("WAVE", 8);
header.write("fmt ", 12);
header.writeUInt32LE(16, 16); // fmt chunk size
header.writeUInt16LE(1, 20);  // PCM
header.writeUInt16LE(1, 22);  // mono
header.writeUInt32LE(RATE, 24);
header.writeUInt32LE(RATE * 2, 28); // byte rate
header.writeUInt16LE(2, 32);        // block align
header.writeUInt16LE(16, 34);       // bits per sample
header.write("data", 36);
header.writeUInt32LE(PCM.length, 40);

const outDir = path.join(__dirname, "..", "src", "cpp", "resources", "sounds");
fs.mkdirSync(outDir, { recursive: true });
const out = path.join(outDir, "chime.wav");
fs.writeFileSync(out, Buffer.concat([header, PCM]));
console.log("wrote", out, (44 + PCM.length), "bytes");
