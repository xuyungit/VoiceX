#pragma once

#include "hints.h"
#include <CoreFoundation/CoreFoundation.h>
#include <algorithm>
#include <cstdint>
#include <sstream>
#include <string>
#include <vector>

namespace vx {
using Text = std::u32string;
inline Text compact(const std::string &s) {
  const auto letters = CFCharacterSetGetPredefined(kCFCharacterSetAlphaNumeric);
  auto text = CFStringCreateMutable(nullptr, 0);
  CFStringAppendCString(text, s.c_str(), kCFStringEncodingUTF8);
  CFStringNormalize(text, kCFStringNormalizationFormKC);
  CFStringLowercase(text, nullptr);
  Text out;
  for (CFIndex i = 0; i < CFStringGetLength(text); ++i) {
    auto c = CFStringGetCharacterAtIndex(text, i);
    if (CFCharacterSetIsCharacterMember(letters, c))
      out.push_back(c);
  }
  CFRelease(text);
  return out;
}

struct Word {
  Text spelling;
  std::string sound;
};
struct Hit {
  size_t start, end;
  const Word *term;
};
struct Dictionary {
  std::vector<Word> words;
  explicit Dictionary(const std::string &context) {
    std::istringstream lines(context);
    for (std::string s; std::getline(lines, s);) {
      auto spelling = compact(s);
      if (!spelling.empty())
        words.push_back({spelling, key(s)});
    }
  }
  std::vector<Hit> find(const Text &text) const {
    std::vector<Hit> hits;
    for (size_t i = 0; i < text.size();) {
      const Word *best = nullptr;
      for (const auto &w : words) {
        if ((!best || best->spelling.size() < w.spelling.size()) &&
            text.compare(i, w.spelling.size(), w.spelling) == 0)
          best = &w;
      }
      if (!best) {
        ++i;
        continue;
      }
      hits.push_back({i, i + best->spelling.size(), best});
      i = hits.back().end;
    }
    return hits;
  }
};

// The alignment identifies additions, not substitutions such as 隐情 -> 引擎.
// Compute it only on ambiguous finals, never on the preview path.
inline std::vector<bool> additions(const Text &original, const Text &hinted) {
  const size_t n = original.size(), m = hinted.size();
  std::vector<unsigned> cost((n + 1) * (m + 1));
  auto at = [&](size_t i, size_t j) -> unsigned & {
    return cost[i * (m + 1) + j];
  };
  for (size_t i = 0; i <= n; i++)
    at(i, 0) = i;
  for (size_t j = 0; j <= m; j++)
    at(0, j) = j;
  for (size_t i = 1; i <= n; i++)
    for (size_t j = 1; j <= m; j++)
      at(i, j) =
          std::min({at(i - 1, j) + 1, at(i, j - 1) + 1,
                    at(i - 1, j - 1) + (original[i - 1] != hinted[j - 1])});
  std::vector<bool> inserted(m);
  size_t i = n, j = m;
  while (j > 0) {
    if (i &&
        at(i, j) == at(i - 1, j - 1) + (original[i - 1] != hinted[j - 1])) {
      --i;
      --j;
    } else if (at(i, j) == at(i, j - 1) + 1)
      inserted[--j] = true;
    else
      --i;
  }
  return inserted;
}

struct Audit {
  Text text;
  std::vector<Hit> hits;
  Audit(const Dictionary &d, const std::string &result)
      : text(compact(result)), hits(d.find(text)) {}
  // Candidate lists can occur at the beginning, inside a sentence or at the
  // end.
  bool needs_check() const { return !hits.empty(); }
  bool echo(const std::string &plain) const {
    const Text base = compact(plain);
    if (base == text || hits.empty())
      return false;
    if (base.empty())
      return true;
    const auto phonetic = key(plain);
    auto added = additions(base, text);
    size_t prevEnd = 0, unsupported = 0;
    for (const auto &h : hits) {
      if (h.start != prevEnd)
        unsupported = 0;
      prevEnd = h.end;
      const auto width = h.end - h.start;
      const auto extra =
          std::count(added.begin() + h.start, added.begin() + h.end, true);
      // An entire inserted phrase, even when the same word was actually said
      // elsewhere.
      if (extra == width && (width >= 2 || text.size() == width))
        return true;
      if (base.find(h.term->spelling) != Text::npos ||
          (!h.term->sound.empty() &&
           phonetic.find(h.term->sound) != std::string::npos)) {
        unsupported = 0;
        continue;
      }
      // Short noisy input can make an entire prompt collapse to one item.
      // Require independent speech evidence before accepting that item alone.
      if (width == text.size() && (base.size() * 2 <= width || base == U"嗯" ||
                                   base == U"呃" || base == U"啊"))
        return true;
      if (++unsupported >= 2)
        return true;
      if (width >= 3 && extra * 3 >= width * 2 &&
          text.size() >= base.size() + extra)
        return true;
    }
    return false;
  }
};
} // namespace vx
