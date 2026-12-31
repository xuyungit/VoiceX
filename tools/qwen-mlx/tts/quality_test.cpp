#include "quality.h"
#include <cassert>
#include <limits>

using namespace vx;

void feed(Quality &q, int frames, float level, bool repeat = false) {
  std::vector<float> pcm(Quality::samples, level);
  for (int i = 0; i < frames; ++i) {
    q.generated(repeat ? 42 : i);
    q.check(pcm);
  }
}

template <class F> void expect(Failure failure, F run) {
  try {
    run();
    assert(false);
  } catch (Failure actual) {
    assert(actual == failure);
  }
}

int main() {
  Quality speech;
  feed(speech, 39, 0);
  assert(!speech.started());
  feed(speech, 80, 0.1f, true);
  feed(speech, 39, 0);
  speech.finish();

  Quality deep, loop, quiet, invalid;
  feed(deep, 39, 0);
  expect(Failure::Silent, [&] { feed(deep, 1, 0); });
  feed(loop, 39, 0.002f, true);
  expect(Failure::Loop, [&] { feed(loop, 1, 0.002f, true); });
  feed(quiet, 74, 0.002f);
  expect(Failure::Silent, [&] { quiet.finish(); });
  expect(Failure::Silent, [&] { feed(quiet, 1, 0.002f); });
  expect(Failure::Invalid, [&] {
    feed(invalid, 1, std::numeric_limits<float>::quiet_NaN());
  });
}
