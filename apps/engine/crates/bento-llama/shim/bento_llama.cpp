// Minimal C surface over llama.cpp for the `bento-llama` crate: load one embedding model, embed one text with
// mean pooling, free. Mirrors what llama-server does for /v1/embeddings (tokenize with special tokens, one
// sequence, pooled embedding) so a phone computes the same vector as the desktop.
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

#include "llama.h"

struct bento_llama {
    llama_model * model = nullptr;
    llama_context * ctx = nullptr;
    int32_t n_embd = 0;
    uint32_t n_ctx = 0;
};

static void quiet_log(ggml_log_level, const char *, void *) {}

static void init_once() {
    static std::once_flag flag;
    std::call_once(flag, [] {
        llama_log_set(quiet_log, nullptr);
        llama_backend_init();
    });
}

static void set_error(char * err, size_t err_len, const std::string & message) {
    if (err == nullptr || err_len == 0) {
        return;
    }
    std::strncpy(err, message.c_str(), err_len - 1);
    err[err_len - 1] = '\0';
}

extern "C" {

bento_llama * bento_llama_open(const char * path, int32_t n_threads, uint32_t n_ctx, bool repack, char * err,
                               size_t err_len) {
    init_once();
    llama_model_params mparams = llama_model_default_params();
    mparams.n_gpu_layers = 0;
    mparams.use_extra_bufts = repack;
    llama_model * model = llama_model_load_from_file(path, mparams);
    if (model == nullptr) {
        set_error(err, err_len, "the model could not be loaded");
        return nullptr;
    }
    llama_context_params cparams = llama_context_default_params();
    cparams.n_ctx = n_ctx;
    cparams.n_batch = n_ctx;
    cparams.n_ubatch = n_ctx;
    cparams.n_seq_max = 1;
    cparams.n_threads = n_threads;
    cparams.n_threads_batch = n_threads;
    cparams.embeddings = true;
    cparams.pooling_type = LLAMA_POOLING_TYPE_MEAN;
    cparams.no_perf = true;
    llama_context * ctx = llama_init_from_model(model, cparams);
    if (ctx == nullptr) {
        llama_model_free(model);
        set_error(err, err_len, "the inference context could not be created");
        return nullptr;
    }
    auto * handle = new bento_llama();
    handle->model = model;
    handle->ctx = ctx;
    handle->n_embd = llama_model_n_embd_out(model);
    handle->n_ctx = llama_n_ctx(ctx);
    return handle;
}

int32_t bento_llama_dims(const bento_llama * handle) {
    return handle == nullptr ? 0 : handle->n_embd;
}

// Returns the number of floats written (the model's dims), or a negative code:
// -1 bad arguments, -2 tokenization failed, -3 empty input, -4 inference failed, -5 no pooled output.
// Texts longer than the context keep their first n_ctx tokens.
int32_t bento_llama_embed(bento_llama * handle, const char * text, size_t text_len, float * out, size_t out_len) {
    if (handle == nullptr || text == nullptr || out == nullptr || out_len < (size_t) handle->n_embd) {
        return -1;
    }
    const llama_vocab * vocab = llama_model_get_vocab(handle->model);
    std::vector<llama_token> tokens(text_len + 8);
    int32_t n = llama_tokenize(vocab, text, (int32_t) text_len, tokens.data(), (int32_t) tokens.size(), true, true);
    if (n < 0) {
        tokens.resize((size_t) -n);
        n = llama_tokenize(vocab, text, (int32_t) text_len, tokens.data(), (int32_t) tokens.size(), true, true);
        if (n < 0) {
            return -2;
        }
    }
    tokens.resize((size_t) n);
    if (tokens.empty()) {
        return -3;
    }
    if (tokens.size() > handle->n_ctx) {
        tokens.resize(handle->n_ctx);
    }
    llama_memory_clear(llama_get_memory(handle->ctx), true);
    llama_batch_ext * batch = llama_batch_ext_init(handle->ctx);
    if (batch == nullptr) {
        return -4;
    }
    for (size_t i = 0; i < tokens.size(); ++i) {
        const int32_t idx = llama_batch_ext_add_token(batch, 0, tokens[i]);
        const llama_pos pos = (llama_pos) i;
        if (idx < 0 || !llama_batch_ext_set_pos(batch, idx, &pos) || !llama_batch_ext_set_output_embd(batch, idx, true)) {
            llama_batch_ext_free(batch);
            return -4;
        }
    }
    const int32_t status = llama_process(handle->ctx, LLAMA_PROCESS_TYPE_DECODE, batch);
    llama_batch_ext_free(batch);
    if (status != 0) {
        return -4;
    }
    const float * embd = llama_get_embeddings_seq(handle->ctx, 0);
    if (embd == nullptr) {
        return -5;
    }
    std::memcpy(out, embd, sizeof(float) * (size_t) handle->n_embd);
    return handle->n_embd;
}

void bento_llama_close(bento_llama * handle) {
    if (handle == nullptr) {
        return;
    }
    llama_free(handle->ctx);
    llama_model_free(handle->model);
    delete handle;
}

}  // extern "C"
