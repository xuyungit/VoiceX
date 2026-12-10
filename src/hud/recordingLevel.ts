// The capture worker sends full-band RMS and calibrated 5-band power in dBFS.
export interface MicrophoneLevel {
  level: number;
  bands: readonly number[];
  intervalMs: number;
}

const MIC_LEVEL_HOLD_MS = 150;
const ACTIVITY_FLOOR = 0.03;
// Preserve quiet-speech sensitivity below 12 dB while leaving upper headroom so
// close-talk and hardware-gated mics do not pin at 100% on normal speech.
const SNR_CURVE = [[1.5, 0], [6, 0.34], [12, 0.72], [18, 0.83], [26, 0.91], [40, 1]];
const BUCKET_SECONDS = 0.2;
const FLOOR_WINDOW_SECONDS = 4.0;
const FLOOR_PERCENTILE = 0.25;
const BAND_SMOOTH_TAU = 0.08;
const FLOOR_DOWN_TAU = 0.16;
const FLOOR_UP_TAU_QUIET = 1.8;
const FLOOR_UP_TAU_SPEECH = 6.0;
const SPEECH_HOLD_ENVELOPE = 0.35;
// Minimum p90-p25 modulation spread (dB) across voice bands 1..3 required to
// keep slow upward floor tracking; steady broadband noise falls below this once
// it fills the 4 s window and settles at FLOOR_UP_TAU_QUIET instead.
const SPEECH_MODULATION_DB = 5.0;
// Sentinel floor fed on digitally gated silence (`<= -98 dBFS`) so hardware
// noise-gated mics (e.g. Intel SST on Windows) still learn a quiet baseline.
const SILENT_FLOOR_DB = -85;
const SILENT_BANDS = [
  SILENT_FLOOR_DB,
  SILENT_FLOOR_DB,
  SILENT_FLOOR_DB,
  SILENT_FLOOR_DB,
  SILENT_FLOOR_DB,
];

interface FloorBucket {
  age: number;
  sum: number[];
  count: number;
  avg: number[];
}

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
  private smoothBands: number[] = [];
  private buckets: FloorBucket[] = [];
  private bucket = -1;
  private age = 0;
  private floors: number[] = [];
  private envelope = 0;
  private output = 0;
  releaseAtMs = 0;
  signalUntilMs = 0;
  private lastInputMs: number | null = null;
  private lastUpdateMs = 0;

  private smoothInput(bands: readonly number[], dt: number): number[] {
    if (!this.smoothBands.length) {
      this.smoothBands = [...bands];
    } else {
      for (let i = 0; i < bands.length; i++) {
        this.smoothBands[i] = follow(this.smoothBands[i], bands[i], dt, BAND_SMOOTH_TAU);
      }
    }
    return this.smoothBands;
  }

  private updateFloors(bands: readonly number[], dt: number): number[] {
    const bucket = Math.floor(this.age / BUCKET_SECONDS);
    if (bucket !== this.bucket) {
      this.bucket = bucket;
      this.buckets.push({
        age: this.age,
        sum: [...bands],
        count: 1,
        avg: [...bands],
      });
    } else {
      const current = this.buckets[this.buckets.length - 1];
      current.count += 1;
      for (let i = 0; i < bands.length; i++) {
        current.sum[i] += bands[i];
        current.avg[i] = current.sum[i] / current.count;
      }
    }
    // Evict by elapsed time rather than bucket count so sparse RDP callbacks
    // (e.g. 500 ms) keep the same 4.0 s window as 20 ms local callbacks.
    while (
      this.buckets.length > 1 &&
      this.age - this.buckets[0].age >= FLOOR_WINDOW_SECONDS
    ) {
      this.buckets.shift();
    }
    if (!this.floors.length) this.floors = [...bands];
    const sortedPerBand = bands.map((_, i) =>
      this.buckets.map(row => row.avg[i]).sort((a, b) => a - b),
    );
    const lastIdx = this.buckets.length - 1;
    const p25Idx = Math.floor(lastIdx * FLOOR_PERCENTILE);
    const p90Idx = Math.floor(lastIdx * 0.9);
    const voiceSpread = Math.max(
      sortedPerBand[1][p90Idx] - sortedPerBand[1][p25Idx],
      sortedPerBand[2][p90Idx] - sortedPerBand[2][p25Idx],
      sortedPerBand[3][p90Idx] - sortedPerBand[3][p25Idx],
    );
    const upTau =
      this.envelope > SPEECH_HOLD_ENVELOPE && voiceSpread > SPEECH_MODULATION_DB
        ? FLOOR_UP_TAU_SPEECH
        : FLOOR_UP_TAU_QUIET;
    return bands.map((band, i) => {
      const floor = sortedPerBand[i][p25Idx];
      const previous = this.floors[i];
      this.floors[i] = follow(
        previous,
        floor,
        dt,
        floor < previous ? FLOOR_DOWN_TAU : upTau,
      );
      return Math.max(0, Math.min(40, band - this.floors[i]));
    });
  }

  private target(frame: MicrophoneLevel, dt: number): number {
    const db = frame.level > 0 ? 20 * Math.log10(frame.level) : -Infinity;
    if (db <= -98) {
      this.updateFloors(this.smoothInput(SILENT_BANDS, dt), dt);
      this.age += dt;
      return 0;
    }

    const snrs = this.updateFloors(this.smoothInput(frame.bands, dt), dt);
    const start = unit((db + 73) / 48) * 0.68 * Math.exp(-this.age / 0.85);
    this.age += dt;
    const restraint = unit((6 - Math.max(snrs[1], snrs[2], snrs[3])) / 3);
    const levels = snrs.map(snr => snrActivity(snr - 2.5 * restraint * unit((8 - snr) / 5)));
    const common = 0.10 * levels[0] + 0.24 * levels[1] + 0.33 * levels[2] + 0.25 * levels[3] + 0.08 * levels[4];
    // Dampen the 70-200 Hz band in peak selection so low-frequency fan/AC hum
    // does not dominate the meter on its own.
    const peakLevel = Math.max(0.65 * levels[0], levels[1], levels[2], levels[3], levels[4]);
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
