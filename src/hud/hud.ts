// VoiceX HUD Logic (TypeScript source)
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import zhCN from "../i18n/locales/zh-CN";
import enUS from "../i18n/locales/en-US";
import { trimCaptionPunctuation } from "../utils/text";
import { horizonActivity, type MicrophoneLevel, RecordingLevelMeter, REST_HEIGHT_PX } from "./recordingLevel";

const hudCapsule = document.getElementById("hudCapsule");
const hudOverlay = document.getElementById("hudOverlay");
const horizonMeter = document.getElementById("horizonMeter");
const statusIcon = document.getElementById("statusIcon");
const miniWave = document.getElementById("miniWave");
const countdown = document.getElementById("countdown");
const textArea = document.getElementById("textArea");
const silenceNotice = document.getElementById("silenceNotice")!;
const silenceLabel = document.getElementById("silenceLabel")!;
const silenceDevice = document.getElementById("silenceDevice")!;
const intentChip = document.getElementById("intentChip");
const waveformBars = document.getElementById("waveformBars");
const titleElement = document.querySelector("title");

if (!hudCapsule || !statusIcon || !countdown || !textArea || !intentChip || !waveformBars) {
  console.error("[HUD] Missing required DOM elements", {
    hudCapsule: !!hudCapsule,
    statusIcon: !!statusIcon,
    countdown: !!countdown,
    textArea: !!textArea,
    intentChip: !!intentChip,
    waveformBars: !!waveformBars,
  });
}

const WAVEFORM_BAR_COUNT = 15;
const MIC_BAR_COUNT = 5;
const MIC_HEIGHT_STEP_PX = 0.25;
const MIC_MIN_UPDATE_MS = 1000 / 50;
const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/// The setting makes the capsule's fill translucent. On every platform the
/// window itself is transparent at full opacity, so text and bars stay solid.
function setHudTranslucent(enabled: boolean) {
  document.body.classList.toggle("hud-translucent", enabled);
}

if (waveformBars && waveformBars.childElementCount === 0) {
  const fragment = document.createDocumentFragment();
  for (let i = 0; i < WAVEFORM_BAR_COUNT; i += 1) {
    fragment.appendChild(document.createElement("span"));
  }
  waveformBars.appendChild(fragment);
}

const waveformBarNodes = waveformBars
  ? (Array.from(waveformBars.querySelectorAll("span")) as HTMLSpanElement[])
  : [];

if (miniWave && miniWave.childElementCount === 0) {
  const outer = document.createElement("span");
  outer.className = "hollow-outer";
  const ring = document.createElement("span");
  ring.className = "hollow-ring";
  miniWave.append(outer, ring);
}

let currentMode:
  | "idle"
  | "push_to_talk"
  | "hands_free"
  | "recognizing"
  | "correcting"
  // Selected-text reading. Two modes, not one, because a cloud engine takes
  // 300-700 ms to produce its first audio and that silence otherwise looks
  // exactly like the hotkey having done nothing.
  | "reading_prepare"
  // The LLM stage before speech: translation, or preprocessing of a plain
  // read. The wand is the only signal in compact presentation, so it gets a
  // mode of its own rather than a flag on prepare.
  | "reading_translate"
  | "reading_speak"
  | "error" = "idle";
/// What the current read is. Decides the chip: a translate-and-read session
/// keeps its green "翻译朗读" label through every phase, a plain read (even
/// one that is being preprocessed by the LLM) stays "朗读".
let readingKind: "read" | "translate" = "read";
/// Where the current read's text came from. A read that fell back to the
/// clipboard says so on the chip: it looks exactly like a read of the
/// selection otherwise, and the two can hold different text. Can change once
/// mid-session, when the selection turns out to be unreadable.
let readingSource: "selection" | "clipboard" = "selection";
/// When a real output level last arrived. Reading only draws the waveform
/// while one is flowing: the macOS voice never reports a level, and bars
/// standing still read as a broken widget rather than as silence.
let lastLevelAt = 0;
let openingSilenceDevice: string | null = null;
/// The selection was longer than the engine accepts and is only partly read.
// Stable error code from the backend, mapped to display text at render time.
let currentErrorCode: string | null = null;
let currentIntent: "assistant" | "translate_en" = "assistant";
/// Fixed for a session by the backend: the window is sized to match.
let hudPresentation: "stream" | "batch" | "compact_read" | "caption" = "stream";
/// The sentence being spoken, shown in place of the transcript while a read
/// runs with captions. Empty until the first sentence is heard; the last one
/// stays through the linger and is cleared once the window has hidden.
let captionText = "";
let lastActiveIcon: keyof typeof icons = "mic";
let partialText = "";
let lastNonEmptyText = "";
/// How much of `partialText` / `lastNonEmptyText` the recognizer has
/// committed, in UTF-16 units. What follows may still change and is drawn
/// dimmer.
let partialCommitted = 0;
let lastNonEmptyCommitted = 0;
let batchPreviewVisible = false;
let batchPreviewTimer: number | undefined;
let currentLocale: "zh-CN" | "en-US" = "en-US";
let recordingMeter = new RecordingLevelMeter();
let pendingMicLevel: MicrophoneLevel | null = null;
let recordingBarsVisible = false;
let micTimer: number | undefined;
let lastMicSampleAt = -Infinity;
let lastHorizonActivity = NaN;
let lastHorizonSignal = false;
let lastHaloActivity = NaN;
let lastHaloSignal = false;
let lastMicHeights = Array.from({ length: MIC_BAR_COUNT }, () => REST_HEIGHT_PX);
let readingLevel = 0;
let smoothedReadingLevel = 0;
let waveformFrameId = 0;
let waveformLastFrameTime = 0;
let waveformShiftAccumulator = 0;
const MAX_LINES = 2;
const BATCH_PREVIEW_DELAY_MS = 150;
// A caption is a film subtitle: at most two lines, as wide as 80% of the
// screen. A piece that wraps past two lines loses its head to the ellipsis.
const CAPTION_MAX_LINES = 2;
const CAPTION_SCREEN_WIDTH_FRACTION = 0.8;
/// A dictation capsule grows with the text up to this share of
/// the screen, then wraps to its second line.
const DICTATION_SCREEN_WIDTH_FRACTION = 0.5;
/// Transparent margin around the capsule, for its shadow. Must match
/// `--hud-pad` in hud.css and `HUD_SHADOW_PAD` in window.rs.
const HUD_PAD = 20;
const ELLIPSIS = "\u2026";
const WAVEFORM_ATTACK = 0.4;
const WAVEFORM_RELEASE = 0.15;
/// A real read had median RMS 0.061 and peak 0.146.
const READING_WAVEFORM_GAIN = 2.4;
/// Seconds of level history the bars span, newest on the right.
const WAVEFORM_HISTORY_SECONDS = 1.1;
const WAVEFORM_HISTORY_SCROLL_SPEED = WAVEFORM_BAR_COUNT / WAVEFORM_HISTORY_SECONDS;
const WAVEFORM_IDLE_FLOOR = 0.04;
const WAVEFORM_MIN_SCALE = 0.16;

