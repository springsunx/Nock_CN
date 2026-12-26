#include "eslyric_probe.h"

#ifdef NOCK_ESLYRIC_PROBE
#include <windows.h>
#include <oleauto.h>
#include <atomic>
#include <string>

namespace nock_eslyric_probe {
namespace {
// Read from the installed ESLyric 0.5.4.1028 type library; no registry changes.
constexpr CLSID eslyric_class = {0x9e089429,0x58b3,0x4f58,{0xbf,0x47,0xa7,0x65,0xec,0x05,0x38,0xe6}};
IDispatch* control = nullptr;
HWND window = nullptr;
HMODULE instance = nullptr;
constexpr wchar_t class_name[] = L"Nock.ESLyricProbe.v1";
unsigned attempts = 0, callbacks = 0;
HRESULT activation = E_PENDING, subscription = E_PENDING;
std::string version, text, meta_members, capabilities;
std::wstring output;

std::string utf8(BSTR value) {
    if (!value) return {};
    const UINT count = SysStringLen(value);
    if (count > 262144) return {};
    const int n = WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, value, count, nullptr, 0, nullptr, nullptr);
    std::string result(n, '\0');
    if (n) WideCharToMultiByte(CP_UTF8, WC_ERR_INVALID_CHARS, value, count, result.data(), n, nullptr, nullptr);
    return result;
}
std::string json(const std::string& value) {
    std::string result = "\"";
    constexpr char hex[] = "0123456789abcdef";
    for (unsigned char c : value) {
        if (c == '"' || c == '\\') { result += '\\'; result += c; }
        else if (c < 32) { result += "\\u00"; result += hex[c >> 4]; result += hex[c & 15]; }
        else result += c;
    }
    return result + '"';
}
HRESULT invoke(IDispatch* object, const wchar_t* name, WORD flags, VARIANT* result, VARIANT* args = nullptr, UINT count = 0) {
    if (!object) return E_POINTER;
    LPOLESTR member = const_cast<LPOLESTR>(name);
    DISPID id = 0;
    HRESULT hr = object->GetIDsOfNames(IID_NULL, &member, 1, LOCALE_USER_DEFAULT, &id);
    if (FAILED(hr)) return hr;
    DISPPARAMS params{args, nullptr, count, 0};
    EXCEPINFO error{}; UINT bad = 0;
    hr = object->Invoke(id, IID_NULL, LOCALE_USER_DEFAULT, flags, &params, result, &error, &bad);
    SysFreeString(error.bstrSource); SysFreeString(error.bstrDescription); SysFreeString(error.bstrHelpFile);
    return hr;
}
std::string members(IDispatch* object) {
    ITypeInfo* info = nullptr;
    if (!object || FAILED(object->GetTypeInfo(0, LOCALE_USER_DEFAULT, &info)) || !info) return {};
    TYPEATTR* type = nullptr; std::string result;
    if (SUCCEEDED(info->GetTypeAttr(&type))) {
        for (WORD i = 0; i < type->cFuncs; ++i) {
            FUNCDESC* desc = nullptr;
            if (SUCCEEDED(info->GetFuncDesc(i, &desc))) {
                if (desc->memid >= 0x60020000) {
                    BSTR name = nullptr;
                    info->GetDocumentation(desc->memid, &name, nullptr, nullptr, nullptr);
                    if (!result.empty()) result += ',';
                    result += utf8(name); SysFreeString(name);
                }
                info->ReleaseFuncDesc(desc);
            }
        }
        info->ReleaseTypeAttr(type);
    }
    info->Release(); return result;
}
std::string read_string(IDispatch* object, const wchar_t* name) {
    VARIANT value; VariantInit(&value);
    std::string result;
    if (SUCCEEDED(invoke(object, name, DISPATCH_PROPERTYGET, &value)) && value.vt == VT_BSTR) result = utf8(value.bstrVal);
    VariantClear(&value); return result;
}
void save() {
    const std::string body = "{\"activation_hr\":" + std::to_string(static_cast<long>(activation))
        + ",\"subscription_hr\":" + std::to_string(static_cast<long>(subscription))
        + ",\"version\":" + json(version) + ",\"callbacks\":" + std::to_string(callbacks)
        + ",\"meta_members\":" + json(meta_members) + ",\"control_members\":" + json(capabilities)
        + ",\"lyric_text\":" + json(text) + "}\n";
    HANDLE file = CreateFileW(output.c_str(), GENERIC_WRITE, FILE_SHARE_READ, nullptr, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file != INVALID_HANDLE_VALUE) { DWORD written = 0; WriteFile(file, body.data(), static_cast<DWORD>(body.size()), &written, nullptr); CloseHandle(file); }
}
class callback final : public IDispatch {
    std::atomic<ULONG> references{1};
    const DWORD owner = GetCurrentThreadId();
public:
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID iid, void** out) override {
        if (!out) return E_POINTER;
        *out = nullptr;
        if (iid == IID_IUnknown || iid == IID_IDispatch) { *out = static_cast<IDispatch*>(this); AddRef(); return S_OK; }
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return ++references; }
    ULONG STDMETHODCALLTYPE Release() override { ULONG count = --references; if (!count) delete this; return count; }
    HRESULT STDMETHODCALLTYPE GetTypeInfoCount(UINT* count) override { if (!count) return E_POINTER; *count = 0; return S_OK; }
    HRESULT STDMETHODCALLTYPE GetTypeInfo(UINT, LCID, ITypeInfo**) override { return E_NOTIMPL; }
    HRESULT STDMETHODCALLTYPE GetIDsOfNames(REFIID, LPOLESTR*, UINT count, LCID, DISPID* ids) override {
        if (count != 1 || !ids) return DISP_E_UNKNOWNNAME;
        *ids = DISPID_VALUE; return S_OK;
    }
    HRESULT STDMETHODCALLTYPE Invoke(DISPID id, REFIID, LCID, WORD, DISPPARAMS* params, VARIANT*, EXCEPINFO*, UINT*) override {
        if (id != DISPID_VALUE) return DISP_E_MEMBERNOTFOUND;
        if (!params || params->cArgs != 1 || !params->rgvarg) return DISP_E_BADPARAMCOUNT;
        // The control and the report belong to the player UI apartment.
        if (GetCurrentThreadId() != owner) return RPC_E_WRONG_THREAD;
        if (!window) return S_FALSE;
        VARIANT value; VariantInit(&value);
        try {
            HRESULT hr = VariantCopyInd(&value, &params->rgvarg[0]);
            if (FAILED(hr)) { VariantClear(&value); return hr; }
            ++callbacks; text.clear(); meta_members.clear();
            if (value.vt == VT_DISPATCH && value.pdispVal) {
                meta_members = members(value.pdispVal);
                text = read_string(value.pdispVal, L"lyricText");
            }
            VariantClear(&value); save(); return S_OK;
        } catch (...) {
            VariantClear(&value); return E_OUTOFMEMORY;
        }
    }
};
callback* receiver = nullptr;
void attach() {
    // Avoid a second subscription if COM pumps messages during activation.
    KillTimer(window, 1);
    ++attempts;
    const HMODULE module = GetModuleHandleW(L"foo_uie_eslyric.dll");
    using get_class = HRESULT (STDAPICALLTYPE*)(REFCLSID, REFIID, void**);
    const auto get = module ? reinterpret_cast<get_class>(GetProcAddress(module, "DllGetClassObject")) : nullptr;
    IClassFactory* factory = nullptr;
    activation = get ? get(eslyric_class, IID_IClassFactory, reinterpret_cast<void**>(&factory)) : HRESULT_FROM_WIN32(ERROR_MOD_NOT_FOUND);
    if (SUCCEEDED(activation)) {
        activation = factory->CreateInstance(nullptr, IID_IDispatch, reinterpret_cast<void**>(&control));
        factory->Release();
    }
    if (SUCCEEDED(activation)) {
        version = read_string(control, L"Version");
        capabilities = members(control);
        receiver = new callback;
        VARIANT arg; VariantInit(&arg); arg.vt = VT_DISPATCH; arg.pdispVal = receiver;
        subscription = invoke(control, L"SetPlayingLyricChangedCallback", DISPATCH_METHOD, nullptr, &arg, 1);
        if (FAILED(subscription)) { control->Release(); control = nullptr; receiver->Release(); receiver = nullptr; }
    }
    save();
    if (!control && attempts < 5 && window) SetTimer(window, 1, 1000, nullptr);
}
LRESULT CALLBACK proc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_TIMER && wp == 1 && hwnd == window && !control && attempts < 5) {
        try { attach(); } catch (...) { KillTimer(hwnd, 1); }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}
}
void start() noexcept try {
    HMODULE self = nullptr;
    if (!GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        reinterpret_cast<LPCWSTR>(&start), &self)) return;
    wchar_t path[2048]{};
    const DWORD n = GetModuleFileNameW(self, path, 2048);
    if (!n || n >= 2048) return;
    output.assign(path, n);
    output.resize(output.find_last_of(L"\\/") + 1);
    output += L"nock-eslyric-probe.json";
    WNDCLASSW cls{}; cls.hInstance = self; cls.lpfnWndProc = proc; cls.lpszClassName = class_name;
    if (!RegisterClassW(&cls)) return;
    instance = self;
    window = CreateWindowExW(0, cls.lpszClassName, nullptr, 0, 0, 0, 0, 0, HWND_MESSAGE, nullptr, self, nullptr);
    if (window) SetTimer(window, 1, 1000, nullptr);
} catch (...) { /* Diagnostics must never prevent volume IPC initialization. */ }
void stop() {
    if (window) { KillTimer(window, 1); DestroyWindow(window); window = nullptr; }
    if (instance) { UnregisterClassW(class_name, instance); instance = nullptr; }
    if (control) {
        VARIANT arg; VariantInit(&arg); arg.vt = VT_NULL;
        invoke(control, L"SetPlayingLyricChangedCallback", DISPATCH_METHOD, nullptr, &arg, 1);
        control->Release(); control = nullptr;
    }
    if (receiver) { receiver->Release(); receiver = nullptr; }
}
}
#endif
