#pragma once
#include "guard.h"
#include "nlohmann/json.hpp"
#include <iostream>
#include <set>

namespace vx {
// One worker per recording. Decode scheduling serializes updates to matched.
inline int rollback = 0, seconds = 0, refresh_ms = 0;
inline std::string prompt;
inline bool matched_only = false;
inline std::set<std::string> matched;
inline void read() {
  std::string line;
  if (!std::getline(std::cin, line))
    throw std::runtime_error("session required");
  auto config = nlohmann::json::parse(line);
  rollback = config.at("rollback").get<int>();
  seconds = config.at("segment_seconds").get<int>();
  refresh_ms = config.at("refresh_ms").get<int>();
  if (refresh_ms < 100 || refresh_ms > 2000)
    throw std::invalid_argument("invalid preview interval");
  if (rollback < 1 || rollback > 32 || seconds < 1 || seconds > 60)
    throw std::invalid_argument("invalid session parameters");
  prompt = config.at("context").get<std::string>();
  if (prompt.find("<|") != std::string::npos)
    throw std::invalid_argument("reserved token");
  prepare(prompt);
  matched_only = config.value("matched_only", false);
}
inline std::string preview(const std::string &pending) {
  auto selected = hints(pending);
  if (!selected.empty()) {
    std::istringstream lines(selected);
    for (std::string w; std::getline(lines, w);)
      matched.insert(w);
  }
  return selected;
}
inline std::string final_context(const std::string &pending) {
  if (prompt.empty())
    return {};
  // Include the last draft even if recording stopped before the next refresh.
  preview(pending);
  std::string selected;
  if (matched_only) {
    for (const auto &t : terms)
      if (matched.count(t.word)) {
        if (!selected.empty())
          selected.push_back('\n');
        selected += t.word;
      }
  }
  return matched_only ? selected : prompt;
}
} // namespace vx