const waveformHistory = Array.from(
  { length: waveformBarNodes.length },
  () => 0,
);
let textAreaMaxWidth = 0;
let textAreaLineHeight = 12 * 1.4;
let textMeasureEl: HTMLDivElement | null = null;

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}

function getTextMeasureEl() {
  if (textMeasureEl) return textMeasureEl;
  const el = document.createElement("div");
  el.setAttribute("aria-hidden", "true");
  Object.assign(el.style, {
    position: "fixed",
    left: "-100000px",
    top: "0",
    visibility: "hidden",
    pointerEvents: "none",
    whiteSpace: "normal",
    padding: "0",
    margin: "0",
    border: "0",
    boxSizing: "content-box",
    maxHeight: "none",
    minHeight: "0",
    overflow: "visible",
  });
  document.body.appendChild(el);
  textMeasureEl = el;
  return el;
}

/// The widest the capsule may become. Dictation and caption windows are a share
/// of the screen, sized by window.rs (`HudWidth::ScreenShare`) before they are
/// shown; the text is wrapped against that same share rather than the
/// window's width, which can reach the page after the first render does. A
/// compact read window has a fixed width.
function capsuleMaxWidth() {
  if (isCaptionMode()) {
    return Math.floor(window.screen.width * CAPTION_SCREEN_WIDTH_FRACTION);
  }
  if (hudPresentation === "stream" || hudPresentation === "batch") {
    const halfScreen = Math.floor(window.screen.width * DICTATION_SCREEN_WIDTH_FRACTION);
    return Math.min(window.innerWidth - 2 * HUD_PAD, halfScreen);
  }
  return window.innerWidth - 2 * HUD_PAD;
}

/// What the capsule spends on everything beside the text: its padding, and
/// whichever of icon, waveform, countdown and chip are showing, a gap each.
function capsuleChromeWidth() {
  if (!hudCapsule) return 0;
  const style = getComputedStyle(hudCapsule);
  const gap = parseFloat(style.columnGap) || 0;
  let width =
    (parseFloat(style.paddingLeft) || 0) + (parseFloat(style.paddingRight) || 0);
  for (const child of Array.from(hudCapsule.children) as HTMLElement[]) {
    if (child === textArea || child === hudOverlay) continue;
    // offsetWidth: layout size, unaffected by the icon's breathing scale.
    if (child.offsetWidth > 0) width += child.offsetWidth + gap;
  }
  return width;
}

function updateTextAreaMaxWidth() {
  if (!textArea) return;
  const style = getComputedStyle(textArea);
  // offsetWidth rounds to whole pixels; one pixel of slack keeps the text
  // wrapping where it was measured instead of a hair earlier.
  textAreaMaxWidth = Math.floor(capsuleMaxWidth() - capsuleChromeWidth()) - 1;
  if (textAreaMaxWidth <= 0) textAreaMaxWidth = 230;
  textArea.style.maxWidth = `${textAreaMaxWidth}px`;

  const parsedLineHeight = parseFloat(style.lineHeight);
  if (Number.isFinite(parsedLineHeight) && parsedLineHeight > 0) {
    textAreaLineHeight = parsedLineHeight;
  } else {
    const fontSize = parseFloat(style.fontSize) || 15;
    textAreaLineHeight = fontSize * 1.4;
  }

  const measureEl = getTextMeasureEl();
  measureEl.style.width = `${Math.max(1, textAreaMaxWidth)}px`;
  measureEl.style.whiteSpace = style.whiteSpace;
  measureEl.style.font = style.font;
  measureEl.style.fontFamily = style.fontFamily;
  measureEl.style.fontSize = style.fontSize;
  measureEl.style.fontWeight = style.fontWeight;
  measureEl.style.fontStyle = style.fontStyle;
  measureEl.style.lineHeight = style.lineHeight;
  measureEl.style.letterSpacing = style.letterSpacing;
  measureEl.style.wordSpacing = style.wordSpacing;
  measureEl.style.wordBreak = style.wordBreak;
  measureEl.style.overflowWrap = style.overflowWrap;
  measureEl.style.textTransform = style.textTransform;
}

function maxLines() {
  return isCaptionMode() ? CAPTION_MAX_LINES : MAX_LINES;
}

function fitText(text: string): string {
  if (!text) return text;
  const measureEl = getTextMeasureEl();
  const maxHeight = textAreaLineHeight * maxLines() + 1;
  const batch = hudPresentation === "batch" && currentMode !== "error";
  if (batch) text = text.replace(/\s+/gu, " ");
  measureEl.textContent = text;
  if (measureEl.scrollHeight <= maxHeight) return text;

  // Cut at code point boundaries, including emoji and supplementary CJK.
  const chars = Array.from(text);
  function fitEdge(prefix: boolean, height: number) {
    const piece = (count: number) => prefix
      ? chars.slice(0, count).join("").trimEnd() + ELLIPSIS
      : ELLIPSIS + chars.slice(chars.length - count).join("");
    let lo = 0, hi = chars.length;
    while (lo < hi) {
      const mid = Math.ceil((lo + hi) / 2);
      measureEl.textContent = piece(mid);
      if (measureEl.scrollHeight <= height) lo = mid;
      else hi = mid - 1;
    }
    return piece(lo);
  }
  if (batch) {
    const line = textAreaLineHeight + 1;
    return fitEdge(true, line) + "\n" + fitEdge(false, line);
  }
  return fitEdge(currentMode === "error", maxHeight);
}

