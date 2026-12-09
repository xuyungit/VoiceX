// The capture worker sends full-band RMS and calibrated band power in dBFS.
export interface MicrophoneLevel {
  level: number;
  bands: readonly number[];
  intervalMs: number;
}

const MIC_LEVEL_HOLD_MS = 150;
export const REST_HEIGHT_PX = 2.4;
export const MAX_HEIGHT_PX = 16;

/** Normalized single-channel speech activity (0..1) for the streaming bottom horizon. */
export function horizonActivity(heights: readonly number[]): number {
  if (!heights.length) return 0;
  let peak = 0;
  let sum = 0;
  const span = MAX_HEIGHT_PX - REST_HEIGHT_PX;
  for (const height of heights) {
    const normalized = unit((height - REST_HEIGHT_PX) / span);
    if (normalized > peak) peak = normalized;
    sum += normalized;
  }
  return unit((0.65 * peak + 0.35 * (sum / heights.length) - 0.03) / 0.97);
}
const SHAPE = [0.82, 0.96, 1, 0.94, 0.80];
const ZERO = SHAPE.map(() => 0);
const SNR_CURVE = [[1.5, 0], [6, 0.34], [12, 0.72], [18, 0.94], [26, 1]];
const BUCKET_SECONDS = 0.2;
const BUCKET_COUNT = 13;

function unit(value: number) {
  return Math.min(1, Math.max(0, value));
}

function follow(value: number, target: number, seconds: number, tau: number) {
  return value + (target - value) * -Math.expm1(-seconds / tau);
}

function activity(snr: number) {
  if (snr <= SNR_CURVE[0][0]) return 0;
  for (let i = 1; i < SNR_CURVE.length; i++) {
    const [high, b] = SNR_CURVE[i];
    if (snr <= high) {
      const [low, a] = SNR_CURVE[i - 1];
      const x = (snr - low) / (high - low);
      return a + (b - a) * x * x * (3 - 2 * x);
    }
  }
  return 1;
}

/** The five bars share a speech rhythm, with some motion from their own and adjacent bands. */
export class RecordingLevelMeter {
  private minima: number[][] = [];
  private bucket = -1;
  private age = 0;
  private floors: number[] = [];
  private envelope = ZERO.slice();
  private output = ZERO.slice();
  releaseAtMs = 0;
  signalUntilMs = 0;
  private lastInputMs: number | null = null;
  private lastUpdateMs = 0;

  private targets(frame: MicrophoneLevel, dt: number) {
    const db = 20 * Math.log10(frame.level);
    if (db <= -98) return ZERO;

    const bucket = Math.floor(this.age / BUCKET_SECONDS);
    const bands = frame.bands;
    if (bucket !== this.bucket) {
      this.bucket = bucket;
      this.minima.push([...bands]);
      if (this.minima.length > BUCKET_COUNT) this.minima.shift();
    }
    if (!this.floors.length) this.floors = [...bands];
    const low = this.minima[this.minima.length - 1];
    const snrs = bands.map((band, i) => {
      low[i] = Math.min(low[i], band);
      const sorted = this.minima.map(row => row[i]).sort((a, b) => a - b);
      const floor = sorted[Math.floor((sorted.length - 1) * 0.2)];
      const previous = this.floors[i];
      this.floors[i] = follow(previous, floor, dt, floor < previous ? 0.13 : 2.4);
      return Math.max(0, Math.min(40, band - this.floors[i]));
    });

    const start = unit((db + 73) / 48) * 0.68 * Math.exp(-this.age / 0.85);
    this.age += dt;
    const restraint = unit((6 - Math.max(snrs[1], snrs[2], snrs[3])) / 3);
    const levels = snrs.map(snr => activity(snr - 2.5 * restraint * unit((8 - snr) / 5)));
    const common = 0.10 * levels[0] + 0.24 * levels[1] + 0.33 * levels[2] + 0.25 * levels[3] + 0.08 * levels[4];
    // Below -60 dBFS an almost silent room can still have a large relative SNR.
    const inputWeight = Math.min(1, frame.level / 0.001);
    return levels.map((own, i) => {
      const neighbours = levels[Math.max(0, i - 1)] + levels[Math.min(4, i + 1)];
      const local = 0.72 * own + 0.14 * neighbours;
      const bed = (0.035 - 0.019 * restraint) * unit((db + 82) / 43) +
        (0.055 - 0.030 * restraint) * unit(snrs[i] / 3);
      const shared = Math.max(start, common) * SHAPE[i];
      return inputWeight * unit(bed + 0.91 * (0.6 * shared + 0.4 * Math.max(start * SHAPE[i], local)));
    });
  }

  private advance(targets: number[], seconds: number) {
    targets.forEach((target, i) => {
      const previous = this.envelope[i];
      const tau = target > previous ? 0.018 : 0.220 * (1 + 0.92 * previous);
      this.envelope[i] = follow(previous, target, seconds, tau);
      this.output[i] = follow(this.output[i], this.envelope[i], seconds, 0.090);
    });
  }

  /** Missing events release after a short hold and never train the noise floor. */
  sample(frame: MicrophoneLevel | null, nowMs: number): number[] {
    const gap = this.lastInputMs !== null && nowMs > this.releaseAtMs;
    if (gap) {
      this.advance(ZERO, (nowMs - Math.max(this.releaseAtMs, this.lastUpdateMs)) / 1000);
    }
    if (frame) {
      const elapsed = this.lastInputMs === null || gap ? frame.intervalMs : nowMs - this.lastInputMs;
      const dt = Math.max(0, Math.min(0.5, elapsed / 1000));
      this.advance(this.targets(frame, dt), dt);
      this.lastInputMs = nowMs;
      // Remote Desktop can deliver 500 ms of input in one callback.
      this.releaseAtMs = nowMs + Math.max(MIC_LEVEL_HOLD_MS, frame.intervalMs + 50);
      if (frame.level > 0) this.signalUntilMs = this.releaseAtMs;
    }
    this.lastUpdateMs = nowMs;
    return this.output.map(value => REST_HEIGHT_PX + (MAX_HEIGHT_PX - REST_HEIGHT_PX) * value);
  }
}
