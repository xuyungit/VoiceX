// One private process per dictation. stdin: mono 16 kHz s16le, EOF finalizes.
// stdout: JSON lines with cumulative UTF-8 text and byte offsets.
#include "common/http.h"
#include "common/text.h"
#include "params.h"
#include "pause.h"
#include "qwen3_asr/realtime.h"
#include "speech.h"
#include <iostream>

using nlohmann::json;
using omni_common::JoinTranscriptParts;

int main(int argc, char **argv) try {
  if (argc != 3)
    return 2;
  std::ios::sync_with_stdio(false);
  std::cin.tie(nullptr);
  vx::read();
  std::unique_ptr<qwen3_asr::Qwen3ASRTranscriber> model;
  speech::Detector vad(std::filesystem::canonical(argv[0]).parent_path());
  std::string committed;
  size_t next_segment = 0;
  omni_server::TranscriptionWorker worker(
      [&] {
        omni_common::DraftOptions draft;
        draft.directory = argv[2];
        model =
            std::make_unique<qwen3_asr::Qwen3ASRTranscriber>(argv[1], draft);
        mlx::core::set_cache_limit(512ULL << 20);
      },
      [] {});
  // RealtimeConnection serializes callbacks, including the last preview.
  auto emit = [&](const std::string &wire) {
    const auto e = json::parse(wire);
    const auto type = e.at("type").get<std::string>();
    json out;
    if (type == "transcription_session.updated") {
      out = {{"type", "ready"}};
    } else if (type == "transcription.segment") {
      const auto id = e.at("segment_id").get<size_t>();
      if (id < next_segment)
        return true;
      if (id != next_segment)
        return false;
      const auto text =
          JoinTranscriptParts({committed, e.at("text").get<std::string>()});
      const bool end = e.at("is_final").get<bool>();
      if (end) {
        ++next_segment;
        committed = text;
        // During lookback the user has already seen a later draft. Publish
        // the new byte boundary together with the next preview, never alone.
        if (e.at("has_tail").get<bool>())
          return true;
      }
      out = {{"type", "partial"},
             {"text", text},
             {"committed_len", committed.size()}};
    } else if (type == "transcription.completed" && e.at("text") == committed) {
      out = {{"type", "final"}, {"text", committed}};
    } else {
      out = {{"type", "error"}};
    }
    std::cout << out.dump() << std::endl;
    return std::cout.good();
  };
  auto session = std::make_shared<qwen3_asr::RealtimeSession>(
      worker, *model,
      qwen3_asr::MakeRealtimeSettings(vx::refresh_ms, 100, vx::seconds + 11),
      emit);
  session->Handle(
      {{"type", "session.update"},
       {"session", {{"language", "Chinese"}, {"turn_detection", nullptr}}}});
  // Wait for voice at the start of the recording. Retain 800 ms of
  // context. Once speech begins, forward every sample including pauses.
  constexpr size_t block = 3200;
  if (vx::seconds < 30)
    throw std::invalid_argument("invalid pause target");
  // Keep only the search interval plus one second of VAD warm-up.
  constexpr size_t second = 32000;
  const size_t from = (vx::seconds - 6) * second;
  const size_t to = (vx::seconds + 5) * second;
  const size_t threshold = (vx::seconds + 10) * second;
  std::string window;
  window.reserve(to - from);
  char pcm[block];
  size_t sent = 0;
  std::string pending;
  auto append = [&](const std::string &bytes) {
    session->Handle({{"type", "input_audio_buffer.append"},
                     {"audio", omni_server::EncodeBase64(bytes)}});
    if (sent < to && sent + bytes.size() > from) {
      const auto start = std::max(sent, from);
      window.append(bytes, start - sent,
                    std::min(sent + bytes.size(), to) - start);
    }
    sent += bytes.size();
    if (sent < threshold)
      return;
    const auto cut =
        pause_cut::choose(vad, window, second / 2, window.size() / 2);
    const size_t tail = (sent - from) / 2 - cut.at;
    session->Handle({{"type", "pause_cut"}, {"tail", tail}});
    window.clear();
    sent = tail * 2;
  };
  while (std::cin.read(pcm, sizeof(pcm)) || std::cin.gcount()) {
    if (sent > 0) {
      append(std::string(pcm, std::cin.gcount()));
      continue;
    }
    pending.append(pcm, std::cin.gcount());
    if (pending.size() < 3 * block && !std::cin.eof())
      continue;
    if (vad.voiced(pending)) {
      append(pending);
      pending.clear();
    } else if (pending.size() >= 8 * block) {
      pending.erase(0, 2 * block);
    }
  }
  if (!std::cin.eof())
    return 3;
  if (!pending.empty() && vad.voiced(pending))
    append(pending);
  session->Handle({{"type", "transcription.done"}});
  session->Close();
  return 0;
} catch (const std::exception &e) {
  std::cerr << e.what() << std::endl;
  return 1;
}
