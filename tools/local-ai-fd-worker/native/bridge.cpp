#include "llama.h"

#include <array>
#include <cstdio>
#include <cstring>
#include <fcntl.h>
#include <memory>
#include <sys/stat.h>
#include <unistd.h>

namespace {
void discard_log(ggml_log_level, const char *, void *) {}

struct Cancellation {
    bool (*requested)(const void *);
    const void *context;
};

bool abort_decode(void *data) {
    const auto *cancel = static_cast<const Cancellation *>(data);
    return cancel->requested(cancel->context);
}

bool continue_loading(float, void *data) {
    return !abort_decode(data);
}

int generate(llama_model *model, const char *prompt, int prompt_len,
             char *answer, size_t cap, size_t *written, Cancellation &cancel) {
    auto params = llama_context_default_params();
    params.n_ctx = 256;
    params.n_batch = 64;
    params.n_ubatch = 64;
    params.n_threads = 2;
    params.n_threads_batch = 2;
    params.abort_callback = abort_decode;
    params.abort_callback_data = &cancel;
    std::unique_ptr<llama_context, decltype(&llama_free)> context(
        llama_init_from_model(model, params), llama_free);
    if (!context) {
        return -1;
    }

    const auto *vocab = llama_model_get_vocab(model);
    std::array<llama_token, 64> tokens{};
    const int count = llama_tokenize(vocab, prompt, prompt_len,
                                     tokens.data(), tokens.size(), true, false);
    if (count <= 0) {
        return -1;
    }

    std::unique_ptr<llama_batch_ext, decltype(&llama_batch_ext_free)> batch(
        llama_batch_ext_init(context.get()), llama_batch_ext_free);
    std::unique_ptr<llama_sampler, decltype(&llama_sampler_free)> sampler(
        llama_sampler_init_greedy(), llama_sampler_free);
    if (!batch || !sampler) {
        return -1;
    }

    auto add = [&](llama_token token, llama_pos position, bool logits) {
        const int index = llama_batch_ext_add_token(batch.get(), 0, token);
        return index >= 0 && llama_batch_ext_set_pos(batch.get(), index, &position) &&
               llama_batch_ext_set_output_logits(batch.get(), index, logits);
    };
    for (llama_pos position = 0; position < count; ++position) {
        if (!add(tokens[position], position, position == count - 1)) {
            return -1;
        }
    }
    int generated = 0;
    size_t answer_bytes = 0;
    while (generated < 8) {
        if (llama_process(context.get(), LLAMA_PROCESS_TYPE_DECODE, batch.get()) != 0) {
            return -1;
        }
        const llama_token token = llama_sampler_sample(sampler.get(), context.get(), -1);
        if (token == LLAMA_TOKEN_NULL || llama_vocab_is_eog(vocab, token)) {
            break;
        }
        char piece[256];
        const int bytes = llama_token_to_piece(vocab, token, piece, sizeof(piece), 0, false);
        if (bytes < 0 || static_cast<size_t>(bytes) > cap - answer_bytes) {
            return -1;
        }
        std::memcpy(answer + answer_bytes, piece, bytes);
        answer_bytes += bytes;
        llama_batch_ext_clear(batch.get());
        if (!add(token, count + generated, true)) {
            return -1;
        }
        ++generated;
    }
    *written = answer_bytes;
    return answer_bytes > 0 ? generated : -1;
}
}

extern "C" int nagi_llama_generate(int fd, uint64_t expected_size, const char *prompt, int prompt_len,
                              char *answer, size_t capacity, size_t *written,
                              bool (*requested)(const void *), const void *context) {
    const int flags = fcntl(fd, F_GETFL);
    struct stat metadata {};
    if (!requested || !context || !prompt || prompt_len <= 0 || prompt_len > 8192 || !answer ||
        capacity == 0 || capacity > 16384 || !written ||
        flags < 0 || (flags & O_ACCMODE) != O_RDONLY ||
        fstat(fd, &metadata) != 0 || !S_ISREG(metadata.st_mode) ||
        metadata.st_size <= 0 || static_cast<uint64_t>(metadata.st_size) != expected_size) {
        return -1;
    }
    if (requested(context)) {
        return -1;
    }
    try {
        const int copy = fcntl(fd, F_DUPFD_CLOEXEC, 3);
        if (copy < 0) {
            return -1;
        }
        FILE *raw = fdopen(copy, "rb");
        if (!raw) {
            close(copy);
            return -1;
        }
        std::unique_ptr<FILE, decltype(&fclose)> stream(raw, fclose);
        if (fseeko(stream.get(), 0, SEEK_SET) != 0) {
            return -1;
        }
        llama_log_set(discard_log, nullptr);
        llama_backend_init();
        struct BackendCleanup {
            ~BackendCleanup() { llama_backend_free(); }
        } backend_cleanup;
        auto options = llama_model_default_params();
        options.n_gpu_layers = 0;
        options.load_mode = LLAMA_LOAD_MODE_MMAP;
        options.use_extra_bufts = false;
        Cancellation cancel{requested, context};
        options.progress_callback = continue_loading;
        options.progress_callback_user_data = &cancel;
        std::unique_ptr<llama_model, decltype(&llama_model_free)> model(
            llama_model_load_from_file_ptr(stream.get(), options), llama_model_free);
        return model ? generate(model.get(), prompt, prompt_len, answer, capacity, written, cancel) : -1;
    } catch (...) {
        return -1;
    }
}
