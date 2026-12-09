import { recordingBarScale, RecordingLevelMeter } from "./recordingLevel";

function check(condition: boolean, message: string) {
  if (!condition) throw new Error(message);
}

export function quietSpeechRisesAboveBackgroundAcrossGains() {
  for (const gainDb of [-12, 0, 12]) {
    const meter = new RecordingLevelMeter();
    let background = 0;
    let speech = 0;
    // The same utterance at three input gains, after a steady room tone.
    for (let frame = 0; frame < 150; frame++) {
      const speaking = frame >= 100;
      const db = gainDb + (speaking ? -45 + 4 * Math.sin(frame * 0.4) : -59);
      const level = meter.sample(10 ** (db / 20), frame * 20);
      const height = recordingBarScale(level, 1);
      if (frame === 99) background = height;
      if (speaking) speech += height / 50;
    }
    check(speech > background + 0.25, `Quiet speech lost at gain ${gainDb} dB`);
    check(speech < 0.98, `Speech pinned at gain ${gainDb} dB`);
    check(background < 0.18, `Room tone too tall at gain ${gainDb} dB`);
  }
}

export function recordingStartsImmediatelyAndReleasesWithoutEvents() {
  const meter = new RecordingLevelMeter();
  const first = recordingBarScale(meter.sample(10 ** (-45 / 20), 0), 1);
  check(first > 0.40, "The first syllable must not wait for a background estimate");
  check(recordingBarScale(meter.sample(null, 50), 1) === first, "Hold between ordinary device callbacks");
  check(recordingBarScale(meter.sample(null, 900), 1) < 0.092, "Missing input must release to the quiet baseline");
  check(recordingBarScale(new RecordingLevelMeter().sample(0, 0), 1) === 0.09, "Digital silence must start at rest");
}