window.addEventListener("resize", () => {
  renderTranscript();
});

const icons: Record<string, Element | null | undefined> = {
  mic: statusIcon?.querySelector(".icon-mic") ?? null,
  waveform: statusIcon?.querySelector(".icon-waveform") ?? null,
  wait: statusIcon?.querySelector(".icon-wait") ?? null,
  wand: statusIcon?.querySelector(".icon-wand") ?? null,
  speaking: statusIcon?.querySelector(".icon-speaking") ?? null,
  alert: statusIcon?.querySelector(".icon-alert") ?? null,
};

const hudMessages = {
  "zh-CN": zhCN.hud,
  "en-US": enUS.hud,
};

function t(key: keyof typeof zhCN.hud) {
  return hudMessages[currentLocale][key];
}

function setHudLocale(locale: string | undefined) {
  currentLocale = locale === "zh-CN" ? "zh-CN" : "en-US";
  document.documentElement.lang = currentLocale;
  silenceLabel.textContent = t("openingSilence");
  if (titleElement) {
    titleElement.textContent = "VoiceX HUD";
  }
  updateIntent(currentIntent);
  renderTranscript();
}

/// Errors reported by a stable code rather than a message: reading's
/// selection failures the user can act on, and dictation's failed typing.
/// Anything else is shown as sent.
const errorCodeMessages: Record<string, keyof typeof zhCN.hud> = {
  // The final text did not reach the app (session/handlers/finalize.rs).
  injection_failed: "injectionFailed",
  // The microphone never opened (session/message.rs, AudioStartFailure).
  no_input_device: "noInputDevice",
  audio_start_failed: "audioStartFailed",
  no_selection: "readingNoSelection",
  permission_denied: "readingPermissionDenied",
  secure_input: "readingSecureInput",
  // Windows: UIPI keeps a normal process out of an elevated one.
  target_elevated: "readingTargetElevated",
  focus_is_self: "readingFocusIsSelf",
  unsupported_control: "readingUnsupported",
  copy_timeout: "readingUnsupported",
  backend: "readingBackendError",
  // No engine to speak with at all — the system voice off macOS.
  unsupported: "readingEngineUnavailable",
  start_timeout: "readingBackendError",
  // LLM stage failures. The read is refused outright — never a fallback to
  // the untranslated text.
  llm_not_configured: "readingLlmNotConfigured",
  llm_failed: "readingLlmFailed",
  llm_timeout: "readingLlmTimeout",
  text_too_long: "readingTextTooLong",
  // No readable selection, and the clipboard read in its place failed too.
  clipboard_empty: "readingClipboardEmpty",
  clipboard_not_text: "readingClipboardNotText",
  clipboard_concealed: "readingClipboardConcealed",
  clipboard_unavailable: "readingClipboardUnavailable",
};

function errorCodeText() {
  const key = currentErrorCode ? errorCodeMessages[currentErrorCode] : undefined;
  return key ? t(key) : null;
}

function showIcon(name: keyof typeof icons) {
  Object.values(icons).forEach((icon) => icon?.classList.remove("active"));
  icons[name]?.classList.add("active");
}

function isRecordingMode() {
  return currentMode === "push_to_talk" || currentMode === "hands_free";
}

/// A read showing its captions uses the text layout, not the compact card.
function isCaptionMode() {
  return hudPresentation === "caption";
}

function isCompactRead() {
  return hudPresentation === "compact_read" || (isReadingMode() && !isCaptionMode());
}

function isReadingMode() {
  return (
    currentMode === "reading_prepare" ||
    currentMode === "reading_translate" ||
    currentMode === "reading_speak"
  );
}

function hasRecentLevel() {
  return lastLevelAt > 0 && performance.now() - lastLevelAt < 500;
}

function currentCompactRead() {
  return isCompactRead() && currentMode !== "error";
}

/// Whether the bars are drawn right now.
///
/// Called on every level tick as well as on render, because whether a level is
/// flowing is precisely what decides this — and levels start arriving *after*
/// the render that switches to the speaking state. Computing it only at render
/// time left the bars hidden for the whole read and revealed them for the last
/// 400 ms, once the closing render happened to run with a level in hand.
function applyWaveformVisibility(compactRead: boolean, hasVisibleText = false) {
  const silent = !silenceNotice.hidden;
  const showHorizon = showsStreamHorizon(hasVisibleText);
  const showMini = showsDictationBars(hasVisibleText);
  if (miniWave) {
    const wasHidden = miniWave.hidden;
    miniWave.hidden = silent || !showMini;
    if (miniWave.hidden) {
      lastHaloActivity = NaN;
    } else if (wasHidden) {
      const now = performance.now();
      paintHaloMeter(lastMicHeights, now < recordingMeter.signalUntilMs, false);
    }
  }
  if (horizonMeter) {
    const wasHidden = horizonMeter.hidden;
    horizonMeter.hidden = silent || !showHorizon;
    if (horizonMeter.hidden) {
      lastHorizonActivity = NaN;
    } else if (wasHidden) {
      const now = performance.now();
      paintHorizonMeter(lastMicHeights, now < recordingMeter.signalUntilMs, false);
    }
  }
  if (waveformBars) {
    const wasHidden = waveformBars.hidden;
    waveformBars.hidden = silent || !compactRead || !isReadingMode() || !hasRecentLevel();
    if (wasHidden !== waveformBars.hidden) fitCapsuleSize();
  }
  syncWaveformAnimation();
}

