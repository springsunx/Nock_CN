#pragma once

// Opt-in diagnostics only. Normal volume builds contain no lyric probe.
namespace nock_eslyric_probe {
void start() noexcept;
void stop();
}
