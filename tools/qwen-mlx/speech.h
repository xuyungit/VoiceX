// Silero v6.2 on CPU using the transcribe.cpp 0.6.0 C ABI.
#pragma once
#include <filesystem>
#include <stdexcept>
#include <string>
#include <vector>
namespace speech {
struct Load {
  size_t size;
  int backend;
  void *device;
  bool no_mmap, metadata;
};
struct Params {
  size_t size;
  double threshold, low;
  int speech, silence, padding, max;
};
struct Session {
  size_t size;
  int threads;
};
struct Result {
  size_t size;
  int n;
  int64_t first;
  int segments;
};
extern "C" {
size_t transcribe_abi_struct_size(int);
int transcribe_init_backends(const char *);
void transcribe_model_load_params_init(Load *);
int transcribe_model_load_file(const char *, const Load *, void **);
void transcribe_model_free(void *);
void transcribe_vad_session_params_init(Session *);
int transcribe_vad_session_init(void *, const Session *, void **);
void transcribe_vad_session_free(void *);
void transcribe_vad_params_init(Params *);
void transcribe_vad_result_init(Result *);
int transcribe_vad_run(void *, const float *, int, const Params *);
int transcribe_vad_get_result(void *, Result *);
const float *transcribe_vad_probs(void *);
}
inline void check(int status) {
  if (status)
    throw std::runtime_error("VAD status " + std::to_string(status));
}
class Detector {
  void *model = nullptr;
  void *session = nullptr;
  Params options{};

public:
  explicit Detector(const std::filesystem::path &root) {
    if (transcribe_abi_struct_size(0) != sizeof(Load) ||
        transcribe_abi_struct_size(25) != sizeof(Session) ||
        transcribe_abi_struct_size(26) != sizeof(Params) ||
        transcribe_abi_struct_size(27) != sizeof(Result))
      throw std::runtime_error("transcribe.cpp ABI mismatch");
    check(transcribe_init_backends(root.c_str()));
    Load cfg{};
    transcribe_model_load_params_init(&cfg);
    cfg.backend = 1;
    check(transcribe_model_load_file(
        (root / "silero-vad-v6.2-F32.gguf").c_str(), &cfg, &model));
    Session s{};
    transcribe_vad_session_params_init(&s);
    s.threads = 1;
    check(transcribe_vad_session_init(model, &s, &session));
    transcribe_vad_params_init(&options);
    options.threshold = 0.35;
    options.speech = 120;
    options.silence = 100;
    options.padding = 200;
  }
  std::vector<float> scores(const std::string &bytes) {
    std::vector<float> pcm;
    for (size_t i = 0; i + 1 < bytes.size(); i += 2)
      pcm.push_back(int16_t(uint8_t(bytes[i]) | uint8_t(bytes[i + 1]) << 8) /
                    32768.0f);
    check(transcribe_vad_run(session, pcm.data(), int(pcm.size()), &options));
    Result result{};
    transcribe_vad_result_init(&result);
    check(transcribe_vad_get_result(session, &result));
    // Only reject a window when every frame has low probability. This is
    // intentionally more permissive than minimum-duration segmentation.
    const auto p = transcribe_vad_probs(session);
    return {p, p + result.n};
  }
  bool voiced(const std::string &bytes) {
    for (float p : scores(bytes))
      if (p >= options.threshold)
        return true;
    return false;
  }
  ~Detector() {
    transcribe_vad_session_free(session);
    transcribe_model_free(model);
  }
};
} // namespace speech