function isDictationRecording() {
  return (hudPresentation === "stream" || hudPresentation === "batch") && isRecordingMode();
}

function showsStreamHorizon(hasVisibleText: boolean) {
  return hudPresentation === "stream" && isRecordingMode() && hasVisibleText && silenceNotice.hidden;
}

function showsDictationBars(hasVisibleText: boolean) {
  return isDictationRecording() && !showsStreamHorizon(hasVisibleText);
}

function setLayoutMode(compactRead: boolean, hasVisibleText: boolean) {
  document.body.classList.toggle("batch-preview", hudPresentation === "batch" && batchPreviewVisible && currentMode !== "error");
  document.body.classList.toggle("compact-read-mode", compactRead);
  document.body.classList.toggle("compact-read-error", isCompactRead() && currentMode === "error");
  document.body.classList.toggle("caption-mode", isCaptionMode());

  const streamHorizon = showsStreamHorizon(hasVisibleText);
  const textOnly = hasVisibleText && !compactRead && !isCaptionMode() &&
    (streamHorizon || currentMode === "recognizing" || currentMode === "correcting" || currentMode === "idle");
  document.body.classList.toggle("dictation-text-only", textOnly);
  if (statusIcon) {
    statusIcon.hidden =
      silenceNotice.hidden && (textOnly || (compactRead && !isReadingMode()) || isDictationRecording());
  }
  applyWaveformVisibility(compactRead, hasVisibleText);
}

function updateStatus(mode: typeof currentMode) {
  const wasReading = isReadingMode();
  currentMode = mode;
  if (wasReading !== isReadingMode()) {
    renderIntentChip();
  }
  document.body.classList.remove("recording", "recognizing", "correcting", "error");

  switch (mode) {
    case "push_to_talk":
      document.body.classList.add("recording");
      showIcon("mic");
      statusIcon?.classList.add("animating");
      lastActiveIcon = "mic";
      break;
    case "hands_free":
      document.body.classList.add("recording");
      showIcon("waveform");
      statusIcon?.classList.add("animating");
      lastActiveIcon = "waveform";
      break;
    case "recognizing":
      document.body.classList.add("recognizing");
      showIcon("wait");
      statusIcon?.classList.remove("animating");
      lastActiveIcon = "wait";
      break;
    case "correcting":
      document.body.classList.add("correcting");
      showIcon("wait");
      statusIcon?.classList.remove("animating");
      lastActiveIcon = "wait";
      break;
    // Both reading phases share the icon; the waveform appearing is what
    // separates them, and in compact presentation there is no text to read.
    case "reading_prepare":
      document.body.classList.add("recognizing");
      showIcon("speaking");
      statusIcon?.classList.add("animating");
      lastActiveIcon = "speaking";
      break;
    // Same wand and colour as dictation correction: it is the same kind of
    // wait, on the same kind of model.
    case "reading_translate":
      document.body.classList.add("correcting");
      showIcon("wand");
      statusIcon?.classList.add("animating");
      lastActiveIcon = "wand";
      break;
    case "reading_speak":
      document.body.classList.add("recording");
      showIcon("speaking");
      statusIcon?.classList.add("animating");
      lastActiveIcon = "speaking";
      break;
    case "error":
      document.body.classList.add("error");
      showIcon("alert");
      statusIcon?.classList.remove("animating");
      break;
    case "idle":
    default:
      showIcon(lastActiveIcon);
      statusIcon?.classList.remove("animating");
      break;
  }

  renderTranscript();
}

function resetTranscript() {
  partialText = "";
  lastNonEmptyText = "";
  partialCommitted = 0;
  lastNonEmptyCommitted = 0;
  readingLevel = 0;
  smoothedReadingLevel = 0;
  waveformLastFrameTime = 0;
  waveformShiftAccumulator = 0;
  waveformHistory.fill(0);
  renderTranscript();
}

function renderWaveformBars() {
  const lastIndex = Math.max(1, waveformHistory.length - 1);
  waveformBarNodes.forEach((bar, index) => {
    const level = waveformHistory[index] ?? 0;
    const age = index / lastIndex;
    const lift = 0.84 + age * 0.24;
    const normalized = clamp(level * lift, 0, 1);

    const scale = clamp(
      WAVEFORM_MIN_SCALE + normalized * 0.9,
      WAVEFORM_MIN_SCALE,
      1,
    );
    const opacity = clamp(0.18 + normalized * 0.72 + age * 0.08, 0.18, 1);
    const glow = clamp(0.2 + normalized * 0.8, 0.2, 1);
    bar.style.setProperty("--bar-scale", scale.toFixed(3));
    bar.style.setProperty("--bar-opacity", opacity.toFixed(3));
    bar.style.setProperty("--bar-glow", glow.toFixed(3));
  });
}

function shiftWaveformHistory(count: number, value: number) {
  if (!waveformHistory.length || count <= 0) return;

  const clampedValue = clamp(value, 0, 1);
  const actual = Math.min(count, waveformHistory.length);
  waveformHistory.splice(0, actual);
  for (let i = 0; i < actual; i += 1) {
    waveformHistory.push(clampedValue);
  }
}

function syncWaveformAnimation() {
  const active = !exiting && !document.hidden && currentMode !== "idle";
  const showRecording =
    active &&
    isRecordingMode() &&
    (miniWave?.hidden === false || horizonMeter?.hidden === false);
  if (showRecording !== recordingBarsVisible) {
    recordingBarsVisible = showRecording;
    window.clearTimeout(micTimer);
    pendingMicLevel = null;
    lastMicSampleAt = -Infinity;
    if (showRecording) renderRecordingBars();
  }
  if (!active || !waveformBars || waveformBars.hidden) {
    if (!waveformFrameId) return;
    window.cancelAnimationFrame(waveformFrameId);
    waveformFrameId = 0;
    waveformLastFrameTime = 0;
    waveformShiftAccumulator = 0;
    smoothedReadingLevel = 0;
    waveformHistory.fill(0);
  } else if (!waveformFrameId) {
    waveformFrameId = window.requestAnimationFrame(animateWaveform);
  }
}

