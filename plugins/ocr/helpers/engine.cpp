#include "ocr.h"
#define ORT_API_MANUAL_INIT
#include <onnxruntime_cxx_api.h>
#include <bit>
#include <cmath>
#include <filesystem>
#include <sstream>

struct Box {
    int left, top, right, bottom;
    int width() const { return right - left; }
    int height() const { return bottom - top; }
};

// 两个模型都接受归一化的 BGR 平面。直接从选区双线性采样，识别时只给右侧补零。
static Ort::Value infer(Ort::Session& session, const Image& image, Box box, int w, int h, int stride) {
    std::vector<float> input(size_t(stride) * h * 3);
    for (int y = 0; y < h; ++y) {
        float sy = std::max(0.f, (y + .5f) * box.height() / h - .5f);
        int y0 = int(sy) + box.top, y1 = std::min(y0 + 1, box.bottom - 1);
        for (int x = 0; x < w; ++x) {
            float sx = std::max(0.f, (x + .5f) * box.width() / w - .5f);
            int x0 = int(sx) + box.left, x1 = std::min(x0 + 1, box.right - 1);
            for (int c = 0; c < 3; ++c) {
                float a = std::lerp(float(image.pixel(x0, y0)[c]), float(image.pixel(x1, y0)[c]), sx - int(sx));
                float b = std::lerp(float(image.pixel(x0, y1)[c]), float(image.pixel(x1, y1)[c]), sx - int(sx));
                input[(c * h + y) * stride + x] = std::lerp(a, b, sy - int(sy)) / 127.5f - 1.f;
            }
        }
    }
    auto mem = Ort::MemoryInfo::CreateCpu(OrtArenaAllocator, OrtMemTypeDefault);
    int64_t shape[] = {1, 3, h, stride};
    auto tensor = Ort::Value::CreateTensor<float>(mem, input.data(), input.size(), shape, 4);
    Ort::AllocatorWithDefaultOptions alloc;
    auto in = session.GetInputNameAllocated(0, alloc);
    auto out = session.GetOutputNameAllocated(0, alloc);
    const char *inName = in.get(), *outName = out.get();
    auto values = session.Run(Ort::RunOptions{nullptr}, &inName, &tensor, 1, &outName, 1);
    return std::move(values.front());
}

