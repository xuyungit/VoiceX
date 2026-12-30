#pragma once
#include <CoreFoundation/CoreFoundation.h>
#include <algorithm>
#include <cctype>
#include <sstream>
#include <stdexcept>
#include <string>
#include <vector>
namespace vx {
// Select candidates from the uncommitted hypothesis only. Never rewrite text.
struct Term {
  std::string word, key;
  bool latin;
};
inline std::vector<Term> terms;
inline std::string key(const std::string &s) {
  auto text = CFStringCreateMutable(nullptr, 0);
  CFStringAppendCString(text, s.c_str(), kCFStringEncodingUTF8);
  CFStringTransform(text, nullptr, kCFStringTransformMandarinLatin, false);
  CFStringTransform(text, nullptr, kCFStringTransformStripDiacritics, false);
  std::string out;
  for (CFIndex i = 0; i < CFStringGetLength(text); ++i) {
    auto c = CFStringGetCharacterAtIndex(text, i);
    if (c < 128 && std::isalnum(c))
      out.push_back(std::tolower(c));
  }
  CFRelease(text);
  return out;
}
inline void prepare(const std::string &prompt) {
  std::istringstream lines(prompt);
  for (std::string word; std::getline(lines, word);) {
    bool latin = std::all_of(word.begin(), word.end(),
                             [](unsigned char c) { return c < 128; });
    auto k = key(word);
    if (k.size() >= 3 && (latin || word.size() >= 6))
      terms.push_back({word, k, latin});
  }
}
inline std::string hints(const std::string &pending) {
  if (pending.empty() || terms.empty())
    return {};
  auto s = key(pending);
  std::string selected;
  int count = 0;
  for (const auto &t : terms) {
    if (s.find(t.key) == std::string::npos &&
        !(t.latin && s.find(t.key.substr(0, 3)) != std::string::npos))
      continue;
    if (count++)
      selected.push_back('\n');
    selected += t.word;
    if (count == 3)
      break;
  }
  return selected;
}
} // namespace vx
