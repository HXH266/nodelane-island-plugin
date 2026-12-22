#include "ocr.h"
#include <bcrypt.h>
#include <winhttp.h>
#include <filesystem>
#include <fstream>
#include <memory>
#include <string_view>

namespace fs = std::filesystem;

// 与 worker.lua 的 OcrResult 共用布局。
struct Result {
    uint32_t stage, done, total, length, incomplete;
    char text[65536];
};
static Result* result;
static HANDLE changed;

void progress(unsigned stage, unsigned done, unsigned total) {
    if (!result) return;
    // 事件可合并，只保留最新读数。阶段变化和末帧立即交付。
    static ULONGLONG last;
    auto now = GetTickCount64();
    if (stage == result->stage && done < total && now - last < 100) return;
    last = now;
    result->total = total;
    result->done = done;
    result->stage = stage;
    SetEvent(changed);
}

// RapidAI/RapidOCR v3.10.0 同时锁定检测、识别文件。即使响应不含 Content-Length 也能显示总进度。
struct Model {
    DWORD bytes;
    const char* sha256;
};
struct Variant {
    const wchar_t* name;
    Model det, rec;
};
static constexpr Variant variants[] = {
    {L"tiny",
     {1829618, "f42c0fbd294d95eac1a550e131b277dac97462c8025fa4b6c3cec1b7894bd3d5"},
     {4489813, "e16e242de5937ad92609223f19bc2aff3727ee40b095f996907c24749bad251b"}},
    {L"small",
     {9929594, "090f04abcd9d9a7498bc4ebf677e4cb9bdce1fe4197ddb7e529f1ef44e1ff94f"},
     {21234383, "6f327246b50388f3c176ae304bd95767ea6dc0c9ae92153ef8cbe210b3c14884"}},
    {L"medium",
     {62119454, "92078b7355007ccfffcd4c8cd441a3afd4538904d06881b29a155e1e679907c2"},
     {76629984, "eef444829dbbe18d7fea59a3f6eb75647518d2b3a9568d27c92e42940204894b"}},
};

static bool valid(Bytes& data, const Model& model) {
    uint8_t hash[32];
    if (BCryptHash(BCRYPT_SHA256_ALG_HANDLE, nullptr, 0, data.data(), model.bytes, hash, sizeof hash) < 0)
        throw Integrity;
    constexpr char hex[] = "0123456789abcdef";
    for (int i = 0; i < 32; ++i) {
        if (hex[hash[i] >> 4] != model.sha256[i * 2] || hex[hash[i] & 15] != model.sha256[i * 2 + 1])
            return false;
    }
    return true;
}

static void save(const fs::path& path, const Bytes& data) {
    // 先校验再落盘。取消/崩溃时由系统删除未写完的临时文件，旧缓存只在成功后替换。
    auto tmp = path.wstring() + L"." + std::to_wstring(GetCurrentProcessId()) + L".part";
    HANDLE file = CreateFileW(tmp.c_str(), GENERIC_WRITE | DELETE, 0, nullptr, CREATE_NEW, 0, nullptr);
    if (file == INVALID_HANDLE_VALUE) throw Directory;
    FILE_DISPOSITION_INFO remove{TRUE}, keep{FALSE};
    DWORD bytes = 0;
    bool ok = SetFileInformationByHandle(file, FileDispositionInfo, &remove, sizeof remove) &&
              WriteFile(file, data.data(), DWORD(data.size()), &bytes, nullptr) && bytes == data.size() &&
              FlushFileBuffers(file) && SetFileInformationByHandle(file, FileDispositionInfo, &keep, sizeof keep);
    CloseHandle(file);
    if (!ok || !MoveFileExW(tmp.c_str(), path.c_str(), MOVEFILE_REPLACE_EXISTING)) {
        DeleteFileW(tmp.c_str());
        throw Directory;
    }
}

static std::wstring model_name(const Variant& v, bool rec) {
    return std::wstring(rec ? L"PP-OCRv6_rec_" : L"PP-OCRv6_det_") + v.name + L".onnx";
}