function animateWaveform(time: number) {
  const easing = readingLevel > smoothedReadingLevel ? WAVEFORM_ATTACK : WAVEFORM_RELEASE;
  smoothedReadingLevel += (readingLevel - smoothedReadingLevel) * easing;
  const liveLevel = clamp((smoothedReadingLevel - 0.015) / 0.92, 0, 1);
  const dt = waveformLastFrameTime > 0
    ? Math.min((time - waveformLastFrameTime) / 1000, 0.05)
    : 1 / 60;
  waveformLastFrameTime = time;
  waveformShiftAccumulator += dt * WAVEFORM_HISTORY_SCROLL_SPEED;
  const shift = Math.floor(waveformShiftAccumulator);
  if (shift > 0) {
    waveformShiftAccumulator -= shift;
    shiftWaveformHistory(shift, liveLevel);
  } else {
    const tail = waveformHistory.length - 1;
    waveformHistory[tail] += (liveLevel - waveformHistory[tail]) * 0.55;
  }
  for (let i = 0; i < waveformHistory.length; i += 1) {
    waveformHistory[i] *= 0.996;
    if (waveformHistory[i] < 0.0015) waveformHistory[i] = 0;
  }
  renderWaveformBars();

  waveformFrameId = window.requestAnimationFrame(animateWaveform);
}

function paintHaloMeter(heights: readonly number[], signalPresent: boolean, settled: boolean) {
  if (!miniWave || miniWave.hidden) return;
  const act = !signalPresent ? 0 : reduceMotion ? 0.22 : settled ? 0 : horizonActivity(heights);
  if (signalPresent === lastHaloSignal && Math.abs(act - lastHaloActivity) <= 0.004) return;
  lastHaloSignal = signalPresent;
  lastHaloActivity = act;
  if (!signalPresent) {
    miniWave.style.setProperty("--hollow-scale", "0.28");
    miniWave.style.setProperty("--hollow-op", "0.10");
    miniWave.style.setProperty("--hollow-outer", "0.26");
    miniWave.style.setProperty("--hollow-outer-op", "0");
    return;
  }
  const scale = 0.34 + 0.74 * act ** 0.86;
  const op = 0.20 + 0.80 * act ** 0.98;
  const outer = 0.34 + 0.74 * act ** 0.85;
  const outerOp = 0.08 + 0.90 * act ** 1.08;
  miniWave.style.setProperty("--hollow-scale", scale.toFixed(3));
  miniWave.style.setProperty("--hollow-op", op.toFixed(3));
  miniWave.style.setProperty("--hollow-outer", outer.toFixed(3));
  miniWave.style.setProperty("--hollow-outer-op", outerOp.toFixed(3));
}

function paintHorizonMeter(heights: readonly number[], signalPresent: boolean, settled: boolean) {
  if (!horizonMeter || horizonMeter.hidden) return;
  const act = !signalPresent ? 0 : reduceMotion ? 0.22 : settled ? 0 : horizonActivity(heights);
  if (signalPresent === lastHorizonSignal && Math.abs(act - lastHorizonActivity) <= 0.004) return;
  lastHorizonSignal = signalPresent;
  lastHorizonActivity = act;
  if (!signalPresent) {
    horizonMeter.style.setProperty("--horizon-scale", "0.08");
    horizonMeter.style.setProperty("--horizon-opacity", "0");
    horizonMeter.style.setProperty("--horizon-glow", "0");
    return;
  }
  const scale = 0.16 + 0.84 * act ** 0.9;
  const opacity = 0.18 + 0.82 * act ** 1.05;
  const glow = 0.08 + 0.92 * act ** 1.1;
  horizonMeter.style.setProperty("--horizon-scale", scale.toFixed(3));
  horizonMeter.style.setProperty("--horizon-opacity", opacity.toFixed(3));
  horizonMeter.style.setProperty("--horizon-glow", glow.toFixed(3));
}

function renderRecordingBars() {
  const now = performance.now();
  const frame = pendingMicLevel;
  pendingMicLevel = null;
  if (frame) lastMicSampleAt = now;
  const heights = recordingMeter.sample(frame, now);
  const signalPresent = now < recordingMeter.signalUntilMs;
  lastMicHeights = heights;
  const aboveRest = heights.some(height => height > REST_HEIGHT_PX + MIC_HEIGHT_STEP_PX);
  const settled = !frame && !aboveRest;
  if (miniWave && !miniWave.hidden) {
    paintHaloMeter(heights, signalPresent, settled);
  }
  if (horizonMeter && !horizonMeter.hidden) {
    paintHorizonMeter(heights, signalPresent, settled);
  }
  // A quiet input can light the horizon even when all five bars are at rest.
  // Recheck at the last nonzero frame's deadline if no new input wakes us.
  if (signalPresent) {
    micTimer = window.setTimeout(renderRecordingBars, Math.ceil(recordingMeter.signalUntilMs - now));
  } else if (aboveRest) {
    const holdRemaining = Math.max(0, recordingMeter.releaseAtMs - now);
    micTimer = window.setTimeout(renderRecordingBars, holdRemaining + 1000 / 30);
  }
}

type HudAudioLevel = MicrophoneLevel | { level: number };

function handleAudioLevelUpdate(frame: HudAudioLevel) {
  if (isReadingMode()) {
    const rms = clamp(frame.level, 0, 1);
    readingLevel = clamp(Math.sqrt(rms) * READING_WAVEFORM_GAIN + WAVEFORM_IDLE_FLOOR, 0, 1);
  } else if (recordingBarsVisible && "bands" in frame) {
    pendingMicLevel = frame;
    window.clearTimeout(micTimer);
    const remaining = MIC_MIN_UPDATE_MS - (performance.now() - lastMicSampleAt);
    if (remaining <= 0) renderRecordingBars();
    else micTimer = window.setTimeout(renderRecordingBars, remaining);
  }
}

function cancelBatchPreviewTimer() {
  window.clearTimeout(batchPreviewTimer);
  batchPreviewTimer = undefined;
}

