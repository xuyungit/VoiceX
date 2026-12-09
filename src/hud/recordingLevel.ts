// The capture worker sends full-band RMS and calibrated 5-band power in dBFS.
export interface MicrophoneLevel {
  level: number;
  bands: readonly number[];
  intervalMs: number;
}

const MIC_LEVEL_HOLD_MS = 150;
const ACTIVITY_FLOOR = 0.03;
const SNR_CURVE = [[1.5, 0], [6, 0.34], [12, 0.72], [18, 0.94], [26, 1]];
const BUCKET_SECONDS = 0.2;
const BUCKET_COUNT = 13;

function unit(value: number) {
  return Math.min(1, Math.max(0, value));
}

function follow(value: number, target: number, seconds: number, tau: number) {
  return value + (target - value) * -Math.expm1(-seconds / tau);
}

function snrActivity(snr: number) {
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

/**
 * Estimates per-band room noise floors so steady hum and quiet rooms stay calm,
 * then outputs a single smoothed speech activity in `0..1` for the halo and
 * bottom acoustic horizon meters.
 */
export class RecordingLevelMeter {
  private minima: number[][] = [];
  private bucket = -1;
  private age = 0;
  private floors: number[] = [];
  private envelope = 0;
  private output = 0;
  releaseAtMs = 0;
  signalUntilMs = 0;
  private lastInputMs: number | null = null;
  private lastUpdateMs = 0;

  private target(frame: MicrophoneLevel, dt: number): number {
    const db = 20 * Math.log10(frame.level);
    if (db <= -98) return 0;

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
    const levels = snrs.map(snr => snrActivity(snr - 2.5 * restraint * unit((8 - snr) / 5)));
    const common = 0.10 * levels[0] + 0.24 * levels[1] + 0.33 * levels[2] + 0.25 * levels[3] + 0.08 * levels[4];
    const peakLevel = Math.max(...levels);
    const peakSnr = Math.max(...snrs);
    // Below -60 dBFS an almost silent room can still have a large relative SNR.
    const inputWeight = Math.min(1, frame.level / 0.001);
    const bed = (0.035 - 0.019 * restraint) * unit((db + 82) / 43) +
      (0.055 - 0.030 * restraint) * unit(peakSnr / 3);
    const speech = 0.65 * Math.max(start, peakLevel) + 0.35 * Math.max(start, common);
    return inputWeight * unit(bed + 0.91 * speech);
  }

  private advance(target: number, seconds: number) {
    const tau = target > this.envelope ? 0.018 : 0.220 * (1 + 0.92 * this.envelope);
    this.envelope = follow(this.envelope, target, seconds, tau);
    this.output = follow(this.output, this.envelope, seconds, 0.090);
  }

  /** Missing events release after a short hold and never train the noise floor. */
  sample(frame: MicrophoneLevel | null, nowMs: number): number {
    const gap = this.lastInputMs !== null && nowMs > this.releaseAtMs;
    if (gap) {
      this.advance(0, (nowMs - Math.max(this.releaseAtMs, this.lastUpdateMs)) / 1000);
    }
    if (frame) {
      const elapsed = this.lastInputMs === null || gap ? frame.intervalMs : nowMs - this.lastInputMs;
      const dt = Math.max(0, Math.min(0.5, elapsed / 1000));
      this.advance(this.target(frame, dt), dt);
      this.lastInputMs = nowMs;
      // Remote Desktop can deliver 500 ms of input in one callback.
      this.releaseAtMs = nowMs + Math.max(MIC_LEVEL_HOLD_MS, frame.intervalMs + 50);
      if (frame.level > 0) this.signalUntilMs = this.releaseAtMs;
    }
    this.lastUpdateMs = nowMs;
    return unit((this.output - ACTIVITY_FLOOR) / (1 - ACTIVITY_FLOOR));
  }
}
