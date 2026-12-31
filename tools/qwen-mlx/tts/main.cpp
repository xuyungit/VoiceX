// VoiceX local CustomVoice worker. One immutable selection per reading,
// one [text, seed] per attempt. stdout carries count-prefixed mono f32 PCM.
#include "quality.h"
#include "qwen3_tts/qwen3_tts_model.h"
#include "sonic.h"
#include "stream.h"
#include <algorithm>
#include <cmath>
#include <fstream>
#include <iostream>
#include <memory>

namespace {
using namespace qwen3_tts;
using nlohmann::json;
using std::string;
namespace fs = std::filesystem;
constexpr int rate = 24000;
constexpr int books = 16;
constexpr int samples = vx::Quality::samples;
constexpr auto natural =
    "用平稳、克制的语气朗读，语速适中，重音轻，句尾自然收住。";
constexpr auto technical =
    "以工程师核对参数时的平直语气，清晰、连贯地读出技术文档。音高起伏小，重音轻"
    "，语速稍快，句间短停顿，句末直接收音。";

// Reproduce the original anchors when packaging. Never use the anchor
// generation settings for the text that follows the anchor.
SamplingConfig presetSampler(bool technicalLarge) {
  SamplingConfig sampling;
  sampling.seed = 470;
  if (technicalLarge) {
    sampling.talker = sampling.code_predictor = {0.6f, 50, 0.85f};
  }
  return sampling;
}

// Only used by the external packaging tool. Cut at a quiet gap inside the
// synthetic utterance, before the final cadence, to avoid priming an EOS.
json prepare(const Qwen3TtsModel &model, bool large, const json &presets) {
  json profiles;
  for (const auto &[voice, preset] : presets.items()) {
    const auto language = preset.at("language").get<string>();
    for (bool tech : {false, true}) {
      const auto &sentences = preset.at(tech ? "technical" : "natural");
      const auto lead = sentences.at(0).get<string>();
      const auto tail = sentences.at(1).get<string>();
      auto prompt =
          model.BuildPrompt(lead + tail, voice, language,
                            large ? (tech ? technical : natural) : "");
      SpeechStream stream(model.speech_decoder(), true);
      std::vector<int32_t> codes;
      std::vector<double> power;
      auto measure = [&](const std::vector<float> &x) {
        for (size_t i = 0; i < x.size(); i += samples) {
          double e = 0;
          for (int k = 0; k < samples; ++k)
            e += x[i + k] * x[i + k];
          power.push_back(e / samples);
        }
      };
      // The original natural profiles were synthesized with default sampling.
      auto status = model.Generate(prompt, presetSampler(tech && large), 520, false,
                                   [&](const mlx::core::array &frame) {
                                     auto p = frame.data<int32_t>();
                                     codes.insert(codes.end(), p, p + books);
                                     measure(stream.Push(frame));
                                   });
      measure(stream.Finish());
      const int n = power.size();
      if (status != omni_common::FinishReason::kStop || n < 12 ||
          codes.size() != static_cast<size_t>(n) * books)
        throw std::runtime_error("could not prepare preset");
      int cut = 0;
      double best = 1e6;
      for (int i = std::round(n * .27); i < std::round(n * .58); ++i) {
        const double score =
            10 * std::log10((power[i - 1] + power[i]) * 0.5 + 1e-10) +
            50 * std::abs(double(i) / n - 15.0 / 36);
        if (score < best) {
          best = score;
          cut = i;
        }
      }
      codes.resize(cut * books);
      profiles[voice][tech ? "technical" : "natural"] = {{"lead", lead},
                                                         {"codes", codes}};
    }
  }
  return profiles;
}

void send(const float *pcm, uint32_t n) {
  std::cout.write(reinterpret_cast<const char *>(&n), sizeof(n));
  if (n)
    std::cout.write(reinterpret_cast<const char *>(pcm), n * sizeof(float));
  std::cout.flush();
  if (!std::cout)
    throw std::runtime_error("closed output");
}

// Sonic retains its pitch period and overlap across all codec chunks of a
// piece. Flush only at the caption boundary, including the last partial frame.
class Tempo {
  std::unique_ptr<sonicStreamStruct, decltype(&sonicDestroyStream)> stream{
      nullptr, sonicDestroyStream};
  void drain() {
    float pcm[4096];
    while (int n = sonicReadFloatFromStream(stream.get(), pcm, 4096))
      send(pcm, n);
  }

public:
  explicit Tempo(float speed) {
    if (speed == 1)
      return;
    stream.reset(sonicCreateStream(rate, 1));
    if (!stream)
      throw std::bad_alloc();
    sonicSetSpeed(stream.get(), speed);
  }
  void write(std::vector<float> pcm) {
    if (pcm.empty())
      return;
    for (auto &x : pcm)
      x = std::clamp(x, -1.f, 1.f);
    if (!stream)
      return send(pcm.data(), pcm.size());
    // Quality::check has verified the frame alignment. Keep Sonic's pitch
    // decisions independent of how many frames the decoder released together.
    for (size_t i = 0; i < pcm.size(); i += samples)
      if (!sonicWriteFloatToStream(stream.get(), pcm.data() + i, samples))
        throw std::bad_alloc();
    drain();
  }
  void finish() {
    if (stream) {
      if (!sonicFlushStream(stream.get()))
        throw std::bad_alloc();
      drain();
    }
    send(nullptr, 0);
  }
};
} // namespace