function updateBatchPreview(hasText: boolean) {
  if (hudPresentation !== "batch" || currentMode !== "correcting" || !hasText || exiting) {
    if (batchPreviewTimer !== undefined) cancelBatchPreviewTimer();
  } else if (!batchPreviewVisible && batchPreviewTimer === undefined) {
    // Keep the capsule compact when correction finishes before the preview opens.
    batchPreviewTimer = window.setTimeout(() => {
      batchPreviewTimer = undefined;
      batchPreviewVisible = true;
      renderTranscript();
    }, BATCH_PREVIEW_DELAY_MS);
  }
}

function renderTranscript() {
  const showError = currentMode === "error";
  // An error is carried in the transcript slots whatever the layout.
  // Trim caption punctuation before measuring the displayed text.
  const rawText =
    isCaptionMode() && !showError
      ? trimCaptionPunctuation(captionText)
      : partialText || lastNonEmptyText;
  // Only dictation has words still in flux.
  const pendingLength =
    hudPresentation !== "stream" || showError
      ? 0
      : partialText
        ? partialText.length - partialCommitted
        : lastNonEmptyText.length - lastNonEmptyCommitted;
  updateBatchPreview(!!rawText);
  const compactRead = isCompactRead() && !showError;

  const showSilence = openingSilenceDevice !== null &&
    isRecordingMode() &&
    (hudPresentation === "batch" || (hudPresentation === "stream" && !rawText));
  silenceNotice.hidden = !showSilence;
  document.body.classList.toggle("opening-silence", showSilence);
  if (showSilence) {
    showIcon("mic");
    silenceDevice.textContent = openingSilenceDevice;
  }
  const hideText = compactRead || showSilence || (hudPresentation === "batch" && !batchPreviewVisible && !showError);
  setLayoutMode(compactRead, !hideText && !!rawText);
  if (hideText) {
    setTextAreaContent("", false);
    return;
  }

  // After the layout mode: what is showing beside the text decides how much
  // room the text has.
  if (rawText) hudCapsule?.classList.remove("icon-only");
  updateTextAreaMaxWidth();
  const display = fitText(rawText);
  if (display) {
    // Only streaming words can be pending. A truncated stream has one leading ellipsis.
    const shownText = display === rawText ? display.length : display.length - 1;
    setTextAreaContent(display, false, Math.min(pendingLength, shownText));
  } else {
    setTextAreaContent(placeholderText(), true);
  }
}

/// What the text area says when there is no text. Dictation says nothing:
/// the icon is the state, and the capsule stays a small pill until words
/// arrive. A read's caption names its phase, because before the first
/// sentence there is nothing else on screen.
function placeholderText() {
  if (currentMode === "error") return t("error");
  if (!isCaptionMode()) return "";
  switch (currentMode) {
    case "reading_prepare":
      return t("readingPrepare");
    case "reading_translate":
      return readingKind === "translate"
        ? t("readingTranslating")
        : t("readingPreprocessing");
    case "reading_speak":
      return t("reading");
    // The read is over with no caption to keep: it was stopped before its
    // first sentence, or its error just cleared. The window is on its way
    // out and there is nothing to announce.
    default:
      return "";
  }
}

/// `pendingLength`: how many characters at the end the recognizer may still
/// revise.
function setTextAreaContent(text: string, placeholder: boolean, pendingLength = 0) {
  if (!textArea) return;
  textArea.hidden = !text;
  if (placeholder && text) {
    const span = document.createElement("span");
    span.className = "placeholder";
    span.textContent = text;
    textArea.replaceChildren(span);
  } else if (pendingLength > 0) {
    const pending = document.createElement("span");
    pending.className = "pending";
    pending.textContent = text.slice(text.length - pendingLength);
    textArea.replaceChildren(text.slice(0, text.length - pendingLength), pending);
  } else {
    textArea.textContent = text;
  }
  updateCapsuleShape();
}

/// A dictation capsule with nothing but its icon is an even pill; a caption
/// with nothing to say is not drawn at all.
function updateCapsuleShape() {
  if (!hudCapsule || !textArea) return;
  const iconOnly =
    !isCaptionMode() &&
    !document.body.classList.contains("compact-read-mode") &&
    textArea.hidden && silenceNotice.hidden &&
    !countdown?.textContent &&
    !intentChip?.textContent;
  hudCapsule.classList.toggle("icon-only", iconOnly);
  hudCapsule.style.visibility = isCaptionMode() && textArea.hidden ? "hidden" : "";
  fitCapsuleSize();
}

/// The widest the capsule has been in this utterance. While words stream in
/// it only grows: a revision that drops a word would otherwise shrink it and
/// grow it back a moment later.
let capsuleFloorWidth = 0;
/// The next size is set, not eased: the window has just been shown, and the
/// capsule comes in at its size.
let capsuleSnapNext = true;

/// Ease the capsule's size toward its content, so it grows the way a sentence
/// does rather than stepping word by word. CSS cannot transition to an
/// automatic size: the target is measured at auto, then both ends are set.
/// Captions keep automatic sizing — a new sentence replaces the old one
/// whole, and a box easing around it would cut it off.
function fitCapsuleSize() {
  if (!hudCapsule) return;
  if (isCaptionMode()) {
    hudCapsule.style.width = "";
    hudCapsule.style.height = "";
    return;
  }
  const current = getComputedStyle(hudCapsule);
  const fromWidth = parseFloat(current.width);
  const fromHeight = parseFloat(current.height);

  hudCapsule.classList.add("sizing");
  hudCapsule.style.width = "";
  hudCapsule.style.height = "";
  let toWidth = hudCapsule.offsetWidth;
  const toHeight = hudCapsule.offsetHeight;

  const streaming =
    isDictationRecording() && !!textArea && !textArea.hidden;
  if (streaming) toWidth = Math.max(toWidth, capsuleFloorWidth);
  capsuleFloorWidth = streaming ? toWidth : 0;

  if (!capsuleSnapNext && !reduceMotion) {
    hudCapsule.style.width = `${fromWidth}px`;
    hudCapsule.style.height = `${fromHeight}px`;
    // Commit the start before easing away from it.
    void hudCapsule.offsetWidth;
  }
  capsuleSnapNext = false;
  hudCapsule.classList.remove("sizing");
  hudCapsule.style.width = `${toWidth}px`;
  hudCapsule.style.height = `${toHeight}px`;
}

