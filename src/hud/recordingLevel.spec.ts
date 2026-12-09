import { RecordingLevelMeter } from "./recordingLevel";

function check(condition: boolean, message: string) {
  if (!condition) throw new Error(message);
}

function frame(db: number, intervalMs = 20) {
  return { level: 10 ** (db / 20), bands: [-8, -6, -5, -7, -12].map(offset => db + offset), intervalMs };
}

export function quietSpeechRisesAboveBackgroundAcrossGains() {
  for (const gainDb of [-12, 0, 12]) {
    const meter = new RecordingLevelMeter();
    let background = 0, speech = 0;
    for (let i = 0; i < 150; i++) {
      const db = gainDb + (i >= 100 ? -45 + 4 * Math.sin(i * 0.4) : -59);
      const level = meter.sample(frame(db), i * 20);
      if (i === 99) background = level;
      if (i >= 100) speech += level / 50;
    }
    check(background < 0.08 && speech > background + 0.35 && speech < 0.98, "Room / voice contrast at " + gainDb);
  }
}

export function veryQuietRoomStaysLowAndSingleBandSpeechStillRegisters() {
  const meter = new RecordingLevelMeter();
  let peak = 0;
  for (let i = 0; i < 500; i++) {
    const level = meter.sample(frame(-82.5 + 7.5 * Math.sin(i / 12)), i * 20);
    peak = Math.max(peak, level);
  }
  check(peak < 0.18, "Relative noise raised activity too high in a very quiet room");
  let level = 0;
  for (let i = 500; i < 520; i++) {
    level = meter.sample({ ...frame(-45), bands: [-100, -99, -45, -98, -99] }, i * 20);
  }
  check(level > 0.55, "Mid-band speech should rise clearly above floor");
}

export function recordingStartsImmediatelyAndReleasesWithoutEvents() {
  const meter = new RecordingLevelMeter();
  const first = meter.sample(frame(-45), 0);
  check(first > 0.02, "First syllable should raise activity on the first frame");
  check(meter.sample(null, 50) === first, "Hold between device callbacks");
  check(meter.sample(null, 1700) === 0, "Release to zero when input stops");
  check(new RecordingLevelMeter().sample(frame(-120), 0) === 0, "Digital silence starts at zero");

  const remote = new RecordingLevelMeter();
  const opening = remote.sample(frame(-43, 500), 0);
  check(remote.sample(null, 490) === opening, "Hold until the next RDP callback");
  check(remote.sample(null, 3500) === 0, "A stopped remote input also releases");
}

export function onlyNonzeroInputExtendsHorizonVisibility() {
  const meter = new RecordingLevelMeter();
  const silence = { level: 0, intervalMs: 20, bands: Array(5).fill(-120) };
  meter.sample(silence, 0);
  check(meter.signalUntilMs === 0, "Digital silence must start dark");
  meter.sample(frame(-87), 20);
  for (let t = 40; t <= 2000; t += 20) meter.sample(silence, t);
  check(meter.signalUntilMs === 170, "Silent frames must not keep the horizon lit");
  meter.sample(frame(-87, 500), 2020);
  meter.sample(null, 2700);
  check(meter.signalUntilMs === 2570, "Use the last nonzero frame's device cadence even after a disconnect");
}
