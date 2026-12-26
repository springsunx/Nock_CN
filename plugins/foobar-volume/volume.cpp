#include <foobar2000/SDK/foobar2000.h>

#include <algorithm>
#include <cmath>
#ifdef NOCK_ESLYRIC_PROBE
#include "eslyric_probe.h"
#endif

namespace {
constexpr wchar_t window_class[] = L"Nock.FoobarVolume.v1";
constexpr UINT read_volume = WM_APP + 1;
constexpr UINT set_volume = WM_APP + 2;
constexpr UINT set_mute = WM_APP + 3;
constexpr int max_level = 100000;
constexpr int mute_flag = 1 << 17;

LRESULT CALLBACK volume_window(HWND hwnd, UINT message, WPARAM wparam, LPARAM lparam) {
    if (message != read_volume && message != set_volume && message != set_mute) {
        return DefWindowProcW(hwnd, message, wparam, lparam);
    }

    try {
        const auto control = playback_control::get();
        playback_control_v3::ptr custom;
        if (control->service_query_t(custom) && custom->custom_volume_is_active()) {
            return 0;
        }

        if (message == set_volume) {
            if (wparam > max_level) {
                return 0;
            }
            control->set_volume(static_cast<float>(wparam) / 1000.0f - 100.0f);
        } else if (message == set_mute) {
            if (wparam > 1) {
                return 0;
            }
            if (control->is_muted() != (wparam != 0)) {
                control->volume_mute_toggle();
            }
        }

        const float db = control->get_volume();
        if (!std::isfinite(db)) {
            return 0;
        }
        const auto encoded = std::lround((std::clamp(db, -100.0f, 0.0f) + 100.0f) * 1000.0f);
        return (encoded + 1) | (control->is_muted() ? mute_flag : 0);
    } catch (...) {
        return 0;
    }
}

class volume_component : public initquit {
public:
    void on_init() override {
#ifdef NOCK_ESLYRIC_PROBE
        nock_eslyric_probe::start();
#endif
        const HINSTANCE instance = core_api::get_my_instance();
        WNDCLASSW wc{};
        wc.lpfnWndProc = volume_window;
        wc.hInstance = instance;
        wc.lpszClassName = window_class;
        if (RegisterClassW(&wc)) {
            registered_ = true;
            window_ = CreateWindowExW(0, window_class, nullptr, 0, 0, 0, 0, 0,
                HWND_MESSAGE, nullptr, instance, nullptr);
        }
    }

    void on_quit() override {
#ifdef NOCK_ESLYRIC_PROBE
        nock_eslyric_probe::stop();
#endif
        if (window_) {
            DestroyWindow(window_);
            window_ = nullptr;
        }
        if (registered_) {
            UnregisterClassW(window_class, core_api::get_my_instance());
            registered_ = false;
        }
    }

private:
    HWND window_ = nullptr;
    bool registered_ = false;
};

initquit_factory_t<volume_component> component;
}

DECLARE_COMPONENT_VERSION("Nock Native Volume", "1.0", "Synchronizes foobar2000 volume with Nock through local Windows messages.")
VALIDATE_COMPONENT_FILENAME("foo_nock_volume.dll");
