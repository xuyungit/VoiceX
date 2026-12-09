import { horizonActivity, MAX_HEIGHT_PX, RecordingLevelMeter, REST_HEIGHT_PX } from "./recordingLevel";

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
      const height = meter.sample(frame(db), i * 20)[2];
      if (i === 99) background = height;
      if (i >= 100) speech += height / 50;
    }
    check(background < 3.5 && speech > background + 4 && speech < 15.5, "Room / voice contrast at " + gainDb);
  }
}

export function veryQuietRoomStaysLowAndFrequenciesRemainDistinct() {
  const meter = new RecordingLevelMeter();
  let peak = 0;
  for (let i = 0; i < 500; i++) {
    const heights = meter.sample(frame(-82.5 + 7.5 * Math.sin(i / 12)), i * 20);
    peak = Math.max(peak, ...heights);
  }
  check(peak < 4.8, "Relative noise raised all five bars in a very quiet room");
  let heights: number[] = [];
  for (let i = 500; i < 520; i++) {
    heights = meter.sample({ ...frame(-45), bands: [-100, -99, -45, -98, -99] }, i * 20);
  }
  check(heights[2] > heights[0] + 3 && heights[0] > REST_HEIGHT_PX + 1, "Shared and local band motion");
}

export function recordingStartsImmediatelyAndReleasesWithoutEvents() {
  const meter = new RecordingLevelMeter();
  const first = meter.sample(frame(-45), 0)[2];
  check(first > REST_HEIGHT_PX + 0.25, "First syllable should move a bar on the first frame");
  check(meter.sample(null, 50)[2] === first, "Hold between device callbacks");
  check(meter.sample(null, 1700)[2] < REST_HEIGHT_PX + 0.05, "Release when input stops");
  check(new RecordingLevelMeter().sample(frame(-120), 0)[2] === REST_HEIGHT_PX, "Digital silence starts at rest");

  const remote = new RecordingLevelMeter();
  const opening = remote.sample(frame(-43, 500), 0)[2];
  check(remote.sample(null, 490)[2] === opening, "Hold until the next RDP callback");
  check(remote.sample(null, 3500)[2] < REST_HEIGHT_PX + 0.05, "A stopped remote input also releases");
}

export function horizonActivityTracksRestSpeechAndPeak() {
  check(horizonActivity([]) === 0, "Empty bands stay at zero");
  check(horizonActivity([REST_HEIGHT_PX, REST_HEIGHT_PX, REST_HEIGHT_PX, REST_HEIGHT_PX, REST_HEIGHT_PX]) === 0, "Rest bars stay at zero");
  const quiet = horizonActivity([2.5, 2.7, 2.8, 2.6, 2.5]);
  const speech = horizonActivity([6.5, 9.8, 11.4, 9.2, 6.0]);
  check(quiet < 0.05, "Background floor stays near zero");
  check(speech > 0.5 && speech < 0.9, "Everyday speech sits cleanly in mid-high range");
  check(horizonActivity([MAX_HEIGHT_PX, MAX_HEIGHT_PX, MAX_HEIGHT_PX, MAX_HEIGHT_PX, MAX_HEIGHT_PX]) === 1, "Full bars reach 1");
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