int main(int argc, char **argv) try {
  if (argc != 2 && argc != 3)
    return 2;
  std::ios::sync_with_stdio(false);
  std::cin.tie(nullptr);
  const fs::path dir(argv[1]);
  const string size = dir.filename();
  const bool large = size == "1.7b";
  if (!large && size != "0.6b")
    return 2;
  mlx::core::set_cache_limit(512ULL << 20);
  Qwen3TtsModel model(dir);
  const auto &decoder = model.speech_decoder();
  if (decoder.sample_rate() != rate || decoder.samples_per_frame() != samples ||
      decoder.codebook_count() != books)
    return 3;
  if (argc == 3 && string(argv[2]) == "--prepare") {
    std::cout << prepare(model, large, json::parse(std::cin)).dump() << std::endl;
    return 0;
  }
  string line;
  if (!std::getline(std::cin, line))
    return 2;
  auto settings = json::parse(line);
  const auto voice = settings.at("voice").get<string>();
  const auto language = settings.at("language").get<string>();
  const auto style = settings.at("style").get<string>();
  const float speed = settings.at("speed").get<float>();
  const int batch = settings.at("batch_frames").get<int>();
  if (!(speed >= 0.8f && speed <= 1.5f) || batch < 1 || batch > 2 * rate / samples)
    return 2;
  const bool tech = style == "technical";
  if (!tech && style != "natural" && !(large && style == "custom"))
    return 2;
  const string instructions = !large ? ""
                              : style == "custom"
                                  ? settings.at("instructions").get<string>()
                              : tech ? technical
                                     : natural;
  std::ifstream file(fs::canonical(argv[0]).parent_path() / "voices.json");
  const auto profiles = json::parse(file).at(size).at(voice);
  // Resolve the reference once, including for retries and mixed-language text.
  const auto &styles =
      profiles.contains(language) ? profiles.at(language) : profiles;
  const auto &profile = styles.at(tech ? "technical" : "natural");
  const auto lead = profile.at("lead").get<string>();
  const auto ref = profile.at("codes").get<std::vector<int32_t>>();
  if (ref.empty() || ref.size() % books || ref.size() > 512 * books)
    return 3;
  while (std::getline(std::cin, line)) {
    auto request = json::parse(line);
    auto text = request.at(0).get<string>();
    SamplingConfig sampling;
    sampling.seed = request.at(1).get<uint64_t>();
    auto prompt = model.BuildPrompt(lead + text, voice, language, instructions);
    prompt.reference = ref;
    vx::Stream stream(decoder, ref, batch);
    Tempo tempo(speed);
    vx::Quality quality;
    std::vector<std::vector<float>> leading;
    auto emit = [&](std::vector<float> pcm) {
      if (pcm.empty())
        return;
      quality.check(pcm);
      // Keep an all-silent attempt out of the playback queue. Preserve
      // natural leading pauses on success, in normal-sized PCM packets.
      if (!quality.started()) {
        leading.push_back(std::move(pcm));
        return;
      }
      for (auto &part : leading)
        tempo.write(std::move(part));
      leading.clear();
      tempo.write(std::move(pcm));
    };
    uint32_t frames = 0;
    try {
      // Leave room for the prefix, slow voices and spoken numbers. A short
      // piece need not run for the full 96 s if it never emits EOS.
      const int limit = std::clamp<int>(12 * prompt.text_ids.size(), 200, 1200);
      auto end = model.Generate(prompt, sampling, limit, false,
                                [&](const mlx::core::array &codes) {
                                  ++frames;
                                  quality.generated(codes.data<int32_t>()[0]);
                                  emit(stream.push(codes));
                                });
      if (end != omni_common::FinishReason::kStop)
        throw vx::Failure::Limit;
      emit(stream.flush());
      quality.finish();
      tempo.finish();
    } catch (vx::Failure reason) {
      // A failed attempt ends here, without a zero-length success marker.
      // The host knows whether any audio was already committed to playback.
      const uint32_t report[] = {UINT32_MAX, uint32_t(reason), frames};
      std::cout.write(reinterpret_cast<const char *>(report), sizeof(report));
      if (!std::cout.flush())
        return 5;
    }
  }
  return std::cin.eof() ? 0 : 5;
} catch (const std::exception &) {
  // Neither selected text nor model paths go to the host log.
  return 1;
}