function handleTranscriptUpdate(
  text: string | undefined,
  isFinal: boolean,
  clear = false,
  committedLength = 0,
) {
  if (clear) {
    partialText = "";
    lastNonEmptyText = "";
    partialCommitted = 0;
    lastNonEmptyCommitted = 0;
    renderTranscript();
    return;
  }

  const raw = text || "";
  const trimmed = raw.trim();
  // The committed length counts from the start of the untrimmed text.
  const leading = raw.length - raw.trimStart().length;
  const committed = isFinal
    ? trimmed.length
    : clamp(committedLength - leading, 0, trimmed.length);

  if (isCompactRead()) {
    partialText = "";
    lastNonEmptyText = "";
    renderTranscript();
    return;
  }

  if (!trimmed && partialText) {
    renderTranscript();
    return;
  }

  if (currentMode === "correcting" && !trimmed) {
    renderTranscript();
    return;
  }

  partialText = trimmed;
  partialCommitted = committed;
  if (trimmed) {
    lastNonEmptyText = trimmed;
    lastNonEmptyCommitted = committed;
  }
  renderTranscript();
}

function handleErrorUpdate(message: string | undefined) {
  const trimmed = (message || "").trim();

  if (!trimmed) {
    if (currentMode === "error") {
      updateStatus("idle");
    }
    partialText = "";
    lastNonEmptyText = "";
    partialCommitted = 0;
    lastNonEmptyCommitted = 0;
    renderTranscript();
    return;
  }

  partialText = trimmed;
  lastNonEmptyText = trimmed;
  partialCommitted = trimmed.length;
  lastNonEmptyCommitted = trimmed.length;
  updateStatus("error");
  renderTranscript();
}

function updateCountdown(seconds?: number | null) {
  if (!countdown) return;
  if (seconds === null || seconds === undefined) {
    countdown.textContent = "";
  } else {
    const minutes = Math.floor(seconds / 60);
    const secs = seconds % 60;
    countdown.textContent = `${minutes}:${secs.toString().padStart(2, "0")}`;
  }
  countdown.classList.toggle("urgent", seconds != null && seconds <= 10);
  // Appearing or going, it changes the room the text has.
  renderTranscript();
}

function updateIntent(intent?: string) {
  currentIntent = intent === "translate_en" ? "translate_en" : "assistant";
  renderIntentChip();
  renderTranscript();
}

/// The chip labels what the HUD is currently doing.
///
/// While reading it must not show a dictation intent: "助手" is left over from
/// whatever the last dictation did, and reading has no intent of that kind.
/// Dictation's default intent shows no chip at all; only translation, which
/// changes what gets typed, is worth the space.
function renderIntentChip() {
  if (!intentChip) return;

  if (isReadingMode()) {
    if (readingKind === "translate") {
      intentChip.textContent = t(
        readingSource === "clipboard" ? "translateClipboardChip" : "translateReadChip",
      );
      intentChip.classList.add("translate");
    } else {
      intentChip.textContent = t(
        readingSource === "clipboard" ? "readingClipboardChip" : "readingChip",
      );
      intentChip.classList.remove("translate");
    }
    return;
  }

  if (currentIntent === "translate_en") {
    intentChip.textContent = t("translateEn");
    intentChip.classList.add("translate");
  } else {
    intentChip.textContent = "";
    intentChip.classList.remove("translate");
  }
}

/// The capsule is fading out (`hud:exit`). The session behind it has already
/// reset, and what it reports now belongs to no visible capsule: a failed
/// recording's error would turn back into a waveform as it fades. Those
/// events are held, the latest of each kind, and applied when the window is
/// next shown, before its presentation.
let exiting = false;
const heldEvents = new Map<string, () => void>();
/// Events that start or end an exit are never held.
const EXIT_EVENTS = new Set(["hud:exit", "state:hud_presentation"]);

showIcon("mic");
updateTextAreaMaxWidth();
renderTranscript();
updateIntent("assistant");

/// The window has just been shown: bring the capsule in from below. The
/// class comes off on the next frame, which is the first one painted.
function enterHud() {
  document.body.classList.remove("hud-exit");
  if (reduceMotion) return;
  document.body.classList.add("hud-enter");
  requestAnimationFrame(() => {
    requestAnimationFrame(() => document.body.classList.remove("hud-enter"));
  });
}

