// Adapted from ungive/foo_mediacontrol v1.4 (BSD-2-Clause).
// See LICENSE-foo_mediacontrol.txt. Media control callbacks run on the player UI thread.
#define NOMINMAX
#include <winsock2.h>
#include <windows.h>
#include <shlwapi.h>
#include <shcore.h>
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Media.Playback.h>
#include <winrt/Windows.Storage.Streams.h>
#include <foobar2000/SDK/foobar2000.h>
#include <cmath>
#include <optional>

DECLARE_COMPONENT_VERSION("Windows Media Controls (Nock)", "1.4.1",
    "Windows media controls, seeking and Nock volume support. Based on ungive/foo_mediacontrol v1.4.")
VALIDATE_COMPONENT_FILENAME("foo_mediacontrol.dll");

namespace {
using namespace winrt::Windows::Media;
using namespace winrt::Windows::Storage::Streams;
using Controls = SystemMediaTransportControls;
using Button = SystemMediaTransportControlsButton;
using Status = MediaPlaybackStatus;
using TimeSpan = winrt::Windows::Foundation::TimeSpan;

// Keep the upstream passthrough setting and suppress duplicate shell media keys.
advconfig_checkbox_factory passthrough("Windows Media Controls (Nock): Enable multimedia key passthrough",
    {0x7d8a2294, 0x36d0, 0x4ee9, {0xaa, 0x71, 0x36, 0x70, 0x5f, 0x0f, 0x43, 0xac}},
    advconfig_branch::guid_branch_tools, 0, false);

template<typename F> void guarded(F fn) noexcept {
    try { fn(); }
    catch (...) { console::error("foo_mediacontrol: Windows media update failed"); }
}

TimeSpan ticks(double seconds) {
    return TimeSpan{std::llround(seconds * 10000000.0)};
}

double duration(playback_control& player) {
    const double length = player.playback_get_length();
    return length > 0 && length < 9e11 ? length : 0;
}

// Only touched on the main thread. A delayed event must not seek the next song.
unsigned generation = 0;
bool running = false;

void on_button(Controls const&, SystemMediaTransportControlsButtonPressedEventArgs const& args) {
    fb2k::inMainThread([button = args.Button()] {
        if (!running) return;
        const auto player = playback_control::get();
        switch (button) {
        case Button::Play: player->play_or_unpause(); break;
        case Button::Pause: player->pause(true); break;
        case Button::Stop: player->stop(); break;
        case Button::Previous: player->previous(); break;
        case Button::Next: player->next(); break;
        }
    });
}

class media_controls : private play_callback_impl_base, private message_filter_impl_base,
                       private now_playing_album_art_notify {
    Controls controls = Playback::BackgroundMediaPlayer::Current().SystemMediaTransportControls();
    SystemMediaTransportControlsDisplayUpdater display = controls.DisplayUpdater();
    Controls::ButtonPressed_revoker buttons;
    Controls::PlaybackPositionChangeRequested_revoker seeking;
    bool active = false;
    double last_position = -1;
    double last_length = 0;

    bool pretranslate_message(MSG* msg) override {
        if (!active || msg->wParam != HSHELL_APPCOMMAND || passthrough.get()) return false;
        switch (GET_APPCOMMAND_LPARAM(msg->lParam)) {
        case APPCOMMAND_MEDIA_PLAY:
        case APPCOMMAND_MEDIA_PAUSE:
        case APPCOMMAND_MEDIA_PLAY_PAUSE:
        case APPCOMMAND_MEDIA_STOP:
        case APPCOMMAND_MEDIA_PREVIOUSTRACK:
        case APPCOMMAND_MEDIA_NEXTTRACK:
            return true;
        default: return false;
        }
    }

    void allow_seek(bool enabled) {
        if (enabled == static_cast<bool>(seeking)) return;
        ++generation;
        if (!enabled) {
            seeking.revoke();
            return;
        }
        seeking = controls.PlaybackPositionChangeRequested(winrt::auto_revoke,
            [track = generation](Controls const&, PlaybackPositionChangeRequestedEventArgs const& args) {
                const auto target = args.RequestedPlaybackPosition().count();
                fb2k::inMainThread([track, target] {
                    if (!running || generation != track) return;
                    const auto player = playback_control::get();
                    if (!player->is_playing() || !player->playback_can_seek()) return;
                    const double length = duration(*player);
                    if (length > 0) player->playback_seek(std::clamp(target / 10000000.0, 0.0, length));
                });
            });
    }

    void timeline(double position, bool force = true) {
        if (!active) return;
        const auto player = playback_control::get();
        const double length = duration(*player);
        const bool can_seek = length > 0 && player->playback_can_seek();
        position = std::isfinite(position) ? std::clamp(position, 0.0, length) : 0;
        // SMTC interpolates between updates. Refresh from foobar to correct clock drift.
        if (!force && can_seek == static_cast<bool>(seeking) && length == last_length &&
            position >= last_position && position - last_position < 5) return;
        allow_seek(can_seek);
        SystemMediaTransportControlsTimelineProperties info;
        info.StartTime(TimeSpan{0});
        info.EndTime(ticks(length));
        info.MinSeekTime(TimeSpan{0});
        info.MaxSeekTime(ticks(can_seek ? length : 0));
        info.Position(ticks(position));
        controls.UpdateTimelineProperties(info);
        last_length = length;
        last_position = position;
    }

    void metadata(const file_info* info, const char* fallback) {
        const auto tag = [info](const char* key) { return info ? info->meta_get(key, 0) : nullptr; };
        const auto title = tag("title");
        const auto props = display.MusicProperties();
        props.Title(winrt::to_hstring(title && *title ? title : fallback));
        const auto text = [&](const char* key) {
            const auto value = tag(key);
            return winrt::to_hstring(value ? value : "");
        };
        props.Artist(text("artist"));
        props.AlbumArtist(text("album artist"));
        props.AlbumTitle(text("album"));
        const auto number = tag("tracknumber");
        props.TrackNumber(number ? std::strtoul(number, nullptr, 10) : 0);
        const auto genres = props.Genres();
        genres.Clear();
        if (info) {
            for (size_t i = 0; i < info->meta_get_count_by_name("genre"); ++i)
                genres.Append(winrt::to_hstring(info->meta_get("genre", i)));
        }
        display.Update();
    }

    void on_album_art(album_art_data::ptr art) override {
        if (!active || !art.is_valid() || art->get_size() > UINT_MAX) return;
        guarded([&] {
            winrt::com_ptr<IStream> bytes;
            bytes.attach(SHCreateMemStream(static_cast<const BYTE*>(art->get_ptr()), static_cast<UINT>(art->get_size())));
            if (!bytes) return;
            IRandomAccessStream stream{nullptr};
            winrt::check_hresult(CreateRandomAccessStreamOverStream(bytes.get(), BSOS_DEFAULT,
                winrt::guid_of<IRandomAccessStream>(), winrt::put_abi(stream)));
            display.Thumbnail(RandomAccessStreamReference::CreateFromStream(stream));
            display.Update();
        });
    }

    void update_track(metadb_handle_ptr track) {
        auto container = track->get_async_info_ref();
        auto fallback = pfc::io::path::getFileNameWithoutExtension(track->get_path());
        metadata(container.is_valid() ? &container->info() : nullptr, fallback.c_str());
    }

    void on_playback_new_track(metadb_handle_ptr track) override {
        guarded([&] {
            allow_seek(false);
            active = true;
            const auto player = playback_control::get();
            display.ClearAll();
            display.Type(MediaPlaybackType::Music);
            controls.PlaybackStatus(player->is_paused() ? Status::Paused : Status::Playing);
            controls.IsEnabled(true);
            timeline(player->playback_get_position());
            update_track(track);
            on_album_art(now_playing_album_art_notify_manager::get()->current());
        });
    }

    void on_playback_edited(metadb_handle_ptr track) override {
        if (active) guarded([&] { update_track(track); });
    }

    void on_playback_dynamic_info_track(const file_info& info) override {
        if (active && info.meta_exists("title")) guarded([&] { metadata(&info, ""); });
    }

    void on_playback_pause(bool paused) override {
        if (active) guarded([&] {
            controls.PlaybackStatus(paused ? Status::Paused : Status::Playing);
            timeline(playback_control::get()->playback_get_position());
        });
    }

    void on_playback_seek(double time) override { guarded([&] { timeline(time); }); }
    void on_playback_time(double time) override { guarded([&] { timeline(time, false); }); }

    void on_playback_stop(play_control::t_stop_reason reason) override {
        active = false;
        allow_seek(false);
        guarded([&] {
            if (reason == play_control::stop_reason_starting_another) {
                controls.PlaybackStatus(Status::Changing);
            } else {
                controls.PlaybackStatus(Status::Stopped);
                controls.IsEnabled(false);
                display.ClearAll();
            }
        });
    }

public:
    media_controls() : message_filter_impl_base(RegisterWindowMessageW(L"SHELLHOOK"), RegisterWindowMessageW(L"SHELLHOOK")) {
        controls.IsEnabled(false);
        controls.IsPlayEnabled(true);
        controls.IsPauseEnabled(true);
        controls.IsStopEnabled(true);
        controls.IsPreviousEnabled(true);
        controls.IsNextEnabled(true);
        buttons = controls.ButtonPressed(winrt::auto_revoke, on_button);
        now_playing_album_art_notify_manager::get()->add(this);
        running = true;
    }

    ~media_controls() {
        running = false;
        now_playing_album_art_notify_manager::get()->remove(this);
        on_playback_stop(play_control::stop_reason_user);
    }
};

class media_component : public initquit {
    std::optional<media_controls> media;
public:
    void on_init() override { guarded([this] { media.emplace(); }); }
    void on_quit() override { media.reset(); }
};
initquit_factory_t<media_component> component;
}
