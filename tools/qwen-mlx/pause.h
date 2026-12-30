#pragma once
#include "speech.h"
#include <cstring>
#include <limits>
namespace pause_cut {
// Use only audio already received, incl. one second of VAD warm-up.
constexpr size_t rate = 16000;
struct Boundary {
  size_t at = 0, width = 0;
};
inline Boundary choose(speech::Detector &vad, const std::string &pcm,
                       size_t first, size_t last) {
  const size_t base = first - rate;
  const auto p = vad.scores(pcm.substr(2 * base, 2 * (last - base)));
  Boundary best;
  size_t start = 0;
  // Only consider complete 32 ms frames. A low run at the right edge
  // is usable once >=320ms has been observed, even if it is still growing.
  auto consider = [&](size_t end) {
    if (start && end >= start + rate * 3 / 10 && end - start > best.width)
      best = {start + (end - start) / 2, end - start};
    start = 0;
  };
  size_t at = base;
  for (float prob : p) {
    if (at + 512 > last)
      break;
    if (at >= first && prob < 0.35f) {
      if (!start)
        start = at;
    } else
      consider(at);
    at += 512;
  }
  consider(at);
  if (best.at)
    return best;
  // Minimize a 100 ms moving sum of squares.
  constexpr size_t width = rate / 10;
  auto energy = [&](size_t i) {
    int16_t v;
    memcpy(&v, pcm.data() + 2 * i, 2);
    return int64_t(v) * v;
  };
  int64_t sum = 0, low = std::numeric_limits<int64_t>::max();
  for (size_t i = first; i < last; ++i) {
    sum += energy(i);
    if (i >= first + width)
      sum -= energy(i - width);
    if (i + 1 >= first + width && sum < low) {
      best = {i + 1 - width / 2, width};
      low = sum;
    }
  }
  return best;
}
} // namespace pause_cut
