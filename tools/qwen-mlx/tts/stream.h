#pragma once

#include "qwen3_tts/qwen3_tts_codec.h"
#include <mlx/memory.h>

namespace vx {
// One attempt owns the decoder state. Only undelivered frames accumulate.
class Stream {
  const qwen3_tts::SpeechDecoder &decoder;
  const std::vector<int32_t> &reference;
  const int batch;
  qwen3_tts::DecoderState state;
  std::vector<mlx::core::array> pending;

public:
  Stream(const qwen3_tts::SpeechDecoder &decoder,
         const std::vector<int32_t> &reference, int batch)
      : decoder(decoder), reference(reference), batch(batch) {}

  std::vector<float> push(const mlx::core::array &frame) {
    pending.push_back(frame);
    if (static_cast<int>(pending.size()) < batch)
      return {};
    return flush();
  }

  std::vector<float> flush() {
    namespace mx = mlx::core;
    if (pending.empty())
      return {};
    auto codes = mx::stack(pending, 0);
    pending.clear();
    const int samples = codes.shape(0) * decoder.samples_per_frame();
    if (state.position == 0) {
      // Preserve the existing preset prefix once. It is never played.
      constexpr int presetFrames = 25;
      const int books = decoder.codebook_count();
      const int count = std::min(presetFrames, int(reference.size()) / books);
      auto start = reference.end() - count * books;
      codes = mx::concatenate(
          {mx::array(start, {count, books}, mx::int32), codes}, 0);
    }
    const auto pcm = decoder.Decode(codes, state);
    mx::eval(pcm);
    const auto *end = pcm.data<float>() + pcm.size();
    std::vector<float> result(end - samples, end);
    mx::clear_cache();
    return result;
  }
};
} // namespace vx
