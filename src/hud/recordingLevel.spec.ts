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

export function noiseGatedMicKeepsStrongSpeechAcrossPhrases() {
  const meter = new RecordingLevelMeter();
  const silence = { level: 0, intervalMs: 20, bands: Array(5).fill(-120) };
  let firstPhrase = 0;
  let secondPhrase = 0;
  for (let i = 0; i < 250; i++) {
    const t = i * 20;
    const inFirst = t >= 400 && t < 1800;
    const inSecond = t >= 2200 && t < 4600;
    const sample = inFirst || inSecond
      ? frame(-30 + 1.5 * Math.sin(i * 0.4))
      : silence;
    const level = meter.sample(sample, t);
    if (t >= 800 && t < 1800) firstPhrase += level / 50;
    if (t >= 2600 && t < 4600) secondPhrase += level / 100;
  }
  check(firstPhrase > 0.70, "Noise-gated mic must stay responsive during the first phrase");
  check(secondPhrase > 0.70, "Noise-gated mic must not lock its floor onto speech in later phrases");
}

export function fluctuatingRoomNoiseAndLowBassHumStayCalm() {
  const meter = new RecordingLevelMeter();
  // Simulate realistic 20 ms FFT frame variance (+/-7 dB) plus steady low-band fan hum.
  let settledNoise = 0;
  let speech = 0;
  for (let i = 0; i < 250; i++) {
    const t = i * 20;
    const speaking = i >= 180;
    const jitter = [0, 1, 2, 3, 4].map(b => 7 * Math.sin(i * (1.7 + b * 0.53) + b * 1.1));
    const baseBands = speaking
      ? [-28, -32, -36, -40, -48]
      : [-46, -59, -70, -72, -74];
    const bands = baseBands.map((b, idx) => b + jitter[idx]);
    const db = speaking ? -24 : -42;
    const level = meter.sample({ level: 10 ** (db / 20), bands, intervalMs: 20 }, t);
    if (i >= 140 && i < 180) settledNoise += level / 40;
    if (i >= 200) speech += level / 50;
  }
  check(settledNoise < 0.20, "Fluctuating room noise with low-band hum should stay calm, got " + settledNoise);
  check(speech > 0.75, "Speech above noisy room should rise strongly, got " + speech);
}

export function rdpSparseCallbacksKeepFourSecondFloorWindow() {
  // Under 500 ms RDP callbacks, time-based 4 s eviction must track a stepped
  // room floor on the same timescale as 20 ms local callbacks rather than
  // stretching 20 buckets across ~10 s. Sampling 8 s after the step catches
  // bucket-count eviction while steady-noise convergence has already settled.
  const local = new RecordingLevelMeter();
  const rdp = new RecordingLevelMeter();
  let localLevel = 0;
  let rdpLevel = 0;
  for (let t = 0; t <= 10_000; t += 20) {
    const db = t < 2_000 ? -75 : -52;
    localLevel = local.sample(frame(db, 20), t);
    if (t % 500 === 0) rdpLevel = rdp.sample(frame(db, 500), t);
  }
  check(
    localLevel < 0.15 && rdpLevel < 0.15 && Math.abs(rdpLevel - localLevel) < 0.12,
    `RDP 500 ms floor window diverged from 20 ms cadence (rdp=${rdpLevel.toFixed(3)}, local=${localLevel.toFixed(3)})`,
  );
}

export function highSnrSpeechPreservesUpperHeadroom() {
  const meter = new RecordingLevelMeter();
  for (let i = 0; i < 100; i++) meter.sample(frame(-70), i * 20);
  let moderate = 0;
  for (let i = 100; i < 140; i++) moderate = meter.sample(frame(-52), i * 20); // +18 dB SNR
  let loud = 0;
  for (let i = 140; i < 180; i++) loud = meter.sample(frame(-30), i * 20); // +40 dB SNR
  check(moderate > 0.65 && moderate < 0.88, "Moderate speech (+18 dB) should leave headroom, got " + moderate);
  check(loud > moderate + 0.08 && loud > 0.90, "Loud speech (+40 dB) should rise clearly above moderate, got " + loud);
}

export function briefDropoutInRoomNoiseDoesNotSpike() {
  const meter = new RecordingLevelMeter();
  const silence = { level: 0, intervalMs: 20, bands: Array(5).fill(-120) };
  for (let i = 0; i < 100; i++) meter.sample(frame(-55), i * 20);
  meter.sample(silence, 2000);
  let maxAfter = 0;
  for (let i = 101; i < 150; i++) {
    maxAfter = Math.max(maxAfter, meter.sample(frame(-55), i * 20));
  }
  check(maxAfter < 0.08, "A single dropped frame must not pull the room floor down and spike");
}

export function suddenSteadyNoiseSettlesWithoutStayingLitForLong() {
  const silence = { level: 0, intervalMs: 20, bands: Array(5).fill(-120) };
  for (const jitterDb of [0, 7]) {
    const meter = new RecordingLevelMeter();
    let settledAtMs: number | null = null;
    for (let i = 0; i < 600; i++) {
      const t = i * 20;
      const sample = t < 2_000
        ? silence
        : {
          level: 10 ** (-45 / 20),
          bands: [-8, -6, -5, -7, -12].map(
            (offset, b) => -45 + offset + jitterDb * Math.sin(i * (1.7 + b * 0.53) + b * 1.1),
          ),
          intervalMs: 20,
        };
      const level = meter.sample(sample, t);
      if (t >= 4_000 && settledAtMs === null && level < 0.15) {
        settledAtMs = t - 2_000;
      }
    }
    check(
      settledAtMs !== null && settledAtMs <= 8_500,
      `Sudden steady noise (jitter=${jitterDb}dB) stayed lit too long: ${settledAtMs}ms`,
    );
  }
}