async function initListeners() {
  const unsubs: Array<() => void> = [];
  const add = async <T>(
    name: string,
    handler: (event: { payload: T }) => void,
  ) => {
    const unsub = await listen<T>(name, (event) => {
      if (exiting && !EXIT_EVENTS.has(name)) {
        heldEvents.delete(name);
        heldEvents.set(name, () => handler(event));
        return;
      }
      handler(event);
    });
    unsubs.push(unsub);
  };

  await add(
    "state:recording_style",
    (event: { payload?: { style?: string; batch?: boolean } }) => {
      const style = event.payload?.style;
      const wasIdle = currentMode === "idle";

      if (style === "push_to_talk") {
        updateStatus("push_to_talk");
      } else if (style === "hands_free") {
        updateStatus("hands_free");
      } else {
        openingSilenceDevice = null;
        if (!isCompactRead() && isRecordingMode()) {
          updateStatus("idle");
        } else {
          renderTranscript();
        }
      }

      if (wasIdle && (style === "push_to_talk" || style === "hands_free")) {
        resetTranscript();
      }
    },
  );

  await add(
    "state:recognizing",
    (event: { payload?: { is_recognizing?: boolean } }) => {
      if (event.payload?.is_recognizing) {
        updateStatus("recognizing");
      } else if (currentMode === "recognizing") {
        updateStatus("idle");
      }
    },
  );

  await add(
    "state:correcting",
    (event: { payload?: { is_correcting?: boolean } }) => {
      if (event.payload?.is_correcting) {
        updateStatus("correcting");
      } else if (currentMode === "correcting") {
        updateStatus("idle");
      }
    },
  );

  await add("state:intent", (event: { payload?: { intent?: string } }) => {
    updateIntent(event.payload?.intent);
  });

  await add("state:error", (event: { payload?: { message?: string } }) => {
    currentErrorCode = event.payload?.message ?? null;
    // Reading reports a stable code; dictation reports a human message. Map
    // what we recognise and pass anything else through untouched.
    handleErrorUpdate(errorCodeText() ?? event.payload?.message);
  });

  await add(
    "state:reading",
    (event: { payload?: { phase?: string; kind?: string; source?: string } }) => {
    const phase = event.payload?.phase;
    // The kind arrives with every phase of a session; it is set before the
    // status so the chip drawn by updateStatus is already the right one.
    readingKind = event.payload?.kind === "translate" ? "translate" : "read";
    readingSource = event.payload?.source === "clipboard" ? "clipboard" : "selection";
    if (phase === "preparing") {
      updateStatus("reading_prepare");
    } else if (phase === "translating") {
      updateStatus("reading_translate");
    } else if (phase === "speaking") {
      updateStatus("reading_speak");
    } else if (isReadingMode()) {
      // Only clear a mode we own. A read ending after dictation already took
      // over must not wipe the dictation state off the HUD.
      updateStatus("idle");
    }
    renderIntentChip();
    renderTranscript();
    },
  );

  await add(
    "state:caption",
    (event: { payload?: { text?: string | null } }) => {
      captionText = event.payload?.text ?? "";
      if (isCaptionMode()) {
        renderTranscript();
      }
    },
  );

  await add(
    "asr:event",
    (event: {
      payload?: { text?: string; isFinal?: boolean; clear?: boolean; committedLength?: number };
    }) => {
      const { text, isFinal, clear, committedLength } = event.payload || {};
      handleTranscriptUpdate(text, !!isFinal, !!clear, committedLength ?? 0);
    },
  );

  // window.rs orders the window out once the capsule has faded.
  await add("hud:exit", () => {
    exiting = true;
    cancelBatchPreviewTimer();
    syncWaveformAnimation();
    document.body.classList.add("hud-exit");
  });

  await add("state:opening_silence", (event: { payload?: { device: string | null } }) => {
    openingSilenceDevice = event.payload?.device ?? null;
    renderTranscript();
  });

  await add("state:countdown", (event: { payload?: { seconds?: number } }) => {
    updateCountdown(event.payload?.seconds);
  });

  await add<HudAudioLevel>("state:audio_level", (event) => {
    const wasFlowing = hasRecentLevel();
    lastLevelAt = performance.now();
    handleAudioLevelUpdate(event.payload);
    // The first level of a read is what makes the bars appear.
    if (!wasFlowing && isReadingMode()) {
      applyWaveformVisibility(currentCompactRead());
    }
  });

  await add("recognition:stopped", () => {
    if (!isCompactRead()) {
      if (currentMode !== "correcting" && currentMode !== "error") {
        updateStatus("idle");
      }
    } else {
      renderTranscript();
    }
  });

  await add(
    "state:hud_presentation",
    (event: { payload?: { mode?: string } }) => {
      // Sent with every show: a new session starts here.
      exiting = false;
      const held = [...heldEvents.values()];
      heldEvents.clear();
      held.forEach((apply) => apply());
      cancelBatchPreviewTimer();
      batchPreviewVisible = false;
      const mode = event.payload?.mode;
      hudPresentation = mode === "batch" || mode === "caption" || mode === "compact_read" ? mode : "stream";
      window.clearTimeout(micTimer);
      recordingBarsVisible = false;
      recordingMeter = new RecordingLevelMeter();
      pendingMicLevel = null;
      lastHorizonActivity = NaN;
      lastHorizonSignal = false;
      lastHaloActivity = NaN;
      lastHaloSignal = false;
      lastMicHeights = Array.from({ length: MIC_BAR_COUNT }, () => REST_HEIGHT_PX);
      if (!isCompactRead()) {
        readingLevel = 0;
        smoothedReadingLevel = 0;
      }
      openingSilenceDevice = null;
      capsuleSnapNext = true;
      capsuleFloorWidth = 0;
      enterHud();
      renderTranscript();
    },
  );

  await add<{ locale?: "zh-CN" | "en-US" }>("ui:locale-changed", (event) => {
    setHudLocale(event.payload?.locale);
  });

  await add<{ transparent?: boolean }>("hud:appearance", (event) => {
    setHudTranslucent(Boolean(event.payload?.transparent));
  });

  try {
    const settings = await invoke<{ hudTransparent?: boolean }>("get_settings");
    setHudTranslucent(Boolean(settings?.hudTransparent));
  } catch (err: unknown) {
    console.error("[HUD] Failed to load appearance:", err);
  }

  document.addEventListener("visibilitychange", syncWaveformAnimation);
  window.addEventListener("beforeunload", () => {
    window.clearTimeout(micTimer);
    if (waveformFrameId) {
      window.cancelAnimationFrame(waveformFrameId);
    }
    textMeasureEl?.remove();
    unsubs.forEach((fn) => fn && fn());
  });

  await invoke("hud_ready");

  // State snapshot has been replayed; reveal the HUD.
  document.body.classList.remove("hud-loading");
}

invoke<"zh-CN" | "en-US">("get_resolved_ui_locale")
  .then((locale: "zh-CN" | "en-US") => {
    setHudLocale(locale);
  })
  .catch((err: unknown) => {
    console.error("[HUD] Failed to resolve locale:", err);
    setHudLocale("en-US");
  })
  .finally(() => {
    initListeners().catch((err) => {
      console.error("[HUD] Failed to initialize:", err);
    });
  });