static std::vector<Box> detect(Ort::Session& session, const Image& image) {
    // 窄条截图按短边放大会产生巨型张量，限制放大率和最长边后再对齐模型步幅。
    float scale = std::min(2048.f / std::max(image.w, image.h),
                           std::clamp(736.f / std::min(image.w, image.h), 1.f, 3.f));
    int w = 32 * std::max(1, int(std::round(image.w * scale / 32)));
    int h = 32 * std::max(1, int(std::round(image.h * scale / 32)));
    auto output = infer(session, image, {0, 0, image.w, image.h}, w, h, w);
    auto dims = output.GetTensorTypeAndShapeInfo().GetShape();
    if (dims.size() < 2 || dims.back() != w || dims[dims.size() - 2] != h) throw Recognition;
    auto pred = output.GetTensorData<float>();

    // 延续原型的 DB 后处理：2×2 膨胀、四邻域连通域和按面积/周长扩框。
    Bytes mask(size_t(w) * h);
    for (int y = 0; y < h; ++y) {
        for (int x = 0; x < w; ++x) {
            int i = y * w + x;
            if (pred[i] <= .3f) continue;
            mask[i] = 1;
            if (x) mask[i - 1] = 1;
            if (y) mask[i - w] = 1;
            if (x && y) mask[i - w - 1] = 1;
        }
    }
    std::vector<int> stack;
    std::vector<Box> boxes;
    auto visit = [&](int i) {
        if (mask[i]) {
            mask[i] = 0;
            stack.push_back(i);
        }
    };
    for (int start = 0; start < w * h; ++start) {
        if (!mask[start]) continue;
        int left = w, top = h, right = 0, bottom = 0, area = 0;
        double sum = 0;
        visit(start);
        while (!stack.empty()) {
            int i = stack.back(), x = i % w, y = i / w;
            stack.pop_back();
            ++area;
            sum += pred[i];
            left = std::min(left, x);
            right = std::max(right, x + 1);
            top = std::min(top, y);
            bottom = std::max(bottom, y + 1);
            if (x) visit(i - 1);
            if (x + 1 < w) visit(i + 1);
            if (y) visit(i - w);
            if (y + 1 < h) visit(i + w);
        }
        int bw = right - left, bh = bottom - top;
        if (bw < 3 || bh < 3 || area < 8 || sum < area * .5) continue;
        float pad = bw * bh * .8f / (bw + bh);
        boxes.push_back({
            std::max(0, int((left - pad) * image.w / w)),
            std::max(0, int((top - pad) * image.h / h)),
            std::min(image.w, int(std::ceil((right + pad) * image.w / w))),
            std::min(image.h, int(std::ceil((bottom + pad) * image.h / h))),
        });
        if (boxes.size() > 256) throw TooLarge;
    }
    // 检测器可能拆开同一行的几个词，合并后只推理一次，保留词间的原始空白。
    std::sort(boxes.begin(), boxes.end(), [](Box a, Box b) { return a.top + a.bottom < b.top + b.bottom; });
    std::vector<Box> lines;
    for (auto box : boxes) {
        if (!lines.empty()) {
            auto& last = lines.back();
            int overlap = std::min(last.bottom, box.bottom) - std::max(last.top, box.top);
            if (overlap > .45f * std::min(last.height(), box.height())) {
                last = {std::min(last.left, box.left), std::min(last.top, box.top),
                        std::max(last.right, box.right), std::max(last.bottom, box.bottom)};
                continue;
            }
        }
        lines.push_back(box);
    }
    return lines;
}

struct Token {
    int id;
    float x;
    bool space = false;
};

static void restore_spaces(const Image& image, Box box, std::vector<Token>& tokens) {
    // 取检测框上下沿估算底色，深色界面的浅字和浅色界面的深字都按与底色的反差计入。
    auto light = [&](int x, int y) {
        auto p = image.pixel(box.left + x, y);
        return p[0] + p[1] + p[2];
    };
    int background = 0;
    for (int x = 0; x < box.width(); ++x)
        background += light(x, box.top) + light(x, box.bottom - 1);
    background /= 2 * box.width();

    // 以实际墨迹宽度区分字内间隙和词间空格；整行只求一次中位数。
    std::vector<int> gaps, centers;
    int prev = -1, top = box.bottom, bottom = box.top;
    for (int x = 0; x < box.width(); ++x) {
        int ink = 0;
        for (int y = box.top; y < box.bottom; ++y) {
            if (std::abs(light(x, y) - background) > 3 * 55) {
                ++ink;
                top = std::min(top, y);
                bottom = std::max(bottom, y);
            }
        }
        if (ink < 2) continue;
        if (prev >= 0 && x - prev > 1) {
            gaps.push_back(x - prev - 1);
            centers.push_back((prev + x + 1) / 2);
        }
        prev = x;
    }
    if (gaps.empty()) return;
    auto sorted = gaps;
    auto mid = sorted.begin() + sorted.size() / 2;
    std::nth_element(sorted.begin(), mid, sorted.end());
    // 检测框上下留白随模型变化。至少留出实际字高的 3/8，避免把窄数字 1 两侧误判为空格。
    int threshold = std::max({5, ((bottom - top + 1) * 3 + 7) / 8, *mid * 2, *mid + 3});
    size_t t = 0;
    for (size_t i = 0; i < gaps.size(); ++i) {
        if (gaps[i] < threshold) continue;
        while (t < tokens.size() && tokens[t].x < centers[i]) ++t;
        if (t && t < tokens.size()) tokens[t - 1].space = true;
    }
}

