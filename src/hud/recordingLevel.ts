const RELEASE_MS = 115;
export const MIC_LEVEL_HOLD_MS = 150;
const BACKGROUND_SCALE = 0.5;

type RecordingLevel = { activity: number; displayScale: number };
export const RESTING_RECORDING_LEVEL = { activity: 0, displayScale: BACKGROUND_SCALE };

export function recordingBarScale(level: RecordingLevel, barWeight: number) {
  // Scale the resting height too, so stable room tone stays visually quiet.
  return (0.18 + 0.82 * level.activity * barWeight) * level.displayScale;
}

function clamp(value: number, min: number, max: number) {
  return Math.max(min, Math.min(max, value));
}

function follow(previous: number, target: number, deltaMs: number) {
  const responseMs = target > previous ? 25 : RELEASE_MS;
  return previous + (target - previous) * -Math.expm1(-deltaMs / responseMs);
}

// The office-microphone preview gave quiet speech most of the bar travel,
// with headroom between normal speech and full scale.
function absoluteActivity(db: number) {
  if (db < -64) return 0.14 * clamp((db + 74) / 10, 0, 1);
  if (db < -43) return 0.14 + 0.52 * (db + 64) / 21;
  return 0.66 + 0.34 * clamp((db + 43) / 37, 0, 1);
}

/** Display-only calibration, scoped to one microphone capture. */
export class RecordingLevelMeter {
  private history: { timeMs: number; db: number }[] = [];
  private floorDb = -57;
  private hasBackground = false;
  private backgroundWeight = 0;
  private lastSampleMs: number | null = null;
  private level: RecordingLevel = RESTING_RECORDING_LEVEL;

  private trackBackground(db: number, timeMs: number, deltaMs: number) {
    const history = this.history;
    history.push({ timeMs, db });
    while (timeMs - history[0].timeMs > 700) history.shift();
    if (timeMs - history[0].timeMs < 600) return;

    const sorted = history.map(frame => frame.db).sort((a, b) => a - b);
    const low = sorted[Math.floor((sorted.length - 1) * 0.2)];
    const high = sorted[Math.floor((sorted.length - 1) * 0.8)];
    const steady = high - low < 2.2;
    const estimate = clamp(low, -78, -8);
    if (steady && !this.hasBackground) {
      this.floorDb = estimate;
      this.hasBackground = true;
    } else if (steady || estimate < this.floorDb) {
      // Follow quieter passages quickly. Only steady input may raise the floor.
      this.floorDb += clamp(estimate - this.floorDb, -0.042 * deltaMs, 0.009 * deltaMs);
    }
  }

  /** A null RMS advances the release without adding a background sample. */
  sample(rms: number | null, timeMs: number): RecordingLevel {
    const lastSampleMs = this.lastSampleMs;
    const elapsed = lastSampleMs === null ? 1000 / 60 : timeMs - lastSampleMs;
    // Brief gaps between device callbacks are normal. If input stops arriving,
    // release the bars without teaching the estimator that the room is silent.
    let previous = this.level;
    if (elapsed > MIC_LEVEL_HOLD_MS) {
      const decay = Math.exp(-(elapsed - MIC_LEVEL_HOLD_MS) / RELEASE_MS);
      previous = {
        activity: previous.activity * decay,
        displayScale: BACKGROUND_SCALE + (previous.displayScale - BACKGROUND_SCALE) * decay,
      };
    }
    if (rms === null) return previous;
    if (elapsed > MIC_LEVEL_HOLD_MS) this.history.length = 0;
    this.lastSampleMs = timeMs;
    const deltaMs = clamp(elapsed, 0, 100);
    const db = 20 * Math.log10(Math.max(rms, 1e-6));
    this.trackBackground(db, timeMs, deltaMs);
    if (this.hasBackground) {
      this.backgroundWeight = Math.min(1, this.backgroundWeight + deltaMs / 320);
    }

    const absolute = absoluteActivity(db);
    const marginDb = Math.max(0, db - this.floorDb - 1.5);
    const contrast = -Math.expm1(-marginDb / 9) * clamp((db + 80) / 12, 0, 1);
    // Keep some absolute response to audible background and limit extra gain
    // if a sudden change leaves the estimated floor temporarily too low.
    const relative = Math.min(0.28 * absolute + 0.72 * contrast, absolute + 0.25 * (1 - absolute));
    const target = absolute + this.backgroundWeight * (relative - absolute);
    // Restore full height gradually over 6 dB above the floor tolerance.
    // Until a stable background is known, an opening syllable gets full scale.
    const fraction = clamp(marginDb / 6, 0, 1);
    const speechWeight = fraction * fraction * (3 - 2 * fraction);
    const scale = db <= -100 ? BACKGROUND_SCALE
      : 1 - (1 - BACKGROUND_SCALE) * this.backgroundWeight * (1 - speechWeight);
    this.level = {
      activity: follow(previous.activity, target, deltaMs),
      displayScale: lastSampleMs === null ? scale : follow(previous.displayScale, scale, deltaMs),
    };
    return this.level;
  }
}