static Bytes model_file(const fs::path& dir, const Variant& v, bool rec, bool download) {
    const auto& model = rec ? v.rec : v.det;
    auto name = model_name(v, rec);
    auto path = dir / name;
    Bytes data;
    {
        std::ifstream file(path, std::ios::binary | std::ios::ate);
        if (file && file.tellg() == std::streamoff(model.bytes)) {
            data.resize(model.bytes);
            if (file.seekg(0).read(reinterpret_cast<char*>(data.data()), model.bytes) && valid(data, model))
                return data;
        }
    }
    if (!download) {
        // 校验失败或只剩一份文件时仍允许从设置中清理缓存。
        if (result) result->incomplete = fs::is_regular_file(path) || fs::is_regular_file(dir / model_name(v, !rec));
        throw Missing;
    }
    fs::create_directories(dir);
    const auto stage = rec ? 2u : 1u;
    const auto offset = rec ? v.det.bytes : 0;
    const auto total = v.det.bytes + v.rec.bytes;
    progress(stage, offset, total);
    using Http = std::unique_ptr<void, decltype(&WinHttpCloseHandle)>;
    Http session(WinHttpOpen(L"IslandOCR", WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, nullptr, nullptr, 0), WinHttpCloseHandle);
    if (!session || !WinHttpSetTimeouts(session.get(), 10000, 15000, 15000, 30000)) throw Network;
    Http conn(WinHttpConnect(session.get(), L"www.modelscope.cn", INTERNET_DEFAULT_HTTPS_PORT, 0), WinHttpCloseHandle);
    if (!conn) throw Network;
    auto url = std::wstring(L"/models/RapidAI/RapidOCR/resolve/v3.10.0/onnx/PP-OCRv6/") +
               (rec ? L"rec/" : L"det/") + name;
    Http req(WinHttpOpenRequest(conn.get(), L"GET", url.c_str(), nullptr, nullptr, nullptr,
                                WINHTTP_FLAG_SECURE), WinHttpCloseHandle);
    DWORD status = 0, len = sizeof status;
    if (!req || !WinHttpSendRequest(req.get(), nullptr, 0, nullptr, 0, 0, 0) ||
        !WinHttpReceiveResponse(req.get(), nullptr) ||
        !WinHttpQueryHeaders(req.get(), WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                             nullptr, &status, &len, nullptr) || status != 200) throw Network;
    data.resize(model.bytes);
    DWORD received = 0, got = 0;
    while (received < model.bytes) {
        if (!WinHttpReadData(req.get(), data.data() + received, std::min(65536ul, model.bytes - received), &got))
            throw Network;
        if (!got) throw Integrity;
        received += got;
        if (received < model.bytes) progress(stage, offset + received, total);
    }
    uint8_t extra;
    if (!WinHttpReadData(req.get(), &extra, 1, &got) || got || !valid(data, model)) throw Integrity;
    save(path, data);
    if (!rec) progress(stage, offset + received, total);
    return data;
}

// 仅在显式传入 --status 时兼容原版命令行的 JSON 回执，插件启动的任务全程走共享内存。
struct Status {
    const wchar_t* path = nullptr;
    std::wstring_view size = L"tiny";
    bool download = false, remove = false, empty = false;
};