static std::string read_line(Ort::Session& session, const Image& image, Box box,
                             const std::vector<std::string>& dict) {
    int w = (48 * box.width() + box.height() - 1) / box.height();
    if (w > 8192) throw TooLarge;
    int stride = std::max(w, 320);
    auto output = infer(session, image, box, w, 48, stride);
    auto dims = output.GetTensorTypeAndShapeInfo().GetShape();
    if (dims.size() != 3 || dims[0] != 1 || dims[1] < 1 || dims[2] < 2) throw Recognition;
    auto pred = output.GetTensorData<float>();
    std::vector<Token> tokens;
    // CTC 的 0 是空白；相同类别仅在中间有空白时才重复输出。
    int previous = 0;
    for (int t = 0; t < dims[1]; ++t) {
        auto row = pred + t * dims[2];
        int id = int(std::max_element(row, row + dims[2]) - row);
        if (size_t(id) >= dict.size()) throw Recognition;
        if (id && id != previous) tokens.push_back({id, (t + .5f) * stride / dims[1] * box.width() / w});
        previous = id;
    }
    restore_spaces(image, box, tokens);
    std::string text;
    for (size_t i = 0; i < tokens.size(); ++i) {
        text += dict[tokens[i].id];
        if (tokens[i].space && i + 1 < tokens.size() &&
            dict[tokens[i].id] != " " && dict[tokens[i + 1].id] != " ") text += ' ';
    }
    return text;
}

std::string recognize(const Image& image, const Bytes& det, const Bytes& rec) {
    // 默认 DLL 搜索会拆开带分号的插件路径，误用 Windows 内置的旧版 ORT。
    // 只在推理时按辅助程序的绝对路径加载，运行库与本次单任务进程同寿命。
    wchar_t exe[32768];
    DWORD n = GetModuleFileNameW(nullptr, exe, DWORD(std::size(exe)));
    if (!n || n >= std::size(exe)) throw Failed;
    auto path = std::filesystem::path(exe).parent_path() / L"onnxruntime.dll";
    auto dll = LoadLibraryExW(path.c_str(), nullptr, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!dll) throw Failed;
    auto base = std::bit_cast<decltype(&OrtGetApiBase)>(GetProcAddress(dll, "OrtGetApiBase"));
    auto api = base ? base()->GetApi(ORT_API_VERSION) : nullptr;
    if (!api) throw Failed;
    Ort::InitApi(api);
    try {
        Ort::Env env(ORT_LOGGING_LEVEL_ERROR, "island-ocr");
        Ort::SessionOptions options;
        options.SetIntraOpNumThreads(2);
        std::vector<Box> lines;
        {
            Ort::Session detector(env, det.data(), det.size(), options);
            progress(2, 0, 0);
            lines = detect(detector, image);
        }
        if (lines.empty()) return {};
        // 识别会话和模型内置字典在所有行间复用，避免逐行构建推理图或自行解析 protobuf。
        progress(3, 0, unsigned(lines.size()));
        Ort::Session reader(env, rec.data(), rec.size(), options);
        Ort::AllocatorWithDefaultOptions allocator;
        auto chars = reader.GetModelMetadata().LookupCustomMetadataMapAllocated("character", allocator);
        if (!chars) throw Recognition;
        std::vector<std::string> dict{""};
        std::istringstream stream(chars.get());
        for (std::string line; std::getline(stream, line);) {
            if (!line.empty() && line.back() == '\r') line.pop_back();
            dict.push_back(line);
        }
        dict.emplace_back(" ");
        std::string text;
        for (unsigned i = 0; i < lines.size(); ++i) {
            auto line = read_line(reader, image, lines[i], dict);
            if (!line.empty()) {
                if (!text.empty()) text += '\n';
                text += line;
            }
            progress(3, i + 1, unsigned(lines.size()));
        }
        return text;
    } catch (const Ort::Exception&) {
        throw Recognition;
    }
}
