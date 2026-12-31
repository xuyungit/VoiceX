// VoiceX local CustomVoice worker. One immutable selection per reading,
// one JSON string per piece. stdout carries count-prefixed mono f32 PCM.
#include "qwen3_tts/qwen3_tts_model.h"
#include "sonic.h"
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
constexpr int samples = 1920;
constexpr auto natural =
    "用平稳、克制的语气朗读，语速适中，重音轻，句尾自然收住。";
constexpr auto technical =
    "以工程师核对参数时的平直语气，清晰、连贯地读出技术文档。音高起伏小，重音轻"
    "，语速稍快，句间短停顿，句末直接收音。";

SamplingConfig sampler(bool large) {
  SamplingConfig sampling;
  sampling.seed = 470;
  if (large) {
    sampling.talker = sampling.code_predictor = {0.6f, 50, 0.85f};
  }
  return sampling;
}

// Only used by the external packaging tool. Cut at a quiet gap inside the
// synthetic utterance, before the final cadence, to avoid priming an EOS.
json prepare(const Qwen3TtsModel &model, bool large) {
  json profiles;
  for (const string voice : {"Serena", "Vivian", "Uncle_Fu"}) {
    for (bool tech : {false, true}) {
      const string lead = tech ? "以下是本次测量的技术说明。"
                               : "下面一起来看看今天的主要内容。";
      const string tail = tech ? "请按照操作步骤依次核对各项数据。"
                               : "我们先从一个简单的例子开始，了解这个问题。";
      auto prompt =
          model.BuildPrompt(lead + tail, voice, "Chinese",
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
      auto status = model.Generate(prompt, sampler(tech && large), 520, false,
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
    if (!sonicWriteFloatToStream(stream.get(), pcm.data(), pcm.size()))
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
    std::cout << prepare(model, large).dump() << std::endl;
    return 0;
  }
  string line;
  if (!std::getline(std::cin, line))
    return 2;
  auto settings = json::parse(line);
  const auto voice = settings.at("voice").get<string>();
  const auto style = settings.at("style").get<string>();
  const float speed = settings.at("speed").get<float>();
  if (!(speed >= 0.8f && speed <= 1.5f))
    return 2;
  const bool tech = style == "technical";
  if (!tech && style != "natural" && !(large && style == "custom"))
    return 2;
  const string instructions = !large ? ""
                              : style == "custom"
                                  ? settings.at("instructions").get<string>()
                              : tech ? technical
                                     : natural;
  // The 1.7B Serena preset kept a more consistent identity across styles
  // using the original anchor and changing the instruction alone.
  const bool match = tech && !(large && voice == "Serena");
  std::ifstream file(fs::canonical(argv[0]).parent_path() / "voices.json");
  const auto profile =
      json::parse(file).at(size).at(voice).at(match ? "technical" : "natural");
  const auto lead = profile.at("lead").get<string>();
  const auto ref = profile.at("codes").get<std::vector<int32_t>>();
  if (ref.empty() || ref.size() % books || ref.size() > 512 * books)
    return 3;
  while (std::getline(std::cin, line)) {
    auto text = json::parse(line).get<string>();
    auto prompt =
        model.BuildPrompt(lead + text, voice, "Chinese", instructions);
    prompt.reference = ref;
    SpeechStream stream(decoder, true);
    stream.reference = ref;
    Tempo tempo(speed);
    int frames = 0;
    auto end = model.Generate(prompt, sampler(large), 1200, false,
                              [&](const mlx::core::array &codes) {
                                ++frames;
                                tempo.write(stream.Push(codes));
                              });
    if (!frames || end != omni_common::FinishReason::kStop)
      return 4;
    tempo.write(stream.Finish());
    tempo.finish();
  }
  return std::cin.eof() ? 0 : 5;
} catch (const std::exception &) {
  // Neither selected text nor model paths go to the host log.
  return 1;
}
