#pragma once

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <deque>
#include <unordered_map>
#include <vector>

namespace vx {
// Values are part of the worker protocol. Check the 80 ms codec frames before
// Sonic or the user's output gain can change their duration or energy.
enum class Failure : uint32_t { Silent = 1, Loop, Limit, Invalid };

class Quality {
  std::deque<int32_t> pending;
  std::unordered_map<int32_t, int> quietCodes;
  int quiet = 0, deep = 0, peak = 0;
  bool audible = false;

public:
  static constexpr int samples = 1920;
  void generated(int32_t code) { pending.push_back(code); }

  // Decode may deliver fewer frames than have been generated. Associate each
  // decoded frame with its own first code, including the tail from Finish().
  void check(const std::vector<float> &pcm) {
    if (pcm.size() % samples || pcm.size() / samples > pending.size())
      throw Failure::Invalid;
    for (size_t i = 0; i < pcm.size(); i += samples) {
      const auto code = pending.front();
      pending.pop_front();
      double power = 0;
      for (int j = 0; j < samples; ++j)
        power += pcm[i + j] * pcm[i + j];
      power /= samples;
      if (!std::isfinite(power))
        throw Failure::Invalid;
      if (power >= 1e-5) { // -50 dBFS
        audible = true;
        quiet = deep = peak = 0;
        quietCodes.clear();
        continue;
      }
      ++quiet;
      deep = power < 1e-6 ? deep + 1 : 0;
      peak = std::max(peak, ++quietCodes[code]);
      // A repeated code alone can be valid speech. Allow ordinary pauses,
      // but stop a quiet loop or deep silence at 3.2 s, any quiet run at 6 s.
      if (quiet >= 40 && peak * 2 >= quiet)
        throw Failure::Loop;
      if (deep >= 40 || quiet >= 75)
        throw Failure::Silent;
    }
  }
  bool started() const { return audible; }
  void finish() const {
    if (!pending.empty())
      throw Failure::Invalid;
    if (!audible)
      throw Failure::Silent;
  }
};
} // namespace vx