static void run(int argc, wchar_t** argv, Status& status) {
    const wchar_t *image = nullptr, *out = nullptr;
    fs::path dir;
    bool check = false, capture = false;
    for (int i = 1; i < argc; ++i) {
        std::wstring_view arg = argv[i];
        if (arg == L"--check") check = true;
        else if (arg == L"--ensure-models") status.download = true;
        else if (arg == L"--delete-models") status.remove = true;
        else if (arg == L"--select-region") capture = true;
        else if (++i == argc) throw Failed;
        else if (arg == L"--size") status.size = argv[i];
        else if (arg == L"--status") status.path = argv[i];
        else if (arg == L"--models") dir = argv[i];
        else if (arg == L"--image") image = argv[i];
        else if (arg == L"--out") out = argv[i];
        else if (arg == L"--ipc") {
            std::wstring id = argv[i];
            HANDLE map = OpenFileMappingW(FILE_MAP_WRITE, FALSE, id.c_str());
            if (!map) throw Failed;
            result = static_cast<Result*>(MapViewOfFile(map, FILE_MAP_WRITE, 0, 0, sizeof(Result)));
            CloseHandle(map);
            changed = OpenEventW(EVENT_MODIFY_STATE, FALSE, (id + L"_progress").c_str());
            if (!result || !changed) throw Failed;
        } else throw Failed;
    }
    if (check + status.download + status.remove + capture + (image != nullptr) != 1) throw Failed;
    if (dir.empty()) {
        wchar_t local[32768];
        DWORD n = GetEnvironmentVariableW(L"LOCALAPPDATA", local, DWORD(std::size(local)));
        if (!n || n >= std::size(local)) throw Directory;
        dir = fs::path(local) / L"Island\\ocr\\models";
    }
    if (!dir.is_absolute()) throw Directory;
    auto v = std::find_if(std::begin(variants), std::end(variants), [&](const Variant& item) {
        return status.size == item.name;
    });
    if (v == std::end(variants)) throw Failed;
    if (status.remove) {
        // 只删选中规格的两个固定文件，不删同名目录。缺件视为已删除，允许失败后重试。
        for (bool rec : {false, true}) {
            if (DeleteFileW((dir / model_name(*v, rec)).c_str())) continue;
            auto error = GetLastError();
            if (error != ERROR_FILE_NOT_FOUND && error != ERROR_PATH_NOT_FOUND) throw Directory;
        }
        return;
    }
    if (check || status.download) {
        // 检查或下载时只驻留一份文件，已有的识别模型也计入完成进度。
        model_file(dir, *v, false, status.download);
        model_file(dir, *v, true, status.download);
        auto total = v->det.bytes + v->rec.bytes;
        if (status.download) progress(2, total, total);
        return;
    }
    // 读完像素再发进度，避免把提示截进去。
    auto pixels = image ? load_image(image) : capture_region(select_region());
    progress(1, 0, 0);
    // 松开鼠标后再读取模型，框选不必等大文件。推理直接使用已核验的副本。
    auto det = model_file(dir, *v, false, false);
    auto rec = model_file(dir, *v, true, false);
    auto text = recognize(pixels, det, rec);
    status.empty = text.empty();
    if (result) {
        if (text.size() > sizeof result->text) throw TooLarge;
        memcpy(result->text, text.data(), text.size());
        result->length = uint32_t(text.size());
    } else if (out) {
        std::ofstream file(out, std::ios::binary);
        file << text;
        file.close();
        if (!file) throw Directory;
    } else {
        fwrite(text.data(), 1, text.size(), stdout);
    }
}

int wmain(int argc, wchar_t** argv) {
    int code = 0;
    Status status;
    try {
        run(argc, argv, status);
    } catch (Error e) {
        code = e;
    } catch (const fs::filesystem_error&) {
        code = Directory;
    } catch (...) {
        code = Failed;
    }
    if (changed) CloseHandle(changed);
    if (result) UnmapViewOfFile(result);
    if (status.path) {
        static const char* errors[] = {"", "runtime", "cancelled", "missing", "download", "directory",
                                       "integrity", "image", "recognize", "too_large"};
        std::wofstream file(status.path, std::ios::binary);
        file << R"({"engine":"PP-OCRv6",)";
        if (code) {
            file << R"("ok":false,"error":")" << errors[code] << R"(","detail":""})";
        } else {
            file << R"("ok":true,"size":")" << status.size << '"';
            if (status.download) file << R"(,"download":true})";
            else if (status.remove) file << R"(,"deleted":true})";
            else file << R"(,"empty":)" << std::boolalpha << status.empty << '}';
        }
        file.close();
        if (!file) return Directory;
    }
    return code;
}
